// SPDX-License-Identifier: GPL-3.0-only
//! UDP ownership shared by the production adapter and the loopback-only lab.
use super::NominatedIce;
use quinn::udp::{RecvMeta, Transmit};
use quinn::{AsyncUdpSocket, UdpPoller};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::future::Future;
use std::io::{self, IoSliceMut};
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{ready, Context, Poll};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout, Sleep};

pub(super) const MTU: usize = 1200;

type Receive = unsafe extern "C" fn(*mut c_void, *const c_char, usize, *mut c_void);

#[cfg_attr(not(feature = "native-ice"), link(name = "ice_lab", kind = "static"))]
unsafe extern "C" {
    fn ice_lab_start_observed(
        receive: Receive,
        context: *mut c_void,
        offer: *const c_char,
        loopback: c_int,
        stun: *const c_char,
        port: u16,
        alternate: *const c_char,
        alternate_port: u16,
    ) -> *mut c_void;
    #[cfg(feature = "native-ice")]
    fn ice_lab_turn_start(
        receive: Receive,
        context: *mut c_void,
        server: *const c_char,
        port: u16,
        username: *const c_char,
        password: *const c_char,
    ) -> *mut c_void;
    #[cfg(feature = "native-ice")]
    fn ice_lab_relay_answer(
        receive: Receive,
        context: *mut c_void,
        offer: *const c_char,
        stun: *const c_char,
        port: u16,
    ) -> *mut c_void;
    fn ice_lab_status(
        agent: *mut c_void,
        local: *mut c_char,
        peer: *mut c_char,
        capacity: usize,
    ) -> c_int;
    fn ice_lab_send(agent: *mut c_void, bytes: *const c_char, size: usize) -> c_int;
}

#[cfg_attr(not(feature = "native-ice"), link(name = "juice", kind = "static"))]
#[cfg_attr(all(windows, not(feature = "native-ice")), link(name = "ws2_32"))]
#[cfg_attr(all(windows, not(feature = "native-ice")), link(name = "bcrypt"))]
unsafe extern "C" {
    fn juice_get_local_description(agent: *mut c_void, sdp: *mut c_char, capacity: usize) -> c_int;
    fn juice_set_remote_description(agent: *mut c_void, sdp: *const c_char) -> c_int;
    fn juice_destroy(agent: *mut c_void);
    #[cfg(feature = "native-ice")]
    fn juice_mapping_observation(agent: *mut c_void) -> c_int;
    #[cfg(feature = "native-ice")]
    fn juice_checks_unanswered(agent: *mut c_void) -> bool;
}

// A generic I/O error or timeout cannot carry this evidence.
#[derive(Debug)]
#[cfg(feature = "native-ice")]
pub(super) struct Unanswered;

#[cfg(feature = "native-ice")]
impl std::fmt::Display for Unanswered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ICE peer checks unanswered")
    }
}

#[cfg(feature = "native-ice")]
impl std::error::Error for Unanswered {}

struct Ingress {
    send: mpsc::Sender<Box<[u8]>>,
}

unsafe extern "C" fn receive(_: *mut c_void, data: *const c_char, size: usize, ctx: *mut c_void) {
    // SAFETY: RawAgent keeps the callback context alive until juice_destroy
    // has joined the receive thread. The datagram is borrowed for this call.
    let ingress = unsafe { &*ctx.cast::<Ingress>() };
    // The pinned agent only delivers consented packets on its completed
    // pair. Queue the first QUIC Initial even if Rust has not observed
    // completion yet. Only the verified Nominated socket can drain the queue.
    if (1..=MTU).contains(&size) {
        // Do not block ICE's network thread or grow a queue without limit.
        if let Ok(slot) = ingress.send.try_reserve() {
            let bytes = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), size) };
            slot.send(bytes.into());
        }
    }
}

struct RawAgent {
    ptr: *mut c_void,
    _ingress: Arc<Ingress>,
    // The loopback benchmark includes this socket without the desktop adapter.
    // Hold the optional lease until cancellation or final QUIC socket teardown.
    #[cfg(flashlink_router)]
    release_mapping: Option<Box<dyn FnOnce() + Send + Sync>>,
}

