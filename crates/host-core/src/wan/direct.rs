// SPDX-License-Identifier: GPL-3.0-only
//! Opt-in, paired-only direct UDP endpoint. No ICE, address discovery or relay.
use super::{note, Backend, BridgePurpose, Session, SessionControls, Trace};
use flashlink_wan_signaling::{fingerprint, quic, Envelope, Identity};
use flashlink_wan_tunnel::{
    parse_fingerprint, HostBridge, HostBridgeConfig, Identity as TunnelIdentity, PairedSession,
    TelemetrySnapshot, TransportTuning, TunnelError,
};
use std::ffi::OsString;
use std::io::{self, Read};
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::path::Path;
use std::time::{Duration, Instant};
use tokio::runtime::{Builder, Runtime};
use tokio::sync::watch;

// Sunshine uses this source address to reject /pair on paired WAN streams.
const WAN_SOURCE: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 2);
const LISTEN_FILE: &str = "quic-listen.txt";
// A new SDP from the same client doesn't prove it supersedes this room.
// Let the tunnel itself expire incomplete admissions, never a ready session.
const ADMISSION_LIMIT: Duration = Duration::from_secs(20);

pub(super) struct Endpoint {
    address: SocketAddr,
    base: u16,
    identity: TunnelIdentity,
}

fn parse_address(input: &str, base: u16) -> Option<SocketAddr> {
    let address = input.parse().ok()?;
    // Apply exactly the endpoint restrictions used by the signed descriptor.
    quic::answer_data(address, base).ok()?;
    Some(address)
}

fn listen_address(
    dir: &Path,
    base: u16,
    explicit: Option<OsString>,
) -> io::Result<Option<SocketAddr>> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let input = if let Some(value) = explicit {
        // An invalid override disables the endpoint. Never silently listen
        // on a different interface selected by an older saved setting.
        value.into_string().map_err(|_| invalid())?
    } else {
        let file = match std::fs::File::open(dir.join(LISTEN_FILE)) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let mut value = String::new();
        file.take(129).read_to_string(&mut value)?;
        if value.len() > 128 {
            return Err(invalid());
        }
        let line = value.strip_prefix('\u{feff}').unwrap_or(&value);
        line.strip_suffix("\r\n")
            .or_else(|| line.strip_suffix('\n'))
            .unwrap_or(line)
            .to_owned()
    };
    parse_address(&input, base).map(Some).ok_or_else(invalid)
}

impl Endpoint {
    pub(super) fn configured(dir: &Path, base: u16, cert: &[u8], key: &[u8]) -> Option<Self> {
        let address = match listen_address(dir, base, std::env::var_os("FLASHLINK_QUIC_LISTEN")) {
            Ok(address) => address?,
            Err(_) => {
                note(dir, "QUIC 直连未启用 (invalid_endpoint)");
                return None;
            }
        };
        let identity = TunnelIdentity::from_pem(cert, key).ok()?;
        Some(Self {
            address,
            base,
            identity,
        })
    }

    pub(super) fn reserve(&self, dir: &Path) -> Option<Reservation> {
        if UdpSocket::bind((WAN_SOURCE, 0)).is_err() {
            note(dir, "QUIC 直连端点暂不可用 (wan_source)");
            return None;
        }
        Reservation::bind(self.address)
            .map_err(|_| {
                note(dir, "QUIC 直连端点暂不可用 (local_bind)");
            })
            .ok()
    }

    pub(super) fn start(
        &self,
        reserved: Reservation,
        signer: &Identity,
        offer: &Envelope,
        controls: &SessionControls,
        trace: Trace,
    ) -> Result<(Session, Envelope), TunnelError> {
        let address = reserved
            .socket
            .local_addr()
            .map_err(|_| TunnelError::Local)?;
        if address != self.address {
            return Err(TunnelError::Binding);
        }
        let data = PairedSession::answer_data(offer, address, self.base)?;
        let answer = signer
            .sign("answer", signer.id(), &offer.client, &offer.session, &data)
            .map_err(|_| TunnelError::Identity)?;
        let binding = PairedSession::verify(offer, &answer, &offer.session)?;
        // The supervisor checked its latest roster and replay cache. Re-read
        // the owner immediately before creating a new control listener.
        if !controls.paired_clients().enabled().is_ok_and(|clients| {
            clients
                .iter()
                .any(|cert| fingerprint(cert.as_ref()) == offer.client)
        }) {
            return Err(TunnelError::Revoked);
        }
        let owner = parse_fingerprint(&offer.client).map_err(|_| TunnelError::Identity)?;
        let listener = controls.listen(owner).map_err(|_| TunnelError::Local)?;
        let config = HostBridgeConfig {
            base_port: self.base,
            sidecar_port: listener.port().map_err(|_| TunnelError::Local)?,
            bind_addr: address,
            expected_client_fingerprint: offer.client.clone(),
            tuning: TransportTuning {
                host_loopback_source: WAN_SOURCE,
                require_host_loopback_source: true,
                ..Default::default()
            },
        };
        let (permit, authorized) = watch::channel(true);
        let host = reserved.runtime.block_on(HostBridge::start_bound(
            &self.identity,
            config,
            reserved.socket,
            binding.with_admission_deadline(Instant::now() + ADMISSION_LIMIT),
            authorized,
        ))?;
        trace.record("answer_generated");
        let session = Session {
            trace,
            client: offer.client.clone(),
            purpose: BridgePurpose::Paired,
            drain_until: None,
            listener,
            backend: Backend::Direct(Box::new(Bridge {
                host,
                permit,
                runtime: reserved.runtime,
                reported: false,
            })),
            answered: false,
            posting: true,
            next_post: Instant::now(),
            answer: Some(data),
        };
        Ok((session, answer))
    }
}

