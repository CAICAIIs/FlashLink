use flashlink_wan_signaling::transport::{Negotiation, BRIDGE};
use flashlink_wan_signaling::{lower_hex, unix_time};
use serde_json::Value;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

const MAX_LOG_SIZE: u64 = 64 * 1024;
static LOG_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone)]
pub(super) struct Trace {
    path: PathBuf,
    id: String,
    started: Instant,
}

impl Trace {
    pub(super) fn new(dir: &Path, session: &str) -> Option<Self> {
        lower_hex(session, 32).then(|| Self {
            path: dir.join("wan-diagnostics.log"),
            id: session[..12].into(),
            started: Instant::now(),
        })
    }

    pub(super) fn record(&self, event: &str) {
        // Measure from local offer verification, not from a remote wall clock.
        let elapsed = self.started.elapsed().as_millis();
        let Ok(_lock) = LOG_LOCK.lock() else { return };
        let line = format!(
            "wan_trace unix={} elapsed_ms={elapsed} id={} event={}\n",
            unix_time(),
            self.id,
            event
        );
        if fs::metadata(&self.path).is_ok_and(|m| m.len() + line.len() as u64 > MAX_LOG_SIZE)
            && fs::rename(&self.path, self.path.with_extension("log.1")).is_err()
        {
            return;
        }
        if let Ok(mut file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            let _ = file.write_all(line.as_bytes());
        }
    }

    pub(super) fn read_native(&self, stdout: impl Read) {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if line.len() <= 512 {
                if let Some(event) = native_event(&line) {
                    self.record(&event);
                }
            }
        }
    }
}

pub(super) fn transport_event(route: &str, selection: &Negotiation) -> Option<String> {
    let path = match route.trim() {
        "direct" | "ipv4" | "ipv6" => "ice_direct",
        "relay" => "personal_turn",
        _ => return None,
    };
    Some(format!(
        "bridge_ready path={path} transport={BRIDGE} fallback={}",
        selection.fallback()
    ))
}

// The bridge and its linked libraries may emit other JSON or free-form text.
// Only copy known enum values. Never write a message, candidate address or SDP.
pub fn native_event(line: &str) -> Option<String> {
    let value: Value = serde_json::from_str(line).ok()?;
    let field = |key: &str| value.get(key)?.as_str();
    let candidate =
        |key| field(key).filter(|v| matches!(*v, "host" | "srflx" | "prflx" | "relay" | "unknown"));
    match field("event")? {
        "wan_trace" => {
            let stage = field("stage")?;
            match stage {
                "remote_applying"
                | "remote_applied"
                | "remote_rejected"
                | "local_published"
                | "ice_checking"
                | "ice_connected"
                | "ice_completed"
                | "ice_failed"
                | "ice_disconnected"
                | "ice_closed"
                | "ice_peer_request_received"
                | "ice_pair_response_received"
                | "ice_pair_check_failed"
                | "stun_primary_observed"
                | "stun_alternate_observed"
                | "stun_mapping_same"
                | "stun_mapping_changed"
                | "ice_peer_check_sent"
                | "ice_peer_check_send_failed"
                | "peer_connecting"
                | "peer_connected"
                | "peer_failed"
                | "peer_disconnected"
                | "peer_closed"
                | "channels_open"
                | "negotiation_timeout"
                | "selected_pair_missing"
                | "direct_rejected" => Some(stage.into()),
                "local_candidate" | "remote_candidate" => {
                    let family =
                        field("family").filter(|v| matches!(*v, "ipv4" | "ipv6" | "unknown"))?;
                    Some(format!(
                        "{stage} type={} family={family}",
                        candidate("type")?
                    ))
                }
                _ => None,
            }
        }
        "connected" => {
            let family = |key| field(key).filter(|v| matches!(*v, "IPv4" | "IPv6" | "unresolved"));
            Some(format!(
                "selected_pair local={}/{} remote={}/{}",
                candidate("local_candidate")?,
                family("local_family")?,
                candidate("remote_candidate")?,
                family("remote_family")?
            ))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_reports_the_nominated_path_and_bounded_transport_labels() {
        let choice = Negotiation::from_offer(concat!(
            "v=0\r\na=x-flashlink-transport:1 offer quic-v2,bridge-v1\r\n",
            "m=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\na=x-flashlink-client-turn:1\r\n"
        ))
        .unwrap();
        for route in ["direct", "ipv4", "ipv6"] {
            assert_eq!(
                transport_event(route, &choice).as_deref(),
                Some("bridge_ready path=ice_direct transport=bridge-v1 fallback=quic_unavailable")
            );
        }
        assert_eq!(
            transport_event("relay", &choice).as_deref(),
            Some("bridge_ready path=personal_turn transport=bridge-v1 fallback=quic_unavailable")
        );
        assert!(transport_event("relay\n192.0.2.1", &choice).is_none());
    }

    #[test]
    fn logs_only_stage_and_candidate_enums() {
        assert_eq!(
            native_event(r#"{"event":"wan_trace","stage":"remote_applied","sdp":"secret"}"#)
                .as_deref(),
            Some("remote_applied")
        );
        assert!(native_event(
            r#"{"event":"wan_trace","stage":"local_candidate","type":"host","family":"1.2.3.4"}"#
        )
        .is_none());
        assert!(native_event(r#"{"event":"error","message":"sdp with credentials"}"#).is_none());
        assert_eq!(
            native_event(r#"{"event":"wan_trace","stage":"stun_mapping_changed","endpoint":"192.0.2.10:55000"}"#).as_deref(),
            Some("stun_mapping_changed")
        );
        assert_eq!(native_event(r#"{"event":"connected","local_family":"IPv4","remote_family":"IPv6","local_candidate":"host","remote_candidate":"prflx"}"#).as_deref(), Some("selected_pair local=host/IPv4 remote=prflx/IPv6"));
        assert!(Trace::new(Path::new("."), &"0".repeat(64)).is_none());
    }
}
