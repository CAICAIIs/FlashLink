// SPDX-License-Identifier: GPL-3.0-only
//! Opt-in fixed UDP endpoint and shared lifetime of paired QUIC rooms.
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
pub(super) const WAN_SOURCE: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 2);
pub(super) const LISTEN_FILE: &str = "quic-listen.txt";
// A new SDP from the same client doesn't prove it supersedes this room.
// Let the tunnel itself expire incomplete admissions, never a ready session.
const ADMISSION_LIMIT: Duration = Duration::from_secs(20);

pub(super) struct Endpoint {
    address: SocketAddr,
    base: u16,
    identity: TunnelIdentity,
    packet_override: bool,
}

// Sunshine can unilaterally shorten an SDP request. Preserve the old player
// size when the user sets a cap, so an increase cannot desync FEC recovery.
// Don't attempt to replace the engine's numeric parser or edit its profile.
pub(super) fn packet_override(dir: &Path) -> bool {
    let file = match std::fs::File::open(dir.join("flashlink-demo.conf")) {
        Ok(file) => file,
        Err(e) => return e.kind() != io::ErrorKind::NotFound,
    };
    let mut config = String::new();
    if file.take(65537).read_to_string(&mut config).is_err() || config.len() > 65536 {
        return true;
    }
    config.trim_start_matches('\u{feff}').lines().any(|line| {
        let entry = line.split('#').next().unwrap_or_default();
        entry
            .split_once('=')
            .is_some_and(|(key, value)| key.trim() == "packetsize" && value.trim() != "0")
    })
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
            packet_override: packet_override(dir),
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
        let listener = controls
            .listen_quic(owner)
            .map_err(|_| TunnelError::Local)?;
        let config = HostBridgeConfig {
            base_port: self.base,
            sidecar_port: listener.port().map_err(|_| TunnelError::Local)?,
            bind_addr: address,
            expected_client_fingerprint: offer.client.clone(),
            tuning: TransportTuning {
                host_loopback_source: WAN_SOURCE,
                require_host_loopback_source: true,
                ..TransportTuning::paired_streaming()
            },
        };
        let (permit, authorized) = watch::channel(true);
        let host = reserved.runtime.block_on(HostBridge::start_bound(
            &self.identity,
            config,
            reserved.socket,
            binding
                .with_host_packet_override(self.packet_override)
                .with_admission_deadline(Instant::now() + ADMISSION_LIMIT),
            authorized,
        ))?;
        trace.record("answer_generated");
        let session = Session {
            trace,
            client: offer.client.clone(),
            purpose: BridgePurpose::Paired,
            drain_until: None,
            listener,
            backend: Backend::Quic(Box::new(Bridge {
                state: State::Listening(host),
                path: QuicPath::Fixed,
                mapping: Some("unneeded"),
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
            .worker_threads(flashlink_wan_tunnel::runtime_worker_threads(2))
            .thread_name("FlashLink QUIC")
            .enable_all()
            .build()?;
        Ok(Self { socket, runtime })
    }
}

enum State {
    Listening(HostBridge),
    #[cfg(feature = "native-ice")]
    Gathering(super::ice::Pending),
    #[cfg(feature = "native-ice")]
    Ended,
}

#[derive(Clone, Copy)]
enum QuicPath {
    Fixed,
    #[cfg(feature = "native-ice")]
    Ice(super::ice::Mode),
}

impl QuicPath {
    fn details(self) -> (&'static str, bool) {
        match self {
            Self::Fixed => ("direct_udp", false),
            #[cfg(feature = "native-ice")]
            Self::Ice(super::ice::Mode::Direct) => ("ice_direct", false),
            #[cfg(feature = "native-ice")]
            Self::Ice(super::ice::Mode::PersonalTurn) => ("personal_turn", true),
        }
    }

    fn add_status(self, status: &mut super::Status, ready: bool, mapping: Option<&str>) {
        status.add_session(ready, self.details().1, mapping);
    }
}

pub(super) struct Bridge {
    state: State,
    path: QuicPath,
    mapping: Option<&'static str>,
    permit: watch::Sender<bool>,
    runtime: Runtime,
    reported: bool,
}

impl Bridge {
    #[cfg(feature = "native-ice")]
    pub(super) fn gathering(
        runtime: Runtime,
        permit: watch::Sender<bool>,
        pending: super::ice::Pending,
        mode: super::ice::Mode,
    ) -> Self {
        Self {
            runtime,
            permit,
            state: State::Gathering(pending),
            path: QuicPath::Ice(mode),
            mapping: (mode == super::ice::Mode::PersonalTurn).then_some("unneeded"),
            reported: false,
        }
    }

    pub(super) fn take_answer(&mut self) -> Option<String> {
        #[cfg(feature = "native-ice")]
        if let State::Gathering(pending) = &mut self.state {
            let (payload, mapping) = pending.data.try_recv().ok()?;
            self.mapping = Some(mapping);
            return Some(payload);
        }
        None
    }

    pub(super) fn signed(&mut self, _answer: &Envelope) {
        #[cfg(feature = "native-ice")]
        if let State::Gathering(pending) = &mut self.state {
            if let Some(sender) = pending.signed.take() {
                let _ = sender.send(_answer.clone());
            }
        }
    }

    fn host(&self) -> Option<&HostBridge> {
        match &self.state {
            State::Listening(host) => Some(host),
            #[cfg(feature = "native-ice")]
            State::Gathering(_) | State::Ended => None,
        }
    }

    pub(super) fn ready(&self) -> bool {
        self.host().is_some_and(HostBridge::is_ready)
    }

    pub(super) fn add_status(&self, status: &mut super::Status, ready: bool) {
        self.path.add_status(status, ready, self.mapping);
    }

    fn report_ready(&mut self, trace: &Trace) {
        if !self.reported {
            trace.record(&format!(
                "bridge_ready path={} transport=quic-v2 fallback=none",
                self.path.details().0
            ));
            if let Some(q) = self
                .host()
                .and_then(|host| host.telemetry().quic.or_else(|| host.final_path().cloned()))
            {
                trace.record(&format!(
                    "quic_limits mtu={} max_datagram={} max_udp_payload={}",
                    q.current_mtu,
                    q.max_datagram_size,
                    q.max_datagram_size.saturating_sub(1)
                ));
            }
            self.reported = true;
        }
    }

    pub(super) fn update(&mut self, trace: &Trace) -> Option<&'static str> {
        #[cfg(feature = "native-ice")]
        if let State::Gathering(pending) = &mut self.state {
            if !pending.task.is_finished() {
                return None;
            }
            match self
                .runtime
                .block_on(&mut pending.task)
                .unwrap_or(Err(TunnelError::Local))
            {
                Ok(host) => self.state = State::Listening(host),
                Err(error) => {
                    self.state = State::Ended;
                    trace.record(&format!("ice_start_failed reason={error:?}"));
                    return Some("bridge_ended");
                }
            }
        }
        if self.ready() {
            self.report_ready(trace);
        }
        let host = self.host()?;
        if !host.is_closed() {
            return None;
        }
        if let Some(reason) = host.failure() {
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
            match &self.state {
                State::Listening(host) => host.cancel(),
                #[cfg(feature = "native-ice")]
                State::Gathering(pending) => pending.task.abort(),
                #[cfg(feature = "native-ice")]
                State::Ended => (),
            }
        }
    }

    pub(super) fn stop(&mut self, trace: &Trace) {
        // The roster can be revoked between the task returning a live host
        // and the next supervisor tick. Drain that host's close packet too.
        #[cfg(feature = "native-ice")]
        if let State::Gathering(pending) = &mut self.state {
            pending.task.abort();
            let Ok(Ok(host)) = self.runtime.block_on(&mut pending.task) else {
                self.state = State::Ended;
                return;
            };
            self.state = State::Listening(host);
        }
        if self.ready() {
            self.report_ready(trace);
        }
        self.cancel();
        let Some(host) = self.host() else { return };
        self.runtime.block_on(host.wait_closed());
        let snapshot = host.telemetry();
        let final_path = host.final_path().cloned();
        // An admitted short request may finish between two supervisor ticks.
        if self.reported
            || final_path.is_some()
            || snapshot.tcp_streams_opened > 0
            || [&snapshot.video, &snapshot.audio, &snapshot.control]
                .iter()
                .any(|r| r.sent_packets > 0 || r.recv_packets > 0)
        {
            self.report_ready(trace);
            trace.record(&stats(&snapshot));
            if let Some(path) = &final_path {
                trace.record(&format!(
                    "quic_metrics {} control_peak={} audio_peak={} video_peak={} video_wait_us={} video_full={} video_expired={} video_oversize={} video_congestion={}",
                    snapshot.path_metrics(path),
                    snapshot.control.peak_queued_packets, snapshot.audio.peak_queued_packets,
                    snapshot.video.peak_queued_packets, snapshot.video.max_queue_wait_us,
                    snapshot.video.dropped_queue_full, snapshot.video.dropped_expired,
                    snapshot.video.dropped_oversize, snapshot.video.dropped_congestion,
                ));
            }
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

    #[cfg(feature = "native-ice")]
    #[test]
    fn only_ready_turn_sessions_are_counted_as_relayed() {
        use super::super::{ice::Mode, Registration, Status};
        let mut status = Status::new(Registration::Registered);
        let relay = QuicPath::Ice(Mode::PersonalTurn);
        assert_eq!(relay.details().0, "personal_turn");
        relay.add_status(&mut status, false, Some("unneeded"));
        QuicPath::Fixed.add_status(&mut status, true, Some("unneeded"));
        QuicPath::Ice(Mode::Direct).add_status(&mut status, true, Some("mapped"));
        assert_eq!(status.mapping, super::super::Mapping::Mapped);
        assert_eq!(
            (status.connecting, status.connected, status.relayed),
            (1, 2, 0)
        );
        relay.add_status(&mut status, true, Some("unneeded"));
        assert_eq!((status.connected, status.relayed), (3, 1));
    }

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
    fn manual_packet_cap_preserves_legacy_video_size() {
        let dir = std::env::temp_dir().join(format!("flashlink-quic-cap-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("flashlink-demo.conf");
        assert!(!packet_override(&dir));
        std::fs::write(&path, "# packetsize=1024\npacketsize = 0 # default\n").unwrap();
        assert!(!packet_override(&dir));
        for cap in ["1024", "\"1024\"", "0x400"] {
            std::fs::write(&path, format!("\u{feff}packetsize = {cap} # custom\r\n")).unwrap();
            assert!(packet_override(&dir));
        }
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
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
