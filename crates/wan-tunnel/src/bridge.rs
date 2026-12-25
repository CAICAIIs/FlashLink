// SPDX-License-Identifier: GPL-3.0-only
//! Event-driven QUIC tunnel bridges for FlashLink GameStream TCP + prioritized UDP forwarding.

use crate::auth::{
    build_bound_client_config, build_bound_server_config, build_client_config, build_server_config,
    Identity,
};
use crate::binding::{check_authorization, PairedSession, TunnelError, REJECT_BINDING, REVOKED};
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

/// One nominated datagram path. The adapter retains the ICE agent, its UDP
/// socket and consent checks until Quinn releases it. It must reject sends to
/// other destinations and stop on loss of consent or a change of selected pair.
pub trait NominatedIce: quinn::AsyncUdpSocket {
    /// The address the remote peer checks. A mapped candidate can differ
    /// from the local bind address of the underlying ICE socket.
    fn advertised_addr(&self) -> io::Result<SocketAddr> {
        self.local_addr()
    }

    fn peer_addr(&self) -> io::Result<SocketAddr>;
}

// The direct ICE experiment has no path MTU feedback from the native agent.
// Cap both QUIC's transmit budget and what it tells the peer it can receive.
fn ice_config(tuning: &mut TransportTuning) -> quinn::EndpointConfig {
    tuning.initial_mtu = 1200;
    tuning.min_mtu = 1200;
    tuning.enable_mtu_discovery = false;
    let mut config = quinn::EndpointConfig::default();
    config.max_udp_payload_size(1200).expect("QUIC minimum");
    config
}

fn check_ice_path(path: &dyn NominatedIce, bind: SocketAddr) -> Result<SocketAddr, TunnelError> {
    let local = path.local_addr().map_err(|_| TunnelError::Local)?;
    let peer = path.peer_addr().map_err(|_| TunnelError::Network)?;
    let valid_local = if peer.ip().is_loopback() {
        local.ip() == Ipv4Addr::LOCALHOST && local.port() != 0
    } else {
        crate::ice_signaling::valid_candidate(local) && local.is_ipv4() == peer.is_ipv4()
    };
    if local != bind || !valid_local || peer == local {
        return Err(TunnelError::Binding);
    }
    Ok(peer)
}

#[derive(Clone, Debug)]
struct QueuedDatagram {
    enqueued_at: Instant,
    packet: Bytes,
}

impl QueuedDatagram {
    fn new(route: UdpRoute, data: &[u8]) -> Self {
        let mut packet = BytesMut::with_capacity(data.len() + 1);
        packet.put_u8(route as u8);
        packet.put_slice(data);
        Self {
            enqueued_at: Instant::now(),
            packet: packet.freeze(),
        }
    }
}

struct PriorityQueues {
    control_tx: mpsc::Sender<QueuedDatagram>,
    audio_tx: mpsc::Sender<QueuedDatagram>,
    video_tx: broadcast::Sender<QueuedDatagram>,
    control_rx: mpsc::Receiver<QueuedDatagram>,
    audio_rx: mpsc::Receiver<QueuedDatagram>,
    video_rx: broadcast::Receiver<QueuedDatagram>,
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
    // The host already selected the source for this room. Changing it
    // independently here could expose a pairing-only Sunshine endpoint.
    sock.bind(SocketAddr::V4(SocketAddrV4::new(preferred_src, 0)))?;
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
    rx: &mut broadcast::Receiver<QueuedDatagram>,
    telemetry: &Telemetry,
) -> Option<QueuedDatagram> {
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
    // Tokio timers can fire a tick late. Recheck before every send poll,
    // including after a pacing wait or a full Quinn FIFO wakes us up.
    let mut send = std::pin::pin!(send);
    tokio::select! {
        biased;
        _ = tokio::time::sleep(remaining) => None,
        result = std::future::poll_fn(|cx| {
            if enqueued_at.elapsed() >= max_age {
                std::task::Poll::Ready(None)
            } else {
                send.as_mut().poll(cx).map(Some)
            }
        }) => result,
    }
}