// SAFETY: setup consumes the sole owner. Only libjuice's thread-safe send
// and selected-pair queries are shared afterwards, never a mutable config.
unsafe impl Send for RawAgent {}
unsafe impl Sync for RawAgent {}

impl Drop for RawAgent {
    fn drop(&mut self) {
        #[cfg(flashlink_router)]
        if let Some(release) = self.release_mapping.take() {
            release();
        }
        // SAFETY: the shim uses JUICE_CONCURRENCY_MODE_THREAD. Destruction
        // stops and joins that thread before we release the callback context.
        unsafe { juice_destroy(self.ptr) };
    }
}

pub(super) struct Pending {
    raw: RawAgent,
    offer: Option<CString>,
    #[cfg(feature = "native-ice")]
    pub(super) allow_silent_relay: bool,
    recv: mpsc::Receiver<Box<[u8]>>,
}

// libjuice's addr_to_string appends a colon and decimal port even for raw IPv6.
fn address(buf: &[u8]) -> io::Result<SocketAddr> {
    let (ip, port) = CStr::from_bytes_until_nul(buf)
        .map_err(io::Error::other)?
        .to_str()
        .map_err(io::Error::other)?
        .rsplit_once(':')
        .ok_or(io::ErrorKind::InvalidData)?;
    Ok(SocketAddr::new(
        ip.parse().map_err(io::Error::other)?,
        port.parse().map_err(io::Error::other)?,
    ))
}

impl RawAgent {
    fn selected(&self) -> io::Result<Option<(SocketAddr, SocketAddr)>> {
        let mut local = [0u8; 64];
        let mut peer = [0u8; 64];
        // SAFETY: both output buffers have the indicated size. The opt-in
        // native pin makes completion terminal for this pair on any change.
        let state = unsafe {
            ice_lab_status(
                self.ptr,
                local.as_mut_ptr().cast(),
                peer.as_mut_ptr().cast(),
                local.len(),
            )
        };
        match state {
            1 => Ok(Some((address(&local)?, address(&peer)?))),
            0 => Ok(None),
            _ => Err(io::Error::other("ICE nomination failed")),
        }
    }
}

impl Pending {
    #[cfg(flashlink_router)]
    pub(super) fn on_close(&mut self, release: impl FnOnce() + Send + Sync + 'static) {
        self.raw.release_mapping = Some(Box::new(release));
    }

    pub(super) fn start(
        offer: Option<&str>,
        loopback: bool,
        stun: Option<SocketAddr>,
    ) -> io::Result<Self> {
        Self::start_observed(offer, loopback, stun, None)
    }

    pub(super) fn start_observed(
        offer: Option<&str>,
        loopback: bool,
        stun: Option<SocketAddr>,
        alternate: Option<SocketAddr>,
    ) -> io::Result<Self> {
        let host = stun.map(|a| CString::new(a.ip().to_string())).transpose()?;
        let other = alternate
            .map(|a| CString::new(a.ip().to_string()))
            .transpose()?;
        // SAFETY: libjuice copies the host and parses the description synchronously.
        Self::create(offer, |context, remote| unsafe {
            ice_lab_start_observed(
                receive,
                context,
                remote,
                loopback.into(),
                host.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
                stun.map_or(0, |a| a.port()),
                other.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
                alternate.map_or(0, |a| a.port()),
            )
        })
    }

