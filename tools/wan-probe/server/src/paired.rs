// SPDX-License-Identifier: GPL-3.0-only
use crate::rooms::{lower_hex, valid_sdp};
use crate::turn::Issuer;
use bytes::Bytes;
use flashlink_wan_signaling::Envelope;
use hyper::StatusCode;
use std::collections::{BTreeSet, HashMap};
use std::net::IpAddr;
use std::time::{Duration, Instant};

const MAX_HOSTS: usize = 1024;
const MAX_CLIENTS: usize = 64;
const MAX_SESSIONS: usize = 256;
const ONLINE: Duration = Duration::from_secs(45);
// Retain replay history even after a host goes offline or a room is answered.
// A signature accepted with up to 90 seconds of positive clock skew can still
// be valid for another 180 seconds.
const HISTORY: Duration = Duration::from_secs(185);

type Reply = Result<Option<Bytes>, StatusCode>;

struct Host {
    base: u16,
    relay_supported: bool,
    clients: BTreeSet<String>,
    signed_at: u64,
    last_seen: Instant,
}

#[derive(PartialEq, Eq)]
enum RelayOffer {
    Direct,
    Automatic,
    ClientProvided,
}

impl RelayOffer {
    fn from_signed_sdp(sdp: &str) -> Self {
        if sdp
            .lines()
            .any(|line| line == "a=x-flashlink-client-turn:1")
        {
            return Self::ClientProvided;
        }
        if sdp.lines().any(|line| {
            line == "a=x-flashlink-relay:1"
                || (line.starts_with("a=candidate:")
                    && line.split_ascii_whitespace().nth(7) == Some("relay"))
        }) {
            return Self::Automatic;
        }
        Self::Direct
    }
}

struct Session {
    offer: Envelope,
    relay_offer: RelayOffer,
    answer: Option<Envelope>,
    created: Instant,
    last_delivery: Option<Instant>,
    answer_served: bool,
    revoked: bool,
}

#[derive(Default)]
pub struct Directory {
    turn: Option<Issuer>,
    hosts: HashMap<String, Host>,
    sessions: HashMap<(String, String, String), Session>,
}

fn roster(data: &str) -> Result<(u16, BTreeSet<String>), StatusCode> {
    let mut lines = data.split('\n');
    let base = lines
        .next()
        .and_then(|value| value.parse::<u16>().ok())
        .filter(|base| (1032..=65514).contains(base))
        .ok_or(StatusCode::BAD_REQUEST)?;
    let mut clients = BTreeSet::new();
    for client in lines {
        if clients.len() >= MAX_CLIENTS
            || !lower_hex(client, 64)
            || !clients.insert(client.to_owned())
        {
            return Err(StatusCode::BAD_REQUEST);
        }
    }
    Ok((base, clients))
}

fn json<T: serde::Serialize>(value: &T) -> Reply {
    Ok(Some(Bytes::from(
        serde_json::to_vec(value).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?,
    )))
}

// The identifier is a short prefix of a random session nonce, never a device identity.
fn trace_session(session: &str, unix: u64, event: &'static str) {
    if lower_hex(session, 32) {
        eprintln!("wan_trace unix={unix} id={} event={event}", &session[..12]);
    }
}

impl Directory {
    pub fn new(turn: Option<Issuer>) -> Self {
        Self {
            turn,
            ..Self::default()
        }
    }
    pub fn knows_host(&self, host: &str) -> bool {
        self.hosts.contains_key(host)
    }

    // Caller verifies the envelope signature and timestamp before taking the lock.
    #[cfg(test)]
    fn exchange(&mut self, message: Envelope, now: Instant, unix: u64) -> Reply {
        self.exchange_from(message, now, unix, IpAddr::from([192, 0, 2, 1]))
    }

