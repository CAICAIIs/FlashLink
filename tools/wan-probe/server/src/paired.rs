// SPDX-License-Identifier: GPL-3.0-only
//! Host presence directory and paired-device rendezvous.
use crate::config::Limits;
use crate::pairing::PairingDirectory;
use crate::rooms::{lower_hex, valid_sdp};
use bytes::Bytes;
use flashlink_wan_signaling::{ice, quic, transport::Negotiation, Envelope, Operation, MAX_DATA};
use hyper::StatusCode;
use std::collections::{BTreeSet, HashMap};
use std::time::Instant;
use tokio::sync::oneshot;

pub(crate) type Reply = Result<Option<Bytes>, StatusCode>;

struct Host {
    base: u16,
    registration: Operation,
    clients: BTreeSet<String>,
    signed_at: u64,
    last_seen: Instant,
    wait: Wait,
}

// One offer wait per host registration and one answer wait per signed room.
// Dropping a sender cancels its subscription, including on revocation.
enum Wait {
    Available,
    Pending(oneshot::Sender<()>),
    Used,
}

pub(crate) enum OfferWait {
    Immediate(Bytes),
    Pending(oneshot::Receiver<()>),
}

// The signed offer fixes the format for this room. The coordinator only checks
// descriptions. It never connects to the endpoint or supplies a TURN server.
enum Description {
    Bridge {
        negotiation: Negotiation,
        client_turn: bool,
    },
    DirectQuic,
    IceQuic,
    RelayQuic,
}

impl Description {
    fn from_offer(data: &str, registration: Operation) -> Result<Self, StatusCode> {
        if registration.supports_quic_relay() && ice::parse_turn_offer(data).is_ok() {
            return Ok(Self::RelayQuic);
        }
        if registration.supports_quic_ice() && ice::parse_offer(data).is_ok() {
            return Ok(Self::IceQuic);
        }
        if registration == Operation::PollQuicOnly {
            return Err(StatusCode::BAD_REQUEST);
        }
        if data == quic::OFFER {
            return registration
                .supports_transport_v2()
                .then_some(Self::DirectQuic)
                .ok_or(StatusCode::BAD_REQUEST);
        }
        // The generic relay attribute can be present even for direct sessions.
        // Only the signed client-TURN marker permits personal relay candidates.
        let client_turn = registration.supports_client_turn()
            && flashlink_wan_signaling::uses_personal_turn(data);
        if !valid_sdp(data.as_bytes(), client_turn) {
            return Err(StatusCode::BAD_REQUEST);
        }
        Ok(Self::Bridge {
            negotiation: Negotiation::from_offer(data).map_err(|_| StatusCode::BAD_REQUEST)?,
            client_turn,
        })
    }

    fn supported_by(&self, registration: Operation) -> bool {
        match self {
            Self::Bridge { client_turn, .. } => {
                registration != Operation::PollQuicOnly
                    && (!client_turn || registration.supports_client_turn())
            }
            Self::DirectQuic => registration.supports_transport_v2(),
            Self::IceQuic => registration.supports_quic_ice(),
            Self::RelayQuic => registration.supports_quic_relay(),
        }
    }

    fn check_answer(&self, offer: &str, data: &str, base: u16) -> Result<(), StatusCode> {
        let valid = match self {
            Self::Bridge { negotiation, .. } => {
                valid_sdp(data.as_bytes(), false) && negotiation.check_answer(data).is_ok()
            }
            Self::DirectQuic => quic::parse_answer(data).is_ok_and(|(_, port)| port == base),
            Self::IceQuic => ice::parse_answer(offer, data, base).is_ok(),
            Self::RelayQuic => ice::parse_turn_answer(offer, data, base).is_ok(),
        };
        valid.then_some(()).ok_or(StatusCode::BAD_REQUEST)
    }
}

#[derive(Clone, Copy)]
enum Delivery {
    Poll(Instant),
    Wait(Instant),
}

impl Delivery {
    fn at(self) -> Instant {
        match self {
            Self::Poll(at) | Self::Wait(at) => at,
        }
    }
}

struct Session {
    offer: Envelope,
    description: Description,
    answer: Option<Envelope>,
    created: Instant,
    last_delivery: Option<Delivery>,
    answer_wait: Wait,
    answer_served: bool,
    revoked: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DirectoryStats {
    pub online_hosts: usize,
    pub retained_hosts: usize,
    pub active_sessions: usize,
    pub active_pairings: usize,
    pub total_pairings: usize,
}

pub struct Directory {
    limits: Limits,
    hosts: HashMap<String, Host>,
    sessions: HashMap<(String, String, String), Session>,
    pairing: PairingDirectory,
}

impl Default for Directory {
    fn default() -> Self {
        Self::with_limits(Limits::default())
    }
}

fn roster(data: &str, max_clients: usize) -> Result<(u16, BTreeSet<String>), StatusCode> {
    let mut lines = data.split('\n');
    let base = lines
        .next()
        .and_then(|value| value.parse::<u16>().ok())
        .filter(|base| (1032..=65514).contains(base))
        .ok_or(StatusCode::BAD_REQUEST)?;
    let mut clients = BTreeSet::new();
    for client in lines {
        if clients.len() >= max_clients
            || !lower_hex(client, 64)
            || !clients.insert(client.to_owned())
        {
            return Err(StatusCode::BAD_REQUEST);
        }
    }
    Ok((base, clients))
}

pub(crate) fn json<T: serde::Serialize>(value: &T) -> Reply {
    Ok(Some(Bytes::from(
        serde_json::to_vec(value).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?,
    )))
}

// The identifier is a short prefix of a random session nonce, never a device identity.
pub(crate) fn trace_session(session: &str, unix: u64, event: &'static str) {
    if lower_hex(session, 32) {
        eprintln!("wan_trace unix={unix} id={} event={event}", &session[..12]);
    }
}

impl Session {
    // Keep the existing one-shot events and measure from offer admission on
    // this coordinator. Host and client clocks need not be synchronized.
    fn trace(&self, now: Instant, unix: u64, event: &'static str) {
        let session = &self.offer.session;
        if lower_hex(session, 32) {
            let elapsed = now.duration_since(self.created).as_millis();
            eprintln!(
                "wan_trace unix={unix} elapsed_ms={elapsed} id={} event={event}",
                &session[..12]
            );
        }
    }
}

impl Directory {
    pub fn with_limits(limits: Limits) -> Self {
        Self {
            limits,
            hosts: HashMap::new(),
            sessions: HashMap::new(),
            pairing: PairingDirectory::new(limits),
        }
    }

