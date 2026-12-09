// SPDX-License-Identifier: GPL-3.0-only
//! Event-driven QUIC tunnel bridges for FlashLink GameStream TCP + prioritized UDP forwarding.

use crate::auth::{build_client_config, build_server_config, Identity};
use crate::config::{ClientBridgeConfig, HostBridgeConfig, TransportTuning};
use crate::protocol::{validate_base_port, TcpRoute, UdpRoute, MAX_UDP_DATAGRAM, WIRE_VERSION};
use crate::telemetry::{Telemetry, TelemetrySnapshot};
use bytes::{BufMut, Bytes, BytesMut};
use socket2::{Domain, Protocol, Socket, Type};
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::Ordering;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpSocket, TcpStream, UdpSocket};
use tokio::sync::{mpsc, watch, Semaphore};
use tokio::task::JoinHandle;

const SERVER_SNI: &str = "flashlink-host.invalid";
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(5);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const CLOSE_CODE_SHUTDOWN: u32 = 0;

struct QueuedVideo {
    enqueued_at: Instant,
    packet: Bytes,
}

struct PriorityQueues {
    control_tx: mpsc::Sender<Bytes>,
    audio_tx: mpsc::Sender<Bytes>,
    video_tx: mpsc::Sender<QueuedVideo>,
    control_rx: mpsc::Receiver<Bytes>,
    audio_rx: mpsc::Receiver<Bytes>,
    video_rx: mpsc::Receiver<QueuedVideo>,
}

impl PriorityQueues {
    fn new(tuning: &TransportTuning) -> Self {
        let (control_tx, control_rx) = mpsc::channel(tuning.control_queue_capacity.max(1));
        let (audio_tx, audio_rx) = mpsc::channel(tuning.audio_queue_capacity.max(1));
        let (video_tx, video_rx) = mpsc::channel(tuning.video_queue_capacity.max(1));
        Self {
            control_tx,
            audio_tx,
            video_tx,
            control_rx,
            audio_rx,
            video_rx,
        }
    }
}

fn create_loopback_udp(bind_addr: SocketAddrV4, buf_size: usize) -> io::Result<UdpSocket> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    let _ = sock.set_recv_buffer_size(buf_size);
    let _ = sock.set_send_buffer_size(buf_size);
    sock.set_nonblocking(true)?;
    sock.bind(&SocketAddr::V4(bind_addr).into())?;
    let std_sock: std::net::UdpSocket = sock.into();
    UdpSocket::from_std(std_sock)
}

fn create_host_loopback_udp(
    preferred_src: Ipv4Addr,
    buf_size: usize,
) -> io::Result<(UdpSocket, Ipv4Addr)> {
    match create_loopback_udp(SocketAddrV4::new(preferred_src, 0), buf_size) {
        Ok(s) => Ok((s, preferred_src)),
        Err(e) if e.kind() == io::ErrorKind::AddrNotAvailable && preferred_src != Ipv4Addr::LOCALHOST => {
            Ok((
                create_loopback_udp(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0), buf_size)?,
                Ipv4Addr::LOCALHOST,
            ))
        }
        Err(e) => Err(e),
    }
}

async fn bind_host_udp_routes(
    base_port: u16,
    preferred_src: Ipv4Addr,
    buf_size: usize,
) -> io::Result<([Arc<UdpSocket>; 3], Ipv4Addr)> {
    let mut sockets = Vec::with_capacity(3);
    let mut active_src = preferred_src;
    for route in UdpRoute::ALL {
        let (sock, bound_ip) = create_host_loopback_udp(active_src, buf_size)?;
        active_src = bound_ip;
        sock.connect(SocketAddrV4::new(Ipv4Addr::LOCALHOST, route.port(base_port)))
            .await?;
        sockets.push(Arc::new(sock));
    }
    Ok((
        sockets.try_into().expect("exactly 3 UDP routes"),
        active_src,
    ))
}

fn bind_client_udp_routes(base_port: u16, buf_size: usize) -> io::Result<[Arc<UdpSocket>; 3]> {
    let mut sockets = Vec::with_capacity(3);
    for route in UdpRoute::ALL {
        let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, route.port(base_port));
        sockets.push(Arc::new(create_loopback_udp(addr, buf_size)?));
    }
    Ok(sockets.try_into().expect("exactly 3 UDP routes"))
}

