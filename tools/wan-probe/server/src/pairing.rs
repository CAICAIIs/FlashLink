// SPDX-License-Identifier: GPL-3.0-only
//! Ephemeral one-time cross-network pairing directory.
//!
//! Isolated from long-lived paired host rendezvous so future platforms
//! (Windows, macOS, iOS, Android) can share the same pairing lifecycle and
//! extend optional metadata without complicating paired session routing.
use crate::config::Limits;
use crate::paired::{json, trace_session, Reply};
use crate::rooms::valid_sdp;
use flashlink_wan_signaling::{transport::is_plain, Envelope, Operation};
use hyper::StatusCode;
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

// Only the original session can finish after its code expires. Keep this
// aligned with host-core's claimed pairing lifetime, inside the replay history.
const PAIR_FINISH_GRACE: Duration = Duration::from_secs(90);
const MAX_METADATA_FIELDS: usize = 8;
const MAX_METADATA_KEY_LEN: usize = 24;
const MAX_METADATA_VALUE_LEN: usize = 64;

struct PairingSlot {
    host: String,
    host_cert: String,
    host_name: String,
    base: u16,
    relay_supported: bool,
    platform: Option<String>,
    expires: Instant,
    signed_at: u64,
    seq: u64,
    offer: Option<Envelope>,
    answer: Option<Envelope>,
    last_delivery: Option<Instant>,
    answer_served: bool,
    closed: bool,
}