    pub fn knows_host(&self, host: &str) -> bool {
        self.hosts.contains_key(host)
    }

    pub fn knows_active_pairing(&self, host: &str, data: &str, now: Instant) -> bool {
        self.pairing.knows_active(host, data, now)
    }

    pub fn snapshot(&self, now: Instant) -> DirectoryStats {
        let online_hosts = self
            .hosts
            .values()
            .filter(|h| now.duration_since(h.last_seen) < self.limits.online_ttl)
            .count();
        let active_sessions = self
            .sessions
            .values()
            .filter(|s| !s.revoked && now.duration_since(s.created) < self.limits.history_ttl)
            .count();
        let pairing = self.pairing.stats(now);
        DirectoryStats {
            online_hosts,
            retained_hosts: self.hosts.len(),
            active_sessions,
            active_pairings: pairing.active_pairings,
            total_pairings: pairing.total_pairings,
        }
    }

    // Caller verifies the envelope signature and timestamp before taking the lock.
    pub fn exchange(&mut self, message: Envelope, now: Instant, unix: u64) -> Reply {
        let history = self.limits.history_ttl;
        self.hosts
            .retain(|_, host| now.duration_since(host.last_seen) < history);
        self.sessions
            .retain(|_, s| now.duration_since(s.created) < history);
        self.pairing.prune(now);

        let op = message.operation().ok_or(StatusCode::BAD_REQUEST)?;
        if op.is_presence() {
            return self.poll(op, message, now, unix);
        }
        if op.is_pairing() {
            return self.pairing.exchange(op, message, now, unix);
        }
        if op == Operation::WaitOffer {
            return Err(StatusCode::BAD_REQUEST);
        }

        let host = self
            .hosts
            .get_mut(&message.host)
            .filter(|h| {
                now.duration_since(h.last_seen) < self.limits.online_ttl
                    && h.clients.contains(&message.client)
            })
            .ok_or(StatusCode::NOT_FOUND)?;
        if op == Operation::Locate {
            let mut response = serde_json::json!({ "base": host.base });
            if host.registration.supports_transport_v2() {
                response["pairedTransportV2"] = true.into();
            }
            if host.registration.supports_quic_ice() {
                response["pairedQuicIceV1"] = true.into();
            }
            if host.registration.supports_quic_relay() {
                response["pairedQuicIceTurnV1"] = true.into();
            }
            if host.registration == Operation::PollQuicOnly {
                response["pairedQuicOnlyV1"] = true.into();
            }
            if host.registration.supports_client_turn() {
                response["relaySupported"] = true.into();
                response["clientTurnSupported"] = true.into();
            }
            return json(&response);
        }

        let id = (
            message.host.clone(),
            message.client.clone(),
            message.session.clone(),
        );
        if message.data.len() > MAX_DATA {
            return Err(StatusCode::BAD_REQUEST);
        }
        if let Some(room) = self.sessions.get_mut(&id) {
            if room.revoked {
                return Err(StatusCode::NOT_FOUND);
            }
            return match op {
                Operation::Offer if message.data == room.offer.data => Ok(None),
                Operation::Offer => Err(StatusCode::CONFLICT),
                Operation::Answer => {
                    if let Some(answer) = &room.answer {
                        if message.data != answer.data {
                            return Err(StatusCode::CONFLICT);
                        }
                    } else {
                        room.description.check_answer(
                            &room.offer.data,
                            &message.data,
                            host.base,
                        )?;
                        room.trace(now, unix, "answer_accepted");
                        room.answer = Some(message);
                        if let Wait::Pending(tx) =
                            std::mem::replace(&mut room.answer_wait, Wait::Used)
                        {
                            let _ = tx.send(());
                        }
                    }
                    Ok(None)
                }
                Operation::Read => match &room.answer {
                    Some(answer) => {
                        let reply = json(answer)?;
                        if !room.answer_served {
                            room.trace(now, unix, "answer_in_read_response");
                            room.answer_served = true;
                        }
                        Ok(reply)
                    }
                    None => Ok(None),
                },
                _ => Err(StatusCode::BAD_REQUEST),
            };
        }
        if op != Operation::Offer {
            return Err(StatusCode::NOT_FOUND);
        }
        if self.sessions.len() >= self.limits.max_sessions
            || self
                .sessions
                .values()
                .filter(|s| {
                    s.offer.host == message.host
                        && s.offer.client == message.client
                        && s.answer.is_none()
                        && !s.revoked
                })
                .count()
                >= self.limits.max_pending_sessions_per_pair
        {
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        let description = Description::from_offer(&message.data, host.registration)?;
        trace_session(&message.session, unix, "offer_accepted");
        self.sessions.insert(
            id,
            Session {
                offer: message,
                description,
                answer: None,
                created: now,
                last_delivery: None,
                answer_wait: Wait::Available,
                answer_served: false,
                revoked: false,
            },
        );
        if matches!(host.wait, Wait::Pending(_)) {
            if let Wait::Pending(tx) = std::mem::replace(&mut host.wait, Wait::Used) {
                // Wake only on a newly accepted authorized offer. The receiver
                // re-checks the registration and chooses under this same lock.
                let _ = tx.send(());
            }
        }
        Ok(None)
    }

    // The caller holds the directory lock from the authorized empty read
    // through subscription. Replays and concurrent reads keep normal 204s.
    pub(crate) fn subscribe_answer(&mut self, request: &Envelope) -> Option<oneshot::Receiver<()>> {
        let key = (
            request.host.clone(),
            request.client.clone(),
            request.session.clone(),
        );
        let room = self.sessions.get_mut(&key)?;
        if room.revoked || room.answer.is_some() || !matches!(room.answer_wait, Wait::Available) {
            return None;
        }
        let (sender, receiver) = oneshot::channel();
        room.answer_wait = Wait::Pending(sender);
        Some(receiver)
    }

    fn poll(&mut self, op: Operation, message: Envelope, now: Instant, unix: u64) -> Reply {
        let (base, clients) = roster(&message.data, self.limits.max_clients_per_host)?;
        let previous = self.hosts.get(&message.host);
        if let Some(host) = previous {
            if message.time < host.signed_at
                || (message.time == host.signed_at
                    && (host.clients != clients || host.base != base || host.registration != op))
            {
                return Err(StatusCode::CONFLICT);
            }
            if message.time == host.signed_at {
                return Ok(None);
            }
        } else if self.hosts.len() >= self.limits.max_hosts {
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        // An offer may be younger than its host's retained presence. Retire
        // these orphans too, before delivering anything to a new registration.
        for s in self
            .sessions
            .values_mut()
            .filter(|s| s.offer.host == message.host)
        {
            if previous.is_none_or(|h| h.base != base)
                || !clients.contains(&s.offer.client)
                || !s.description.supported_by(op)
            {
                s.revoked = true;
                s.answer_wait = Wait::Used;
            }
        }
        self.hosts.insert(
            message.host.clone(),
            Host {
                base,
                registration: op,
                clients,
                signed_at: message.time,
                last_seen: now,
                wait: Wait::Available,
            },
        );
        self.deliver(&message.host, Delivery::Poll(now), unix)
    }

    // Called under the directory lock, after verification. Never register,
    // extend the online TTL or grant a second wait for a replayed poll.
    pub(crate) fn begin_wait(
        &mut self,
        request: &Envelope,
        now: Instant,
        unix: u64,
    ) -> Result<OfferWait, StatusCode> {
        let host = self.wait_host(request, now)?;
        if !matches!(host.wait, Wait::Available) {
            return Err(StatusCode::CONFLICT);
        }
        if let Some(bytes) = self.deliver(&request.host, Delivery::Wait(now), unix)? {
            self.hosts.get_mut(&request.host).unwrap().wait = Wait::Used;
            return Ok(OfferWait::Immediate(bytes));
        }
        // The offer scan and subscription must be atomic with respect to POST.
        let (sender, receiver) = oneshot::channel();
        self.hosts.get_mut(&request.host).unwrap().wait = Wait::Pending(sender);
        Ok(OfferWait::Pending(receiver))
    }

    fn wait_host(&self, request: &Envelope, now: Instant) -> Result<&Host, StatusCode> {
        let host = self
            .hosts
            .get(&request.host)
            .filter(|h| {
                !h.clients.is_empty() && now.duration_since(h.last_seen) < self.limits.online_ttl
            })
            .ok_or(StatusCode::NOT_FOUND)?;
        if request.wait_registration() != Some(host.signed_at) {
            return Err(StatusCode::CONFLICT);
        }
        Ok(host)
    }

    pub(crate) fn finish_wait(&mut self, request: &Envelope, now: Instant, unix: u64) -> Reply {
        if self.wait_host(request, now).is_err()
            || unix.abs_diff(request.time) > flashlink_wan_signaling::CLOCK_SKEW_SECS
        {
            return Ok(None);
        }
        self.deliver(&request.host, Delivery::Wait(now), unix)
    }

    fn deliver(&mut self, host: &str, delivery: Delivery, unix: u64) -> Reply {
        let now = delivery.at();
        let delivery_retry = self.limits.delivery_retry;
        let next = self
            .sessions
            .values_mut()
            .filter(|s| {
                s.offer.host == host
                    && !s.revoked
                    && s.answer.is_none()
                    && now.duration_since(s.created) < self.limits.history_ttl
                    && unix.abs_diff(s.offer.time) <= flashlink_wan_signaling::CLOCK_SKEW_SECS
                    && s.last_delivery.is_none_or(|last| {
                        // A new registration can cancel the previous wait while
                        // its HTTP response is in flight. Retry once via poll.
                        matches!((delivery, last), (Delivery::Poll(_), Delivery::Wait(_)))
                            || now.duration_since(last.at()) >= delivery_retry
                    })
            })
            .min_by_key(|s| (s.last_delivery.map(Delivery::at), s.created));
        if let Some(s) = next {
            let reply = json(&s.offer)?;
            if s.last_delivery.is_none() {
                let event = match delivery {
                    Delivery::Poll(_) => "offer_in_poll_response",
                    Delivery::Wait(_) => "offer_in_wait_response",
                };
                s.trace(now, unix, event);
            }
            s.last_delivery = Some(delivery);
            return Ok(reply);
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SDP: &str = "v=0\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\na=candidate:1 1 UDP 1 192.0.2.1 45000 typ host\r\n";

    // Directory receives only verified envelopes; these tests control the two
    // clocks independently so expiry and reordered polls don't need sleeps.
    fn msg(op: &str, time: u64, data: &str) -> Envelope {
        let poll = op == "poll";
        Envelope {
            op: op.into(),
            host: "a".repeat(64),
            client: if poll { String::new() } else { "b".repeat(64) },
            session: if poll { String::new() } else { "1".repeat(32) },
            time,
            data: data.into(),
            cert: String::new(),
            sig: String::new(),
        }
    }
    fn poll(time: u64) -> Envelope {
        msg("poll", time, &format!("47989\n{}", "b".repeat(64)))
    }

    fn v2_poll(time: u64, turn: bool) -> Envelope {
        let mut host = poll(time);
        host.op = Operation::presence(turn, true).as_str().into();
        host
    }

    fn quic_answer(base: u16) -> String {
        quic::answer_data("192.0.2.1:45000".parse().unwrap(), base).unwrap()
    }

    fn wait(time: u64) -> Envelope {
        Envelope {
            op: "wait-offer".into(),
            data: time.to_string(),
            ..poll(time)
        }
    }

    #[test]
    fn offer_between_poll_and_wait_is_delivered_once_without_refreshing_presence() {
        let mut d = Directory::default();
        let now = Instant::now();
        assert!(matches!(
            d.begin_wait(&wait(100), now, 100),
            Err(StatusCode::NOT_FOUND)
        ));
        let presence = v2_poll(100, false);
        d.exchange(presence.clone(), now, 100).unwrap();
        let later = now + d.limits.online_ttl - std::time::Duration::from_secs(1);
        let offer = msg("offer", 144, quic::OFFER);
        d.exchange(offer.clone(), later, 144).unwrap();
        let request = Envelope {
            time: 144,
            ..wait(100)
        };
        assert_eq!(
            d.exchange(request.clone(), later, 144),
            Err(StatusCode::BAD_REQUEST)
        );
        assert!(matches!(
            d.begin_wait(&wait(99), later, 144),
            Err(StatusCode::CONFLICT)
        ));
        let OfferWait::Immediate(bytes) = d.begin_wait(&request, later, 144).unwrap() else {
            panic!("queued offer should be immediate");
        };
        assert_eq!(Some(bytes), json(&offer).unwrap());
        d.exchange(presence, later, 144).unwrap();
        assert!(matches!(
            d.begin_wait(&request, later, 144),
            Err(StatusCode::CONFLICT)
        ));
        let expiry = now + d.limits.online_ttl;
        assert_eq!(d.snapshot(expiry).online_hosts, 0);
        assert!(matches!(
            d.begin_wait(&request, expiry, 145),
            Err(StatusCode::NOT_FOUND)
        ));
    }

    #[test]
    fn only_new_accepted_offers_wake_their_own_host() {
        use oneshot::error::TryRecvError;
        let mut d = Directory::default();
        let now = Instant::now();
        d.exchange(poll(100), now, 100).unwrap();
        let other = "c".repeat(64);
        d.exchange(
            Envelope {
                host: other.clone(),
                ..poll(100)
            },
            now,
            100,
        )
        .unwrap();
        let request = wait(100);
        let OfferWait::Pending(mut rx) = d.begin_wait(&request, now, 100).unwrap() else {
            panic!()
        };
        let offer = msg("offer", 101, SDP);
        d.exchange(
            Envelope {
                host: other,
                ..offer.clone()
            },
            now,
            101,
        )
        .unwrap();
        assert_eq!(
            d.exchange(msg("offer", 101, quic::OFFER), now, 101),
            Err(StatusCode::BAD_REQUEST)
        );
        assert_eq!(
            d.exchange(
                Envelope {
                    client: "d".repeat(64),
                    ..offer.clone()
                },
                now,
                101
            ),
            Err(StatusCode::NOT_FOUND)
        );
        assert_eq!(rx.try_recv(), Err(TryRecvError::Empty));
        assert!(matches!(
            d.begin_wait(&request, now, 101),
            Err(StatusCode::CONFLICT)
        ));
        d.exchange(offer.clone(), now, 101).unwrap();
        assert_eq!(rx.try_recv(), Ok(()));
        assert_eq!(d.finish_wait(&request, now, 101), json(&offer));
        // An in-flight wait response can be lost during re-registration.
        assert_eq!(d.exchange(poll(100), now, 101), Ok(None));
        assert_eq!(d.exchange(poll(102), now, 102), json(&offer));
        let OfferWait::Pending(mut rx) = d.begin_wait(&wait(102), now, 102).unwrap() else {
            panic!()
        };
        d.exchange(offer, now, 102).unwrap();
        assert_eq!(rx.try_recv(), Err(TryRecvError::Empty));
        assert_eq!(d.exchange(poll(103), now, 103), Ok(None));
        assert_eq!(rx.try_recv(), Err(TryRecvError::Closed));
        d.exchange(msg("poll", 104, "47989"), now, 104).unwrap();
        assert!(matches!(
            d.begin_wait(&wait(104), now, 104),
            Err(StatusCode::NOT_FOUND)
        ));
    }

    #[test]
    fn wait_retry_yields_to_fresh_offers_and_respects_answers_and_revocation() {
        let now = Instant::now();
        let offer = msg("offer", 100, SDP);
        let fresh = Envelope {
            session: "2".repeat(32),
            ..msg("offer", 101, SDP)
        };
        let queued = || {
            let mut d = Directory::default();
            d.exchange(poll(100), now, 100).unwrap();
            d.exchange(offer.clone(), now, 100).unwrap();
            assert!(matches!(
                d.begin_wait(&wait(100), now, 100),
                Ok(OfferWait::Immediate(_))
            ));
            d
        };

        let mut d = queued();
        d.exchange(fresh.clone(), now, 101).unwrap();
        assert_eq!(d.exchange(poll(101), now, 101), json(&fresh));
        assert!(matches!(
            d.begin_wait(&wait(101), now, 101),
            Ok(OfferWait::Pending(_))
        ));

        let mut d = queued();
        d.exchange(msg("answer", 101, SDP), now, 101).unwrap();
        assert_eq!(d.exchange(poll(101), now, 101), Ok(None));

        let mut d = queued();
        assert_eq!(d.exchange(msg("poll", 101, "47989"), now, 101), Ok(None));
        assert_eq!(d.exchange(poll(102), now, 102), Ok(None));
    }

    #[test]
    fn notified_wait_rechecks_host_expiry_and_both_signature_clocks() {
        use std::time::Duration;
        let now = Instant::now();
        let ttl = Limits::default().online_ttl;
        for (arrival, offer_time, elapsed) in [
            (100, 100, ttl),
            (190, 190, Duration::from_secs(1)),
            (100, 10, Duration::from_secs(1)),
        ] {
            let mut d = Directory::default();
            let request = wait(100);
            d.exchange(poll(100), now, arrival).unwrap();
            let OfferWait::Pending(mut rx) = d.begin_wait(&request, now, arrival).unwrap() else {
                panic!();
            };
            d.exchange(msg("offer", offer_time, SDP), now, arrival)
                .unwrap();
            assert_eq!(rx.try_recv(), Ok(()));
            assert_eq!(
                d.finish_wait(&request, now + elapsed, arrival + elapsed.as_secs()),
                Ok(None)
            );
            assert!(d.sessions.values().all(|s| s.last_delivery.is_none()));
        }
    }

    #[test]
    fn notification_cannot_cross_a_revocation_even_after_reauthorization() {
        let mut d = Directory::default();
        let now = Instant::now();
        d.exchange(poll(100), now, 100).unwrap();
        let request = wait(100);
        let OfferWait::Pending(mut rx) = d.begin_wait(&request, now, 100).unwrap() else {
            panic!()
        };
        d.exchange(msg("offer", 100, SDP), now, 100).unwrap();
        assert_eq!(rx.try_recv(), Ok(()));
        d.exchange(msg("poll", 101, "47989"), now, 101).unwrap();
        d.exchange(poll(102), now, 102).unwrap();
        let fresh = Envelope {
            session: "2".repeat(32),
            ..msg("offer", 102, SDP)
        };
        d.exchange(fresh.clone(), now, 102).unwrap();
        assert_eq!(d.finish_wait(&request, now, 102), Ok(None));
        assert_eq!(d.exchange(poll(103), now, 103), json(&fresh));
    }

    #[test]
    fn withdrawing_quic_relay_retires_its_rooms_but_preserves_direct_ice() {
        let now = Instant::now();
        let mut d = Directory::default();
        let registration = |time, op: Operation| Envelope {
            op: op.as_str().into(),
            ..poll(time)
        };
        let ice = Operation::PollTurnQuicIce;
        let relay = Operation::PollTurnQuicRelay;
        let desc = "a=ice-ufrag:Abcd\r\na=ice-pwd:0123456789abcdefghij+/\r\n\
            a=candidate:1 1 UDP 1 192.0.2.1 45000 typ relay raddr 0.0.0.0 rport 0\r\n\
            a=end-of-candidates\r\na=ice-options:ice2\r\n";
        let offer = msg("offer", 101, &ice::turn_offer_data(desc).unwrap());
        d.exchange(registration(100, ice), now, 100).unwrap();
        assert_eq!(
            d.exchange(offer.clone(), now, 101),
            Err(StatusCode::BAD_REQUEST)
        );
        d.exchange(registration(101, relay), now, 101).unwrap();
        let OfferWait::Pending(mut rx) = d.begin_wait(&wait(101), now, 101).unwrap() else {
            panic!()
        };
        d.exchange(offer.clone(), now, 101).unwrap();
        assert_eq!(rx.try_recv(), Ok(()));
        let direct_desc = desc.replace("relay raddr 0.0.0.0 rport 0", "host");
        let direct = Envelope {
            session: "2".repeat(32),
            ..msg("offer", 101, &ice::offer_data(&direct_desc).unwrap())
        };
        d.exchange(direct.clone(), now, 101).unwrap();
        assert_eq!(d.exchange(registration(102, ice), now, 102), json(&direct));
        assert_eq!(d.finish_wait(&wait(101), now, 102), Ok(None));
        assert_eq!(d.exchange(registration(103, relay), now, 103), Ok(None));
        assert_eq!(d.exchange(offer, now, 103), Err(StatusCode::NOT_FOUND));
        assert_eq!(d.exchange(direct, now, 103), Ok(None));
    }

    #[test]
    fn ice_rooms_require_current_authorization_and_cannot_be_revived() {
        const CLIENT: &str = "a=ice-ufrag:Abcd\r\na=ice-pwd:0123456789abcdefghij+/\r\n\
            a=candidate:1 1 UDP 2130706431 192.0.2.1 45000 typ host\r\n\
            a=end-of-candidates\r\na=ice-options:ice2\r\n";
        let host = CLIENT
            .replace("Abcd", "efgh")
            .replace("ij+/", "xy+/")
            .replace("45000", "45001");
        let offer = ice::offer_data(CLIENT).unwrap();
        let answer = ice::answer_data(&offer, &host, 47989).unwrap();
        let ice_poll = |time| Envelope {
            op: Operation::ice_presence(false).as_str().into(),
            ..poll(time)
        };
        let mut moved = ice_poll(102);
        moved.data = moved.data.replace("47989", "47990");
        let mut revoked = ice_poll(102);
        revoked.data = "47989".into();
        let now = Instant::now();
        for withdrawal in [poll(102), v2_poll(102, false), moved, revoked] {
            let mut d = Directory::default();
            d.exchange(ice_poll(100), now, 100).unwrap();
            let mut stranger = msg("offer", 101, &offer);
            stranger.client = "c".repeat(64);
            assert_eq!(d.exchange(stranger, now, 101), Err(StatusCode::NOT_FOUND));
            let request = msg("offer", 101, &offer);
            let response = msg("answer", 101, &answer);
            d.exchange(request.clone(), now, 101).unwrap();
            d.exchange(response.clone(), now, 101).unwrap();
            let mut pending = request.clone();
            pending.session = "2".repeat(32);
            d.exchange(pending.clone(), now, 101).unwrap();
            assert_eq!(d.exchange(withdrawal, now, 102), Ok(None));
            assert_eq!(d.exchange(ice_poll(103), now, 103), Ok(None));
            for replay in [request, pending, response, msg("read", 103, "")] {
                assert_eq!(d.exchange(replay, now, 103), Err(StatusCode::NOT_FOUND));
            }
            let mut fresh = msg("offer", 103, &offer);
            fresh.session = "3".repeat(32);
            assert_eq!(d.exchange(fresh, now, 103), Ok(None));
        }
    }

    #[test]
    fn quic_requires_signed_presence_and_keeps_the_original_envelopes() {
        let mut d = Directory::default();
        let now = Instant::now();
        let offer = msg("offer", 101, quic::OFFER);
        d.exchange(poll(100), now, 100).unwrap();
        assert_eq!(
            d.exchange(offer.clone(), now, 101),
            Err(StatusCode::BAD_REQUEST)
        );
        assert_eq!(
            d.exchange(v2_poll(100, false), now, 101),
            Err(StatusCode::CONFLICT)
        );
        d.exchange(v2_poll(101, false), now, 101).unwrap();
        let locate = d
            .exchange(msg("locate", 101, ""), now, 101)
            .unwrap()
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&locate).unwrap(),
            serde_json::json!({"base":47989, "pairedTransportV2":true})
        );
        let mut stranger = offer.clone();
        stranger.client = "c".repeat(64);
        assert_eq!(d.exchange(stranger, now, 101), Err(StatusCode::NOT_FOUND));
        for malformed in [
            format!("{} relay", quic::OFFER),
            format!("{SDP}{}\r\n", quic::OFFER),
        ] {
            assert_eq!(
                d.exchange(msg("offer", 101, &malformed), now, 101),
                Err(StatusCode::BAD_REQUEST)
            );
        }
        assert_eq!(d.exchange(offer.clone(), now, 101), Ok(None));
        assert_eq!(
            d.exchange(msg("offer", 102, quic::OFFER), now, 102),
            Ok(None)
        );
        assert_eq!(
            d.exchange(msg("offer", 102, SDP), now, 102),
            Err(StatusCode::CONFLICT)
        );
        let delivered = d.exchange(v2_poll(102, true), now, 102).unwrap().unwrap();
        assert_eq!(delivered.as_ref(), serde_json::to_vec(&offer).unwrap());
        let bad_base = quic_answer(47990);
        for invalid in [SDP, &bad_base, quic::OFFER] {
            assert_eq!(
                d.exchange(msg("answer", 102, invalid), now, 102),
                Err(StatusCode::BAD_REQUEST)
            );
        }
        let answer = msg("answer", 103, &quic_answer(47989));
        assert_eq!(d.exchange(answer.clone(), now, 103), Ok(None));
        assert_eq!(
            d.exchange(msg("answer", 104, &answer.data), now, 104),
            Ok(None)
        );
        let read = d.exchange(msg("read", 104, ""), now, 104).unwrap().unwrap();
        assert_eq!(read.as_ref(), serde_json::to_vec(&answer).unwrap());
    }

    #[test]
    fn withdrawing_v2_revokes_pending_and_answered_rooms_but_keeps_legacy_sdp() {
        let mut d = Directory::default();
        let now = Instant::now();
        d.exchange(v2_poll(100, true), now, 100).unwrap();
        d.exchange(msg("offer", 101, quic::OFFER), now, 101)
            .unwrap();
        d.exchange(msg("answer", 101, &quic_answer(47989)), now, 101)
            .unwrap();
        let mut pending = msg("offer", 101, quic::OFFER);
        pending.session = "2".repeat(32);
        d.exchange(pending.clone(), now, 101).unwrap();
        let mut legacy = msg("offer", 101, SDP);
        legacy.session = "3".repeat(32);
        d.exchange(legacy.clone(), now, 101).unwrap();
        let delivered = d.exchange(poll(102), now, 102).unwrap().unwrap();
        assert_eq!(delivered.as_ref(), serde_json::to_vec(&legacy).unwrap());
        assert_eq!(d.snapshot(now).active_sessions, 1);
        let mut invalid = msg("answer", 102, &quic_answer(47989));
        invalid.session = legacy.session.clone();
        assert_eq!(d.exchange(invalid, now, 102), Err(StatusCode::BAD_REQUEST));
        assert_eq!(
            d.exchange(v2_poll(101, true), now, 102),
            Err(StatusCode::CONFLICT)
        );
        assert_eq!(d.exchange(v2_poll(103, true), now, 103), Ok(None));
        assert_eq!(d.exchange(pending, now, 103), Err(StatusCode::NOT_FOUND));
        assert_eq!(
            d.exchange(msg("read", 103, ""), now, 103),
            Err(StatusCode::NOT_FOUND)
        );
    }

    #[test]
    fn new_registration_cannot_revive_an_answer_that_outlived_its_host_history() {
        let mut d = Directory::default();
        let start = Instant::now();
        d.exchange(v2_poll(100, false), start, 100).unwrap();
        let later = start + std::time::Duration::from_secs(40);
        d.exchange(msg("offer", 140, quic::OFFER), later, 140)
            .unwrap();
        d.exchange(msg("answer", 140, &quic_answer(47989)), later, 140)
            .unwrap();
        let expired = start + d.limits.history_ttl;
        d.exchange(poll(285), expired, 285).unwrap();
        assert_eq!(
            d.exchange(msg("read", 285, ""), expired, 285),
            Err(StatusCode::NOT_FOUND)
        );
    }

    #[test]
    fn modern_and_legacy_clients_get_signaling_only_without_personal_turn() {
        let now = Instant::now();
        let mut dir = Directory::default();
        let mut modern_poll = poll(100);
        modern_poll.op = "poll-turn".into();
        dir.exchange(modern_poll.clone(), now, 100).unwrap();
        let decode = |reply: Reply| {
            serde_json::from_slice::<serde_json::Value>(&reply.unwrap().unwrap()).unwrap()
        };
        let mut locate = msg("locate", 101, "");
        locate.client = "f".repeat(64);
        assert_eq!(dir.exchange(locate, now, 101), Err(StatusCode::NOT_FOUND));
        let response = decode(dir.exchange(msg("locate", 101, ""), now, 101));
        assert_eq!(
            response,
            serde_json::json!({
                "base": 47989, "relaySupported": true, "clientTurnSupported": true
            })
        );
        // v1.1.0 phones can advertise generic relay support even without a personal TURN.
        let unmarked = msg("offer", 101, &SDP.replace("typ host", "typ relay"));
        assert_eq!(
            dir.exchange(unmarked, now, 101),
            Err(StatusCode::BAD_REQUEST)
        );
        let offer = msg("offer", 101, &format!("{SDP}a=x-flashlink-relay:1\r\n"));
        dir.exchange(offer.clone(), now, 101).unwrap();
        modern_poll.time = 102;
        let response = decode(dir.exchange(modern_poll, now, 102));
        assert_eq!(response, serde_json::to_value(offer).unwrap());
        let unsolicited = msg("answer", 102, &SDP.replace("typ host", "typ relay"));
        assert_eq!(
            dir.exchange(unsolicited, now, 102),
            Err(StatusCode::BAD_REQUEST)
        );
        dir.exchange(msg("answer", 102, SDP), now, 102).unwrap();
        dir.exchange(msg("poll", 103, "47989"), now, 103).unwrap();
        assert_eq!(
            dir.exchange(msg("locate", 104, ""), now, 104),
            Err(StatusCode::NOT_FOUND)
        );
        dir.exchange(poll(105), now, 105).unwrap();
        let legacy = decode(dir.exchange(msg("locate", 105, ""), now, 105));
        assert_eq!(legacy, serde_json::json!({"base":47989}));
    }

    #[test]
    fn personal_turn_offer_and_direct_answer_are_delivered_without_credentials() {
        let now = Instant::now();
        let mut dir = Directory::default();
        let mut host = poll(100);
        host.op = "poll-turn".into();
        dir.exchange(host.clone(), now, 100).unwrap();
        let sdp = format!("{SDP}a=x-flashlink-relay:1\r\na=x-flashlink-client-turn:1\r\n")
            .replace("m=", "a=x-flashlink-transport:1 offer bridge-v1\r\nm=")
            .replace("typ host", "typ relay");
        let offer = msg("offer", 101, &sdp);
        dir.exchange(offer.clone(), now, 101).unwrap();
        host.time = 102;
        let payload = dir.exchange(host, now, 102).unwrap().unwrap();
        let body: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(body, serde_json::to_value(offer).unwrap());
        assert!(body.get("turn").is_none());
        // Only the phone allocates on its private TURN. The PC answers with its direct candidates.
        let relay_answer = msg("answer", 103, &SDP.replace("typ host", "typ relay"));
        assert_eq!(
            dir.exchange(relay_answer, now, 103),
            Err(StatusCode::BAD_REQUEST)
        );
        let selection = Negotiation::from_offer(&sdp).unwrap();
        let answer = msg("answer", 103, &selection.answer(SDP).unwrap());
        assert_eq!(dir.exchange(answer.clone(), now, 103), Ok(None));
        let read = dir
            .exchange(msg("read", 104, ""), now, 104)
            .unwrap()
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&read).unwrap(),
            serde_json::to_value(answer).unwrap()
        );
    }