fn bind_client_tcp_listeners(base_port: u16) -> io::Result<[TcpListener; 3]> {
    let mut listeners = Vec::with_capacity(3);
    for route in TcpRoute::ALL {
        let sock = TcpSocket::new_v4()?;
        #[cfg(not(windows))]
        sock.set_reuseaddr(true)?;
        sock.bind(SocketAddr::V4(SocketAddrV4::new(
            Ipv4Addr::LOCALHOST,
            route.port(base_port),
        )))?;
        listeners.push(sock.listen(32)?);
    }
    Ok(listeners.try_into().expect("exactly 3 TCP routes"))
}

async fn connect_host_tcp(preferred_src: Ipv4Addr, target_port: u16) -> io::Result<TcpStream> {
    let target = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, target_port));
    let sock = TcpSocket::new_v4()?;
    if let Err(e) = sock.bind(SocketAddr::V4(SocketAddrV4::new(preferred_src, 0))) {
        if e.kind() == io::ErrorKind::AddrNotAvailable && preferred_src != Ipv4Addr::LOCALHOST {
            sock.bind(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)))?;
        } else {
            return Err(e);
        }
    }
    let stream = sock.connect(target).await?;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

fn create_quic_udp_socket(bind_addr: SocketAddr, buf_size: usize) -> io::Result<std::net::UdpSocket> {
    let domain = if bind_addr.is_ipv6() {
        Domain::IPV6
    } else {
        Domain::IPV4
    };
    let sock = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
    if bind_addr.is_ipv6() {
        let _ = sock.set_only_v6(false);
    }
    let _ = sock.set_recv_buffer_size(buf_size);
    let _ = sock.set_send_buffer_size(buf_size);
    sock.set_nonblocking(true)?;
    sock.bind(&bind_addr.into())?;
    Ok(sock.into())
}

/// Forward a QUIC bidirectional stream and a local TCP stream with proper half-close semantics.
/// Aborts promptly if the underlying QUIC connection closes.
async fn pump_tcp_stream(
    conn: &quinn::Connection,
    tcp: TcpStream,
    mut quic_send: quinn::SendStream,
    mut quic_recv: quinn::RecvStream,
) {
    let (mut tcp_read, mut tcp_write) = tcp.into_split();
    let to_quic = async {
        let _ = tokio::io::copy(&mut tcp_read, &mut quic_send).await;
        let _ = quic_send.finish();
    };
    let to_tcp = async {
        let _ = tokio::io::copy(&mut quic_recv, &mut tcp_write).await;
        let _ = tcp_write.shutdown().await;
    };
    tokio::select! {
        _ = async { tokio::join!(to_quic, to_tcp) } => {}
        _ = conn.closed() => {}
    }
}

