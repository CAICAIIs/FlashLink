// SPDX-License-Identifier: GPL-3.0-only
//! Use the local test_turn_server fixture only. No real user credentials.
use super::{client, host, ice, sign, BASE, IP, SESSION};
use flashlink_wan_signaling::ice as wire;
use flashlink_wan_tunnel::{
    ice_agent::Agent, ClientBridge, ClientBridgeConfig, HostBridge, HostBridgeConfig, NetworkIce,
    TunnelError, UdpRoute,
};
use rsa::rand_core::{OsRng, RngCore};
use std::io::{BufRead, BufReader, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::process::{Child, Command, Stdio};
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::sync::watch;
use tokio::time::timeout;

#[test]
fn personal_relay_requires_its_own_signed_transcript() {
    let relay = ice(31001, "aBCd")
        .replace("127.0.0.1", "192.0.2.1")
        .replace("typ host", "typ relay raddr 0.0.0.0 rport 0");
    let remote = ice(31002, "xyz+")
        .replace("127.0.0.1", "192.0.2.2")
        .replace("0123456789", "9876543210");
    let offer = sign("offer", &wire::turn_offer_data(&relay).unwrap());
    let answer = sign(
        "answer",
        &wire::turn_answer_data(&offer.data, &remote, BASE).unwrap(),
    );
    let h = host().signing.id();
    let c = client().signing.id();
    let check = |o: &super::Envelope, a: &super::Envelope| {
        NetworkIce::verify_turn(o, a, SESSION, h, c, BASE).map(|_| ())
    };
    assert_eq!(check(&offer, &answer), Ok(()));
    assert!(NetworkIce::verify(&offer, &answer, SESSION, h, c, BASE).is_err());
    assert!(NetworkIce::verify_turn_offer(&offer, SESSION, c, h).is_err());
    assert!(NetworkIce::verify_turn(&offer, &answer, SESSION, h, c, BASE + 1).is_err());
    let mut other = offer.clone();
    other.data = other.data.replace("31001", "31004");
    assert_eq!(check(&other, &answer), Err(TunnelError::Identity));
    assert_eq!(
        check(&sign("offer", &other.data), &answer),
        Err(TunnelError::Binding)
    );
    assert!(check(
        &offer,
        &sign("answer", &answer.data.replace("ice-turn-udp", "ice-udp"))
    )
    .is_err());
    assert!(Agent::answer(&relay, "stun:127.0.0.1").is_err());
    assert!(Agent::answer_turn(&remote, "stun:127.0.0.1").is_err());
}

struct Fixture(Child);

impl Drop for Fixture {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.wait();
    }
}

// Keep only sizes and message counters. The proxy never writes packet contents.
#[derive(Default, Debug)]
struct Counts {
    permissions: usize,
    channels: usize,
    refreshed: usize,
    released: usize,
    max_channel_bytes: usize,
}

impl Counts {
    fn observe(&mut self, packet: &[u8]) {
        let kind = u16::from_be_bytes(packet[..2].try_into().unwrap());
        match kind {
            0x0008 => self.permissions += 1,
            0x0009 => self.channels += 1,
            0x4000..=0x7fff => self.max_channel_bytes = self.max_channel_bytes.max(packet.len()),
            0x0004 => {
                let mut attrs = &packet[20..];
                while attrs.len() >= 4 {
                    let len = u16::from_be_bytes([attrs[2], attrs[3]]) as usize;
                    if attrs[..4] == [0, 0x0d, 0, 4] {
                        if attrs[4..8] == [0; 4] {
                            self.released += 1;
                        } else {
                            self.refreshed += 1;
                        }
                        break;
                    }
                    attrs = &attrs[4 + len.next_multiple_of(4)..];
                }
            }
            _ => {}
        }
    }
}

