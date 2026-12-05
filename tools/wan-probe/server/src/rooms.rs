// SPDX-License-Identifier: GPL-3.0-only
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{body::Incoming, header, Method, Request, Response, StatusCode};
use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{
        atomic::{AtomicU64, Ordering::Relaxed},
        Mutex,
    },
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;

const MAX_SDP: usize = 32 * 1024;
const MAX_ROOMS: usize = 32;
const TTL: Duration = Duration::from_secs(300);

#[derive(Default)]
pub struct Counters {
    pub https_in: AtomicU64,
    pub https_out: AtomicU64,
    sdp_in: AtomicU64,
    sdp_out: AtomicU64,
}

struct Room {
    expires: Instant,
    offer: Bytes,
    answer: Option<Bytes>,
}

pub struct Coordinator {
    bearer: Option<Vec<u8>>,
    rooms: Mutex<HashMap<String, Room>>,
    paired: Mutex<super::paired::Directory>,
    budgets: Mutex<HashMap<IpAddr, (Instant, u16)>>,
    pub traffic: Counters,
}

pub fn lower_hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(super) fn valid_sdp(bytes: &[u8], allow_relay: bool) -> bool {
    let Ok(sdp) = std::str::from_utf8(bytes) else {
        return false;
    };
    let mut lines = sdp.lines();
    if lines.next() != Some("v=0") || sdp.contains('\0') {
        return false;
    }
    let mut app = false;
    for raw in lines {
        let line = raw.trim().to_ascii_lowercase();
        if line.starts_with("m=") {
            if app || !line.starts_with("m=application ") {
                return false;
            }
            app = true;
        }
        if line.starts_with("a=candidate:") {
            let mut fields = line.split_ascii_whitespace().skip(6);
            let marker = fields.next();
            let kind = fields.next();
            if marker != Some("typ")
                || !(matches!(kind, Some("host" | "srflx" | "prflx"))
                    || allow_relay && kind == Some("relay"))
            {
                return false;
            }
        }
    }
    app
}

fn reply(status: StatusCode, body: Bytes, content_type: &'static str) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::CONTENT_TYPE, content_type)
        .body(Full::new(body))
        .unwrap()
}

fn empty(status: StatusCode) -> Response<Full<Bytes>> {
    reply(status, Bytes::new(), "text/plain")
}

impl Coordinator {
    #[cfg(test)]
    pub fn new(token: Option<&str>) -> Self {
        Self::with_turn(token, None)
    }

    pub fn with_turn(token: Option<&str>, turn: Option<crate::turn::Issuer>) -> Self {
        Self {
            bearer: token.map(|t| format!("Bearer {t}").into_bytes()),
            rooms: Mutex::default(),
            paired: Mutex::new(super::paired::Directory::new(turn)),
            budgets: Mutex::default(),
            traffic: Counters::default(),
        }
    }

    // Each SDP may be written once. A matching retry succeeds; reads don't
    // allocate a room or extend its lifetime.
    fn exchange(
        &self,
        now: Instant,
        id: &str,
        offer: bool,
        body: Option<Bytes>,
    ) -> Result<Option<Bytes>, StatusCode> {
        let mut rooms = self.rooms.lock().unwrap();
        rooms.retain(|_, room| room.expires > now);
        if let Some(room) = rooms.get_mut(id) {
            let stored = if offer {
                Some(&room.offer)
            } else {
                room.answer.as_ref()
            };
            let Some(new) = body else {
                return Ok(stored.cloned());
            };
            match stored {
                Some(existing) if existing != &new => return Err(StatusCode::CONFLICT),
                Some(_) => {}
                None => room.answer = Some(new),
            }
        } else if let Some(sdp) = body {
            if !offer {
                return Err(StatusCode::CONFLICT);
            }
            if rooms.len() >= MAX_ROOMS {
                return Err(StatusCode::TOO_MANY_REQUESTS);
            }
            rooms.insert(
                id.to_owned(),
                Room {
                    expires: now + TTL,
                    offer: sdp,
                    answer: None,
                },
            );
        }
        Ok(None)
    }

    // Bound public signing requests before parsing JSON or checking a certificate.
    // Charge more to register a new host than to refresh an existing host.
    fn admit(&self, peer: IpAddr, now: Instant, cost: u16) -> bool {
        let peer = crate::turn::source_network(peer);
        let mut budgets = self.budgets.lock().unwrap();
        if !budgets.contains_key(&peer) && budgets.len() >= 4096 {
            budgets.retain(|_, (since, _)| now.duration_since(*since) < Duration::from_secs(60));
        }
        if budgets.len() >= 4096 && !budgets.contains_key(&peer) {
            return false;
        }
        let budget = budgets.entry(peer).or_insert((now, 0));
        if now.duration_since(budget.0) >= Duration::from_secs(60) {
            *budget = (now, 0);
        }
        if budget.1 + cost > 600 {
            return false;
        }
        budget.1 += cost;
        true
    }

