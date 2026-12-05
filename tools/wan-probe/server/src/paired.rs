// SPDX-License-Identifier: GPL-3.0-only
use crate::rooms::{direct_sdp, lower_hex};
use bytes::Bytes;
use flashlink_wan_signaling::Envelope;
use hyper::StatusCode;
use std::collections::{BTreeSet, HashMap};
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
    clients: BTreeSet<String>,
    signed_at: u64,
    last_seen: Instant,
}

struct Session {
    offer: Envelope,
    answer: Option<Envelope>,
    created: Instant,
    last_delivery: Option<Instant>,
    revoked: bool,
}

#[derive(Default)]
pub struct Directory {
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

impl Directory {
    pub fn knows_host(&self, host: &str) -> bool {
        self.hosts.contains_key(host)
    }

    // Caller verifies the envelope signature and timestamp before taking the lock.
    pub fn exchange(&mut self, message: Envelope, now: Instant, unix: u64) -> Reply {
        self.hosts
            .retain(|_, host| now.duration_since(host.last_seen) < HISTORY);
        self.sessions
            .retain(|_, s| now.duration_since(s.created) < HISTORY);
        if message.op == "poll" {
            return self.poll(message, now, unix);
        }

        let host = self
            .hosts
            .get(&message.host)
            .filter(|h| {
                now.duration_since(h.last_seen) < ONLINE && h.clients.contains(&message.client)
            })
            .ok_or(StatusCode::NOT_FOUND)?;
        if message.op == "locate" {
            return json(&serde_json::json!({ "base": host.base }));
        }

        let id = (
            message.host.clone(),
            message.client.clone(),
            message.session.clone(),
        );
        if matches!(message.op.as_str(), "offer" | "answer")
            && (message.data.len() > 32 * 1024 || !direct_sdp(message.data.as_bytes()))
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        if let Some(room) = self.sessions.get_mut(&id) {
            if room.revoked {
                return Err(StatusCode::NOT_FOUND);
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
                        room.answer = Some(message);
                    }
                    Ok(None)
                }
                "read" => match &room.answer {
                    Some(answer) => json(answer),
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
        self.sessions.insert(
            id,
            Session {
                offer: message,
                answer: None,
                created: now,
                last_delivery: None,
                revoked: false,
            },
        );
        Ok(None)
    }

    fn poll(&mut self, message: Envelope, now: Instant, unix: u64) -> Reply {
        let (base, clients) = roster(&message.data)?;
        if let Some(host) = self.hosts.get_mut(&message.host) {
            if message.time < host.signed_at
                || (message.time == host.signed_at
                    && (host.clients != clients || host.base != base))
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
                    if !clients.contains(&s.offer.client) || host.base != base {
                        s.revoked = true;
                    }
                }
                *host = Host {
                    base,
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
            s.last_delivery = Some(now);
            return json(&s.offer);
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