async fn forward(socket: UdpSocket, server: SocketAddr, lose_refresh: bool) -> Counts {
    // Only the client-facing leg may use IPv6. The fixture still allocates
    // an IPv4 relay, as required by the signed TURN offer.
    let local_ip = socket.local_addr().unwrap().ip();
    let upstream = UdpSocket::bind((server.ip(), 0)).await.unwrap();
    upstream.connect(server).await.unwrap();
    let mut stats = Counts::default();
    let mut client = None;
    let mut buffer = [0; 4096];
    let mut reply = [0; 4096];
    loop {
        let (n, from) = tokio::select! {
            packet = socket.recv_from(&mut buffer) => packet.unwrap(),
            received = upstream.recv(&mut reply), if client.is_some() => {
                let packet = &reply[..received.unwrap()];
                socket.send_to(packet, client.unwrap()).await.unwrap();
                if stats.released > 0 && packet.starts_with(&[1, 4]) {
                    return stats;
                }
                continue;
            }
        };
        let packet = &buffer[..n];
        if from.ip() == local_ip && *client.get_or_insert(from) == from {
            let refreshed = stats.refreshed;
            stats.observe(packet);
            // Drop the first non-zero Refresh, never the release. Passing
            // the original expiry then requires a successful retransmission.
            if lose_refresh && refreshed == 0 && stats.refreshed == 1 {
                continue;
            }
            upstream.send(packet).await.unwrap();
        }
    }
}

