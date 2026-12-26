// SPDX-License-Identifier: GPL-3.0-only
use crate::config::Limits;
use crate::paired::{OfferWait, Reply};
use bytes::Bytes;
pub(super) use flashlink_wan_signaling::valid_sdp;
use flashlink_wan_signaling::{
    Envelope, Operation, OFFER_WAIT_HEADER, OFFER_WAIT_SECS, PROTOCOL_VERSION, SERVER_CAPABILITIES,
};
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
use tokio::sync::Semaphore;

const MAX_SDP: usize = 32 * 1024;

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
    limits: Limits,
    bearer: Option<Vec<u8>>,
    rooms: Mutex<HashMap<String, Room>>,
    paired: Mutex<super::paired::Directory>,
    waits: Semaphore,
    budgets: Mutex<HashMap<IpAddr, (Instant, u16)>>,
    pub traffic: Counters,
}

pub fn lower_hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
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
    pub fn new(token: Option<&str>) -> Self {
        Self::with_limits(token, Limits::default())
    }

    pub fn with_limits(token: Option<&str>, limits: Limits) -> Self {
        Self {
            limits,
            bearer: token.map(|t| format!("Bearer {t}").into_bytes()),
            rooms: Mutex::default(),
            paired: Mutex::new(super::paired::Directory::with_limits(limits)),
            // Leave capacity for short-lived polls, offers, answers and pairing.
            waits: Semaphore::new(limits.max_connections / 2),
            budgets: Mutex::default(),
            traffic: Counters::default(),
        }
    }

    pub fn max_connections(&self) -> usize {
        self.limits.max_connections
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
            if rooms.len() >= self.limits.max_probe_rooms {
                return Err(StatusCode::TOO_MANY_REQUESTS);
            }
            rooms.insert(
                id.to_owned(),
                Room {
                    expires: now + self.limits.probe_room_ttl,
                    offer: sdp,
                    answer: None,
                },
            );
        }
        Ok(None)
    }

    // Bound public signing requests before parsing JSON or checking a certificate.
    // Charge more to register a new host or probe a pairing code than to refresh active state.
    fn admit(&self, peer: IpAddr, now: Instant, cost: u16) -> bool {
        if cost == 0 {
            return true;
        }
        let peer = match peer.to_canonical() {
            IpAddr::V6(v6) => IpAddr::V6((u128::from(v6) & (u128::MAX << 64)).into()),
            v4 => v4,
        };
        let mut budgets = self.budgets.lock().unwrap();
        if !budgets.contains_key(&peer) && budgets.len() >= self.limits.max_tracked_peers {
            budgets.retain(|_, (since, _)| now.duration_since(*since) < self.limits.rate_window);
        }
        if budgets.len() >= self.limits.max_tracked_peers && !budgets.contains_key(&peer) {
            return false;
        }
        let budget = budgets.entry(peer).or_insert((now, 0));
        if now.duration_since(budget.0) >= self.limits.rate_window {
            *budget = (now, 0);
        }
        if budget.1 + cost > self.limits.rate_budget {
            return false;
        }
        budget.1 += cost;
        true
    }

    // Additional rate-limit weight beyond the base cost of 1 per `/v2/exchange` call.
    fn operation_cost(&self, message: &Envelope, now: Instant) -> u16 {
        let Some(op) = message.operation() else {
            return 0;
        };
        match op {
            Operation::Locate => 8,
            Operation::PairLocate | Operation::PairOffer => 15,
            Operation::PairClose => 2,
            Operation::PairOpen => {
                if self.paired.lock().unwrap().knows_active_pairing(
                    &message.host,
                    &message.data,
                    now,
                ) {
                    0
                } else {
                    6
                }
            }
            Operation::Poll
            | Operation::PollTurn
            | Operation::PollTransportV2
            | Operation::PollTurnTransportV2
            | Operation::PollQuicIce
            | Operation::PollTurnQuicIce
            | Operation::PollTurnQuicRelay
            | Operation::PollQuicOnly
            | Operation::WaitOffer => {
                if self.paired.lock().unwrap().knows_host(&message.host) {
                    0
                } else {
                    15
                }
            }
            Operation::Offer
            | Operation::Answer
            | Operation::Read
            | Operation::PairAnswer
            | Operation::PairRead => 0,
        }
    }

    // Advisory only. Other hosts may take the last permit before this one
    // returns; try_acquire enforces the bound without queuing more sockets.
    fn advertise_wait(&self, op: Option<Operation>) -> bool {
        op.is_some_and(Operation::is_presence) && self.waits.available_permits() > 0
    }

    async fn wait_for_offer(&self, message: &Envelope, duration: Duration) -> Reply {
        let _permit = self
            .waits
            .try_acquire()
            .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
        let pending = self.paired.lock().unwrap().begin_wait(
            message,
            Instant::now(),
            flashlink_wan_signaling::unix_time(),
        )?;
        let receiver = match pending {
            OfferWait::Immediate(bytes) => return Ok(Some(bytes)),
            OfferWait::Pending(receiver) => receiver,
        };
        // Never hold the directory lock across a wait. A newer registration
        // cancels the old subscription by dropping its sender.
        if !matches!(tokio::time::timeout(duration, receiver).await, Ok(Ok(()))) {
            return Ok(None);
        }
        self.paired.lock().unwrap().finish_wait(
            message,
            Instant::now(),
            flashlink_wan_signaling::unix_time(),
        )
    }

    // An optional latency hint on an ordinary verified read, never an
    // authorization or protocol-selection signal. Share the existing cap.
    async fn wait_for_answer(&self, message: Envelope, duration: Duration) -> Reply {
        let permit = self.waits.try_acquire().ok();
        let receiver = {
            let mut dir = self.paired.lock().unwrap();
            let reply = dir.exchange(
                message.clone(),
                Instant::now(),
                flashlink_wan_signaling::unix_time(),
            )?;
            if reply.is_some() || permit.is_none() {
                return Ok(reply);
            }
            let Some(rx) = dir.subscribe_answer(&message) else {
                return Ok(None);
            };
            rx
        };
        // Sender drop, timeout, and answer arrival all require a fresh
        // authorization and expiry check. Never deliver through the channel.
        let _ = tokio::time::timeout(duration, receiver).await;
        let now = flashlink_wan_signaling::unix_time();
        if now.abs_diff(message.time) > flashlink_wan_signaling::CLOCK_SKEW_SECS {
            return Err(StatusCode::UNAUTHORIZED);
        }
        self.paired
            .lock()
            .unwrap()
            .exchange(message, Instant::now(), now)
    }

    pub async fn handle(&self, peer: IpAddr, request: Request<Incoming>) -> Response<Full<Bytes>> {
        let (parts, input) = request.into_parts();
        if parts.uri.path() == "/v2/capabilities" {
            if parts.method != Method::GET {
                return empty(StatusCode::METHOD_NOT_ALLOWED);
            }
            if !self.admit(peer, Instant::now(), 1) {
                return empty(StatusCode::TOO_MANY_REQUESTS);
            }
            let payload = serde_json::json!({
                "protocol": PROTOCOL_VERSION,
                "capabilities": SERVER_CAPABILITIES,
            });
            return reply(
                StatusCode::OK,
                Bytes::from(payload.to_string()),
                "application/json",
            );
        }
        if parts.uri.path() == "/v2/exchange" {
            if parts.method != Method::POST {
                return empty(StatusCode::METHOD_NOT_ALLOWED);
            }
            let arrival = Instant::now();
            if !self.admit(peer, arrival, 1) {
                return empty(StatusCode::TOO_MANY_REQUESTS);
            }
            let bytes = match Limited::new(input, 64 * 1024).collect().await {
                Ok(body) => body.to_bytes(),
                Err(e) if e.is::<http_body_util::LengthLimitError>() => {
                    return empty(StatusCode::PAYLOAD_TOO_LARGE)
                }
                Err(_) => return empty(StatusCode::BAD_REQUEST),
            };
            let Ok(message) = serde_json::from_slice::<Envelope>(&bytes) else {
                return empty(StatusCode::BAD_REQUEST);
            };
            let cost = self.operation_cost(&message, Instant::now());
            if !self.admit(peer, Instant::now(), cost) {
                return empty(StatusCode::TOO_MANY_REQUESTS);
            }
            let now = flashlink_wan_signaling::unix_time();
            if message.verify(now).is_err() {
                return empty(StatusCode::UNAUTHORIZED);
            }
            let op = message.operation();
            let result = if op == Some(Operation::WaitOffer) {
                self.wait_for_offer(&message, Duration::from_secs(OFFER_WAIT_SECS))
                    .await
            } else if op == Some(Operation::Read)
                && parts
                    .headers
                    .get_all("flashlink-answer-wait")
                    .iter()
                    .map(|v| v.as_bytes())
                    .eq([b"1".as_slice()])
            {
                self.wait_for_answer(message, Duration::from_secs(1)).await
            } else {
                self.paired
                    .lock()
                    .unwrap()
                    .exchange(message, Instant::now(), now)
            };
            let mut response = match result {
                Ok(Some(body)) => reply(StatusCode::OK, body, "application/json"),
                Ok(None) => empty(StatusCode::NO_CONTENT),
                Err(status) => return empty(status),
            };
            if self.advertise_wait(op) {
                response
                    .headers_mut()
                    .insert(OFFER_WAIT_HEADER, header::HeaderValue::from_static("1"));
            }
            return response;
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
            let dir = self.paired.lock().unwrap().snapshot(Instant::now());
            let stats = serde_json::json!({
                "https_wire_in_bytes": c.https_in.load(Relaxed),
                "https_wire_out_bytes": c.https_out.load(Relaxed),
                "sdp_in_bytes": c.sdp_in.load(Relaxed),
                "sdp_out_bytes": c.sdp_out.load(Relaxed),
                "protocol": PROTOCOL_VERSION,
                "capabilities": SERVER_CAPABILITIES,
                "online_hosts": dir.online_hosts,
                "retained_hosts": dir.retained_hosts,
                "active_sessions": dir.active_sessions,
                "active_pairings": dir.active_pairings,
                "total_pairings": dir.total_pairings,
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

    #[tokio::test]
    async fn signed_read_wait_is_bounded_per_room_and_rechecks_the_roster() {
        let service = Coordinator::with_limits(
            None,
            Limits {
                max_connections: 2,
                ..Limits::default()
            },
        );
        let time = flashlink_wan_signaling::unix_time();
        let poll = Envelope {
            op: "poll".into(),
            host: "a".repeat(64),
            client: String::new(),
            session: String::new(),
            time,
            data: format!("47989\n{}", "f".repeat(64)),
            cert: String::new(),
            sig: String::new(),
        };
        let read = Envelope {
            op: "read".into(),
            session: "1".repeat(32),
            client: "f".repeat(64),
            data: String::new(),
            ..poll.clone()
        };
        let exchange = |msg| {
            service
                .paired
                .lock()
                .unwrap()
                .exchange(msg, Instant::now(), time)
        };
        let offer = |read: &Envelope| Envelope {
            op: "offer".into(),
            data: concat!(
                "v=0\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n",
                "a=candidate:1 1 UDP 1 192.0.2.1 45000 typ host\r\n"
            )
            .into(),
            ..read.clone()
        };
        let other = Envelope {
            session: "2".repeat(32),
            ..read.clone()
        };
        let ttl = Duration::from_secs(1);
        exchange(poll.clone()).unwrap();
        exchange(offer(&read)).unwrap();
        exchange(offer(&other)).unwrap();
        let mut pending = Box::pin(service.wait_for_answer(read.clone(), ttl));
        tokio::select! {
            biased;
            _ = &mut pending => panic!("empty read should subscribe"),
            _ = std::future::ready(()) => {}
        }
        // At capacity the hint is ignored. Other rooms still get normal reads.
        assert_eq!(service.waits.available_permits(), 0);
        assert_eq!(service.wait_for_answer(other.clone(), ttl).await, Ok(None));
        drop(pending);
        assert_eq!(service.waits.available_permits(), 1);
        // A disconnected read cannot be replayed to claim another wait.
        tokio::select! {
            biased;
            reply = service.wait_for_answer(read, ttl) => assert_eq!(reply, Ok(None)),
            _ = std::future::ready(()) => panic!("replay must not wait"),
        }
        let mut pending = Box::pin(service.wait_for_answer(other.clone(), ttl));
        tokio::select! {
            biased;
            _ = &mut pending => panic!("independent room should still subscribe"),
            _ = std::future::ready(()) => {}
        }
        exchange(Envelope {
            op: "answer".into(),
            ..offer(&other)
        })
        .unwrap();
        exchange(Envelope {
            data: "47989".into(),
            time: time + 1,
            ..poll.clone()
        })
        .unwrap();
        exchange(Envelope {
            time: time + 2,
            ..poll
        })
        .unwrap();
        assert_eq!(pending.await, Err(StatusCode::NOT_FOUND));
        assert_eq!(service.waits.available_permits(), 1);
    }

    #[tokio::test]
    async fn wait_capacity_is_bounded_and_released_on_timeout_or_cancellation() {
        let service = Coordinator::with_limits(
            None,
            Limits {
                max_connections: 2,
                ..Limits::default()
            },
        );
        let time = flashlink_wan_signaling::unix_time();
        let register = |host: &str| {
            let poll = Envelope {
                op: "poll".into(),
                host: host.repeat(64),
                client: String::new(),
                session: String::new(),
                time,
                data: format!("47989\n{}", "f".repeat(64)),
                cert: String::new(),
                sig: String::new(),
            };
            service
                .paired
                .lock()
                .unwrap()
                .exchange(poll.clone(), Instant::now(), time)
                .unwrap();
            Envelope {
                op: "wait-offer".into(),
                data: time.to_string(),
                ..poll
            }
        };
        let first = register("a");
        let second = register("b");
        assert!(service.advertise_wait(Some(Operation::Poll)));
        assert!(!service.advertise_wait(Some(Operation::PairOpen)));
        let mut future = Box::pin(service.wait_for_offer(&first, Duration::from_secs(8)));
        tokio::select! {
            biased;
            _ = &mut future => panic!("first request must wait"),
            _ = std::future::ready(()) => {}
        }
        assert!(!service.advertise_wait(Some(Operation::Poll)));
        assert_eq!(
            service.wait_for_offer(&second, Duration::ZERO).await,
            Err(StatusCode::TOO_MANY_REQUESTS)
        );
        drop(future);
        assert!(service.advertise_wait(Some(Operation::Poll)));
        assert_eq!(
            service.wait_for_offer(&first, Duration::ZERO).await,
            Err(StatusCode::CONFLICT)
        );
        assert_eq!(
            service.wait_for_offer(&second, Duration::ZERO).await,
            Ok(None)
        );
        assert_eq!(service.waits.available_permits(), 1);
        assert_eq!(
            service.wait_for_offer(&second, Duration::ZERO).await,
            Err(StatusCode::CONFLICT)
        );
    }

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
    fn all_presence_variants_share_the_host_registration_budget() {
        let now = Instant::now();
        let service = Coordinator::new(None);
        let mut presence = Envelope {
            op: "poll-turn-transport-v2".into(),
            host: "a".repeat(64),
            client: String::new(),
            session: String::new(),
            time: 100,
            data: "47989".into(),
            cert: String::new(),
            sig: String::new(),
        };
        for expected in [15, 0] {
            for op in [
                "poll",
                "poll-turn",
                "poll-transport-v2",
                "poll-turn-transport-v2",
                "poll-quic-ice",
                "poll-turn-quic-ice",
                "poll-turn-quic-relay",
                "poll-quic-only",
            ] {
                presence.op = op.into();
                assert_eq!(service.operation_cost(&presence, now), expected);
            }
            service
                .paired
                .lock()
                .unwrap()
                .exchange(presence.clone(), now, 100)
                .unwrap();
        }
    }

    #[test]
    fn active_pair_open_refresh_uses_lower_rate_cost_than_new_slot() {
        let service = Coordinator::new(None);
        let now = Instant::now();
        let open = Envelope {
            op: "pair-open".into(),
            host: "a".repeat(64),
            client: String::new(),
            session: String::new(),
            time: 1000,
            data: "47989\nABCD2345\nWin Host\nturn\n1".into(),
            cert: "HOSTCERTB64".into(),
            sig: String::new(),
        };
        assert_eq!(service.operation_cost(&open, now), 6);
        service
            .paired
            .lock()
            .unwrap()
            .exchange(open.clone(), now, 1000)
            .unwrap();
        assert_eq!(service.operation_cost(&open, now), 0);
    }

    #[test]
    fn never_allocate_on_read_and_reclaim_expired_rooms() {
        let service = Coordinator::new(Some("test"));
        let limits = Limits::default();
        let now = Instant::now();
        let bytes = Bytes::from_static(b"test");
        assert_eq!(service.exchange(now, "id", true, None), Ok(None));
        assert!(service.rooms.lock().unwrap().is_empty());
        for index in 0..limits.max_probe_rooms {
            service
                .exchange(now, &index.to_string(), true, Some(bytes.clone()))
                .unwrap();
        }
        assert_eq!(
            service.exchange(now, "extra", true, Some(bytes.clone())),
            Err(StatusCode::TOO_MANY_REQUESTS)
        );
        assert_eq!(
            service.exchange(now + limits.probe_room_ttl, "0", true, None),
            Ok(None)
        );
        assert_eq!(
            service.exchange(now + limits.probe_room_ttl, "0", false, Some(bytes.clone())),
            Err(StatusCode::CONFLICT)
        );
        assert_eq!(
            service.exchange(now + limits.probe_room_ttl, "extra", true, Some(bytes)),
            Ok(None)
        );
    }
}
