// SPDX-License-Identifier: GPL-3.0-only
//! Loopback-only ICE socket for the benchmark. libjuice owns UDP, ingress
//! demultiplexing, nomination and ongoing consent checks for its entire life.
use flashlink_wan_tunnel::{NominatedIce, PairedSession};
use quinn::udp::{RecvMeta, Transmit};
use quinn::{AsyncUdpSocket, UdpPoller};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::future::Future;
use std::io::{self, IoSliceMut};
use std::net::{Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{ready, Context, Poll};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout, Sleep};

const MTU: usize = 1200;

type Receive = unsafe extern "C" fn(*mut c_void, *const c_char, usize, *mut c_void);

#[link(name = "ice_lab", kind = "static")]
unsafe extern "C" {
    fn ice_lab_start(
        receive: Receive,
        context: *mut c_void,
        offer: *const c_char,
        sdp: *mut c_char,
        capacity: usize,
    ) -> *mut c_void;
    fn ice_lab_status(agent: *mut c_void, local: *const c_char, peer: *const c_char) -> c_int;
    fn ice_lab_send(agent: *mut c_void, bytes: *const c_char, size: usize) -> c_int;
}

#[link(name = "juice", kind = "static")]
#[cfg_attr(windows, link(name = "ws2_32"))]
#[cfg_attr(windows, link(name = "bcrypt"))]
unsafe extern "C" {
    fn juice_set_remote_description(agent: *mut c_void, sdp: *const c_char) -> c_int;
    fn juice_destroy(agent: *mut c_void);
}

struct Ingress {
    enabled: AtomicBool,
    send: mpsc::Sender<Box<[u8]>>,
}

unsafe extern "C" fn receive(_: *mut c_void, data: *const c_char, size: usize, ctx: *mut c_void) {
    // SAFETY: RawAgent keeps the callback context alive until juice_destroy
    // has joined the receive thread. The datagram is borrowed for this call.
    let ingress = unsafe { &*ctx.cast::<Ingress>() };
    if (1..=MTU).contains(&size) && ingress.enabled.load(Ordering::Acquire) {
        // Do not block ICE's network thread or grow a queue without limit.
        if let Ok(slot) = ingress.send.try_reserve() {
            let bytes = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), size) };
            slot.send(bytes.into());
        }
    }
}

struct RawAgent {
    ptr: *mut c_void,
    ingress: Arc<Ingress>,
}

// SAFETY: setup consumes the sole owner. Only libjuice's thread-safe send
// and selected-pair queries are shared afterwards, never a mutable config.
unsafe impl Send for RawAgent {}
unsafe impl Sync for RawAgent {}

impl Drop for RawAgent {
    fn drop(&mut self) {
        // SAFETY: the shim uses JUICE_CONCURRENCY_MODE_THREAD. Destruction
        // stops and joins that thread before we release the callback context.
        unsafe { juice_destroy(self.ptr) };
    }
}

pub struct Agent {
    raw: RawAgent,
    local: SocketAddr,
    advertised: OnceLock<SocketAddr>,
    offer: Option<CString>,
    sdp: String,
    recv: mpsc::Receiver<Box<[u8]>>,
}

fn candidate(sdp: &str) -> io::Result<SocketAddr> {
    PairedSession::ice_candidate(sdp).map_err(io::Error::other)
}

impl Agent {
    pub fn gather() -> io::Result<Self> {
        Self::start(None)
    }

    /// Apply only the already authenticated offer, before starting checks.
    pub fn answer(verified: &str, expected: SocketAddr) -> io::Result<Self> {
        if expected.ip() != Ipv4Addr::LOCALHOST || candidate(verified)? != expected {
            return Err(io::Error::other("unexpected ICE offer"));
        }
        Self::start(Some(CString::new(verified)?))
    }

