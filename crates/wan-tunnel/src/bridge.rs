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
use tokio::sync::{broadcast, mpsc, watch, Semaphore};
use tokio::task::JoinHandle;

const SERVER_SNI: &str = "flashlink-host.invalid";
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(5);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const CLOSE_CODE_SHUTDOWN: u32 = 0;

#[derive(Clone, Debug)]
struct QueuedVideo {
    enqueued_at: Instant,
    packet: Bytes,
}

struct PriorityQueues {
    control_tx: mpsc::Sender<Bytes>,
    audio_tx: mpsc::Sender<Bytes>,
    video_tx: broadcast::Sender<QueuedVideo>,
    control_rx: mpsc::Receiver<Bytes>,
    audio_rx: mpsc::Receiver<Bytes>,
    video_rx: broadcast::Receiver<QueuedVideo>,
}

impl PriorityQueues {
    fn new(tuning: &TransportTuning) -> Self {
        let (control_tx, control_rx) = mpsc::channel(tuning.control_queue_capacity.max(1));
        let (audio_tx, audio_rx) = mpsc::channel(tuning.audio_queue_capacity.max(1));
        let (video_tx, video_rx) = broadcast::channel(tuning.video_queue_capacity.max(1));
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
        Err(e)
            if e.kind() == io::ErrorKind::AddrNotAvailable
                && preferred_src != Ipv4Addr::LOCALHOST =>
        {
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
        sock.connect(SocketAddrV4::new(
            Ipv4Addr::LOCALHOST,
            route.port(base_port),
        ))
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

fn create_quic_udp_socket(
    bind_addr: SocketAddr,
    buf_size: usize,
) -> io::Result<std::net::UdpSocket> {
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

/// The task can be cancelled at any await point, including during session teardown.
struct ActiveTcpFlow<'a>(&'a Telemetry);

impl Drop for ActiveTcpFlow<'_> {
    fn drop(&mut self) {
        self.0.tcp_streams_active.fetch_sub(1, Ordering::Relaxed);
    }
}

/// A clean EOF half-closes only its destination. A reset ends both directions.
async fn pump_tcp_stream(
    conn: &quinn::Connection,
    telemetry: &Telemetry,
    mut tcp: TcpStream,
    mut quic_send: quinn::SendStream,
    mut quic_recv: quinn::RecvStream,
) {
    telemetry.tcp_streams_opened.fetch_add(1, Ordering::Relaxed);
    telemetry.tcp_streams_active.fetch_add(1, Ordering::Relaxed);
    let _active = ActiveTcpFlow(telemetry);

    // STOP_SENDING must wake an idle flow even when there is no next TCP write.
    // Ok(None) acknowledges a normal FIN and leaves the reverse copy running.
    let stopped = quic_send.stopped();
    let (mut tcp_read, mut tcp_write) = tcp.split();
    let failed = tokio::select! {
        _ = conn.closed() => return,
        Ok(Some(_)) = stopped => true,
        result = async {
            tokio::try_join!(
                async {
                    tokio::io::copy(&mut tcp_read, &mut quic_send).await?;
                    quic_send.shutdown().await
                },
                async {
                    tokio::io::copy(&mut quic_recv, &mut tcp_write).await?;
                    tcp_write.shutdown().await
                },
            )
        } => result.is_err(),
    };
    if failed {
        let stream_error = quinn::VarInt::from_u32(1);
        let _ = quic_send.reset(stream_error);
        let _ = quic_recv.stop(stream_error);
        // A truncated response must not look like a successful EOF to the TCP peer.
        let _ = socket2::SockRef::from(&tcp).set_linger(Some(Duration::ZERO));
    }
}

// A single receiver makes this broadcast channel a bounded, drop-oldest video ring.
// Count overwritten packets separately from those that aged out while waiting.
async fn next_video(
    rx: &mut broadcast::Receiver<QueuedVideo>,
    telemetry: &Telemetry,
) -> Option<QueuedVideo> {
    loop {
        match rx.recv().await {
            Ok(item) => return Some(item),
            Err(broadcast::error::RecvError::Lagged(n)) => {
                telemetry
                    .video
                    .dropped_queue_full
                    .fetch_add(n, Ordering::Relaxed);
            }
            Err(broadcast::error::RecvError::Closed) => return None,
        }
    }
}

async fn before_expiry<T>(
    enqueued_at: Instant,
    max_age: Duration,
    send: impl std::future::Future<Output = T>,
) -> Option<T> {
    let elapsed = enqueued_at.elapsed();
    if elapsed >= max_age {
        return None;
    }
    let remaining = max_age - elapsed;
    tokio::select! {
        biased;
        _ = tokio::time::sleep(remaining) => None,
        result = send => Some(result),
    }
}

/// Wait for actual Quinn capacity instead of polling an artificial low watermark.
/// A preempted send keeps its Bytes here. Quinn enqueues only on a successful poll.
fn spawn_datagram_tx_scheduler(
    conn: quinn::Connection,
    mut control_rx: mpsc::Receiver<Bytes>,
    mut audio_rx: mpsc::Receiver<Bytes>,
    mut video_rx: broadcast::Receiver<QueuedVideo>,
    tuning: TransportTuning,
    telemetry: Arc<Telemetry>,
    mut shutdown: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        #[cfg(windows)]
        let _timer = crate::timer::TimerPeriod::request();
        let mut pacer = crate::pacing::VideoPacer::new(Instant::now());
        let mut control: Option<Bytes> = None;
        let mut audio: Option<Bytes> = None;
        let mut video: Option<QueuedVideo> = None;
        loop {
            let pending = control
                .as_ref()
                .map(|p| (UdpRoute::Control, p))
                .or_else(|| audio.as_ref().map(|p| (UdpRoute::Audio, p)))
                .or_else(|| video.as_ref().map(|v| (UdpRoute::Video, &v.packet)));

            tokio::select! {
                biased;
                _ = shutdown.changed() => break,
                pkt = control_rx.recv(), if control.is_none() => {
                    let Some(pkt) = pkt else { break };
                    control = Some(pkt);
                }
                pkt = audio_rx.recv(), if control.is_none() && audio.is_none() => {
                    let Some(pkt) = pkt else { break };
                    audio = Some(pkt);
                }
                pkt = next_video(&mut video_rx, &telemetry), if pending.is_none() => {
                    let Some(pkt) = pkt else { break };
                    video = Some(pkt);
                }
                result = async {
                    let (route, packet) = pending.unwrap();
                    let send = conn.send_datagram_wait(packet.clone());
                    if route == UdpRoute::Video {
                        before_expiry(video.as_ref().unwrap().enqueued_at, tuning.video_max_queue_age, async {
                            pacer.ready().await;
                            send.await
                        }).await
                    } else {
                        Some(send.await)
                    }
                }, if pending.is_some() => {
                    let (route, packet) = pending.unwrap();
                    let counters = telemetry.route(route);
                    match result {
                        Some(Ok(())) => {
                            if route == UdpRoute::Video {
                                pacer.on_sent(&conn, packet.len());
                            }
                            counters.sent_packets.fetch_add(1, Ordering::Relaxed);
                            counters.sent_bytes.fetch_add((packet.len() - 1) as u64, Ordering::Relaxed);
                        }
                        None => { counters.dropped_expired.fetch_add(1, Ordering::Relaxed); }
                        Some(Err(quinn::SendDatagramError::TooLarge)) => {
                            counters.dropped_oversize.fetch_add(1, Ordering::Relaxed);
                        }
                        Some(Err(quinn::SendDatagramError::ConnectionLost(_))) => break,
                        Some(Err(_)) => { counters.dropped_congestion.fetch_add(1, Ordering::Relaxed); }
                    }
                    match route {
                        UdpRoute::Control => control = None,
                        UdpRoute::Audio => audio = None,
                        UdpRoute::Video => video = None,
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
        let udp_sock =
            create_quic_udp_socket(config.bind_addr, config.tuning.loopback_udp_buf_size)?;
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
            run_host_loop(
                ep,
                udp_routes,
                loopback_source,
                config,
                tel,
                conn_slot,
                shutdown_rx,
            )
            .await;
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
        spawn_host_video_reader(udp_routes[0].clone(), queues.video_tx, shutdown.clone()),
        spawn_host_udp_reader(
            UdpRoute::Control,
            udp_routes[1].clone(),
            queues.control_tx,
            telemetry.clone(),
            shutdown.clone(),
        ),
        spawn_host_udp_reader(
            UdpRoute::Audio,
            udp_routes[2].clone(),
            queues.audio_tx,
            telemetry.clone(),
            shutdown.clone(),
        ),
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
    let mut flows = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            _ = flows.join_next(), if !flows.is_empty() => {}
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
                flows.spawn(async move {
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
                    pump_tcp_stream(&flow_conn, &tel, tcp, send, recv).await;
                });
            }
        }
    }

    conn.close(CLOSE_CODE_SHUTDOWN.into(), b"closed");
    flows.shutdown().await;
    for task in tx_handles.into_iter().chain([sched_handle, rx_handle]) {
        task.abort();
        let _ = task.await;
    }
    *active_conn.write().expect("conn lock poisoned") = None;
}

fn spawn_host_video_reader(
    socket: Arc<UdpSocket>,
    tx: broadcast::Sender<QueuedVideo>,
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
                    if tx.send(item).is_err() {
                        break;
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
    ended_rx: watch::Receiver<bool>,
}

impl ClientBridge {
    /// Connect to the paired host over QUIC and bind local loopback TCP/UDP listeners.
    pub async fn connect(identity: &Identity, config: ClientBridgeConfig) -> io::Result<Self> {
        validate_base_port(config.base_port)?;
        let client_config =
            build_client_config(identity, &config.expected_host_fingerprint, &config.tuning)?;
        let udp_sock =
            create_quic_udp_socket(config.bind_addr, config.tuning.loopback_udp_buf_size)?;
        let mut endpoint = quinn::Endpoint::new(
            quinn::EndpointConfig::default(),
            None,
            udp_sock,
            Arc::new(quinn::TokioRuntime),
        )?;
        endpoint.set_default_client_config(client_config);

        let tcp_listeners = bind_client_tcp_listeners(config.base_port)?;
        let udp_routes =
            bind_client_udp_routes(config.base_port, config.tuning.loopback_udp_buf_size)?;

        let connecting = endpoint
            .connect(config.remote_addr, SERVER_SNI)
            .map_err(|e| io::Error::other(format!("QUIC connect setup failed: {e}")))?;
        let connection = connecting.await.map_err(|e| {
            io::Error::new(
                io::ErrorKind::ConnectionRefused,
                format!("QUIC handshake failed: {e}"),
            )
        })?;

        // Wait for the host's authenticated session-ready signal so a server-side
        // client-certificate rejection surfaces immediately here and host UDP/TCP
        // forwarders are guaranteed active before connect() returns.
        let mut ready_recv = tokio::time::timeout(HEADER_READ_TIMEOUT, connection.accept_uni())
            .await
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    "timed out waiting for host readiness",
                )
            })?
            .map_err(|e| {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("host rejected session: {e}"),
                )
            })?;
        let mut ready_ver = [0u8; 1];
        tokio::time::timeout(HEADER_READ_TIMEOUT, ready_recv.read_exact(&mut ready_ver))
            .await
            .map_err(|_| {
                io::Error::new(io::ErrorKind::TimedOut, "timed out reading host readiness")
            })?
            .map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid host readiness: {e}"),
                )
            })?;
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
                            if video_tx.send(item).is_err() {
                                break;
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
        let rx_task = {
            let conn = connection.clone();
            let tel = telemetry.clone();
            let mut sd = shutdown_rx.clone();
            tokio::spawn(async move {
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
            })
        };

        // Event-driven TCP accept loops for Session (-8), Https (-5), Rtsp (+21).
        let permits = Arc::new(Semaphore::new(config.tuning.max_tcp_flows));
        for (route, listener) in TcpRoute::ALL.into_iter().zip(tcp_listeners) {
            let conn = connection.clone();
            let permits = permits.clone();
            let tel = telemetry.clone();
            let mut sd = shutdown_rx.clone();
            tasks.push(tokio::spawn(async move {
                let mut flows = tokio::task::JoinSet::new();
                loop {
                    tokio::select! {
                        _ = flows.join_next(), if !flows.is_empty() => {}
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
                            flows.spawn(async move {
                                let _permit = permit;
                                let Ok((mut send, recv)) = conn.open_bi().await else {
                                    tel.tcp_streams_rejected.fetch_add(1, Ordering::Relaxed);
                                    return;
                                };
                                if send.write_all(&route.encode_header()).await.is_err() {
                                    tel.tcp_streams_rejected.fetch_add(1, Ordering::Relaxed);
                                    return;
                                }
                                pump_tcp_stream(&conn, &tel, tcp, send, recv).await;
                            });
                        }
                    }
                }
                flows.shutdown().await;
            }));
        }

        // Both remote closure and local cancellation must release the loopback
        // ports, even when the owner retains a closed bridge for diagnostics.
        let (ended_tx, ended_rx) = watch::channel(false);
        let conn = connection.clone();
        tokio::spawn(async move {
            conn.closed().await;
            let _ = shutdown_tx.send(true);
            // The dispatcher may be blocked in a loopback send_to().
            rx_task.abort();
            let _ = rx_task.await;
            for task in tasks {
                let _ = task.await;
            }
            let _ = ended_tx.send(true);
        });

        Ok(Self {
            endpoint,
            connection,
            telemetry,
            ended_rx,
        })
    }

    pub fn connection(&self) -> &quinn::Connection {
        &self.connection
    }

    /// True once the listeners, UDP routes and TCP flows have all been released.
    pub fn is_closed(&self) -> bool {
        *self.ended_rx.borrow()
    }

    /// Wait until the local GameStream ports can be reused for another session.
    pub async fn wait_closed(&self) {
        let _ = self.ended_rx.clone().wait_for(|closed| *closed).await;
    }

    pub fn telemetry(&self) -> TelemetrySnapshot {
        self.telemetry.snapshot(Some(&self.connection))
    }

    /// Gracefully stop the client bridge and close its QUIC connection.
    pub async fn shutdown(self) {
        self.connection
            .close(CLOSE_CODE_SHUTDOWN.into(), b"shutdown");
        self.wait_closed().await;
        let _ = tokio::time::timeout(Duration::from_millis(500), self.endpoint.wait_idle()).await;
    }
}