// A local private IP is needed because the network protocol rejects loopback
// relay candidates. The proxy may listen on IPv6 loopback for the client.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires FLASHLINK_TEST_TURN_SERVER and FLASHLINK_TEST_TURN_IP"]
async fn signed_quic_via_personal_turn() {
    personal_turn(false, 31500).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires IPv6, FLASHLINK_TEST_TURN_SERVER and FLASHLINK_TEST_TURN_IP"]
async fn signed_quic_via_personal_turn_ipv6_listener() {
    personal_turn(true, 31600).await;
}

async fn personal_turn(ipv6: bool, local_base: u16) {
    let ip: Ipv4Addr = std::env::var("FLASHLINK_TEST_TURN_IP")
        .unwrap()
        .parse()
        .unwrap();
    assert!(ip.is_private());
    let listener = if ipv6 {
        IpAddr::V6(Ipv6Addr::LOCALHOST)
    } else {
        IpAddr::V4(ip)
    };
    let socket = UdpSocket::bind((listener, 0)).await.unwrap();
    let endpoint = format!("turn:{}", socket.local_addr().unwrap());
    let mut key = [0u8; 32];
    OsRng.fill_bytes(&mut key);
    let secret = flashlink_wan_signaling::fingerprint(&key);
    let mut fixture = Fixture(
        Command::new(std::env::var_os("FLASHLINK_TEST_TURN_SERVER").unwrap())
            .arg(ip.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    writeln!(fixture.0.stdin.as_mut().unwrap(), "{secret}").unwrap();
    let mut line = String::new();
    BufReader::new(fixture.0.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let server = SocketAddr::from((ip, line.trim().parse::<u16>().unwrap()));
    let long = std::env::var_os("FLASHLINK_TEST_TURN_REFRESH").is_some();
    let stats = tokio::spawn(forward(socket, server, long));
    let host_id = host().tunnel();
    let client_id = client().tunnel();
    let client_agent = Agent::offer_turn(&endpoint, "flashlink-test", &secret).unwrap();
    let desc = client_agent.description().unwrap();
    assert!(!desc.contains(&secret) && !desc.contains("flashlink-test"));
    let relay = wire::relay_candidate(&desc).unwrap();
    assert_eq!(relay.ip(), ip);
    let offer = sign("offer", &wire::turn_offer_data(&desc).unwrap());
    let remote = NetworkIce::verify_turn_offer(
        &offer,
        SESSION,
        host_id.fingerprint(),
        client_id.fingerprint(),
    )
    .unwrap();
    // A local silent STUN socket deliberately supplies no public candidates.
    let silent = UdpSocket::bind((IP, 0)).await.unwrap();
    let host_agent =
        Agent::answer_turn(remote, &format!("stun:{}", silent.local_addr().unwrap())).unwrap();
    let (base, sink) = (28000..29000)
        .find_map(|base| {
            std::net::UdpSocket::bind((IP, UdpRoute::Video.port(base))).ok()?;
            std::net::UdpSocket::bind((IP, UdpRoute::Control.port(base)))
                .ok()
                .map(|s| (base, s))
        })
        .unwrap();
    sink.set_nonblocking(true).unwrap();
    let sink = UdpSocket::from_std(sink).unwrap();
    let answer = sign(
        "answer",
        &wire::turn_answer_data(&offer.data, &host_agent.description().unwrap(), base).unwrap(),
    );
    let pair = || {
        NetworkIce::verify_turn(
            &offer,
            &answer,
            SESSION,
            host_id.fingerprint(),
            client_id.fingerprint(),
            base,
        )
        .unwrap()
    };
    let (h, c) = tokio::join!(
        pair().nominate(host_agent, &host_id),
        pair().nominate(client_agent, &client_id)
    );
    let (host_session, h) = h.expect("host nomination");
    let (client_session, c) = c.expect("client nomination");
    assert_eq!(h.peer_addr().unwrap(), relay);
    assert_eq!(c.advertised_addr().unwrap(), relay);
    let (permit, authorized) = watch::channel(true);
    let cfg = HostBridgeConfig {
        base_port: base,
        sidecar_port: 1,
        bind_addr: h.local_addr().unwrap(),
        expected_client_fingerprint: client_id.fingerprint().into(),
        tuning: Default::default(),
    };
    let host = HostBridge::start_ice(&host_id, cfg, h, host_session, authorized)
        .await
        .unwrap();
    let cfg = ClientBridgeConfig {
        base_port: local_base,
        bind_addr: c.local_addr().unwrap(),
        remote_addr: c.peer_addr().unwrap(),
        expected_host_fingerprint: host_id.fingerprint().into(),
        tuning: Default::default(),
    };
    let viewer = ClientBridge::connect_ice(&client_id, cfg, c, client_session)
        .await
        .unwrap();
    let q = viewer.telemetry().quic.unwrap();
    assert_eq!(viewer.video_packet_size(), Some(1136));
    let payload = q.max_datagram_size as usize - 1; // one route byte
    eprintln!(
        "QUIC MTU={} DATAGRAM={} payload={payload}",
        q.current_mtu, q.max_datagram_size
    );
    assert_eq!(q.current_mtu, 1200);
    assert!(payload >= 1100);
    let player = UdpSocket::bind((IP, 0)).await.unwrap();
    let target = (IP, UdpRoute::Control.port(local_base));
    timeout(Duration::from_secs(if long { 145 } else { 10 }), async {
        player.send_to(&vec![0; payload + 1], target).await.unwrap();
        while viewer.telemetry().control.dropped_oversize == 0 {
            tokio::task::yield_now().await;
        }
        // Cross the original 120 s lease while also exercising consent checks.
        for i in 0..=if long { 25 } else { 0 } {
            if i > 0 {
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            let bytes = vec![i; payload];
            let mut buf = [0; 1500];
            player.send_to(&bytes, target).await.unwrap();
            let (n, source) = timeout(Duration::from_secs(3), sink.recv_from(&mut buf))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(&buf[..n], bytes);
            sink.send_to(&bytes, source).await.unwrap();
            let n = timeout(Duration::from_secs(3), player.recv(&mut buf))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(&buf[..n], bytes);
        }
        assert_eq!(viewer.telemetry().control.dropped_oversize, 1);
        super::video::downlink(&host, base, local_base, 1152, true).await;
        permit.send(false).unwrap();
        host.wait_closed().await;
        viewer.wait_closed().await;
        assert_eq!(viewer.close_reason(), Some(TunnelError::Revoked));
        viewer.shutdown().await;
        host.shutdown().await;
    })
    .await
    .unwrap();
    let stats = timeout(Duration::from_secs(4), stats)
        .await
        .expect("missing TURN deallocation success")
        .unwrap();
    eprintln!("TURN {stats:?}");
    assert!(stats.permissions > 0 && stats.channels > 0 && stats.released > 0);
    assert!((1200..=1204).contains(&stats.max_channel_bytes));
    if long {
        assert!(stats.refreshed >= 2);
    }
}