    fn start(offer: Option<CString>) -> io::Result<Self> {
        let (send, recv) = mpsc::channel(512);
        let ingress = Arc::new(Ingress {
            enabled: AtomicBool::new(false),
            send,
        });
        let mut bytes = [0u8; 4096];
        // SAFETY: bytes and the optional C string span the call. The Arc allocation remains
        // stable even as ownership passes to the nominated socket.
        let ptr = unsafe {
            ice_lab_start(
                receive,
                Arc::as_ptr(&ingress).cast_mut().cast(),
                offer.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
                bytes.as_mut_ptr().cast(),
                bytes.len(),
            )
        };
        if ptr.is_null() {
            return Err(io::Error::other("ICE gather failed"));
        }
        let raw = RawAgent { ptr, ingress };
        let sdp = CStr::from_bytes_until_nul(&bytes)
            .map_err(io::Error::other)?
            .to_str()
            .map_err(io::Error::other)?
            .to_owned();
        let local = candidate(&sdp)?;
        Ok(Self {
            raw,
            local,
            advertised: OnceLock::new(),
            offer,
            sdp,
            recv,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local
    }

    /// For impaired runs advertise the proxy port instead of the bound port.
    /// Never leave a second, unshaped candidate in the signed description.
    pub fn description(&self, advertised: SocketAddr) -> io::Result<String> {
        if advertised.ip() != Ipv4Addr::LOCALHOST || advertised.port() == 0 {
            return Err(io::Error::other("expected IPv4 loopback candidate"));
        }
        let sdp = self.sdp.replace(
            &format!("127.0.0.1 {} typ host", self.local.port()),
            &format!("127.0.0.1 {} typ host", advertised.port()),
        );
        if candidate(&sdp)? != advertised
            || *self.advertised.get_or_init(|| advertised) != advertised
        {
            return Err(io::Error::other("unexpected ICE advertisement"));
        }
        Ok(sdp)
    }

    pub async fn nominate(self, remote: &str, expected: SocketAddr) -> io::Result<Arc<Nominated>> {
        let advertised = self
            .advertised
            .into_inner()
            .ok_or_else(|| io::Error::other("missing ICE advertisement"))?;
        if expected.ip() != Ipv4Addr::LOCALHOST || candidate(remote)? != expected {
            return Err(io::Error::other("unexpected ICE peer"));
        }
        if let Some(offer) = self.offer {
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
        let socket = Arc::new(Nominated {
            raw: self.raw,
            recv: Mutex::new(self.recv),
            local: self.local,
            advertised,
            peer: expected,
            blocked: AtomicBool::new(false),
            sent: AtomicU64::new(0),
            received: AtomicU64::new(0),
        });
        timeout(Duration::from_secs(15), async {
            while !socket.selected()? {
                sleep(Duration::from_millis(2)).await;
            }
            Ok::<_, io::Error>(())
        })
        .await??;
        socket.raw.ingress.enabled.store(true, Ordering::Release);
        Ok(socket)
    }
}

pub struct Nominated {
    raw: RawAgent,
    recv: Mutex<mpsc::Receiver<Box<[u8]>>>,
    local: SocketAddr,
    advertised: SocketAddr,
    peer: SocketAddr,
    blocked: AtomicBool,
    sent: AtomicU64,
    received: AtomicU64,
}

impl std::fmt::Debug for Nominated {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Nominated").finish_non_exhaustive()
    }
}

impl Nominated {
    fn selected(&self) -> io::Result<bool> {
        // Behind the simulated NAT, STUN reports the local peer-reflexive
        // mapping while the bound UDP port itself remains unchanged.
        let local = CString::new(self.advertised.to_string())?;
        let peer = CString::new(self.peer.to_string())?;
        // SAFETY: both strings and the live agent span the synchronous query.
        match unsafe { ice_lab_status(self.raw.ptr, local.as_ptr(), peer.as_ptr()) } {
            1 => Ok(true),
            0 => Ok(false),
            _ => Err(io::Error::other(
                "ICE failed or selected an unexpected pair",
            )),
        }
    }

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
        if self.selected()? {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::poll_fn;
    use std::net::UdpSocket;

    async fn pair() -> io::Result<(Arc<Nominated>, Arc<Nominated>)> {
        let a = Agent::gather()?;
        let here = a.local_addr();
        let offer = a.description(here)?;
        let b = Agent::answer(&offer, here)?;
        let there = b.local_addr();
        let answer = b.description(there)?;
        tokio::try_join!(a.nominate(&answer, there), b.nominate(&offer, here))
    }

    fn packet(destination: SocketAddr, contents: &[u8]) -> Transmit<'_> {
        Transmit {
            destination,
            contents,
            segment_size: None,
            ecn: None,
            src_ip: None,
        }
    }

    #[tokio::test]
    async fn answerer_pins_entire_offer_before_gathering() -> io::Result<()> {
        let client = Agent::gather()?;
        let peer = client.local_addr();
        let offer = client.description(peer)?;
        assert!(Agent::answer(&offer, ([127, 0, 0, 1], 1).into()).is_err());
        let host = Agent::answer(&offer, peer)?;
        host.description(host.local_addr())?;
        let changed = offer.replacen("a=candidate:", "a=candidate:X", 1);
        assert_eq!(candidate(&changed)?, peer);
        assert!(host.nominate(&changed, peer).await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn writable_does_not_pace_unblocked_sends() -> io::Result<()> {
        let (a, _b) = pair().await?;
        let mut poller = a.clone().create_io_poller();
        let mut cx = Context::from_waker(std::task::Waker::noop());
        for _ in 0..1000 {
            assert!(matches!(
                poller.as_mut().poll_writable(&mut cx),
                Poll::Ready(Ok(()))
            ));
        }
        a.blocked.store(true, Ordering::Release);
        assert!(poller.as_mut().poll_writable(&mut cx).is_pending());
        poll_fn(|cx| poller.as_mut().poll_writable(cx)).await?;
        assert!(matches!(
            poller.as_mut().poll_writable(&mut cx),
            Poll::Ready(Ok(()))
        ));
        Ok(())
    }

    #[tokio::test]
    async fn only_one_loopback_candidate_and_no_alternate_destination() -> io::Result<()> {
        let a = Agent::gather()?;
        let local = a.local_addr();
        assert!(a.description(([192, 0, 2, 1], 5555).into()).is_err());
        let sdp = a.description(local)?;
        assert_eq!(candidate(&sdp)?, local);
        assert!(a.nominate(&sdp, ([127, 0, 0, 1], 1).into()).await.is_err());
        UdpSocket::bind(local)?;

        let (a, b) = pair().await?;
        let peer = b.local_addr()?;
        assert_eq!(a.peer_addr()?, peer);
        assert!(a.try_send(&packet(a.local_addr()?, &[1])).is_err());
        assert!(a.try_send(&packet(peer, &[1; MTU + 1])).is_err());
        // A QUIC short header's leading bits overlap TURN ChannelData.
        for header in [0x40, 0xc0] {
            let data = [header; MTU];
            a.try_send(&packet(peer, &data))?;
            let mut meta = [RecvMeta::default()];
            let mut buf = [0; MTU];
            timeout(
                Duration::from_secs(2),
                poll_fn(|cx| b.poll_recv(cx, &mut [IoSliceMut::new(&mut buf)], &mut meta)),
            )
            .await??;
            assert_eq!(meta[0].addr, a.local_addr()?);
            assert_eq!(buf, data);
        }
        assert_eq!((a.sent(), b.received()), (2, 2));
        drop(b);
        UdpSocket::bind(peer)?;
        Ok(())
    }

    #[tokio::test]
    #[ignore = "waits for libjuice's 30-second consent expiry"]
    async fn loss_of_consent_stops_sending() -> io::Result<()> {
        let (a, b) = pair().await?;
        let peer = b.local_addr()?;
        drop(b);
        // Swallow all subsequent Binding requests without generating ICMP.
        let _sink = UdpSocket::bind(peer)?;
        timeout(Duration::from_secs(40), async {
            while a.peer_addr().is_ok() {
                sleep(Duration::from_millis(200)).await;
            }
        })
        .await?;
        assert!(a.try_send(&packet(peer, &[0x40])).is_err());
        Ok(())
    }
}