    #[cfg(feature = "native-ice")]
    pub(super) fn mapping(&self) -> &'static str {
        // SAFETY: the agent is alive, and the getter holds its connection lock.
        match unsafe { juice_mapping_observation(self.raw.ptr) } {
            1 => "primary_only",
            2 => "alternate_only",
            3 => "same",
            4 => "changed",
            _ => "unknown",
        }
    }

    #[cfg(feature = "native-ice")]
    pub(super) fn turn(server: SocketAddr, username: &str, password: &str) -> io::Result<Self> {
        let host = CString::new(server.ip().to_string())?;
        // Do not wrap a NulError containing a credential in a reportable error.
        let credential = |s: &str| CString::new(s).map_err(|_| io::ErrorKind::InvalidInput);
        let username = credential(username)?;
        let password = credential(password)?;
        // SAFETY: the agent copies the strings before the shim returns.
        Self::create(None, |context, _| unsafe {
            ice_lab_turn_start(
                receive,
                context,
                host.as_ptr(),
                server.port(),
                username.as_ptr(),
                password.as_ptr(),
            )
        })
    }

    #[cfg(feature = "native-ice")]
    pub(super) fn relay_answer(offer: &str, stun: Option<SocketAddr>) -> io::Result<Self> {
        let host = stun.map(|a| CString::new(a.ip().to_string())).transpose()?;
        // SAFETY: the agent copies the server and parses the offer during setup.
        Self::create(Some(offer), |context, remote| unsafe {
            ice_lab_relay_answer(
                receive,
                context,
                remote,
                host.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
                stun.map_or(0, |a| a.port()),
            )
        })
    }

    fn create(
        offer: Option<&str>,
        start: impl FnOnce(*mut c_void, *const c_char) -> *mut c_void,
    ) -> io::Result<Self> {
        let offer = offer.map(CString::new).transpose()?;
        let (send, recv) = mpsc::channel(512);
        // The Arc allocation remains stable until juice_destroy joins the receiver.
        let ingress = Arc::new(Ingress { send });
        let ptr = start(
            Arc::as_ptr(&ingress).cast_mut().cast(),
            offer.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
        );
        if ptr.is_null() {
            return Err(io::Error::other("ICE gather failed"));
        }
        Ok(Self {
            raw: RawAgent {
                ptr,
                _ingress: ingress,
                #[cfg(flashlink_router)]
                release_mapping: None,
            },
            offer,
            #[cfg(feature = "native-ice")]
            allow_silent_relay: false,
            recv,
        })
    }

    pub(super) fn gather(&self, budget: Duration) -> io::Result<String> {
        let start = Instant::now();
        #[cfg(feature = "native-ice")]
        let mut primary_at = None;
        let mut bytes = [0u8; 4096];
        loop {
            // SAFETY: the native call copies a snapshot under its connection lock.
            if unsafe {
                juice_get_local_description(self.raw.ptr, bytes.as_mut_ptr().cast(), bytes.len())
            } != 0
            {
                return Err(io::Error::other("ICE description unavailable"));
            }
            let sdp = CStr::from_bytes_until_nul(&bytes)
                .map_err(io::Error::other)?
                .to_str()
                .map_err(io::Error::other)?;
            if sdp.contains("a=end-of-candidates\r\n") || start.elapsed() >= budget {
                return Ok(sdp.to_owned());
            }
            // Give the second observation a short grace period within the
            // original budget. Never cut a pending primary lookup short.
            #[cfg(feature = "native-ice")]
            if self.mapping() == "primary_only"
                && primary_at.get_or_insert_with(Instant::now).elapsed()
                    >= Duration::from_millis(120)
            {
                return Ok(sdp.to_owned());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub(super) async fn nominate(
        self,
        remote: &str,
        bind: impl FnOnce(SocketAddr, SocketAddr) -> io::Result<SocketAddr>,
    ) -> io::Result<Arc<Nominated>> {
        if let Some(offer) = &self.offer {
            // libjuice itself ignores repeated descriptions with identical
            // credentials. Also pin all candidate bytes to the original offer.
            if offer.as_bytes() != remote.as_bytes() {
                return Err(io::Error::other("ICE offer changed after gathering"));
            }
        } else {
            let remote = CString::new(remote)?;
            // SAFETY: libjuice parses the NUL-terminated SDP synchronously and
            // retains no pointer to it.
            if unsafe { juice_set_remote_description(self.raw.ptr, remote.as_ptr()) } != 0 {
                return Err(io::Error::other("ICE rejected description"));
            }
        }
        // Only the mixed direct + personal TURN client opts into this
        // early exit. Never shorten an active or ambiguous checklist.
        #[cfg(feature = "native-ice")]
        let mut silence_check = (self.allow_silent_relay && self.offer.is_none())
            .then(|| Instant::now() + Duration::from_secs(3));
        let (advertised, peer) = timeout(Duration::from_secs(10), async {
            loop {
                if let Some(pair) = self.raw.selected()? {
                    break Ok::<_, io::Error>(pair);
                }
                #[cfg(feature = "native-ice")]
                if silence_check.is_some_and(|at| Instant::now() >= at) {
                    silence_check = None;
                    // SAFETY: we own the agent. Its connection lock protects
                    // send evidence and the sticky receive/authentication veto.
                    if unsafe { juice_checks_unanswered(self.raw.ptr) } {
                        break Err(io::Error::other(Unanswered));
                    }
                }
                sleep(Duration::from_millis(2)).await;
            }
        })
        .await??;
        let local = bind(advertised, peer)?;
        Ok(Arc::new(Nominated {
            raw: self.raw,
            recv: Mutex::new(self.recv),
            local,
            advertised,
            peer,
            blocked: AtomicBool::new(false),
            sent: AtomicU64::new(0),
            received: AtomicU64::new(0),
        }))
    }
}

pub struct Nominated {
    raw: RawAgent,
    recv: Mutex<mpsc::Receiver<Box<[u8]>>>,
    local: SocketAddr,
    advertised: SocketAddr,
    peer: SocketAddr,
    pub(super) blocked: AtomicBool,
    sent: AtomicU64,
    received: AtomicU64,
}

impl std::fmt::Debug for Nominated {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Nominated").finish_non_exhaustive()
    }
}

impl Nominated {
    pub fn sent(&self) -> u64 {
        self.sent.load(Ordering::Relaxed)
    }

    pub fn received(&self) -> u64 {
        self.received.load(Ordering::Relaxed)
    }
}

impl NominatedIce for Nominated {
    fn advertised_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.advertised)
    }

    fn peer_addr(&self) -> io::Result<SocketAddr> {
        if self.raw.selected()? == Some((self.advertised, self.peer)) {
            Ok(self.peer)
        } else {
            Err(io::Error::other("ICE nomination lost"))
        }
    }
}

