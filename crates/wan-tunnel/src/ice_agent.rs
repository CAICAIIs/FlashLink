// SPDX-License-Identifier: GPL-3.0-only
//! One agent owns the UDP socket from gathering through QUIC teardown.
//! Call setup on a blocking worker. Only pass authenticated, authorized SDP.
#[cfg(flashlink_router)]
mod router;
mod socket;
pub use socket::Nominated;

use crate::NominatedIce;
use flashlink_wan_signaling::ice::{candidates, relay_candidate, valid_candidate, MAX_CANDIDATES};
use socket::Pending;
use std::io;
use std::net::{IpAddr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

pub struct Agent {
    pending: Pending,
    sdp: String,
    hosts: Vec<SocketAddr>,
    route: Route,
    #[cfg(flashlink_router)]
    router_mapping: &'static str,
}

#[derive(Clone, Copy)]
enum Route {
    Direct,
    LocalRelay(SocketAddr),
    RemoteRelay(SocketAddr),
}

// Never let libjuice join an unbounded resolver thread during cancellation.
// Only locally configured services may need DNS, never a candidate.
fn stun_server(url: &str) -> io::Result<Option<SocketAddr>> {
    resolve(url, "stun:")
}

// The TURN listener is local configuration, independent of the IPv4 relay
// candidate signed for the peer. Keep the existing IPv4 DNS policy. A literal
// IPv6 listener can be global unicast, ULA or loopback (like IPv4 loopback).
fn turn_server(url: &str) -> io::Result<SocketAddr> {
    resolve(url, "turn:")?
        .filter(|server| match server.ip() {
            IpAddr::V4(ip) => !ip.is_unspecified() && !ip.is_multicast() && !ip.is_broadcast(),
            IpAddr::V6(ip) => {
                url.starts_with("turn:[")
                    && (ip.is_loopback() || matches!(ip.octets()[0], 0x20..=0x3f | 0xfc..=0xfd))
            }
        })
        .ok_or_else(|| io::Error::other("TURN/UDP endpoint unavailable"))
}

pub(crate) fn checks_unanswered(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|e| e.is::<socket::Unanswered>())
}

fn resolve(url: &str, scheme: &str) -> io::Result<Option<SocketAddr>> {
    Ok(lookup(url, scheme)?.until(Instant::now() + Duration::from_millis(700)))
}

enum Lookup {
    Literal(SocketAddr),
    Dns(mpsc::Receiver<Option<SocketAddr>>),
}

impl Lookup {
    fn until(self, deadline: Instant) -> Option<SocketAddr> {
        match self {
            Self::Literal(addr) => Some(addr),
            Self::Dns(rx) => rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .ok()
                .flatten(),
        }
    }
}

fn lookup(url: &str, scheme: &str) -> io::Result<Lookup> {
    let invalid = || io::Error::other("invalid ICE service endpoint");
    let authority = url.strip_prefix(scheme).ok_or_else(invalid)?;
    let (host, port) = if let Some(ipv6) = authority.strip_prefix('[') {
        let (ip, tail) = ipv6.split_once(']').ok_or_else(invalid)?;
        ip.parse::<Ipv6Addr>().map_err(|_| invalid())?;
        (
            ip,
            if tail.is_empty() {
                "3478"
            } else {
                tail.strip_prefix(':').ok_or_else(invalid)?
            },
        )
    } else {
        authority.split_once(':').unwrap_or((authority, "3478"))
    };
    rustls::pki_types::ServerName::try_from(host).map_err(|_| invalid())?;
    let port = port.parse::<u16>().map_err(|_| invalid())?;
    if port == 0 {
        return Err(invalid());
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(Lookup::Literal(SocketAddr::new(ip, port)));
    }

    let host = host.to_owned();
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new().spawn(move || {
        let server = (host.as_str(), port)
            .to_socket_addrs()
            .ok()
            .and_then(|addresses| addresses.min_by_key(SocketAddr::is_ipv6));
        let _ = tx.send(server);
    })?;
    Ok(Lookup::Dns(rx))
}

// Complete the signed snapshot even if STUN times out. A late mapping is
// never trickled. libjuice can still verify peer-reflexive checks with the
// signed credentials. Keep only addresses that the signaling parser accepts.
fn snapshot(raw: &str) -> io::Result<(String, Vec<SocketAddr>)> {
    gather_description(raw, false)
}