// This reservation stays on the supervisor, never on a detached HTTP thread.
// Its runtime belongs to just this socket so Quinn's draining tasks cannot hold
// the port after cancellation, revocation or host shutdown.
pub(super) struct Reservation {
    socket: UdpSocket,
    runtime: Runtime,
}

impl Reservation {
    fn bind(address: SocketAddr) -> io::Result<Self> {
        let socket = UdpSocket::bind(address)?;
        let tuning = TransportTuning::default();
        let sock = socket2::SockRef::from(&socket);
        let _ = sock.set_recv_buffer_size(tuning.loopback_udp_buf_size);
        let _ = sock.set_send_buffer_size(tuning.loopback_udp_buf_size);
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("FlashLink QUIC")
            .enable_all()
            .build()?;
        Ok(Self { socket, runtime })
    }
}

pub(super) struct Bridge {
    host: HostBridge,
    permit: watch::Sender<bool>,
    runtime: Runtime,
    reported: bool,
}

impl Bridge {
    pub(super) fn ready(&self) -> bool {
        self.host.is_ready()
    }

    fn report_ready(&mut self, trace: &Trace) {
        if !self.reported {
            trace.record("bridge_ready path=direct_udp transport=quic-v2 fallback=none");
            self.reported = true;
        }
    }

    pub(super) fn update(&mut self, trace: &Trace) -> Option<&'static str> {
        if self.ready() {
            self.report_ready(trace);
        }
        if !self.host.is_closed() {
            return None;
        }
        if let Some(reason) = self.host.failure() {
            trace.record(&format!("direct_failed reason={reason:?}"));
        }
        Some("bridge_ended")
    }

    pub(super) fn revoke(&self) {
        let _ = self.permit.send(false);
    }

    pub(super) fn cancel(&self) {
        // A roster change must reach the peer as revocation, not cancellation.
        if *self.permit.borrow() {
            self.host.cancel();
        }
    }

    pub(super) fn stop(&mut self, trace: &Trace) {
        if self.ready() {
            self.report_ready(trace);
        }
        self.cancel();
        self.runtime.block_on(self.host.wait_closed());
        let snapshot = self.host.telemetry();
        // An admitted short request may finish between two supervisor ticks.
        if self.reported
            || snapshot.tcp_streams_opened > 0
            || [&snapshot.video, &snapshot.audio, &snapshot.control]
                .iter()
                .any(|r| r.sent_packets > 0 || r.recv_packets > 0)
        {
            self.report_ready(trace);
            trace.record(&stats(&snapshot));
        }
    }
}

fn stats(s: &TelemetrySnapshot) -> String {
    format!(
        "quic_stats tcp_streams={} video_tx={} video_rx={} audio_tx={} audio_rx={} control_tx={} control_rx={}",
        s.tcp_streams_opened, s.video.sent_packets, s.video.recv_packets,
        s.audio.sent_packets, s.audio.recv_packets, s.control.sent_packets, s.control.recv_packets,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_concrete_signable_udp_addresses_can_enable_presence() {
        for address in [
            "",
            "localhost:1234",
            "0.0.0.0:1234",
            "[::]:1234",
            "127.0.0.1:0",
            "224.0.0.1:1234",
            "[ff02::1]:1234",
            "255.255.255.255:1234",
            "[::ffff:127.0.0.1]:1234",
            "[fe80::1%3]:1234",
        ] {
            assert_eq!(parse_address(address, 47989), None, "{address}");
        }
        assert_eq!(parse_address("127.0.0.1:1234", 0), None);
        for address in ["127.0.0.1:1234", "[::1]:1234"] {
            assert_eq!(parse_address(address, 47989), address.parse().ok());
        }
    }

    #[test]
    fn listen_file_is_optional_bounded_and_does_not_override_the_environment() {
        use std::fs;

        let dir =
            std::env::temp_dir().join(format!("flashlink-quic-config-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let config = dir.join(LISTEN_FILE);
        let load = |value: Option<&str>| listen_address(&dir, 47989, value.map(OsString::from));
        assert_eq!(load(None).unwrap(), None);
        fs::write(&config, "\u{feff}192.0.2.1:44330\r\n").unwrap();
        assert_eq!(
            load(None).unwrap(),
            Some("192.0.2.1:44330".parse().unwrap())
        );
        assert_eq!(
            load(Some("[::1]:44331")).unwrap(),
            Some("[::1]:44331".parse().unwrap())
        );
        for explicit in ["", "0.0.0.0:44330", "localhost:44330"] {
            assert!(load(Some(explicit)).is_err());
        }
        for invalid in [
            "",
            "127.0.0.1:44330\n\n",
            "127.0.0.1:1\n127.0.0.1:2",
            &"x".repeat(129),
        ] {
            fs::write(&config, invalid).unwrap();
            assert!(load(None).is_err());
        }
        assert!(load(Some("127.0.0.1:44330")).unwrap().is_some());
        fs::remove_file(config).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn failed_reservation_does_not_share_or_retain_the_socket() {
        let first = Reservation::bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = first.socket.local_addr().unwrap();
        assert!(Reservation::bind(addr).is_err());
        drop(first);
        UdpSocket::bind(addr).unwrap();
    }

    #[test]
    fn statistics_are_separate_per_route_and_exclude_addresses() {
        let mut snapshot = flashlink_wan_tunnel::telemetry::Telemetry::default().snapshot(None);
        snapshot.video.sent_packets = 3;
        snapshot.audio.recv_packets = 2;
        snapshot.control.sent_packets = 1;
        assert_eq!(stats(&snapshot),
            "quic_stats tcp_streams=0 video_tx=3 video_rx=0 audio_tx=0 audio_rx=2 control_tx=1 control_rx=0");
    }
}