fn try_send_datagram(
    conn: &quinn::Connection,
    route: UdpRoute,
    packet: Bytes,
    telemetry: &Telemetry,
) {
    let counters = telemetry.route(route);
    let payload_len = packet.len().saturating_sub(1) as u64;
    let max_size = conn.max_datagram_size().unwrap_or(0);
    if packet.len() > max_size {
        counters.dropped_oversize.fetch_add(1, Ordering::Relaxed);
        return;
    }
    // Check available QUIC datagram send-buffer space explicitly: quinn-proto's
    // `send_datagram` silently evicts older buffered datagrams without returning an
    // error when full, which could displace higher-priority Control/Audio packets.
    if conn.datagram_send_buffer_space() < packet.len() {
        counters.dropped_congestion.fetch_add(1, Ordering::Relaxed);
        return;
    }
    match conn.send_datagram(packet) {
        Ok(()) => {
            counters.sent_packets.fetch_add(1, Ordering::Relaxed);
            counters.sent_bytes.fetch_add(payload_len, Ordering::Relaxed);
        }
        Err(quinn::SendDatagramError::TooLarge) => {
            counters.dropped_oversize.fetch_add(1, Ordering::Relaxed);
        }
        Err(_) => {
            counters.dropped_congestion.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Spawn the strict-priority datagram transmission scheduler (`Control > Audio > Video`).
///
/// Because QUIC exposes a single internal datagram send FIFO, Video is only fed into
/// QUIC while QUIC's internal occupancy is below `video_send_buffer_watermark` (default 16 KiB).
/// Under congestion, stale video packets exceeding `video_max_queue_age` (default 40ms) are
/// dropped from the head so fresh frames always take precedence, while Control (+10) and
/// Audio (+11) bypass video gating using the remaining QUIC send-buffer headroom.
fn spawn_datagram_tx_scheduler(
    conn: quinn::Connection,
    mut control_rx: mpsc::Receiver<Bytes>,
    mut audio_rx: mpsc::Receiver<Bytes>,
    mut video_rx: mpsc::Receiver<QueuedVideo>,
    tuning: TransportTuning,
    telemetry: Arc<Telemetry>,
    mut shutdown: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut held_video: Option<QueuedVideo> = None;
        loop {
            // Drop expired held video packet immediately so stale frames never occupy QUIC.
            if let Some(ref queued) = held_video {
                if queued.enqueued_at.elapsed() > tuning.video_max_queue_age {
                    held_video = None;
                    telemetry
                        .video
                        .dropped_congestion
                        .fetch_add(1, Ordering::Relaxed);
                }
            }

            let quic_used = tuning
                .datagram_send_buffer_size
                .saturating_sub(conn.datagram_send_buffer_space());
            let video_ready = quic_used < tuning.video_send_buffer_watermark;

            if video_ready {
                if let Some(queued) = held_video.take() {
                    if let Ok(ctrl) = control_rx.try_recv() {
                        try_send_datagram(&conn, UdpRoute::Control, ctrl, &telemetry);
                        held_video = Some(queued);
                        continue;
                    }
                    if let Ok(aud) = audio_rx.try_recv() {
                        try_send_datagram(&conn, UdpRoute::Audio, aud, &telemetry);
                        held_video = Some(queued);
                        continue;
                    }
                    try_send_datagram(&conn, UdpRoute::Video, queued.packet, &telemetry);
                    continue;
                }
            }

            let video_gated = !video_ready && held_video.is_some();
            tokio::select! {
                biased;
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        break;
                    }
                }
                pkt = control_rx.recv() => match pkt {
                    Some(p) => try_send_datagram(&conn, UdpRoute::Control, p, &telemetry),
                    None => break,
                },
                pkt = audio_rx.recv() => match pkt {
                    Some(p) => try_send_datagram(&conn, UdpRoute::Audio, p, &telemetry),
                    None => break,
                },
                pkt = video_rx.recv(), if !video_gated => match pkt {
                    Some(queued) => {
                        if queued.enqueued_at.elapsed() > tuning.video_max_queue_age {
                            telemetry.video.dropped_congestion.fetch_add(1, Ordering::Relaxed);
                            continue;
                        }
                        let used = tuning
                            .datagram_send_buffer_size
                            .saturating_sub(conn.datagram_send_buffer_space());
                        if used < tuning.video_send_buffer_watermark {
                            try_send_datagram(&conn, UdpRoute::Video, queued.packet, &telemetry);
                        } else {
                            // Keep the newest video packet when gated, dropping any older held one.
                            if held_video.replace(queued).is_some() {
                                telemetry.video.dropped_congestion.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    }
                    None => break,
                },
                _ = tokio::time::sleep(Duration::from_micros(500)), if video_gated => {
                    // While gated, expire any head packet older than video_max_queue_age
                    // without discarding fresh packets belonging to the current frame burst.
                    if let Some(ref queued) = held_video {
                        if queued.enqueued_at.elapsed() > tuning.video_max_queue_age {
                            held_video = None;
                            telemetry.video.dropped_congestion.fetch_add(1, Ordering::Relaxed);
                            while let Ok(next) = video_rx.try_recv() {
                                if next.enqueued_at.elapsed() > tuning.video_max_queue_age {
                                    telemetry.video.dropped_congestion.fetch_add(1, Ordering::Relaxed);
                                } else {
                                    held_video = Some(next);
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
    })
}

/// Running host-side QUIC tunnel bridge accepting one paired client session.
pub struct HostBridge {
    endpoint: quinn::Endpoint,
    local_addr: SocketAddr,
    loopback_source: Ipv4Addr,
    telemetry: Arc<Telemetry>,
    active_conn: Arc<RwLock<Option<quinn::Connection>>>,
    shutdown_tx: watch::Sender<bool>,
    ended_rx: watch::Receiver<bool>,
    task: JoinHandle<()>,
}

impl HostBridge {
    /// Start the host QUIC server endpoint and bind local UDP forwarders.
    pub async fn start(identity: &Identity, config: HostBridgeConfig) -> io::Result<Self> {
        validate_base_port(config.base_port)?;
        if config.sidecar_port == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "sidecar_port must be non-zero",
            ));
        }
        let server_config = build_server_config(
            identity,
            &config.expected_client_fingerprint,
            &config.tuning,
        )?;
        let udp_sock = create_quic_udp_socket(config.bind_addr, config.tuning.loopback_udp_buf_size)?;
        let endpoint = quinn::Endpoint::new(
            quinn::EndpointConfig::default(),
            Some(server_config),
            udp_sock,
            Arc::new(quinn::TokioRuntime),
        )?;
        let local_addr = endpoint.local_addr()?;
        let (udp_routes, loopback_source) = bind_host_udp_routes(
            config.base_port,
            config.tuning.host_loopback_source,
            config.tuning.loopback_udp_buf_size,
        )
        .await?;

        let telemetry = Arc::new(Telemetry::default());
        let active_conn = Arc::new(RwLock::new(None));
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (ended_tx, ended_rx) = watch::channel(false);

        let ep = endpoint.clone();
        let tel = telemetry.clone();
        let conn_slot = active_conn.clone();
        let task = tokio::spawn(async move {
            run_host_loop(ep, udp_routes, loopback_source, config, tel, conn_slot, shutdown_rx).await;
            let _ = ended_tx.send(true);
        });

        Ok(Self {
            endpoint,
            local_addr,
            loopback_source,
            telemetry,
            active_conn,
            shutdown_tx,
            ended_rx,
            task,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn loopback_source(&self) -> Ipv4Addr {
        self.loopback_source
    }

    pub fn is_closed(&self) -> bool {
        *self.ended_rx.borrow()
    }

    /// Wait until the single host session has terminated and cleaned up its resources.
    pub async fn wait_closed(&self) {
        let mut rx = self.ended_rx.clone();
        while !*rx.borrow() {
            if rx.changed().await.is_err() {
                break;
            }
        }
    }

    pub fn telemetry(&self) -> TelemetrySnapshot {
        let guard = self.active_conn.read().expect("conn lock poisoned");
        self.telemetry.snapshot(guard.as_ref())
    }

    /// Gracefully stop the host bridge and close its QUIC endpoint.
    pub async fn shutdown(self) {
        let _ = self.shutdown_tx.send(true);
        self.endpoint.close(CLOSE_CODE_SHUTDOWN.into(), b"shutdown");
        let _ = self.task.await;
    }
}

async fn run_host_loop(
    endpoint: quinn::Endpoint,
    udp_routes: [Arc<UdpSocket>; 3],
    loopback_source: Ipv4Addr,
    config: HostBridgeConfig,
    telemetry: Arc<Telemetry>,
    active_conn: Arc<RwLock<Option<quinn::Connection>>>,
    mut shutdown: watch::Receiver<bool>,
) {
    // Accept the single authenticated peer connection for this session.
    // Guard each incoming handshake with both a timeout and shutdown cancellation so
    // an unresponsive or unauthorized peer cannot stall shutdown or starve the paired client.
    let conn = loop {
        let incoming = tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    return;
                }
                continue;
            }
            incoming = endpoint.accept() => {
                let Some(incoming) = incoming else { return; };
                incoming
            }
        };
        let handshake = tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    return;
                }
                continue;
            }
            res = tokio::time::timeout(HANDSHAKE_TIMEOUT, incoming) => res,
        };
        match handshake {
            Ok(Ok(conn)) => break conn,
            _ => continue,
        }
    };

    {
        let mut slot = active_conn.write().expect("conn lock poisoned");
        *slot = Some(conn.clone());
    }

    let queues = PriorityQueues::new(&config.tuning);
    let tx_handles = [
        spawn_host_video_reader(udp_routes[0].clone(), queues.video_tx, telemetry.clone(), shutdown.clone()),
        spawn_host_udp_reader(UdpRoute::Control, udp_routes[1].clone(), queues.control_tx, telemetry.clone(), shutdown.clone()),
        spawn_host_udp_reader(UdpRoute::Audio, udp_routes[2].clone(), queues.audio_tx, telemetry.clone(), shutdown.clone()),
    ];
    let sched_handle = spawn_datagram_tx_scheduler(
        conn.clone(),
        queues.control_rx,
        queues.audio_rx,
        queues.video_rx,
        config.tuning.clone(),
        telemetry.clone(),
        shutdown.clone(),
    );

    // Receive QUIC datagrams and immediately dispatch to local Sunshine UDP ports.
    let rx_conn = conn.clone();
    let rx_routes = udp_routes.clone();
    let rx_tel = telemetry.clone();
    let mut rx_shutdown = shutdown.clone();
    let rx_handle = tokio::spawn(async move {
        loop {
            tokio::select! {
                changed = rx_shutdown.changed() => {
                    if changed.is_err() || *rx_shutdown.borrow() {
                        break;
                    }
                }
                dgram = rx_conn.read_datagram() => {
                    let Ok(bytes) = dgram else { break; };
                    if bytes.len() < 2 || bytes.len() > MAX_UDP_DATAGRAM + 1 {
                        rx_tel.unknown_datagrams.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    let Some(route) = UdpRoute::from_wire(bytes[0]) else {
                        rx_tel.unknown_datagrams.fetch_add(1, Ordering::Relaxed);
                        continue;
                    };
                    let payload = &bytes[1..];
                    let counters = rx_tel.route(route);
                    counters.recv_packets.fetch_add(1, Ordering::Relaxed);
                    counters.recv_bytes.fetch_add(payload.len() as u64, Ordering::Relaxed);
                    let _ = rx_routes[route as usize].send(payload).await;
                }
            }
        }
    });

    // Signal session readiness to the authenticated client only after all UDP
    // forwarders are active. This piggybacks with QUIC HANDSHAKE_DONE so an
    // unauthorized client fails promptly inside ClientBridge::connect().
    if let Ok(mut ready) = conn.open_uni().await {
        let _ = ready.write_all(&[WIRE_VERSION]).await;
        let _ = ready.finish();
    }

    // Accept bidirectional QUIC streams for the 3 allowlisted TCP routes.
    let permits = Arc::new(Semaphore::new(config.tuning.max_tcp_flows));
    let mut flow_handles: Vec<JoinHandle<()>> = Vec::new();
    loop {
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
            accepted = conn.accept_bi() => {
                let Ok((send, mut recv)) = accepted else { break; };
                let Ok(permit) = permits.clone().try_acquire_owned() else {
                    telemetry.tcp_streams_rejected.fetch_add(1, Ordering::Relaxed);
                    drop(send);
                    drop(recv);
                    continue;
                };
                let flow_conn = conn.clone();
                let tel = telemetry.clone();
                let base_port = config.base_port;
                let sidecar_port = config.sidecar_port;
                flow_handles.push(tokio::spawn(async move {
                    let _permit = permit;
                    let mut header = [0u8; 2];
                    let read_res = tokio::time::timeout(HEADER_READ_TIMEOUT, recv.read_exact(&mut header)).await;
                    let Some(route) = read_res.ok().and_then(|r| r.ok()).and_then(|_| TcpRoute::decode_header(header)) else {
                        tel.tcp_streams_rejected.fetch_add(1, Ordering::Relaxed);
                        return;
                    };
                    let target_port = match route {
                        TcpRoute::Session => sidecar_port,
                        TcpRoute::Https | TcpRoute::Rtsp => route.port(base_port),
                    };
                    let Ok(tcp) = connect_host_tcp(loopback_source, target_port).await else {
                        tel.tcp_streams_rejected.fetch_add(1, Ordering::Relaxed);
                        return;
                    };
                    tel.tcp_streams_opened.fetch_add(1, Ordering::Relaxed);
                    tel.tcp_streams_active.fetch_add(1, Ordering::Relaxed);
                    pump_tcp_stream(&flow_conn, tcp, send, recv).await;
                    tel.tcp_streams_active.fetch_sub(1, Ordering::Relaxed);
                }));
                flow_handles.retain(|h| !h.is_finished());
            }
        }
    }

    conn.close(CLOSE_CODE_SHUTDOWN.into(), b"closed");
    {
        let mut slot = active_conn.write().expect("conn lock poisoned");
        *slot = None;
    }
    for h in tx_handles {
        h.abort();
    }
    sched_handle.abort();
    rx_handle.abort();
    for h in flow_handles {
        h.abort();
    }
}

fn spawn_host_video_reader(
    socket: Arc<UdpSocket>,
    tx: mpsc::Sender<QueuedVideo>,
    telemetry: Arc<Telemetry>,
    mut shutdown: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut buf = vec![0u8; MAX_UDP_DATAGRAM + 1];
        loop {
            tokio::select! {
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        break;
                    }
                }
                res = socket.recv(&mut buf) => {
                    let Ok(n) = res else { continue; };
                    if n == 0 || n > MAX_UDP_DATAGRAM {
                        continue;
                    }
                    let mut packet = BytesMut::with_capacity(n + 1);
                    packet.put_u8(UdpRoute::Video as u8);
                    packet.put_slice(&buf[..n]);
                    let item = QueuedVideo {
                        enqueued_at: Instant::now(),
                        packet: packet.freeze(),
                    };
                    if tx.try_send(item).is_err() {
                        telemetry.video.dropped_queue_full.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }
    })
}

fn spawn_host_udp_reader(
    route: UdpRoute,
    socket: Arc<UdpSocket>,
    tx: mpsc::Sender<Bytes>,
    telemetry: Arc<Telemetry>,
    mut shutdown: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut buf = vec![0u8; MAX_UDP_DATAGRAM + 1];
        loop {
            tokio::select! {
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        break;
                    }
                }
                res = socket.recv(&mut buf) => {
                    let Ok(n) = res else { continue; };
                    if n == 0 || n > MAX_UDP_DATAGRAM {
                        continue;
                    }
                    let mut packet = BytesMut::with_capacity(n + 1);
                    packet.put_u8(route as u8);
                    packet.put_slice(&buf[..n]);
                    if tx.try_send(packet.freeze()).is_err() {
                        telemetry.route(route).dropped_queue_full.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }
    })
}