// Filter before applying the candidate count limit. Even if a native library
// includes private addresses or related addresses, none leave the TURN client.
fn gather_description(raw: &str, relay_only: bool) -> io::Result<(String, Vec<SocketAddr>)> {
    let mut sdp = String::new();
    let mut hosts = Vec::new();
    let mut seen = Vec::new();
    for line in raw.lines() {
        if line.starts_with("a=ice-ufrag:") || line.starts_with("a=ice-pwd:") {
            sdp.push_str(line);
            sdp.push_str("\r\n");
            continue;
        }
        if !line.starts_with("a=candidate:") || seen.len() == MAX_CANDIDATES {
            continue;
        }
        let fields: Vec<_> = line.split(' ').collect();
        let [foundation, "1", "UDP", priority, ip, port, "typ", kind, ..] = fields.as_slice()
        else {
            continue;
        };
        let (Ok(ip), Ok(port)) = (ip.parse::<IpAddr>(), port.parse::<u16>()) else {
            continue;
        };
        let addr = SocketAddr::new(ip, port);
        if !valid_candidate(addr) || seen.contains(&addr) {
            continue;
        }
        let suffix = match (*kind, relay_only) {
            ("host", false) => {
                hosts.push(addr);
                "host"
            }
            ("srflx", false) => "srflx raddr 0.0.0.0 rport 0",
            ("relay", true) => "relay raddr 0.0.0.0 rport 0",
            _ => continue,
        };
        seen.push(addr);
        sdp.push_str(&format!(
            "{foundation} 1 UDP {priority} {ip} {port} typ {suffix}\r\n"
        ));
    }
    sdp.push_str("a=end-of-candidates\r\na=ice-options:ice2\r\n");
    if !relay_only {
        candidates(&sdp).map_err(io::Error::other)?;
    }
    Ok((sdp, hosts))
}

impl Agent {
    pub fn offer(stun: &str) -> io::Result<Self> {
        Self::start(None, stun_server(stun)?)
    }

    pub fn offer_observed(stun: &str, alternate: &str) -> io::Result<Self> {
        Self::observed(None, stun, alternate)
    }

    /// Only the initiating direct client may request a silent-check result.
    /// This flag never enables TURN or changes the signed description.
    pub fn with_silent_relay(mut self) -> Self {
        self.pending.allow_silent_relay = !self.is_turn();
        self
    }

    /// Apply the verified offer before gathering to select the controlled role.
    pub fn answer(verified: &str, stun: &str) -> io::Result<Self> {
        candidates(verified).map_err(io::Error::other)?;
        Self::start(Some(verified), stun_server(stun)?)
    }

    pub fn answer_observed(verified: &str, stun: &str, alternate: &str) -> io::Result<Self> {
        candidates(verified).map_err(io::Error::other)?;
        Self::observed(Some(verified), stun, alternate)
    }