    pub fn exchange_from(
        &mut self,
        message: Envelope,
        now: Instant,
        unix: u64,
        peer: IpAddr,
    ) -> Reply {
        self.hosts
            .retain(|_, host| now.duration_since(host.last_seen) < HISTORY);
        self.sessions
            .retain(|_, s| now.duration_since(s.created) < HISTORY);
        if matches!(message.op.as_str(), "poll" | "poll-turn") {
            return self.poll(message, now, unix, peer);
        }

        let host = self
            .hosts
            .get(&message.host)
            .filter(|h| {
                now.duration_since(h.last_seen) < ONLINE && h.clients.contains(&message.client)
            })
            .ok_or(StatusCode::NOT_FOUND)?;
        if message.op == "locate" {
            let mut response = serde_json::json!({ "base": host.base });
            if host.relay_supported {
                response["relaySupported"] = true.into();
                response["clientTurnSupported"] = true.into();
                if let Some(issuer) = self.turn.as_mut() {
                    // The host can still obtain the official relay even when this
                    // client has no allocation. Apply the hint after ICE selection.
                    if let Some(rate) = issuer.start_kbps(&message.host) {
                        response["turnStartKbps"] = rate.into();
                    }
                    if let Some(turn) = issuer.issue(peer, &message.host, "client", unix) {
                        response["turn"] = turn;
                    }
                }
            }
            return json(&response);
        }

        let id = (
            message.host.clone(),
            message.client.clone(),
            message.session.clone(),
        );
        if matches!(message.op.as_str(), "offer" | "answer")
            && (message.data.len() > 32 * 1024
                || !valid_sdp(message.data.as_bytes(), host.relay_supported))
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        if let Some(room) = self.sessions.get_mut(&id) {
            if room.revoked {
                return Err(StatusCode::NOT_FOUND);
            }
            if message.op == "answer"
                && room.relay_offer == RelayOffer::Direct
                && !valid_sdp(message.data.as_bytes(), false)
            {
                return Err(StatusCode::BAD_REQUEST);
            }
            return match message.op.as_str() {
                "offer" if message.data == room.offer.data => Ok(None),
                "offer" => Err(StatusCode::CONFLICT),
                "answer" => {
                    if let Some(answer) = &room.answer {
                        if message.data != answer.data {
                            return Err(StatusCode::CONFLICT);
                        }
                    } else {
                        trace_session(&message.session, unix, "answer_accepted");
                        room.answer = Some(message);
                    }
                    Ok(None)
                }
                "read" => match &room.answer {
                    Some(answer) => {
                        let reply = json(answer)?;
                        if !room.answer_served {
                            trace_session(&message.session, unix, "answer_in_read_response");
                            room.answer_served = true;
                        }
                        Ok(reply)
                    }
                    None => Ok(None),
                },
                _ => Err(StatusCode::BAD_REQUEST),
            };
        }
        if message.op != "offer" {
            return Err(StatusCode::NOT_FOUND);
        }
        if self.sessions.len() >= MAX_SESSIONS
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
                >= 4
        {
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        trace_session(&message.session, unix, "offer_accepted");
        let relay_offer = RelayOffer::from_signed_sdp(&message.data);
        self.sessions.insert(
            id,
            Session {
                offer: message,
                relay_offer,
                answer: None,
                created: now,
                last_delivery: None,
                answer_served: false,
                revoked: false,
            },
        );
        Ok(None)
    }

    fn poll(&mut self, message: Envelope, now: Instant, unix: u64, peer: IpAddr) -> Reply {
        let (base, clients) = roster(&message.data)?;
        let relay_supported = message.op == "poll-turn";
        if let Some(host) = self.hosts.get_mut(&message.host) {
            if message.time < host.signed_at
                || (message.time == host.signed_at
                    && (host.clients != clients
                        || host.base != base
                        || host.relay_supported != relay_supported))
            {
                return Err(StatusCode::CONFLICT);
            }
            if message.time == host.signed_at {
                return Ok(None);
            } else {
                for s in self
                    .sessions
                    .values_mut()
                    .filter(|s| s.offer.host == message.host)
                {
                    if !clients.contains(&s.offer.client)
                        || host.base != base
                        || (!relay_supported && s.relay_offer != RelayOffer::Direct)
                    {
                        s.revoked = true;
                    }
                }
                *host = Host {
                    base,
                    relay_supported,
                    clients,
                    signed_at: message.time,
                    last_seen: now,
                };
            }
        } else {
            if self.hosts.len() >= MAX_HOSTS {
                return Err(StatusCode::TOO_MANY_REQUESTS);
            }
            self.hosts.insert(
                message.host.clone(),
                Host {
                    base,
                    relay_supported,
                    clients,
                    signed_at: message.time,
                    last_seen: now,
                },
            );
        }
        let next = self
            .sessions
            .values_mut()
            .filter(|s| {
                s.offer.host == message.host
                    && !s.revoked
                    && s.answer.is_none()
                    && unix.abs_diff(s.offer.time) <= flashlink_wan_signaling::CLOCK_SKEW_SECS
                    && s.last_delivery
                        .is_none_or(|last| now.duration_since(last) >= Duration::from_secs(5))
            })
            .min_by_key(|s| (s.last_delivery, s.created));
        if let Some(s) = next {
            let turn = self
                .turn
                .as_mut()
                .filter(|_| s.relay_offer == RelayOffer::Automatic && relay_supported)
                .and_then(|t| t.issue(peer, &message.host, "host", unix));
            let reply = match turn {
                Some(turn) => json(&serde_json::json!({"offer": s.offer, "turn": turn}))?,
                None => json(&s.offer)?,
            };
            if s.last_delivery.is_none() {
                trace_session(&s.offer.session, unix, "offer_in_poll_response");
            }
            s.last_delivery = Some(now);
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

    #[test]
    fn paired_relay_requires_capabilities_and_roster_and_preserves_signed_offer() {
        let now = Instant::now();
        let mut dir = Directory::new(Some(Issuer::for_test()));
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
        assert_eq!(response["relaySupported"], true);
        assert_eq!(response["clientTurnSupported"], true);
        assert_eq!(response["turnStartKbps"], 2000);
        assert_eq!(response["turn"]["host"], "turn.example");

        // If client TURN gathering failed, its signed capability still lets
        // the host gather its own relay candidate and send it in the answer.
        let offer = msg("offer", 101, &format!("{SDP}a=x-flashlink-relay:1\r\n"));
        dir.exchange(offer.clone(), now, 101).unwrap();
        modern_poll.time = 102;
        let response = decode(dir.exchange(modern_poll, now, 102));
        assert_eq!(response["offer"], serde_json::to_value(offer).unwrap());
        assert_eq!(response["turn"]["host"], "turn.example");
        dir.exchange(
            msg("answer", 102, &SDP.replace("typ host", "typ relay")),
            now,
            102,
        )
        .unwrap();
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
    fn client_provided_turn_keeps_the_host_off_the_official_service() {
        let now = Instant::now();
        let mut dir = Directory::new(Some(Issuer::for_test()));
        let mut host = poll(100);
        host.op = "poll-turn".into();
        dir.exchange(host.clone(), now, 100).unwrap();
        let sdp = format!("{SDP}a=x-flashlink-relay:1\r\na=x-flashlink-client-turn:1\r\n")
            .replace("typ host", "typ relay");
        let offer = msg("offer", 101, &sdp);
        dir.exchange(offer.clone(), now, 101).unwrap();
        host.time = 102;
        let payload = dir.exchange(host, now, 102).unwrap().unwrap();
        let body: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(body, serde_json::to_value(offer).unwrap());
        assert!(body.get("turn").is_none());
        // Remote relay candidates remain valid independently of who allocated them.
        let answer = msg("answer", 103, &SDP.replace("typ host", "typ relay"));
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
    fn starting_bitrate_reaches_client_for_host_only_allocation() {
        let now = Instant::now();
        let mobile = IpAddr::from([192, 0, 2, 1]);
        let desktop = IpAddr::from([198, 51, 100, 1]);
        let mut issuer = Issuer::for_test();
        for n in 0..8 {
            issuer
                .issue(mobile, &format!("{n:064x}"), "client", 100)
                .unwrap();
        }
        let mut dir = Directory::new(Some(issuer));
        let mut host = poll(100);
        host.op = "poll-turn".into();
        dir.exchange_from(host.clone(), now, 100, desktop).unwrap();
        let locate = dir
            .exchange_from(msg("locate", 101, ""), now, 101, mobile)
            .unwrap()
            .unwrap();
        let location: serde_json::Value = serde_json::from_slice(&locate).unwrap();
        assert!(location.get("turn").is_none());
        assert_eq!(location["turnStartKbps"], 2000);
        let offer = msg("offer", 101, &format!("{SDP}a=x-flashlink-relay:1\r\n"));
        dir.exchange_from(offer, now, 101, mobile).unwrap();
        host.time = 102;
        let delivery = dir.exchange_from(host, now, 102, desktop).unwrap().unwrap();
        let delivery: serde_json::Value = serde_json::from_slice(&delivery).unwrap();
        assert_eq!(delivery["turn"]["host"], "turn.example");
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
        let now = Instant::now();
        d.exchange(poll(100), now, 100).unwrap();
        d.exchange(poll(100), now + ONLINE, 145).unwrap();
        assert_eq!(
            d.exchange(msg("locate", 145, ""), now + ONLINE, 145),
            Err(StatusCode::NOT_FOUND)
        );
        d.exchange(msg("locate", 400, ""), now + HISTORY, 400)
            .unwrap_err();
        assert!(d.hosts.is_empty());
    }
}
