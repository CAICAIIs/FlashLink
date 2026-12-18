// SPDX-License-Identifier: GPL-3.0-only
//! Observe the client Initial on Quinn's own socket, without probing a
//! second address or racing another reader for incoming datagrams.
use quinn::udp::{RecvMeta, Transmit, UdpSocketState};
use quinn::{AsyncUdpSocket, UdpPoller};
use std::future::Future;
use std::io::{self, IoSliceMut};
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{ready, Context, Poll};
use std::time::Duration;
use tokio::io::Interest;
use tokio::net::UdpSocket;
use tokio::sync::watch;
use tokio::time::Instant;

const RESPONSE_WINDOW: Duration = Duration::from_millis(1500);

#[derive(Debug)]
pub(crate) struct InitialSocket {
    io: UdpSocket,
    state: UdpSocketState,
    peer: SocketAddr,
    sent: watch::Sender<Option<Instant>>,
    disarmed: AtomicBool,
}

impl InitialSocket {
    pub(crate) fn new(socket: std::net::UdpSocket, peer: SocketAddr) -> io::Result<Arc<Self>> {
        Ok(Arc::new(Self {
            state: UdpSocketState::new((&socket).into())?,
            io: UdpSocket::from_std(socket)?,
            peer,
            sent: watch::channel(None).0,
            disarmed: AtomicBool::new(false),
        }))
    }

    pub(crate) async fn unanswered(&self) -> bool {
        let mut sent = self.sent.subscribe();
        let Some(start) = sent.wait_for(Option::is_some).await.ok().and_then(|v| *v) else {
            return false;
        };
        tokio::time::sleep_until(start + RESPONSE_WINDOW).await;
        !self.disarmed.load(Ordering::Acquire)
    }
}

impl AsyncUdpSocket for InitialSocket {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        Box::pin(Writable {
            socket: self,
            waiter: None,
        })
    }

    fn try_send(&self, transmit: &Transmit<'_>) -> io::Result<()> {
        if self.disarmed.load(Ordering::Relaxed) {
            return self.io.try_io(Interest::WRITABLE, || {
                self.state.send((&self.io).into(), transmit)
            });
        }
        // quinn-udp's normal send intentionally masks some OS errors. Arm
        // the timer only after a successful send of a client Initial.
        if let Err(e) = self.io.try_io(Interest::WRITABLE, || {
            self.state.try_send((&self.io).into(), transmit)
        }) {
            if e.kind() != io::ErrorKind::WouldBlock {
                self.disarmed.store(true, Ordering::Release);
            }
            return Err(e);
        }
        // QUIC v1 Initial (long header, type 00). Ignore protected bits.
        let packet = transmit.contents;
        if transmit.destination == self.peer
            && packet.len() >= 1200
            && packet[0] & 0xb0 == 0x80
            && packet[1..5] == 1u32.to_be_bytes()
        {
            self.sent.send_if_modified(|sent| {
                if sent.is_some() {
                    return false;
                }
                *sent = Some(Instant::now());
                true
            });
        }
        Ok(())
    }

    fn poll_recv(
        &self,
        cx: &mut Context<'_>,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        loop {
            ready!(self.io.poll_recv_ready(cx))?;
            match self.io.try_io(Interest::READABLE, || {
                self.state.recv((&self.io).into(), bufs, meta)
            }) {
                Ok(n) => {
                    // Any peer bytes, even before Quinn can parse them, rule
                    // out retrying this room on another transport.
                    if !self.disarmed.load(Ordering::Relaxed)
                        && meta[..n].iter().any(|m| m.addr == self.peer && m.len > 0)
                    {
                        self.disarmed.store(true, Ordering::Release);
                    }
                    return Poll::Ready(Ok(n));
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                Err(e) => {
                    // Preserve Quinn's ordinary receive loop after a reply.
                    if !self.disarmed.swap(true, Ordering::AcqRel) {
                        return Poll::Ready(Err(e));
                    }
                }
            }
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.io.local_addr()
    }

    fn max_transmit_segments(&self) -> usize {
        self.state.max_gso_segments()
    }

    fn max_receive_segments(&self) -> usize {
        self.state.gro_segments()
    }

    fn may_fragment(&self) -> bool {
        self.state.may_fragment()
    }
}

struct Writable {
    socket: Arc<InitialSocket>,
    waiter: Option<Pin<Box<dyn Future<Output = io::Result<()>> + Send + Sync>>>,
}

impl std::fmt::Debug for Writable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Writable").finish_non_exhaustive()
    }
}

impl UdpPoller for Writable {
    fn poll_writable(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.waiter.is_none() {
            if let Poll::Ready(result) = self.socket.io.poll_send_ready(cx) {
                return Poll::Ready(result);
            }
            // Keep an independent waker per poller only under backpressure.
            let socket = self.socket.clone();
            self.waiter = Some(Box::pin(async move { socket.io.writable().await }));
        }
        let result = ready!(self.waiter.as_mut().unwrap().as_mut().poll(cx));
        self.waiter = None;
        Poll::Ready(result)
    }
}