    pub async fn handle(&self, peer: IpAddr, request: Request<Incoming>) -> Response<Full<Bytes>> {
        let (parts, input) = request.into_parts();
        if parts.uri.path() == "/v2/exchange" {
            if parts.method != Method::POST {
                return empty(StatusCode::METHOD_NOT_ALLOWED);
            }
            if !self.admit(peer, Instant::now(), 1) {
                return empty(StatusCode::TOO_MANY_REQUESTS);
            }
            let bytes = match Limited::new(input, 64 * 1024).collect().await {
                Ok(body) => body.to_bytes(),
                Err(e) if e.is::<http_body_util::LengthLimitError>() => {
                    return empty(StatusCode::PAYLOAD_TOO_LARGE)
                }
                Err(_) => return empty(StatusCode::BAD_REQUEST),
            };
            let Ok(message) = serde_json::from_slice::<flashlink_wan_signaling::Envelope>(&bytes)
            else {
                return empty(StatusCode::BAD_REQUEST);
            };
            if message.op == "locate" && !self.admit(peer, Instant::now(), 8) {
                return empty(StatusCode::TOO_MANY_REQUESTS);
            }
            if matches!(message.op.as_str(), "poll" | "poll-turn")
                && !self.paired.lock().unwrap().knows_host(&message.host)
                && !self.admit(peer, Instant::now(), 15)
            {
                return empty(StatusCode::TOO_MANY_REQUESTS);
            }
            let now = flashlink_wan_signaling::unix_time();
            if message.verify(now).is_err() {
                return empty(StatusCode::UNAUTHORIZED);
            }
            return match self.paired.lock().unwrap().exchange_from(
                message,
                Instant::now(),
                now,
                peer,
            ) {
                Ok(Some(body)) => reply(StatusCode::OK, body, "application/json"),
                Ok(None) => empty(StatusCode::NO_CONTENT),
                Err(status) => empty(status),
            };
        }
        let auth = parts
            .headers
            .get(header::AUTHORIZATION)
            .map_or(&[][..], |v| v.as_bytes());
        let Some(bearer) = &self.bearer else {
            return empty(StatusCode::NOT_FOUND);
        };
        if !bool::from(bearer.ct_eq(auth)) {
            return empty(StatusCode::UNAUTHORIZED);
        }
        let path = parts.uri.path();
        if path == "/v1/stats" && parts.method == Method::GET {
            let c = &self.traffic;
            let stats = serde_json::json!({
                "https_wire_in_bytes": c.https_in.load(Relaxed), "https_wire_out_bytes": c.https_out.load(Relaxed),
                "sdp_in_bytes": c.sdp_in.load(Relaxed), "sdp_out_bytes": c.sdp_out.load(Relaxed),
            });
            return reply(
                StatusCode::OK,
                Bytes::from(stats.to_string()),
                "application/json",
            );
        }
        let Some((id, name)) = path
            .strip_prefix("/v1/rooms/")
            .and_then(|p| p.split_once('/'))
        else {
            return empty(StatusCode::NOT_FOUND);
        };
        if !lower_hex(id, 32) || !matches!(name, "offer" | "answer") {
            return empty(StatusCode::NOT_FOUND);
        }
        let body = match parts.method {
            Method::GET => None,
            Method::PUT => {
                let result = Limited::new(input, MAX_SDP).collect().await;
                let bytes = match result {
                    Ok(b) => b.to_bytes(),
                    Err(e) if e.is::<http_body_util::LengthLimitError>() => {
                        return empty(StatusCode::PAYLOAD_TOO_LARGE)
                    }
                    Err(_) => return empty(StatusCode::BAD_REQUEST),
                };
                self.traffic.sdp_in.fetch_add(bytes.len() as u64, Relaxed);
                if !valid_sdp(&bytes, false) {
                    return empty(StatusCode::BAD_REQUEST);
                }
                Some(bytes)
            }
            _ => return empty(StatusCode::METHOD_NOT_ALLOWED),
        };
        match self.exchange(Instant::now(), id, name == "offer", body) {
            Ok(Some(bytes)) => {
                self.traffic.sdp_out.fetch_add(bytes.len() as u64, Relaxed);
                reply(StatusCode::OK, bytes, "application/sdp")
            }
            Ok(None) => empty(StatusCode::NO_CONTENT),
            Err(status) => empty(status),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_budgets_are_per_source_and_expire() {
        let service = Coordinator::new(None);
        let ip: IpAddr = "192.0.2.1".parse().unwrap();
        let other = "192.0.2.2".parse().unwrap();
        let now = Instant::now();
        for _ in 0..40 {
            assert!(service.admit(ip, now, 15));
        }
        assert!(!service.admit(ip, now, 1));
        assert!(service.admit(other, now, 1));
        assert!(service.admit(ip, now + Duration::from_secs(60), 1));
    }

    #[test]
    fn never_allocate_on_read_and_reclaim_expired_rooms() {
        let service = Coordinator::new(Some("test"));
        let now = Instant::now();
        let bytes = Bytes::from_static(b"test");
        assert_eq!(service.exchange(now, "id", true, None), Ok(None));
        assert!(service.rooms.lock().unwrap().is_empty());
        for index in 0..MAX_ROOMS {
            service
                .exchange(now, &index.to_string(), true, Some(bytes.clone()))
                .unwrap();
        }
        assert_eq!(
            service.exchange(now, "extra", true, Some(bytes.clone())),
            Err(StatusCode::TOO_MANY_REQUESTS)
        );
        assert_eq!(service.exchange(now + TTL, "0", true, None), Ok(None));
        assert_eq!(
            service.exchange(now + TTL, "0", false, Some(bytes.clone())),
            Err(StatusCode::CONFLICT)
        );
        assert_eq!(
            service.exchange(now + TTL, "extra", true, Some(bytes)),
            Ok(None)
        );
    }
}