    /// IPv4 mapping comparison on the actual ICE socket. These observations
    /// never select a route or disclose an address in diagnostics.
    pub fn mapping(&self) -> &'static str {
        self.pending.mapping()
    }

    /// A router lease is separate from the STUN observers' mapping comparison.
    pub fn router_mapping(&self) -> &'static str {
        #[cfg(flashlink_router)]
        return self.router_mapping;
        #[cfg(not(flashlink_router))]
        "unneeded"
    }

    fn observed(offer: Option<&str>, stun: &str, alternate: &str) -> io::Result<Self> {
        // Resolve both in parallel. Give an optional observer at most the
        // first 100 ms, or use its completed lookup after a slower primary.
        let start = Instant::now();
        let primary = lookup(stun, "stun:")?;
        let other = if alternate == stun {
            None
        } else {
            lookup(alternate, "stun:").ok()
        };
        let primary = primary.until(start + Duration::from_millis(700));
        let other = other
            .and_then(|query| query.until(start + Duration::from_millis(100)))
            .filter(|a| a.is_ipv4() && Some(*a) != primary);
        let pending = Pending::start_observed(offer, false, primary, other)?;
        #[cfg(flashlink_router)]
        if offer.is_some() && primary.is_some_and(router::eligible) {
            // The offer has already been verified by the host. Never enter this
            // path on relay answers, initiating clients or local STUN fixtures.
            return router::answer(pending);
        }
        Self::from_host_candidates(pending, Route::Direct)
    }

    /// Only the client holds its personal TURN credentials. No direct
    /// candidate pair, alternate STUN server or unsigned fallback is allowed.
    pub fn offer_turn(url: &str, username: &str, password: &str) -> io::Result<Self> {
        if [username, password]
            .iter()
            .any(|s| s.is_empty() || s.len() > 255 || s.chars().any(char::is_control))
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let server = turn_server(url)?;
        let pending = Pending::turn(server, username, password)?;
        let raw = pending.gather(Duration::from_secs(4))?;
        let (sdp, hosts) = gather_description(&raw, true)?;
        let relay =
            relay_candidate(&sdp).map_err(|_| io::Error::other("TURN allocation unavailable"))?;
        Ok(Self {
            pending,
            sdp,
            hosts,
            route: Route::LocalRelay(relay),
            #[cfg(flashlink_router)]
            router_mapping: "unneeded",
        })
    }

    /// Gather the host side for this signed, single allocation. STUN may
    /// discover a mapped host address for the client's TURN permission.
    pub fn answer_turn(verified: &str, stun: &str) -> io::Result<Self> {
        let relay = relay_candidate(verified).map_err(io::Error::other)?;
        let pending = Pending::relay_answer(verified, stun_server(stun)?)?;
        Self::from_host_candidates(pending, Route::RemoteRelay(relay))
    }

    pub fn is_turn(&self) -> bool {
        !matches!(self.route, Route::Direct)
    }

    fn start(offer: Option<&str>, stun: Option<SocketAddr>) -> io::Result<Self> {
        let pending = Pending::start(offer, false, stun)?;
        Self::from_host_candidates(pending, Route::Direct)
    }

    fn from_host_candidates(pending: Pending, route: Route) -> io::Result<Self> {
        let (sdp, hosts) = snapshot(&pending.gather(Duration::from_millis(1200))?)?;
        Ok(Self {
            pending,
            sdp,
            hosts,
            route,
            #[cfg(flashlink_router)]
            router_mapping: "unneeded",
        })
    }

    pub fn description(&self) -> io::Result<String> {
        Ok(self.sdp.clone())
    }

    pub async fn nominate(self, verified_remote: &str) -> io::Result<Arc<Nominated>> {
        match self.route {
            Route::RemoteRelay(_) => {
                relay_candidate(verified_remote).map_err(io::Error::other)?;
            }
            _ => {
                candidates(verified_remote).map_err(io::Error::other)?;
            }
        }
        self.pending
            .nominate(verified_remote, |advertised, peer| {
                // A NAT can map a new port specifically for this peer. libjuice
                // authenticates it with ICE checks, then pins the selected pair.
                if !valid_candidate(advertised)
                    || !valid_candidate(peer)
                    || advertised == peer
                    || advertised.is_ipv4() != peer.is_ipv4()
                    || matches!(self.route, Route::LocalRelay(r) if r != advertised)
                    || matches!(self.route, Route::RemoteRelay(r) if r != peer)
                {
                    return Err(io::Error::other("invalid nominated ICE addresses"));
                }
                Ok(self
                    .hosts
                    .into_iter()
                    .filter(|a| a.is_ipv4() == peer.is_ipv4())
                    .min_by_key(|a| *a != advertised)
                    .unwrap_or(advertised))
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quinn::udp::{RecvMeta, Transmit};
    use quinn::AsyncUdpSocket;
    use std::future::poll_fn;
    use std::io::IoSliceMut;
    use std::net::UdpSocket;
    use tokio::time::timeout;

    #[test]
    fn stun_endpoints_do_not_enable_turn() -> io::Result<()> {
        assert_eq!(
            stun_server("stun:127.0.0.1")?,
            Some(([127, 0, 0, 1], 3478).into())
        );
        assert_eq!(
            stun_server("stun:[2001:db8::1]:3578")?,
            Some("[2001:db8::1]:3578".parse().unwrap())
        );
        for invalid in [
            "turn:127.0.0.1",
            "stun:example.org:0",
            "stun:user@host",
            "stun:host/path",
        ] {
            assert!(stun_server(invalid).is_err());
        }
        Ok(())
    }

    #[test]
    fn turn_listener_can_use_a_bracketed_ipv6_literal() {
        for (url, endpoint) in [
            ("turn:[::1]", "[::1]:3478"),
            ("turn:[2001:db8::1]:443", "[2001:db8::1]:443"),
            ("turn:[fd00::2]:9999", "[fd00::2]:9999"),
        ] {
            assert_eq!(turn_server(url).unwrap(), endpoint.parse().unwrap());
        }
    }

    #[test]
    fn turn_rejects_invalid_local_settings_without_contacting_a_service() {
        for url in [
            "stun:127.0.0.1:3478",
            "turn:127.0.0.1:0",
            "turn:user@127.0.0.1",
            "turn:[::]:3478",
            "turn:[ff02::1]",
            "turn:[fe80::1]",
            "turn:[fe80::1%1]",
            "turn:[::ffff:255.255.255.255]",
            "turn:2001:db8::1",
            "turn:[2001:db8::1]:0",
            "turn:0.0.0.0",
            "turn:224.0.0.1",
            "turn:255.255.255.255",
            "turn:127.0.0.1?transport=tcp",
        ] {
            assert!(Agent::offer_turn(url, "test", "secret").is_err());
        }
        for invalid in ["", "abc\0", "\r\n", &"z".repeat(256)] {
            assert!(Agent::offer_turn("turn:127.0.0.1", invalid, "ok").is_err());
            assert!(Agent::offer_turn("turn:127.0.0.1", "ok", invalid).is_err());
        }
    }

    #[test]
    fn turn_snapshot_removes_local_and_related_addresses_and_never_substitutes_direct() {
        let raw = concat!(
            "a=ice-ufrag:abcd\r\na=ice-pwd:abcdefghijklmnopqrstuv\r\n",
            "a=candidate:1 1 UDP 123 10.0.0.2 45000 typ host\r\n",
            "a=candidate:2 1 UDP 123 192.0.2.2 45001 typ srflx raddr 0.0.0.0 rport 0\r\n",
        );
        let (none, _) = gather_description(raw, true).unwrap();
        assert!(relay_candidate(&none).is_err());
        let mixed = format!(
            "{raw}a=candidate:3 1 UDP 9 192.0.2.3 45002 typ relay raddr 10.0.0.2 rport 45000\r\n"
        );
        let (sdp, hosts) = gather_description(&mixed, true).unwrap();
        assert!(hosts.is_empty());
        assert!(!sdp.contains("10.0.0.2") && !sdp.contains("192.0.2.2"));
        assert_eq!(
            relay_candidate(&sdp).unwrap(),
            "192.0.2.3:45002".parse().unwrap()
        );
        assert!(!snapshot(&mixed).unwrap().0.contains("typ relay"));
    }

    #[test]
    fn real_binding_response_adds_a_server_reflexive_candidate() -> io::Result<()> {
        let socket = UdpSocket::bind(("127.0.0.1", 0))?;
        let stun = format!("stun:{}", socket.local_addr()?);
        socket.set_read_timeout(Some(Duration::from_secs(2)))?;
        let server = std::thread::spawn(move || -> io::Result<()> {
            let mut request = [0; 1024];
            let (size, src) = socket.recv_from(&mut request)?;
            assert!(size >= 20 && request[..2] == [0, 1]);
            // Binding success and XOR-MAPPED-ADDRESS for 203.0.113.5:50000.
            let mut reply = vec![1, 1, 0, 12];
            reply.extend_from_slice(&request[4..20]);
            reply.extend_from_slice(&[0, 0x20, 0, 8, 0, 1]);
            reply.extend_from_slice(&(50000u16 ^ 0x2112).to_be_bytes());
            reply.extend_from_slice(&(0xcb007105u32 ^ 0x2112a442).to_be_bytes());
            socket.send_to(&reply, src)?;
            Ok(())
        });
        let offer = Agent::offer(&stun)?.description()?;
        server.join().unwrap()?;
        assert!(offer.contains("203.0.113.5 50000 typ srflx"));
        assert!(!offer.contains("127.0.0.1"));
        Ok(())
    }

    #[test]
    fn snapshot_is_complete_without_trickle_or_loopback() -> io::Result<()> {
        let (sdp, hosts) = snapshot(concat!(
            "a=ice-ufrag:abcd\r\na=ice-pwd:abcdefghijklmnopqrstuv\r\n",
            "a=candidate:1 1 UDP 123 127.0.0.1 5000 typ host\r\n",
            "a=candidate:2 1 UDP 123 10.0.0.1 5000 typ host\r\n",
            "a=candidate:3 1 UDP 123 10.0.0.1 5000 typ host\r\n",
            "a=candidate:4 1 UDP 123 2001:DB8::1 5000 typ host\r\n",
            "a=candidate:5 1 UDP 123 203.0.113.1 6000 typ srflx raddr 0.0.0.0 rport 0\r\n",
            "a=ice-options:ice2 trickle\r\n"
        ))?;
        assert_eq!(hosts.len(), 2);
        assert_eq!(candidates(&sdp).unwrap().len(), 3);
        assert!(sdp.contains("typ srflx") && !sdp.contains("127.0.0.1"));
        Ok(())
    }

    async fn first_initial(
        client: &Nominated,
        host: Agent,
        offer: &str,
    ) -> io::Result<Arc<Nominated>> {
        // Send only once, as soon as the controlling side is nominated. The
        // host supervisor may still be waiting for an answer acknowledgment.
        client.try_send(&Transmit {
            destination: client.peer_addr()?,
            contents: &[0xc0; 1200],
            segment_size: None,
            ecn: None,
            src_ip: None,
        })?;
        tokio::time::sleep(Duration::from_millis(100)).await;
        let host = host.nominate(offer).await?;
        let mut meta = [RecvMeta::default()];
        let mut buf = [0; 1200];
        timeout(
            Duration::from_secs(1),
            poll_fn(|cx| host.poll_recv(cx, &mut [IoSliceMut::new(&mut buf)], &mut meta)),
        )
        .await??;
        assert_eq!(buf, [0xc0; 1200]);
        assert_eq!(meta[0].addr, host.peer_addr()?);
        Ok(host)
    }

    #[cfg(flashlink_router)]
    #[tokio::test]
    async fn mapped_socket_cancels_once_after_final_owner_or_early_exit() -> io::Result<()> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let drops = Arc::new(AtomicUsize::new(0));
        let mut host = Agent::start(None, None)?;
        let count = drops.clone();
        host.pending.on_close(move || {
            count.fetch_add(1, Ordering::Relaxed);
        });
        drop(host);
        assert_eq!(drops.load(Ordering::Relaxed), 1);
        let client = Agent::start(None, None)?;
        let offer = client.description()?;
        let mut host = Agent::start(Some(&offer), None)?;
        let count = drops.clone();
        host.pending.on_close(move || {
            count.fetch_add(1, Ordering::Relaxed);
        });
        let _client = client.nominate(&host.description()?).await?;
        let path = host.nominate(&offer).await?;
        let peer = path.clone();
        drop(path);
        assert_eq!(drops.load(Ordering::Relaxed), 1);
        drop(peer);
        assert_eq!(drops.load(Ordering::Relaxed), 2);
        Ok(())
    }

    #[tokio::test]
    async fn first_initial_survives_delayed_host_poll() -> io::Result<()> {
        let client = Agent::start(None, None)?;
        let offer = client.description()?;
        let host = Agent::start(Some(&offer), None)?;
        let client = client.nominate(&host.description()?).await?;
        first_initial(&client, host, &offer).await?;
        Ok(())
    }

    #[tokio::test]
    async fn peer_reflexive_pair_accepts_first_initial_but_rejects_old_port() -> io::Result<()> {
        // Use this machine's own non-loopback address. No public discovery
        // service or relay is contacted by this test.
        let client = Agent::start(None, None)?;
        let addr = client.hosts[0];
        let other = UdpSocket::bind(SocketAddr::new(addr.ip(), 0))?;
        // Simulate a NAT reporting a different external UDP port to the
        // discovery server. The authenticated client checks from its real port.
        let single = |agent: &Agent, target: SocketAddr| {
            let (credentials, _) = agent.sdp.split_once("a=candidate:").unwrap();
            format!("{credentials}a=candidate:1 1 UDP 123 {} {} typ host\r\na=end-of-candidates\r\na=ice-options:ice2\r\n", target.ip(), target.port())
        };
        let offer = single(&client, other.local_addr()?);
        let host = Agent::start(Some(&offer), None)?;
        let answer = single(&host, SocketAddr::new(addr.ip(), host.hosts[0].port()));
        let client = client.nominate(&answer).await?;
        let host = first_initial(&client, host, &offer).await?;
        let destination = client.peer_addr()?;
        assert_eq!(host.peer_addr()?, addr);
        assert!(!candidates(&offer).unwrap().contains(&addr));
        assert!(candidates(&offer).unwrap().contains(&other.local_addr()?));
        let mut meta = [RecvMeta::default()];
        let mut buf = [0; 3];
        let mut bufs = [IoSliceMut::new(&mut buf)];
        let mut recv = |cx: &mut std::task::Context<'_>| host.poll_recv(cx, &mut bufs, &mut meta);
        other.send_to(b"bad", destination)?;
        assert!(timeout(Duration::from_millis(150), poll_fn(&mut recv))
            .await
            .is_err());
        client.try_send(&Transmit {
            destination,
            contents: b"yes",
            segment_size: None,
            ecn: None,
            src_ip: None,
        })?;
        timeout(Duration::from_secs(2), poll_fn(&mut recv)).await??;
        assert_eq!(&buf, b"yes");
        assert_eq!(meta[0].addr, host.peer_addr()?);
        Ok(())
    }
}
