// SPDX-License-Identifier: GPL-3.0-only
//! Use real libjuice sockets and signed descriptions. All traffic stays local.
use super::{client, host, ice, sign, BASE, IP, SESSION};
use flashlink_wan_signaling::ice as wire;
use flashlink_wan_tunnel::{ice_agent::Agent, NetworkIce, TunnelError};
use std::net::{SocketAddr, UdpSocket};
use std::thread;
use std::time::Duration;

fn observer(mapped_port: u16) -> (String, thread::JoinHandle<SocketAddr>) {
    let socket = UdpSocket::bind((IP, 0)).unwrap();
    let url = format!("stun:{}", socket.local_addr().unwrap());
    socket
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let observed = thread::spawn(move || {
        let mut packet = [0; 1024];
        let (size, src) = socket.recv_from(&mut packet).unwrap();
        assert!(size >= 20 && packet[..2] == [0, 1]);
        let mut reply = vec![1, 1, 0, 12];
        reply.extend_from_slice(&packet[4..20]);
        reply.extend_from_slice(&[0, 0x20, 0, 8, 0, 1]);
        reply.extend_from_slice(&(mapped_port ^ 0x2112).to_be_bytes());
        reply.extend_from_slice(&(0xcb007105u32 ^ 0x2112a442).to_be_bytes());
        socket.send_to(&reply, src).unwrap();
        src
    });
    (url, observed)
}

#[test]
fn two_observers_compare_the_same_socket_without_guessing_a_nat_type() {
    for (port, expected) in [(50000, "same"), (50001, "changed")] {
        let (primary, a) = observer(50000);
        let (alternate, b) = observer(port);
        let agent = Agent::offer_observed(&primary, &alternate).unwrap();
        assert_eq!(a.join().unwrap(), b.join().unwrap());
        assert_eq!(agent.mapping(), expected);
    }
    let (primary, a) = observer(50000);
    let agent = Agent::offer_observed(&primary, &primary).unwrap();
    a.join().unwrap();
    assert_eq!(agent.mapping(), "primary_only");

    let silent = UdpSocket::bind((IP, 0)).unwrap();
    let silent_url = format!("stun:{}", silent.local_addr().unwrap());
    let (primary, a) = observer(50000);
    let started = std::time::Instant::now();
    let agent = Agent::offer_observed(&primary, &silent_url).unwrap();
    a.join().unwrap();
    assert_eq!(agent.mapping(), "primary_only");
    assert!(started.elapsed() < Duration::from_millis(800));

    let (alternate, b) = observer(50001);
    let agent = Agent::offer_observed(&silent_url, &alternate).unwrap();
    b.join().unwrap();
    assert_eq!(agent.mapping(), "alternate_only");
}

#[derive(Clone, Copy)]
enum Peer {
    Silent,
    Empty,
    Oversized,
    Malformed,
    WrongCredentials,
}

async fn probe(peer: Peer, mixed: bool) -> TunnelError {
    let (primary, a) = observer(50000);
    let agent = Agent::offer_observed(&primary, "").unwrap();
    a.join().unwrap();
    assert_eq!(agent.mapping(), "primary_only");
    let description = agent.description().unwrap();
    let here = wire::candidates(&description)
        .unwrap()
        .into_iter()
        .find(|a| a.ip().to_string() != "203.0.113.5")
        .unwrap();
    let sink = UdpSocket::bind((here.ip(), 0)).unwrap();
    sink.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
    let remote =
        ice(sink.local_addr().unwrap().port(), "Hr45").replace("127.0.0.1", &here.ip().to_string());
    let offer = sign("offer", &wire::offer_data(&description).unwrap());
    let answer = sign(
        "answer",
        &wire::answer_data(&offer.data, &remote, BASE).unwrap(),
    );
    let transcript = NetworkIce::verify(
        &offer,
        &answer,
        SESSION,
        host().signing.id(),
        client().signing.id(),
        BASE,
    )
    .unwrap();
    let fixture = thread::spawn(move || {
        let mut buf = [0; 2048];
        let (n, src) = sink.recv_from(&mut buf).unwrap();
        assert!(n >= 20 && buf[..2] == [0, 1]);
        match peer {
            Peer::Silent => {}
            Peer::Empty => {
                sink.send_to(&[], src).unwrap();
            }
            Peer::Oversized => {
                sink.send_to(&[0; 4097], src).unwrap();
            }
            Peer::Malformed => {
                sink.send_to(b"bad", src).unwrap();
            }
            Peer::WrongCredentials => {
                // The outgoing request uses the remote password, not the
                // local one. Echoing it fails the receiver's integrity check.
                sink.send_to(&buf[..n], src).unwrap();
            }
        }
        sink // keep the endpoint bound across retransmissions
    });
    let expect_silence = mixed && matches!(peer, Peer::Silent);
    let agent = if mixed {
        agent.with_silent_relay()
    } else {
        agent
    };
    let started = std::time::Instant::now();
    let result = transcript.nominate(agent, &client().tunnel()).await;
    assert!(started.elapsed() >= Duration::from_secs(if expect_silence { 3 } else { 10 }));
    fixture.join().unwrap();
    result.err().expect("no peer completed ICE")
}

#[tokio::test]
async fn only_verified_direct_checks_without_any_peer_traffic_report_silence() {
    let (silent, empty, oversized, malformed, auth, direct_only) = tokio::join!(
        probe(Peer::Silent, true),
        probe(Peer::Empty, true),
        probe(Peer::Oversized, true),
        probe(Peer::Malformed, true),
        probe(Peer::WrongCredentials, true),
        probe(Peer::Silent, false)
    );
    assert_eq!(silent, TunnelError::IceNoResponse);
    assert_eq!(empty, TunnelError::Network);
    assert_eq!(oversized, TunnelError::Network);
    assert_eq!(malformed, TunnelError::Network);
    assert_eq!(auth, TunnelError::Network);
    assert_eq!(direct_only, TunnelError::Network);
}