/// Running client-side QUIC tunnel bridge exposing local loopback GameStream ports.
pub struct ClientBridge {
    endpoint: quinn::Endpoint,
    connection: quinn::Connection,
    telemetry: Arc<Telemetry>,
    shutdown_tx: watch::Sender<bool>,
    tasks: Vec<JoinHandle<()>>,
}

impl ClientBridge {
    /// Connect to the paired host over QUIC and bind local loopback TCP/UDP listeners.
    pub async fn connect(identity: &Identity, config: ClientBridgeConfig) -> io::Result<Self> {
        validate_base_port(config.base_port)?;
        let client_config = build_client_config(
            identity,
            &config.expected_host_fingerprint,
            &config.tuning,
        )?;
        let udp_sock = create_quic_udp_socket(config.bind_addr, config.tuning.loopback_udp_buf_size)?;
        let mut endpoint = quinn::Endpoint::new(
            quinn::EndpointConfig::default(),
            None,
            udp_sock,
            Arc::new(quinn::TokioRuntime),
        )?;
        endpoint.set_default_client_config(client_config);

        let tcp_listeners = bind_client_tcp_listeners(config.base_port)?;
        let udp_routes = bind_client_udp_routes(config.base_port, config.tuning.loopback_udp_buf_size)?;

        let connecting = endpoint
            .connect(config.remote_addr, SERVER_SNI)
            .map_err(|e| io::Error::other(format!("QUIC connect setup failed: {e}")))?;
        let connection = connecting
            .await
            .map_err(|e| io::Error::new(io::ErrorKind::ConnectionRefused, format!("QUIC handshake failed: {e}")))?;

        // Wait for the host's authenticated session-ready signal so a server-side
        // client-certificate rejection surfaces immediately here and host UDP/TCP
        // forwarders are guaranteed active before connect() returns.
        let mut ready_recv = tokio::time::timeout(HEADER_READ_TIMEOUT, connection.accept_uni())
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "timed out waiting for host readiness"))?
            .map_err(|e| io::Error::new(io::ErrorKind::PermissionDenied, format!("host rejected session: {e}")))?;
        let mut ready_ver = [0u8; 1];
        tokio::time::timeout(HEADER_READ_TIMEOUT, ready_recv.read_exact(&mut ready_ver))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "timed out reading host readiness"))?
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("invalid host readiness: {e}")))?;
        if ready_ver[0] != WIRE_VERSION {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unsupported tunnel wire version {}", ready_ver[0]),
            ));
        }

        let telemetry = Arc::new(Telemetry::default());
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let queues = PriorityQueues::new(&config.tuning);
        let peer_addrs: [Arc<RwLock<Option<SocketAddr>>>; 3] = [
            Arc::new(RwLock::new(None)),
            Arc::new(RwLock::new(None)),
            Arc::new(RwLock::new(None)),
        ];

        let mut tasks = Vec::new();

        // Spawn UDP readers for Video, Control, Audio.
        {
            let sock = udp_routes[UdpRoute::Video as usize].clone();
            let peer_slot = peer_addrs[UdpRoute::Video as usize].clone();
            let tel = telemetry.clone();
            let mut sd = shutdown_rx.clone();
            let video_tx = queues.video_tx;
            tasks.push(tokio::spawn(async move {
                let mut buf = vec![0u8; MAX_UDP_DATAGRAM + 1];
                loop {
                    tokio::select! {
                        changed = sd.changed() => {
                            if changed.is_err() || *sd.borrow() {
                                break;
                            }
                        }
                        res = sock.recv_from(&mut buf) => {
                            let Ok((n, origin)) = res else { continue; };
                            if n == 0 || n > MAX_UDP_DATAGRAM || origin.ip() != Ipv4Addr::LOCALHOST {
                                continue;
                            }
                            {
                                let mut slot = peer_slot.write().expect("peer addr lock poisoned");
                                *slot = Some(origin);
                            }
                            let mut packet = BytesMut::with_capacity(n + 1);
                            packet.put_u8(UdpRoute::Video as u8);
                            packet.put_slice(&buf[..n]);
                            let item = QueuedVideo {
                                enqueued_at: Instant::now(),
                                packet: packet.freeze(),
                            };
                            if video_tx.try_send(item).is_err() {
                                tel.video.dropped_queue_full.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    }
                }
            }));
        }
        for (route, tx) in [
            (UdpRoute::Control, queues.control_tx),
            (UdpRoute::Audio, queues.audio_tx),
        ] {
            let idx = route as usize;
            let sock = udp_routes[idx].clone();
            let peer_slot = peer_addrs[idx].clone();
            let tel = telemetry.clone();
            let mut sd = shutdown_rx.clone();
            tasks.push(tokio::spawn(async move {
                let mut buf = vec![0u8; MAX_UDP_DATAGRAM + 1];
                loop {
                    tokio::select! {
                        changed = sd.changed() => {
                            if changed.is_err() || *sd.borrow() {
                                break;
                            }
                        }
                        res = sock.recv_from(&mut buf) => {
                            let Ok((n, origin)) = res else { continue; };
                            if n == 0 || n > MAX_UDP_DATAGRAM || origin.ip() != Ipv4Addr::LOCALHOST {
                                continue;
                            }
                            {
                                let mut slot = peer_slot.write().expect("peer addr lock poisoned");
                                *slot = Some(origin);
                            }
                            let mut packet = BytesMut::with_capacity(n + 1);
                            packet.put_u8(route as u8);
                            packet.put_slice(&buf[..n]);
                            if tx.try_send(packet.freeze()).is_err() {
                                tel.route(route).dropped_queue_full.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    }
                }
            }));
        }

        // Strict-priority QUIC datagram TX scheduler.
        tasks.push(spawn_datagram_tx_scheduler(
            connection.clone(),
            queues.control_rx,
            queues.audio_rx,
            queues.video_rx,
            config.tuning.clone(),
            telemetry.clone(),
            shutdown_rx.clone(),
        ));

        // Event-driven QUIC datagram RX dispatcher.
        {
            let conn = connection.clone();
            let tel = telemetry.clone();
            let mut sd = shutdown_rx.clone();
            tasks.push(tokio::spawn(async move {
                loop {
                    tokio::select! {
                        changed = sd.changed() => {
                            if changed.is_err() || *sd.borrow() {
                                break;
                            }
                        }
                        dgram = conn.read_datagram() => {
                            let Ok(bytes) = dgram else { break; };
                            if bytes.len() < 2 || bytes.len() > MAX_UDP_DATAGRAM + 1 {
                                tel.unknown_datagrams.fetch_add(1, Ordering::Relaxed);
                                continue;
                            }
                            let Some(route) = UdpRoute::from_wire(bytes[0]) else {
                                tel.unknown_datagrams.fetch_add(1, Ordering::Relaxed);
                                continue;
                            };
                            let idx = route as usize;
                            let target = *peer_addrs[idx].read().expect("peer addr lock poisoned");
                            let payload = &bytes[1..];
                            let counters = tel.route(route);
                            counters.recv_packets.fetch_add(1, Ordering::Relaxed);
                            counters.recv_bytes.fetch_add(payload.len() as u64, Ordering::Relaxed);
                            if let Some(addr) = target {
                                let _ = udp_routes[idx].send_to(payload, addr).await;
                            }
                        }
                    }
                }
            }));
        }

        // Event-driven TCP accept loops for Session (-8), Https (-5), Rtsp (+21).
        let permits = Arc::new(Semaphore::new(config.tuning.max_tcp_flows));
        for (route, listener) in TcpRoute::ALL.into_iter().zip(tcp_listeners) {
            let conn = connection.clone();
            let permits = permits.clone();
            let tel = telemetry.clone();
            let mut sd = shutdown_rx.clone();
            tasks.push(tokio::spawn(async move {
                loop {
                    tokio::select! {
                        changed = sd.changed() => {
                            if changed.is_err() || *sd.borrow() {
                                break;
                            }
                        }
                        accepted = listener.accept() => {
                            let Ok((tcp, _peer)) = accepted else { break; };
                            let _ = tcp.set_nodelay(true);
                            let Ok(permit) = permits.clone().try_acquire_owned() else {
                                tel.tcp_streams_rejected.fetch_add(1, Ordering::Relaxed);
                                continue;
                            };
                            let conn = conn.clone();
                            let tel = tel.clone();
                            tokio::spawn(async move {
                                let _permit = permit;
                                let Ok((mut send, recv)) = conn.open_bi().await else {
                                    tel.tcp_streams_rejected.fetch_add(1, Ordering::Relaxed);
                                    return;
                                };
                                if send.write_all(&route.encode_header()).await.is_err() {
                                    tel.tcp_streams_rejected.fetch_add(1, Ordering::Relaxed);
                                    return;
                                }
                                tel.tcp_streams_opened.fetch_add(1, Ordering::Relaxed);
                                tel.tcp_streams_active.fetch_add(1, Ordering::Relaxed);
                                pump_tcp_stream(&conn, tcp, send, recv).await;
                                tel.tcp_streams_active.fetch_sub(1, Ordering::Relaxed);
                            });
                        }
                    }
                }
            }));
        }

        Ok(Self {
            endpoint,
            connection,
            telemetry,
            shutdown_tx,
            tasks,
        })
    }

    pub fn connection(&self) -> &quinn::Connection {
        &self.connection
    }

    pub fn is_closed(&self) -> bool {
        self.connection.close_reason().is_some()
    }

    pub fn telemetry(&self) -> TelemetrySnapshot {
        self.telemetry.snapshot(Some(&self.connection))
    }

    /// Gracefully stop the client bridge and close its QUIC connection.
    pub async fn shutdown(self) {
        let _ = self.shutdown_tx.send(true);
        self.connection.close(CLOSE_CODE_SHUTDOWN.into(), b"shutdown");
        for task in self.tasks {
            task.abort();
        }
        let _ = tokio::time::timeout(Duration::from_millis(500), self.endpoint.wait_idle()).await;
    }
}