impl AsyncUdpSocket for Nominated {
    fn local_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.local)
    }

    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        Box::pin(Writable {
            socket: self,
            retry: None,
        })
    }

    fn try_send(&self, tx: &Transmit<'_>) -> io::Result<()> {
        if tx.destination != self.peer || tx.contents.len() > MTU || tx.segment_size.is_some() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // SAFETY: juice_send borrows the slice only until it returns. It uses
        // the nominated entry, which libjuice clears on consent expiry.
        let rc =
            unsafe { ice_lab_send(self.raw.ptr, tx.contents.as_ptr().cast(), tx.contents.len()) };
        match rc {
            0 => {
                self.sent.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }
            1 => {
                self.blocked.store(true, Ordering::Release);
                Err(io::ErrorKind::WouldBlock.into())
            }
            _ => Err(io::Error::other("ICE send failed")),
        }
    }

    fn poll_recv(
        &self,
        cx: &mut Context<'_>,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        let mut recv = self
            .recv
            .lock()
            .map_err(|_| io::Error::other("ICE queue poisoned"))?;
        let bytes = ready!(recv.poll_recv(cx)).ok_or(io::ErrorKind::BrokenPipe)?;
        let dst = bufs
            .first_mut()
            .and_then(|b| b.get_mut(..bytes.len()))
            .ok_or(io::ErrorKind::InvalidInput)?;
        dst.copy_from_slice(&bytes);
        *meta.first_mut().ok_or(io::ErrorKind::InvalidInput)? = RecvMeta {
            addr: self.peer,
            len: bytes.len(),
            stride: bytes.len(),
            ecn: None,
            dst_ip: Some(self.local.ip()),
        };
        self.received.fetch_add(1, Ordering::Relaxed);
        Poll::Ready(Ok(1))
    }
}

// Quinn polls before each send, even without backpressure. libjuice hides
// the socket, so use a retry timer only on an actual send-buffer stall.
#[derive(Debug)]
struct Writable {
    socket: Arc<Nominated>,
    retry: Option<Pin<Box<Sleep>>>,
}

impl UdpPoller for Writable {
    fn poll_writable(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.retry.is_none() && !self.socket.blocked.swap(false, Ordering::AcqRel) {
            return Poll::Ready(Ok(()));
        }
        let timer = self
            .retry
            .get_or_insert_with(|| Box::pin(sleep(Duration::from_millis(1))));
        ready!(timer.as_mut().poll(cx));
        self.retry = None;
        Poll::Ready(Ok(()))
    }
}
