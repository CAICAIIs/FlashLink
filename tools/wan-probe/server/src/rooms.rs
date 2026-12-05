// SPDX-License-Identifier: GPL-3.0-only
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{body::Incoming, header, Method, Request, Response, StatusCode};
use std::{
    collections::HashMap,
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
    bearer: Vec<u8>,
    rooms: Mutex<HashMap<String, Room>>,
    pub traffic: Counters,
}

pub fn lower_hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn direct_sdp(bytes: &[u8]) -> bool {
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
            if fields.next() != Some("typ")
                || !matches!(fields.next(), Some("host" | "srflx" | "prflx"))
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
    pub fn new(token: &str) -> Self {
        Self {
            bearer: format!("Bearer {token}").into_bytes(),
            rooms: Mutex::default(),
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

    pub async fn handle(&self, request: Request<Incoming>) -> Response<Full<Bytes>> {
        let (parts, input) = request.into_parts();
        let auth = parts
            .headers
            .get(header::AUTHORIZATION)
            .map_or(&[][..], |v| v.as_bytes());
        if !bool::from(self.bearer.ct_eq(auth)) {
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
                if !direct_sdp(&bytes) {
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
    fn never_allocate_on_read_and_reclaim_expired_rooms() {
        let service = Coordinator::new("test");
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