impl Drop for ClientBridge {
    fn drop(&mut self) {
        // Workers keep Connection clones. Dropping our handle alone cannot
        // signal shutdown while an idle TCP flow is still alive.
        self.connection
            .close(CLOSE_CODE_SHUTDOWN.into(), b"shutdown");
    }
}

#[cfg(test)]
mod video_tests {
    use super::*;

    #[tokio::test]
    async fn overload_discards_oldest_and_keeps_recent_video_in_order() {
        let tuning = TransportTuning {
            video_queue_capacity: 2,
            ..Default::default()
        };
        let mut queues = PriorityQueues::new(&tuning);
        let telemetry = Telemetry::default();
        for n in 0..5u8 {
            queues
                .video_tx
                .send(QueuedVideo {
                    enqueued_at: Instant::now(),
                    packet: Bytes::from(vec![n]),
                })
                .unwrap();
        }
        for expected in [3, 4] {
            let packet = next_video(&mut queues.video_rx, &telemetry).await.unwrap();
            assert_eq!(packet.packet[0], expected);
        }
        assert_eq!(telemetry.snapshot(None).video.dropped_queue_full, 3);
    }

    #[tokio::test]
    async fn expired_video_never_starts_a_send_and_blocked_sends_expire() {
        let max_age = Duration::from_millis(10);
        let stale = Instant::now() - max_age;
        let expired = before_expiry(stale, max_age, async { panic!("sent stale video") }).await;
        assert!(expired.is_none());
        let blocked = std::future::pending::<()>();
        assert_eq!(before_expiry(Instant::now(), max_age, blocked).await, None);
        assert_eq!(
            before_expiry(Instant::now(), Duration::from_secs(1), async { 1 }).await,
            Some(1)
        );
    }
}