impl PairingSlot {
    fn accepts_reply(&self, message: &Envelope, now: Instant) -> bool {
        !self.closed
            && self.host == message.host
            && self.offer.as_ref().is_some_and(|offer| {
                offer.client == message.client && offer.session == message.session
            })
            && (now < self.expires
                || (self.last_delivery.is_some() && now < self.expires + PAIR_FINISH_GRACE))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PairingStats {
    pub active_pairings: usize,
    pub total_pairings: usize,
    pub early_closes: usize,
}

pub struct PairingDirectory {
    limits: Limits,
    slots: HashMap<String, PairingSlot>,
    early_closes: HashMap<(String, String), Instant>,
}

impl Default for PairingDirectory {
    fn default() -> Self {
        Self::new(Limits::default())
    }
}

fn valid_metadata_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_METADATA_KEY_LEN
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

fn valid_metadata_value(value: &str) -> bool {
    !value.is_empty()
        && value.chars().count() <= MAX_METADATA_VALUE_LEN
        && !value.chars().any(char::is_control)
}

fn parse_metadata<'a>(
    lines: impl Iterator<Item = &'a str>,
) -> Result<BTreeMap<String, String>, StatusCode> {
    let mut meta = BTreeMap::new();
    for line in lines {
        if meta.len() >= MAX_METADATA_FIELDS {
            return Err(StatusCode::BAD_REQUEST);
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(StatusCode::BAD_REQUEST);
        };
        let value = value.trim();
        if !valid_metadata_key(key)
            || !valid_metadata_value(value)
            || meta.contains_key(key)
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        meta.insert(key.to_owned(), value.to_owned());
    }
    Ok(meta)
}

impl PairingDirectory {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            slots: HashMap::new(),
            early_closes: HashMap::new(),
        }
    }

    pub fn prune(&mut self, now: Instant) {
        let history = self.limits.history_ttl;
        self.early_closes.retain(|_, until| now < *until);
        self.slots.retain(|_, slot| now < slot.expires + history);
    }

    /// Returns true if `host` already owns an active, non-expired pairing slot
    /// for the code encoded on line 2 of a `pair-open` payload.
    pub fn knows_active(&self, host: &str, data: &str, now: Instant) -> bool {
        let Some(raw_code) = data.split('\n').nth(1) else {
            return false;
        };
        let Some(code) =
            flashlink_wan_signaling::normalize_pair_code(raw_code).filter(|c| c == raw_code)
        else {
            return false;
        };
        self.slots
            .get(&code)
            .is_some_and(|s| s.host == host && !s.closed && now < s.expires)
    }

    pub fn stats(&self, now: Instant) -> PairingStats {
        let active_pairings = self
            .slots
            .values()
            .filter(|s| !s.closed && now < s.expires)
            .count();
        PairingStats {
            active_pairings,
            total_pairings: self.slots.len(),
            early_closes: self.early_closes.len(),
        }
    }

    pub fn exchange(
        &mut self,
        op: Operation,
        message: Envelope,
        now: Instant,
        unix: u64,
    ) -> Reply {
        match op {
            Operation::PairOpen => self.pair_open(message, now, unix),
            Operation::PairClose => self.pair_close(message, now),
            Operation::PairLocate => self.pair_locate(message, now),
            Operation::PairOffer => self.pair_offer(message, now, unix),
            Operation::PairAnswer => self.pair_answer(message, now, unix),
            Operation::PairRead => self.pair_read(message, now, unix),
            _ => Err(StatusCode::BAD_REQUEST),
        }
    }

    fn pair_open(&mut self, message: Envelope, now: Instant, unix: u64) -> Reply {
        let mut lines = message.data.split('\n');
        let base = lines
            .next()
            .and_then(|v| v.parse::<u16>().ok())
            .filter(|p| (1032..=65514).contains(p))
            .ok_or(StatusCode::BAD_REQUEST)?;
        let raw_code = lines.next().ok_or(StatusCode::BAD_REQUEST)?;
        let code = flashlink_wan_signaling::normalize_pair_code(raw_code)
            .filter(|c| c == raw_code)
            .ok_or(StatusCode::BAD_REQUEST)?;
        let host_name = lines
            .next()
            .map(str::trim)
            .filter(|n| !n.is_empty() && n.chars().count() <= 100 && !n.chars().any(char::is_control))
            .ok_or(StatusCode::BAD_REQUEST)?;
        let relay_supported = match lines.next() {
            None => false,
            Some("turn") => true,
            Some("direct") => false,
            Some(_) => return Err(StatusCode::BAD_REQUEST),
        };
        let seq = match lines.next() {
            None => 0,
            Some(raw_seq) => raw_seq
                .parse::<u64>()
                .map_err(|_| StatusCode::BAD_REQUEST)?,
        };
        // Optional trailing key=value metadata lines (e.g. `platform=macos`) allow
        // future cross-platform hosts to advertise attributes without breaking v1.2/Win-to-Win.
        let metadata = parse_metadata(lines)?;
        let platform = metadata.get("platform").cloned();

        if self
            .early_closes
            .contains_key(&(message.host.clone(), code.clone()))
        {
            return Err(StatusCode::GONE);
        }
        if let Some(slot) = self.slots.get_mut(&code) {
            if slot.host != message.host {
                return Err(StatusCode::CONFLICT);
            }
            if slot.closed || now >= slot.expires {
                return Err(StatusCode::GONE);
            }
            if (message.time, seq) < (slot.signed_at, slot.seq) {
                return Err(StatusCode::CONFLICT);
            }
            slot.signed_at = message.time;
            slot.seq = seq;
            slot.base = base;
            slot.host_name = host_name.to_owned();
            slot.relay_supported = relay_supported;
            if platform.is_some() {
                slot.platform = platform;
            }
            if let Some(offer) = &slot.offer {
                if slot.answer.is_none()
                    && unix.abs_diff(offer.time) <= flashlink_wan_signaling::CLOCK_SKEW_SECS
                    && slot
                        .last_delivery
                        .is_none_or(|last| now.duration_since(last) >= self.limits.delivery_retry)
                {
                    let reply = json(offer)?;
                    if slot.last_delivery.is_none() {
                        trace_session(&offer.session, unix, "pair_offer_in_poll_response");
                    }
                    slot.last_delivery = Some(now);
                    return Ok(reply);
                }
            }
            return Ok(None);
        }

        // Reject stale delayed requests for an older/pruned code when the host
        // already has a newer active code (or same-second equal/higher seq), or
        // a strictly newer closed code still retained in replay history.
        if self.slots.values().any(|s| {
            s.host == message.host
                && if !s.closed && now < s.expires {
                    (message.time, seq) <= (s.signed_at, s.seq)
                } else {
                    (message.time, seq) < (s.signed_at, s.seq)
                }
        }) {
            return Err(StatusCode::CONFLICT);
        }

        let active_other_hosts = self
            .slots
            .values()
            .filter(|s| s.host != message.host && !s.closed && now < s.expires)
            .count();
        if active_other_hosts >= self.limits.max_active_pairings {
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        if self.slots.len() >= self.limits.max_pairing_entries {
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }

        // A host can hold only one active pairing code at a time. Only close older
        // slots once the incoming request has been validated.
        for slot in self.slots.values_mut() {
            if slot.host == message.host {
                slot.closed = true;
            }
        }

        self.slots.insert(
            code,
            PairingSlot {
                host: message.host,
                host_cert: message.cert,
                host_name: host_name.to_owned(),
                base,
                relay_supported,
                platform,
                expires: now + self.limits.pair_ttl,
                signed_at: message.time,
                seq,
                offer: None,
                answer: None,
                last_delivery: None,
                answer_served: false,
                closed: false,
            },
        );
        Ok(None)
    }

    fn pair_close(&mut self, message: Envelope, now: Instant) -> Reply {
        if message.data.is_empty() {
            for slot in self.slots.values_mut() {
                if slot.host == message.host {
                    slot.closed = true;
                }
            }
            return Ok(None);
        }
        let code = flashlink_wan_signaling::normalize_pair_code(&message.data)
            .ok_or(StatusCode::BAD_REQUEST)?;
        if let Some(slot) = self.slots.get_mut(&code) {
            if slot.host == message.host {
                slot.closed = true;
            }
        } else {
            let key = (message.host, code);
            if self.early_closes.len() >= self.limits.max_early_closes
                && !self.early_closes.contains_key(&key)
            {
                return Err(StatusCode::TOO_MANY_REQUESTS);
            }
            self.early_closes.insert(key, now + self.limits.history_ttl);
        }
        Ok(None)
    }

    fn pair_locate(&self, message: Envelope, now: Instant) -> Reply {
        let code = flashlink_wan_signaling::normalize_pair_code(&message.data)
            .ok_or(StatusCode::BAD_REQUEST)?;
        let slot = self
            .slots
            .get(&code)
            .filter(|s| !s.closed && now < s.expires)
            .ok_or(StatusCode::NOT_FOUND)?;
        if let Some(existing) = &slot.offer {
            if existing.client != message.client || existing.session != message.session {
                return Err(StatusCode::NOT_FOUND);
            }
        }
        let mut response = serde_json::json!({
            "host": slot.host,
            "cert": slot.host_cert,
            "name": slot.host_name,
            "base": slot.base,
        });
        if slot.relay_supported {
            response["relaySupported"] = true.into();
            response["clientTurnSupported"] = true.into();
        }
        if let Some(platform) = &slot.platform {
            response["platform"] = platform.clone().into();
        }
        json(&response)
    }

    fn pair_offer(&mut self, message: Envelope, now: Instant, unix: u64) -> Reply {
        let (raw_code, sdp) = message
            .data
            .split_once('\n')
            .ok_or(StatusCode::BAD_REQUEST)?;
        let code = flashlink_wan_signaling::normalize_pair_code(raw_code)
            .filter(|c| c == raw_code)
            .ok_or(StatusCode::BAD_REQUEST)?;
        let slot = self
            .slots
            .get_mut(&code)
            .filter(|s| !s.closed && now < s.expires && s.host == message.host)
            .ok_or(StatusCode::NOT_FOUND)?;
        let client_turn =
            slot.relay_supported && flashlink_wan_signaling::uses_personal_turn(sdp);
        if !is_plain(sdp) || !valid_sdp(sdp.as_bytes(), client_turn) {
            return Err(StatusCode::BAD_REQUEST);
        }
        if let Some(existing) = &slot.offer {
            if existing.client != message.client || existing.session != message.session {
                return Err(StatusCode::NOT_FOUND);
            }
            return if existing.data == message.data {
                Ok(None)
            } else {
                Err(StatusCode::CONFLICT)
            };
        }
        trace_session(&message.session, unix, "pair_offer_accepted");
        slot.offer = Some(message);
        Ok(None)
    }

    fn pair_answer(&mut self, message: Envelope, now: Instant, unix: u64) -> Reply {
        if !is_plain(&message.data) || !valid_sdp(message.data.as_bytes(), false) {
            return Err(StatusCode::BAD_REQUEST);
        }
        let slot = self
            .slots
            .values_mut()
            .find(|s| s.accepts_reply(&message, now))
            .ok_or(StatusCode::NOT_FOUND)?;
        if let Some(answer) = &slot.answer {
            if answer.data != message.data {
                return Err(StatusCode::CONFLICT);
            }
        } else {
            trace_session(&message.session, unix, "pair_answer_accepted");
            slot.answer = Some(message);
        }
        Ok(None)
    }

    fn pair_read(&mut self, message: Envelope, now: Instant, unix: u64) -> Reply {
        let slot = self
            .slots
            .values_mut()
            .find(|s| s.accepts_reply(&message, now))
            .ok_or(StatusCode::NOT_FOUND)?;
        match &slot.answer {
            Some(answer) => {
                let reply = json(answer)?;
                if !slot.answer_served {
                    trace_session(&message.session, unix, "pair_answer_in_read_response");
                    slot.answer_served = true;
                }
                Ok(reply)
            }
            None => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paired::Directory;

    const SDP: &str = "v=0\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\na=candidate:1 1 UDP 1 192.0.2.1 45000 typ host\r\n";

    fn msg(op: &str, time: u64, data: &str) -> Envelope {
        let host_only = matches!(op, "pair-open" | "pair-close");
        Envelope {
            op: op.into(),
            host: "a".repeat(64),
            client: if host_only {
                String::new()
            } else {
                "b".repeat(64)
            },
            session: if host_only {
                String::new()
            } else {
                "1".repeat(32)
            },
            time,
            data: data.into(),
            cert: String::new(),
            sig: String::new(),
        }
    }

    #[test]
    fn wan_pairing_code_is_single_use_and_expires() {
        let mut d = Directory::default();
        let now = Instant::now();
        let unix = 1000;
        let code = "ABCD2345";
        let mut open = msg("pair-open", unix, &format!("47989\n{code}\nGaming PC\nturn"));
        open.cert = "HOSTCERTB64".into();
        assert_eq!(d.exchange(open.clone(), now, unix), Ok(None));
        assert!(d.knows_active_pairing(&open.host, &open.data, now));

        let mut locate = msg("pair-locate", unix, code);
        locate.host = flashlink_wan_signaling::UNPAIRED_HOST_SENTINEL.into();
        let located: serde_json::Value =
            serde_json::from_slice(&d.exchange(locate.clone(), now, unix).unwrap().unwrap()).unwrap();
        assert_eq!(located["host"], "a".repeat(64));
        assert_eq!(located["cert"], "HOSTCERTB64");
        assert_eq!(located["name"], "Gaming PC");
        assert_eq!(located["base"], 47989);
        assert_eq!(located["relaySupported"], true);
        assert!(located.get("platform").is_none());

        let extended = SDP.replace("m=", "a=x-flashlink-transport:1 offer bridge-v1\r\nm=");
        let invalid = msg("pair-offer", unix, &format!("{code}\n{extended}"));
        assert_eq!(d.exchange(invalid, now, unix), Err(StatusCode::BAD_REQUEST));
        let offer = msg("pair-offer", unix, &format!("{code}\n{SDP}"));
        assert_eq!(d.exchange(offer.clone(), now, unix), Ok(None));

        // Retransmitting the original lookup is harmless. A fresh connection
        // must fail before spending time on ICE, even from the same device.
        assert!(d.exchange(locate.clone(), now, unix).unwrap().is_some());
        locate.session = "2".repeat(32);
        assert_eq!(d.exchange(locate, now, unix), Err(StatusCode::NOT_FOUND));

        // A second client cannot claim the same one-time code.
        let mut intruder = offer.clone();
        intruder.client = "c".repeat(64);
        assert_eq!(
            d.exchange(intruder, now, unix),
            Err(StatusCode::NOT_FOUND)
        );

        // Host receives the pairing offer on its next pair-open poll.
        open.time = unix + 1;
        let delivered: Envelope =
            serde_json::from_slice(&d.exchange(open.clone(), now, unix + 1).unwrap().unwrap())
                .unwrap();
        assert_eq!(delivered.op, "pair-offer");
        assert_eq!(delivered.client, "b".repeat(64));

        // Host posts pair-answer, client reads it.
        assert_eq!(
            d.exchange(msg("pair-answer", unix + 2, &extended), now, unix + 2),
            Err(StatusCode::BAD_REQUEST)
        );
        let answer = msg("pair-answer", unix + 2, SDP);
        assert_eq!(d.exchange(answer.clone(), now, unix + 2), Ok(None));
        let read: Envelope = serde_json::from_slice(
            &d.exchange(msg("pair-read", unix + 3, ""), now, unix + 3)
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(read.data, SDP);

        // Closing immediately invalidates the slot.
        let close = msg("pair-close", unix + 4, code);
        assert_eq!(d.exchange(close, now, unix + 4), Ok(None));
        assert!(!d.knows_active_pairing(&open.host, &open.data, now));
        assert_eq!(
            d.exchange(msg("pair-read", unix + 5, ""), now, unix + 5),
            Err(StatusCode::NOT_FOUND)
        );
    }

    #[test]
    fn only_a_delivered_offer_can_finish_after_code_expiry() {
        let start = Instant::now();
        let code = "ABCD2345";
        let offer = msg("pair-offer", 219, &format!("{code}\n{SDP}"));
        let at = |time: u64| start + Duration::from_secs(time - 100);
        let missing = Err(StatusCode::NOT_FOUND);
        for delivered in [false, true] {
            let mut d = Directory::default();
            let mut open = msg("pair-open", 100, "47989\nABCD2345\nPC\nturn");
            d.exchange(open.clone(), start, 100).unwrap();
            d.exchange(offer.clone(), at(219), 219).unwrap();
            if delivered {
                open.time = 219;
                assert!(d.exchange(open.clone(), at(219), 219).unwrap().is_some());
            }
            assert!(!d.knows_active_pairing(&open.host, &open.data, at(220)));
            let mut locate = msg("pair-locate", 220, code);
            locate.host = flashlink_wan_signaling::UNPAIRED_HOST_SENTINEL.into();
            assert_eq!(d.exchange(locate, at(220), 220), missing);
            assert_eq!(d.exchange(offer.clone(), at(220), 220), missing);
            let answer = msg("pair-answer", 221, SDP);
            if !delivered {
                assert_eq!(d.exchange(answer, at(221), 221), missing);
                continue;
            }
            let mut other = answer.clone();
            other.session = "2".repeat(32);
            assert_eq!(d.exchange(other, at(221), 221), missing);
            assert_eq!(d.exchange(answer, at(221), 221), Ok(None));
            let read = msg("pair-read", 222, "");
            assert!(d.exchange(read.clone(), at(222), 222).unwrap().is_some());
            assert_eq!(d.exchange(read, at(310), 310), missing);
        }
    }

    #[test]
    fn explicit_cancel_ends_a_claimed_session_during_grace() {
        let mut d = Directory::default();
        let now = Instant::now();
        let mut open = msg("pair-open", 100, "47989\nABCD2345\nPC\nturn");
        d.exchange(open.clone(), now, 100).unwrap();
        let late = now + Duration::from_secs(119);
        let offer = msg("pair-offer", 219, &format!("ABCD2345\n{SDP}"));
        d.exchange(offer, late, 219).unwrap();
        open.time = 219;
        assert!(d.exchange(open, late, 219).unwrap().is_some());
        let expired = now + Duration::from_secs(121);
        let read = msg("pair-read", 221, "");
        assert_eq!(d.exchange(read.clone(), expired, 221), Ok(None));
        d.exchange(msg("pair-close", 221, "ABCD2345"), expired, 221).unwrap();
        assert_eq!(d.exchange(read, expired, 221), Err(StatusCode::NOT_FOUND));
        assert_eq!(
            d.exchange(msg("pair-answer", 221, SDP), expired, 221),
            Err(StatusCode::NOT_FOUND)
        );
    }

    #[test]
    fn a_personal_turn_offer_is_retryable_only_with_the_same_session_and_data() {
        let mut d = Directory::default();
        let now = Instant::now();
        let open = msg("pair-open", 100, "47989\nABCD2345\nGaming PC\nturn");
        d.exchange(open.clone(), now, 100).unwrap();
        let mut locate = msg("pair-locate", 101, "ABCD2345");
        locate.host = flashlink_wan_signaling::UNPAIRED_HOST_SENTINEL.into();
        let reply = d.exchange(locate, now, 101).unwrap().unwrap();
        let located: serde_json::Value = serde_json::from_slice(&reply).unwrap();
        assert_eq!(located["clientTurnSupported"], true);
        let sdp = SDP.replace("typ host", "typ relay");
        let mut offer = msg("pair-offer", 101, &format!("ABCD2345\n{sdp}"));
        assert_eq!(d.exchange(offer.clone(), now, 101), Err(StatusCode::BAD_REQUEST));
        offer.data.push_str("a=x-flashlink-relay:1\r\na=x-flashlink-client-turn:1\r\n");
        for _ in 0..2 {
            assert_eq!(d.exchange(offer.clone(), now, 101), Ok(None));
        }
        let mut fresh = offer.clone();
        fresh.session = "2".repeat(32);
        assert_eq!(d.exchange(fresh, now, 101), Err(StatusCode::NOT_FOUND));
        let mut changed = offer.clone();
        changed.data.push_str("a=different\r\n");
        assert_eq!(d.exchange(changed, now, 101), Err(StatusCode::CONFLICT));
        let delivered = d.exchange(open, now, 102).unwrap().unwrap();
        assert_eq!(serde_json::from_slice::<Envelope>(&delivered).unwrap().data, offer.data);
        d.exchange(msg("pair-answer", 103, SDP), now, 103).unwrap();
        assert!(d.exchange(msg("pair-read", 104, ""), now, 104).unwrap().is_some());
    }

    #[test]
    fn stale_or_closed_pair_open_does_not_close_newer_code() {
        let mut d = Directory::default();
        let now = Instant::now();
        let unix = 2000;

        let make_open = |time: u64, code: &str| {
            let mut m = msg("pair-open", time, &format!("47989\n{code}\nGaming PC\nturn"));
            m.cert = "HOSTCERTB64".into();
            m
        };

        assert_eq!(d.exchange(make_open(unix, "AAAA2345"), now, unix), Ok(None));
        assert_eq!(
            d.exchange(make_open(unix + 5, "BBBB6789"), now, unix + 5),
            Ok(None)
        );

        assert_eq!(
            d.exchange(make_open(unix + 2, "AAAA2345"), now, unix + 6),
            Err(StatusCode::GONE)
        );

        assert_eq!(
            d.exchange(make_open(unix + 1, "CCCC2345"), now, unix + 6),
            Err(StatusCode::CONFLICT)
        );

        let mut locate = msg("pair-locate", unix + 6, "BBBB6789");
        locate.host = flashlink_wan_signaling::UNPAIRED_HOST_SENTINEL.into();
        let located: serde_json::Value = serde_json::from_slice(
            &d.exchange(locate, now, unix + 6).unwrap().unwrap(),
        )
        .unwrap();
        assert_eq!(located["host"], "a".repeat(64));
        assert_eq!(located["name"], "Gaming PC");
    }

    #[test]
    fn close_before_first_open_keeps_code_closed() {
        let mut directory = Directory::default();
        let now = Instant::now();
        let unix = 2000;
        let close = msg("pair-close", unix, "AAAA2345");
        assert_eq!(directory.exchange(close, now, unix), Ok(None));
        let mut open = msg("pair-open", unix, "47989\nAAAA2345\nGaming PC\nturn");
        open.cert = "HOSTCERTB64".into();
        assert_eq!(directory.exchange(open, now, unix), Err(StatusCode::GONE));
    }

    #[test]
    fn same_second_reordered_pair_open_cannot_replace_newer_code() {
        let mut d = Directory::default();
        let now = Instant::now();
        let unix = 3000;

        let make_open = |time: u64, code: &str, seq: Option<u64>| {
            let body = match seq {
                Some(s) => format!("47989\n{code}\nGaming PC\nturn\n{s}"),
                None => format!("47989\n{code}\nGaming PC\nturn"),
            };
            let mut m = msg("pair-open", time, &body);
            m.cert = "HOSTCERTB64".into();
            m
        };

        assert_eq!(
            d.exchange(make_open(unix, "BBBB6789", Some(2)), now, unix),
            Ok(None)
        );
        assert_eq!(
            d.exchange(make_open(unix, "AAAA2345", Some(1)), now, unix),
            Err(StatusCode::CONFLICT)
        );
        assert_eq!(
            d.exchange(make_open(unix, "CCCC2345", None), now, unix),
            Err(StatusCode::CONFLICT)
        );
        assert_eq!(
            d.exchange(make_open(unix, "BBBB6789", Some(2)), now, unix),
            Ok(None)
        );
        assert_eq!(
            d.exchange(make_open(unix, "DDDD4567", Some(3)), now, unix),
            Ok(None)
        );
        assert_eq!(
            d.exchange(make_open(unix, "BBBB6789", Some(2)), now, unix),
            Err(StatusCode::GONE)
        );

        let mut locate = msg("pair-locate", unix, "DDDD4567");
        locate.host = flashlink_wan_signaling::UNPAIRED_HOST_SENTINEL.into();
        let located: serde_json::Value = serde_json::from_slice(
            &d.exchange(locate, now, unix).unwrap().unwrap(),
        )
        .unwrap();
        assert_eq!(located["host"], "a".repeat(64));

        let close_d = msg("pair-close", unix, "DDDD4567");
        assert_eq!(d.exchange(close_d, now, unix), Ok(None));
        assert_eq!(
            d.exchange(make_open(unix, "EEEE5678", Some(2)), now, unix),
            Err(StatusCode::CONFLICT)
        );
    }

    #[test]
    fn pairing_entries_enforce_hard_cap_and_accept_extensible_metadata() {
        let limits = Limits {
            max_pairing_entries: 2,
            ..Limits::default()
        };
        let mut d = Directory::with_limits(limits);
        let now = Instant::now();
        let unix = 4000;

        let mut open_meta = msg(
            "pair-open",
            unix,
            "47989\nMACP2345\nStudio Mac\nturn\n1\nplatform=macos",
        );
        open_meta.cert = "HOSTCERTB64".into();
        assert_eq!(d.exchange(open_meta, now, unix), Ok(None));

        let mut locate = msg("pair-locate", unix, "MACP2345");
        locate.host = flashlink_wan_signaling::UNPAIRED_HOST_SENTINEL.into();
        let located: serde_json::Value =
            serde_json::from_slice(&d.exchange(locate, now, unix).unwrap().unwrap()).unwrap();
        assert_eq!(located["platform"], "macos");

        // Malformed trailing line without key=value is rejected.
        let mut bad_meta = msg("pair-open", unix + 1, "47989\nBADM2345\nPC\nturn\n2\ngarbage");
        bad_meta.cert = "HOSTCERTB64".into();
        assert_eq!(
            d.exchange(bad_meta, now, unix + 1),
            Err(StatusCode::BAD_REQUEST)
        );

        // Second slot fills total retained entries (2), third is rejected with 429
        // even when replacing the same host's closed slots.
        let mut open2 = msg("pair-open", unix + 2, "47989\nWNPK2345\nWin PC\nturn\n2");
        open2.cert = "HOSTCERTB64".into();
        assert_eq!(d.exchange(open2, now, unix + 2), Ok(None));

        let mut open3 = msg("pair-open", unix + 3, "47989\nWNPK6789\nWin PC\nturn\n3");
        open3.cert = "HOSTCERTB64".into();
        assert_eq!(
            d.exchange(open3, now, unix + 3),
            Err(StatusCode::TOO_MANY_REQUESTS)
        );
    }
}