    #[test]
    fn only_a_listed_client_can_locate_offer_and_read_its_answer() {
        let mut d = Directory::default();
        let now = Instant::now();
        let unix = 100;
        assert_eq!(
            d.exchange(msg("locate", unix, ""), now, unix),
            Err(StatusCode::NOT_FOUND)
        );
        assert_eq!(d.exchange(poll(unix), now, unix), Ok(None));
        let mut unknown = msg("locate", unix, "");
        unknown.client = "d".repeat(64);
        assert_eq!(d.exchange(unknown, now, unix), Err(StatusCode::NOT_FOUND));
        assert_eq!(
            d.exchange(msg("locate", unix, ""), now, unix)
                .unwrap()
                .unwrap(),
            r#"{"base":47989}"#
        );
        assert_eq!(
            d.exchange(
                msg("offer", unix, &SDP.replace("typ host", "typ relay")),
                now,
                unix
            ),
            Err(StatusCode::BAD_REQUEST)
        );
        for _ in 0..2 {
            assert_eq!(d.exchange(msg("offer", unix, SDP), now, unix), Ok(None));
        }
        assert_eq!(
            d.exchange(
                msg("offer", unix, &format!("{SDP}a=different\r\n")),
                now,
                unix
            ),
            Err(StatusCode::CONFLICT)
        );
        assert_eq!(d.exchange(msg("read", unix, ""), now, unix), Ok(None));
        let delivered: Envelope =
            serde_json::from_slice(&d.exchange(poll(unix + 1), now, unix).unwrap().unwrap())
                .unwrap();
        assert_eq!(
            (delivered.op.as_str(), delivered.data.as_str()),
            ("offer", SDP)
        );
        assert_eq!(d.exchange(msg("answer", unix, SDP), now, unix), Ok(None));
        let answer: Envelope = serde_json::from_slice(
            &d.exchange(msg("read", unix, ""), now, unix)
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!((answer.op.as_str(), answer.data.as_str()), ("answer", SDP));
    }

    #[test]
    fn paired_transport_survives_mixed_versions_and_rejects_cross_offer_answers() {
        let now = Instant::now();
        let extended = SDP.replace("m=", "a=x-flashlink-transport:1 offer bridge-v1\r\nm=");
        for client in [SDP, extended.as_str()] {
            for modern_host in [false, true] {
                let mut d = Directory::default();
                d.exchange(poll(100), now, 100).unwrap();
                let bad = extended.replace("bridge-v1", "quic-v2");
                assert_eq!(
                    d.exchange(msg("offer", 101, &bad), now, 101),
                    Err(StatusCode::BAD_REQUEST)
                );
                let offer = msg("offer", 101, client);
                d.exchange(offer.clone(), now, 101).unwrap();
                let delivered = d.exchange(poll(102), now, 102).unwrap().unwrap();
                assert_eq!(
                    serde_json::from_slice::<Envelope>(&delivered).unwrap().data,
                    client
                );

                let other = Negotiation::from_offer(&extended.replace("45000", "45001")).unwrap();
                let wrong = other.answer(SDP).unwrap();
                assert_eq!(
                    d.exchange(msg("answer", 103, &wrong), now, 103),
                    Err(StatusCode::BAD_REQUEST)
                );
                let answer = if modern_host {
                    Negotiation::from_offer(client)
                        .unwrap()
                        .answer(SDP)
                        .unwrap()
                } else {
                    SDP.to_owned()
                };
                assert_eq!(answer != SDP, client != SDP && modern_host);
                for _ in 0..2 {
                    assert_eq!(d.exchange(msg("answer", 103, &answer), now, 103), Ok(None));
                }
                let read = d.exchange(msg("read", 104, ""), now, 104).unwrap().unwrap();
                assert_eq!(
                    serde_json::from_slice::<Envelope>(&read).unwrap().data,
                    answer
                );
                d.exchange(msg("poll", 105, "47989"), now, 105).unwrap();
                d.exchange(poll(106), now, 106).unwrap();
                assert_eq!(
                    d.exchange(msg("read", 107, ""), now, 107),
                    Err(StatusCode::NOT_FOUND)
                );
            }
        }
    }

    #[test]
    fn revoke_then_reauthorize_does_not_restore_old_sessions() {
        let mut d = Directory::default();
        let now = Instant::now();
        d.exchange(poll(100), now, 100).unwrap();
        d.exchange(msg("offer", 100, SDP), now, 100).unwrap();
        d.exchange(msg("poll", 101, "47989"), now, 101).unwrap();
        assert_eq!(d.exchange(poll(100), now, 101), Err(StatusCode::CONFLICT));
        assert_eq!(
            d.exchange(msg("read", 100, ""), now, 101),
            Err(StatusCode::NOT_FOUND)
        );
        d.exchange(poll(102), now, 102).unwrap();
        assert_eq!(
            d.exchange(msg("offer", 100, SDP), now, 102),
            Err(StatusCode::NOT_FOUND)
        );
        let mut fresh = msg("offer", 102, SDP);
        fresh.session = "2".repeat(32);
        assert_eq!(d.exchange(fresh, now, 102), Ok(None));
    }

    #[test]
    fn repeating_a_poll_cannot_keep_a_host_online() {
        let mut d = Directory::default();
        let limits = Limits::default();
        let now = Instant::now();
        d.exchange(poll(100), now, 100).unwrap();
        d.exchange(poll(100), now + limits.online_ttl, 145).unwrap();
        assert_eq!(
            d.exchange(msg("locate", 145, ""), now + limits.online_ttl, 145),
            Err(StatusCode::NOT_FOUND)
        );
        d.exchange(msg("locate", 400, ""), now + limits.history_ttl, 400)
            .unwrap_err();
        assert!(d.hosts.is_empty());
    }
}