/// Wait for actual Quinn capacity instead of polling an artificial low watermark.
/// A preempted send keeps its Bytes here. Quinn enqueues only on a successful poll.
fn spawn_datagram_tx_scheduler(
    conn: quinn::Connection,
    mut control_rx: mpsc::Receiver<QueuedDatagram>,
    mut audio_rx: mpsc::Receiver<QueuedDatagram>,
    mut video_rx: broadcast::Receiver<QueuedDatagram>,
    tuning: TransportTuning,
    telemetry: Arc<Telemetry>,
    mut shutdown: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        #[cfg(windows)]
        let _timer = crate::timer::TimerPeriod::request();
        let mut pacer = crate::pacing::VideoPacer::new(Instant::now());
        let mut control: Option<QueuedDatagram> = None;
        let mut audio: Option<QueuedDatagram> = None;
        let mut video: Option<QueuedDatagram> = None;
        loop {
            let pending = control
                .as_ref()
                .map(|p| (UdpRoute::Control, p))
                .or_else(|| audio.as_ref().map(|p| (UdpRoute::Audio, p)))
                .or_else(|| video.as_ref().map(|v| (UdpRoute::Video, v)));

            tokio::select! {
                biased;
                _ = shutdown.changed() => break,
                pkt = control_rx.recv(), if control.is_none() => {
                    let Some(pkt) = pkt else { break };
                    telemetry.control.observe_depth(1 + control_rx.len());
                    control = Some(pkt);
                }
                pkt = audio_rx.recv(), if control.is_none() && audio.is_none() => {
                    let Some(pkt) = pkt else { break };
                    telemetry.audio.observe_depth(1 + audio_rx.len());
                    audio = Some(pkt);
                }
                pkt = next_video(&mut video_rx, &telemetry), if pending.is_none() => {
                    let Some(pkt) = pkt else { break };
                    telemetry.video.observe_depth(1 + video_rx.len());
                    video = Some(pkt);
                }
                result = async {
                    let (route, item) = pending.unwrap();
                    let packet = &item.packet;
                    let send = conn.send_datagram_wait(packet.clone());
                    if route == UdpRoute::Video {
                        let budget = pacer.queue_age(tuning.video_max_queue_age, Instant::now());
                        before_expiry(item.enqueued_at, budget, async {
                            pacer.ready().await;
                            send.await
                        }).await
                    } else {
                        Some(send.await)
                    }
                }, if pending.is_some() => {
                    let (route, item) = pending.unwrap();
                    let packet = &item.packet;
                    let counters = telemetry.route(route);
                    match result {
                        Some(Ok(())) => {
                            counters.observe_wait(item.enqueued_at.elapsed());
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
    local_addr: SocketAddr,
    loopback_source: Ipv4Addr,
    telemetry: Arc<Telemetry>,
    active_conn: Arc<RwLock<Option<quinn::Connection>>>,
    shutdown_tx: watch::Sender<bool>,
    ended_rx: watch::Receiver<Option<Result<(), TunnelError>>>,
    task: JoinHandle<()>,
}

impl HostBridge {
    /// Start the host QUIC server endpoint and bind local UDP forwarders.
    pub async fn start(identity: &Identity, config: HostBridgeConfig) -> io::Result<Self> {
        let server_config = build_server_config(
            identity,
            &config.expected_client_fingerprint,
            &config.tuning,
        )?;
        let udp_sock =
            create_quic_udp_socket(config.bind_addr, config.tuning.loopback_udp_buf_size)?;
        Self::listen(config, server_config, udp_sock, None).await
    }

    /// Experimental direct-UDP entry. The caller has authorized this client and
    /// reserved the socket before signing its actual address. Keep the permit
    /// sender alive; any update (including a rapid revoke/re-enable) ends this lease.
    pub async fn start_bound(
        identity: &Identity,
        config: HostBridgeConfig,
        socket: std::net::UdpSocket,
        session: PairedSession,
        authorized: watch::Receiver<bool>,
    ) -> Result<Self, TunnelError> {
        check_authorization(&authorized)?;
        if socket.local_addr().map_err(|_| TunnelError::Local)? != config.bind_addr {
            return Err(TunnelError::Binding);
        }
        session.check(
            identity.fingerprint(),
            &config.expected_client_fingerprint,
            config.bind_addr,
            Some(config.base_port),
        )?;
        socket
            .set_nonblocking(true)
            .map_err(|_| TunnelError::Local)?;
        let server = build_bound_server_config(
            identity,
            &config.expected_client_fingerprint,
            &config.tuning,
        )
        .map_err(|_| TunnelError::Identity)?;
        Self::listen(
            config,
            server,
            socket,
            Some(Admission {
                session,
                authorized,
            }),
        )
        .await
        .map_err(|_| TunnelError::Local)
    }

    /// Nominated ICE entry. No direct-UDP registration or fallback is available
    /// here. The signed description and nominated peer must agree.
    pub async fn start_ice(
        identity: &Identity,
        mut config: HostBridgeConfig,
        path: Arc<dyn NominatedIce>,
        session: PairedSession,
        authorized: watch::Receiver<bool>,
    ) -> Result<Self, TunnelError> {
        check_authorization(&authorized)?;
        let peer = check_ice_path(path.as_ref(), config.bind_addr)?;
        session.check_ice(
            identity.fingerprint(),
            &config.expected_client_fingerprint,
            path.advertised_addr().map_err(|_| TunnelError::Network)?,
            peer,
            Some(config.base_port),
        )?;
        let endpoint_config = ice_config(&mut config.tuning);
        let mut server = build_bound_server_config(
            identity,
            &config.expected_client_fingerprint,
            &config.tuning,
        )
        .map_err(|_| TunnelError::Identity)?;
        server.migration(false);
        let endpoint = quinn::Endpoint::new_with_abstract_socket(
            endpoint_config,
            Some(server),
            path,
            Arc::new(quinn::TokioRuntime),
        )
        .map_err(|_| TunnelError::Local)?;
        Self::serve(
            config,
            endpoint,
            Some(Admission {
                session,
                authorized,
            }),
        )
        .await
        .map_err(|_| TunnelError::Local)
    }

    async fn listen(
        config: HostBridgeConfig,
        server_config: quinn::ServerConfig,
        udp_sock: std::net::UdpSocket,
        admission: Option<Admission>,
    ) -> io::Result<Self> {
        let endpoint = quinn::Endpoint::new(
            quinn::EndpointConfig::default(),
            Some(server_config),
            udp_sock,
            Arc::new(quinn::TokioRuntime),
        )?;
        Self::serve(config, endpoint, admission).await
    }

    async fn serve(
        config: HostBridgeConfig,
        endpoint: quinn::Endpoint,
        admission: Option<Admission>,
    ) -> io::Result<Self> {
        validate_base_port(config.base_port)?;
        if config.sidecar_port == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "sidecar_port must be non-zero",
            ));
        }
        let local_addr = endpoint.local_addr()?;
        let (udp_routes, loopback_source) = bind_host_udp_routes(
            config.base_port,
            config.tuning.host_loopback_source,
            config.tuning.loopback_udp_buf_size,
        )
        .await?;
        if config.tuning.require_host_loopback_source
            && loopback_source != config.tuning.host_loopback_source
        {
            return Err(io::ErrorKind::AddrNotAvailable.into());
        }

        let telemetry = Arc::new(Telemetry::default());
        let active_conn = Arc::new(RwLock::new(None));
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (ended_tx, ended_rx) = watch::channel(None);
        let worker = HostWorker {
            endpoint,
            udp_routes,
            loopback_source,
            config,
            telemetry: telemetry.clone(),
            active_conn: active_conn.clone(),
            admission,
        };
        let task = tokio::spawn(async move {
            let drain = worker.admission.is_some().then(|| worker.endpoint.clone());
            let result = run_host_loop(worker, shutdown_rx).await;
            if let Some(endpoint) = drain {
                // The paired supervisor owns a runtime per room. Let Quinn
                // transmit the close reason (especially revocation) before
                // wait_closed allows that runtime to be dropped. Forwarding
                // and local listeners have already stopped at this point.
                let _ =
                    tokio::time::timeout(Duration::from_millis(500), endpoint.wait_idle()).await;
            }
            let _ = ended_tx.send(Some(result));
        });

        Ok(Self {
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
        self.ended_rx.borrow().is_some()
    }

    /// True only while an admitted peer has an open connection. A bound UDP
    /// socket or a completed TLS handshake alone does not make a session ready.
    pub fn is_ready(&self) -> bool {
        self.active_conn
            .read()
            .expect("conn lock poisoned")
            .as_ref()
            .is_some_and(|conn| conn.close_reason().is_none())
    }

    /// Admission failure or revocation, if the host has stopped for that reason.
    pub fn failure(&self) -> Option<TunnelError> {
        self.ended_rx.borrow().and_then(Result::err)
    }

    /// Wait until the single host session has terminated and cleaned up its resources.
    pub async fn wait_closed(&self) {
        let _ = self.ended_rx.clone().wait_for(Option::is_some).await;
    }

    pub fn telemetry(&self) -> TelemetrySnapshot {
        let guard = self.active_conn.read().expect("conn lock poisoned");
        self.telemetry.snapshot(guard.as_ref())
    }

    /// Available after an admitted room ends, without retaining its socket.
    pub fn final_path(&self) -> Option<&crate::QuicSnapshot> {
        self.telemetry.final_path.get()
    }

    /// Interrupt setup or an active session without blocking the caller.
    pub fn cancel(&self) {
        let _ = self.shutdown_tx.send(true);
    }

    /// Gracefully stop the host bridge and close its QUIC endpoint.
    pub async fn shutdown(self) {
        self.cancel();
        let _ = self.task.await;
    }
}

struct Admission {
    session: PairedSession,
    authorized: watch::Receiver<bool>,
}

// The permit is scoped to this specific room, never to the whole device roster.
async fn revoked(admission: &mut Option<Admission>) {
    if let Some(admission) = admission {
        let _ = admission.authorized.changed().await;
    } else {
        std::future::pending::<()>().await;
    }
}

async fn accept_peer(endpoint: &quinn::Endpoint) -> Result<quinn::Connection, TunnelError> {
    loop {
        let incoming = endpoint.accept().await.ok_or(TunnelError::Closed)?;
        // A stranger who fails TLS must not consume a paired client's slot.
        if let Ok(Ok(conn)) = tokio::time::timeout(HANDSHAKE_TIMEOUT, incoming).await {
            return Ok(conn);
        }
    }
}

async fn admit_peer(
    endpoint: &quinn::Endpoint,
    admission: &mut Option<Admission>,
) -> Result<quinn::Connection, TunnelError> {
    let Some(room) = admission else {
        return accept_peer(endpoint).await;
    };
    check_authorization(&room.authorized)?;
    let conn = tokio::select! {
        biased;
        _ = room.authorized.changed() => return Err(TunnelError::Revoked),
        res = tokio::time::timeout(room.session.remaining()?, accept_peer(endpoint)) =>
            res.map_err(|_| TunnelError::Timeout)??,
    };
    let mut revocation = room.authorized.clone();
    let result = tokio::select! {
        biased;
        _ = revocation.changed() => Err(TunnelError::Revoked),
        _ = conn.read_datagram() => Err(TunnelError::Protocol),
        res = tokio::time::timeout(HANDSHAKE_TIMEOUT, room.session.bind_host(&conn, &room.authorized)) =>
            res.unwrap_or(Err(TunnelError::Timeout)),
    };
    if let Err(err) = result.and_then(|()| check_authorization(&room.authorized)) {
        let code = if err == TunnelError::Revoked {
            REVOKED
        } else {
            REJECT_BINDING
        };
        conn.close(code.into(), b"admission failed");
        return Err(err);
    }
    Ok(conn)
}

struct HostWorker {
    endpoint: quinn::Endpoint,
    udp_routes: [Arc<UdpSocket>; 3],
    loopback_source: Ipv4Addr,
    config: HostBridgeConfig,
    telemetry: Arc<Telemetry>,
    active_conn: Arc<RwLock<Option<quinn::Connection>>>,
    admission: Option<Admission>,
}

async fn run_host_loop(
    worker: HostWorker,
    mut shutdown: watch::Receiver<bool>,
) -> Result<(), TunnelError> {
    let HostWorker {
        endpoint,
        udp_routes,
        loopback_source,
        config,
        telemetry,
        active_conn,
        mut admission,
    } = worker;
    let conn = tokio::select! {
        biased;
        _ = shutdown.changed() => return Ok(()),
        res = admit_peer(&endpoint, &mut admission) => res?,
    };
    if admission.is_some() {
        // The only stream advertised during admission is BIND. Grant the
        // normal flow budget only after the transcript and permit match.
        conn.set_max_concurrent_bi_streams(config.tuning.streaming_bidi_limit());
    }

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

    // The benchmark protocol predates the authenticated BIND/READY exchange.
    if admission.is_none() {
        let ready = async {
            if let Ok(mut stream) = conn.open_uni().await {
                let _ = stream.write_all(&[WIRE_VERSION]).await;
                let _ = stream.finish();
            }
        };
        tokio::select! {
            _ = shutdown.changed() => conn.close(CLOSE_CODE_SHUTDOWN.into(), b"shutdown"),
            _ = ready => {}
        }
    }

    // Accept bidirectional QUIC streams for the 3 allowlisted TCP routes.
    let permits = Arc::new(Semaphore::new(config.tuning.max_tcp_flows));
    let mut flows = tokio::task::JoinSet::new();
    let mut outcome = Ok(());
    loop {
        tokio::select! {
            biased;
            _ = revoked(&mut admission) => {
                conn.close(REVOKED.into(), b"revoked");
                outcome = Err(TunnelError::Revoked);
                break;
            }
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
                    if route == TcpRoute::Session && send.set_priority(1).is_err() {
                        tel.tcp_streams_rejected.fetch_add(1, Ordering::Relaxed);
                        return;
                    }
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
    if let Some(path) = telemetry.snapshot(Some(&conn)).quic {
        let _ = telemetry.final_path.set(path);
    }
    *active_conn.write().expect("conn lock poisoned") = None;
    outcome
}

fn spawn_host_video_reader(
    socket: Arc<UdpSocket>,
    tx: broadcast::Sender<QueuedDatagram>,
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
                    let item = QueuedDatagram::new(UdpRoute::Video, &buf[..n]);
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
    tx: mpsc::Sender<QueuedDatagram>,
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
                    let item = QueuedDatagram::new(route, &buf[..n]);
                    if tx.try_send(item).is_err() {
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
    video_packet_size: Option<u16>,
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

        let connecting = endpoint
            .connect(config.remote_addr, SERVER_SNI)
            .map_err(|e| io::Error::other(format!("QUIC connect setup failed: {e}")))?;
        let connection = connecting.await.map_err(|error| {
            let kind = match TunnelError::from(error.clone()) {
                TunnelError::Identity => io::ErrorKind::PermissionDenied,
                TunnelError::Timeout => io::ErrorKind::TimedOut,
                _ => io::ErrorKind::Other,
            };
            io::Error::new(kind, error)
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

        Self::forward(config, endpoint, connection, None)
    }

    /// Connect using an authenticated direct-UDP transcript. Dropping this future
    /// cancels setup. No local player listener is opened before READY is verified.
    pub async fn connect_bound(
        identity: &Identity,
        config: ClientBridgeConfig,
        session: PairedSession,
    ) -> Result<Self, TunnelError> {
        Self::connect_paired(identity, config, session, false).await
    }

    /// As for connect_bound, but distinguish a completely unanswered Initial
    /// from a failed handshake. The caller decides whether to start a new room.
    pub async fn connect_bound_auto(
        identity: &Identity,
        config: ClientBridgeConfig,
        session: PairedSession,
    ) -> Result<Self, TunnelError> {
        Self::connect_paired(identity, config, session, true).await
    }

    /// From an already authenticated and nominated ICE pair.
    /// No new UDP socket, address resolution or first-flight fallback.
    pub async fn connect_ice(
        identity: &Identity,
        mut config: ClientBridgeConfig,
        path: Arc<dyn NominatedIce>,
        session: PairedSession,
    ) -> Result<Self, TunnelError> {
        let peer = check_ice_path(path.as_ref(), config.bind_addr)?;
        if peer != config.remote_addr {
            return Err(TunnelError::Binding);
        }
        session.check_ice(
            &config.expected_host_fingerprint,
            identity.fingerprint(),
            path.advertised_addr().map_err(|_| TunnelError::Network)?,
            peer,
            None,
        )?;
        validate_base_port(config.base_port).map_err(|_| TunnelError::Local)?;
        let endpoint_config = ice_config(&mut config.tuning);
        let client =
            build_bound_client_config(identity, &config.expected_host_fingerprint, &config.tuning)
                .map_err(|_| TunnelError::Identity)?;
        let endpoint = quinn::Endpoint::new_with_abstract_socket(
            endpoint_config,
            None,
            path,
            Arc::new(quinn::TokioRuntime),
        )
        .map_err(|_| TunnelError::Local)?;
        Self::finish_paired(config, session, client, endpoint, None).await
    }

    async fn connect_paired(
        identity: &Identity,
        config: ClientBridgeConfig,
        session: PairedSession,
        automatic: bool,
    ) -> Result<Self, TunnelError> {
        session.check(
            &config.expected_host_fingerprint,
            identity.fingerprint(),
            config.remote_addr,
            None,
        )?;
        validate_base_port(config.base_port).map_err(|_| TunnelError::Local)?;
        let client =
            build_bound_client_config(identity, &config.expected_host_fingerprint, &config.tuning)
                .map_err(|_| TunnelError::Identity)?;
        let socket = create_quic_udp_socket(config.bind_addr, config.tuning.loopback_udp_buf_size)
            .map_err(|_| TunnelError::Local)?;
        let runtime = Arc::new(quinn::TokioRuntime);
        let (endpoint, observation) = if automatic {
            let io = crate::first_flight::InitialSocket::new(socket, config.remote_addr)
                .map_err(|_| TunnelError::Local)?;
            let endpoint = quinn::Endpoint::new_with_abstract_socket(
                quinn::EndpointConfig::default(),
                None,
                io.clone(),
                runtime,
            );
            (endpoint, Some(io))
        } else {
            (
                quinn::Endpoint::new(quinn::EndpointConfig::default(), None, socket, runtime),
                None,
            )
        };
        let endpoint = endpoint.map_err(|_| TunnelError::Local)?;
        Self::finish_paired(config, session, client, endpoint, observation).await
    }

    async fn finish_paired(
        config: ClientBridgeConfig,
        session: PairedSession,
        client: quinn::ClientConfig,
        endpoint: quinn::Endpoint,
        observation: Option<Arc<crate::first_flight::InitialSocket>>,
    ) -> Result<Self, TunnelError> {
        let attempt = endpoint
            .connect_with(client, config.remote_addr, SERVER_SNI)
            .map_err(|_| TunnelError::Local)?;
        let handshake = tokio::time::timeout(HANDSHAKE_TIMEOUT, attempt);
        let connection = if let Some(io) = observation {
            tokio::select! {
                biased;
                result = handshake => result,
                true = io.unanswered() => {
                    session.remaining()?;
                    return Err(TunnelError::NoResponse);
                }
            }
        } else {
            handshake.await
        }
        .map_err(|_| TunnelError::Timeout)??;
        let size = tokio::time::timeout(
            HEADER_READ_TIMEOUT,
            session.bind_client(&connection, config.tuning.datagram_receive_buffer_size),
        )
        .await
        .map_err(|_| TunnelError::Timeout)??;
        Self::forward(config, endpoint, connection, Some(size)).map_err(|_| TunnelError::Local)
    }

    fn forward(
        config: ClientBridgeConfig,
        endpoint: quinn::Endpoint,
        connection: quinn::Connection,
        video_packet_size: Option<u16>,
    ) -> io::Result<Self> {
        let tcp_listeners = bind_client_tcp_listeners(config.base_port)?;
        let udp_routes =
            bind_client_udp_routes(config.base_port, config.tuning.loopback_udp_buf_size)?;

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
                            let item = QueuedDatagram::new(UdpRoute::Video, &buf[..n]);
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
                            let item = QueuedDatagram::new(route, &buf[..n]);
                            if tx.try_send(item).is_err() {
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
                                // Prefer the room's sidecar over HTTPS/RTSP backlog. Set
                                // priority on each send half before its first write.
                                if (route == TcpRoute::Session && send.set_priority(1).is_err())
                                    || send.write_all(&route.encode_header()).await.is_err()
                                {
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
            video_packet_size,
            telemetry,
            ended_rx,
        })
    }

    /// Player input before SDP encryption adjustment. Only paired sessions
    /// have an authenticated downlink budget (legacy peers retain 1024).
    pub fn video_packet_size(&self) -> Option<u16> {
        self.video_packet_size
    }

    pub fn connection(&self) -> &quinn::Connection {
        &self.connection
    }

    /// Distinguish a revoked session from local cancellation or remote shutdown.
    pub fn close_reason(&self) -> Option<TunnelError> {
        self.connection.close_reason().map(TunnelError::from)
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

    /// Interrupt a running session. Await wait_closed before reusing its ports.
    pub fn cancel(&self) {
        self.connection
            .close(CLOSE_CODE_SHUTDOWN.into(), b"shutdown");
    }

    /// Gracefully stop the client bridge and close its QUIC connection.
    pub async fn shutdown(self) {
        self.cancel();
        self.wait_closed().await;
        let _ = tokio::time::timeout(Duration::from_millis(500), self.endpoint.wait_idle()).await;
    }
}

impl Drop for ClientBridge {
    fn drop(&mut self) {
        // Workers keep Connection clones. Dropping our handle alone cannot
        // signal shutdown while an idle TCP flow is still alive.
        self.cancel();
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
                .send(QueuedDatagram {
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
