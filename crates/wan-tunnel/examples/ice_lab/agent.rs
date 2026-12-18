// SPDX-License-Identifier: GPL-3.0-only
//! Loopback-only ICE socket for the benchmark. libjuice owns UDP, ingress
//! demultiplexing, nomination and ongoing consent checks for its entire life.
use flashlink_wan_tunnel::{NominatedIce, PairedSession};
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

#[path = "../../src/ice_agent/socket.rs"]
mod socket;
use socket::{Nominated, Pending};

pub struct Agent {
    pending: Pending,
    local: SocketAddr,
    advertised: OnceLock<SocketAddr>,
    sdp: String,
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
        Self::start(Some(verified))
    }

    fn start(offer: Option<&str>) -> io::Result<Self> {
        let pending = Pending::start(offer, true, None)?;
        let sdp = pending.gather(Duration::ZERO)?;
        let local = candidate(&sdp)?;
        Ok(Self {
            pending,
            local,
            advertised: OnceLock::new(),
            sdp,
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
        self.pending
            .nominate(remote, |here, there| {
                if (here, there) != (advertised, expected) {
                    return Err(io::Error::other("unexpected ICE pair"));
                }
                Ok(self.local)
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quinn::udp::{RecvMeta, Transmit};
    use quinn::AsyncUdpSocket;
    use socket::MTU;
    use std::future::poll_fn;
    use std::io::IoSliceMut;
    use std::net::UdpSocket;
    use std::sync::atomic::Ordering;
    use std::task::{Context, Poll};
    use tokio::time::{sleep, timeout};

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
