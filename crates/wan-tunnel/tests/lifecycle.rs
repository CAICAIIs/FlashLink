// SPDX-License-Identifier: GPL-3.0-only
//! Session termination and individual stream failure must both release their resources.

use flashlink_wan_tunnel::{
    ClientBridge, ClientBridgeConfig, HostBridge, HostBridgeConfig, Identity, TcpRoute,
    TransportTuning, UdpRoute,
};
use std::net::Ipv4Addr;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;

const DEADLINE: Duration = Duration::from_secs(3);
const LOCALHOST: Ipv4Addr = Ipv4Addr::LOCALHOST;

fn identity() -> Identity {
    let cert = rcgen::generate_simple_self_signed(vec!["lifecycle.test".into()]).unwrap();
    Identity::from_pem(
        cert.cert.pem().as_bytes(),
        cert.key_pair.serialize_pem().as_bytes(),
    )
    .unwrap()
}

// Search disjoint port blocks so the tests can run concurrently.
fn free_base(start: u16) -> u16 {
    (start..start + 256)
        .step_by(32)
        .find(|&base| {
            TcpRoute::ALL
                .iter()
                .all(|route| std::net::TcpListener::bind((LOCALHOST, route.port(base))).is_ok())
                && UdpRoute::ALL
                    .iter()
                    .all(|route| std::net::UdpSocket::bind((LOCALHOST, route.port(base))).is_ok())
        })
        .expect("no free loopback port block")
}

async fn pair(base: u16, max_tcp_flows: usize) -> (HostBridge, ClientBridge, TcpListener) {
    let sidecar = TcpListener::bind((LOCALHOST, 0)).await.unwrap();
    let host_id = identity();
    let client_id = identity();
    let bind_addr = (LOCALHOST, 0).into();
    let host = HostBridge::start(
        &host_id,
        HostBridgeConfig {
            base_port: 47989,
            sidecar_port: sidecar.local_addr().unwrap().port(),
            bind_addr,
            expected_client_fingerprint: client_id.fingerprint().into(),
            tuning: TransportTuning {
                max_tcp_flows,
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    let client = ClientBridge::connect(
        &client_id,
        ClientBridgeConfig {
            base_port: base,
            bind_addr,
            remote_addr: host.local_addr(),
            expected_host_fingerprint: host_id.fingerprint().into(),
            tuning: Default::default(),
        },
    )
    .await
    .unwrap();
    (host, client, sidecar)
}

// Read a byte through the tunnel before triggering cancellation. A TCP accept
// alone can complete before the host's forwarding task has started.
async fn accept_flow(sidecar: &TcpListener) -> TcpStream {
    timeout(DEADLINE, async {
        let (mut stream, _) = sidecar.accept().await.unwrap();
        assert_eq!(stream.read_u8().await.unwrap(), 42);
        stream
    })
    .await
    .expect("session stream did not reach the sidecar")
}

async fn open_flow(base: u16, sidecar: &TcpListener) -> (TcpStream, TcpStream) {
    let mut local = TcpStream::connect((LOCALHOST, TcpRoute::Session.port(base)))
        .await
        .unwrap();
    local.write_u8(42).await.unwrap();
    (local, accept_flow(sidecar).await)
}

#[tokio::test]
async fn explicit_shutdown_releases_ports_and_clears_host_activity() {
    let base = free_base(45000);
    let (host, client, sidecar) = pair(base, 1).await;
    let _idle = open_flow(base, &sidecar).await;
    timeout(DEADLINE, client.shutdown()).await.unwrap();
    let (next_host, next_client, _) = pair(base, 1).await;
    timeout(DEADLINE, host.wait_closed()).await.unwrap();
    assert_eq!(host.telemetry().tcp_streams_active, 0);
    host.shutdown().await;
    next_client.shutdown().await;
    next_host.shutdown().await;
}

#[tokio::test]
async fn dropping_client_with_idle_flows_ends_host_session() {
    let base = free_base(45300);
    let (host, client, sidecar) = pair(base, 4).await;
    let mut sockets = Vec::new();
    for _ in 0..4 {
        sockets.push(open_flow(base, &sidecar).await);
    }
    assert_eq!(host.telemetry().tcp_streams_active, 4);
    drop(client);
    timeout(DEADLINE, host.wait_closed()).await.unwrap();
    assert_eq!(host.telemetry().tcp_streams_active, 0);
    assert!(host.telemetry().quic.is_none());
    drop(sockets);
    host.shutdown().await;
}

#[tokio::test]
async fn remote_close_releases_flows_and_ports_before_client_is_dropped() {
    let base = free_base(45600);
    let (host, client, sidecar) = pair(base, 1).await;
    let _idle = open_flow(base, &sidecar).await;
    assert_eq!(client.telemetry().tcp_streams_active, 1);
    host.shutdown().await;
    timeout(DEADLINE, client.wait_closed()).await.unwrap();
    assert!(client.is_closed());
    assert_eq!(client.telemetry().tcp_streams_active, 0);
    // A new bridge must be able to bind every TCP and UDP route immediately.
    let (next_host, next_client, _) = pair(base, 1).await;
    client.shutdown().await;
    next_client.shutdown().await;
    next_host.shutdown().await;
}

#[tokio::test]
async fn reset_and_stop_each_release_the_only_host_permit() {
    let base = free_base(45900);
    let (host, client, sidecar) = pair(base, 1).await;
    for reset in [true, false] {
        let (mut send, mut recv) = client.connection().open_bi().await.unwrap();
        send.write_all(&TcpRoute::Session.encode_header())
            .await
            .unwrap();
        send.write_all(&[42]).await.unwrap();
        let _idle = accept_flow(&sidecar).await;
        assert_eq!(host.telemetry().tcp_streams_active, 1);
        if reset {
            send.reset(1u32.into()).unwrap();
            let response = timeout(DEADLINE, recv.read(&mut [0])).await.unwrap();
            assert!(matches!(response, Err(quinn::ReadError::Reset(_))));
        } else {
            recv.stop(1u32.into()).unwrap();
            assert!(timeout(DEADLINE, send.stopped())
                .await
                .unwrap()
                .unwrap()
                .is_some());
        }
        assert_eq!(host.telemetry().tcp_streams_active, 0);
    }

    // A normal flow must still work on the same connection, including a
    // host-initiated half-close followed by data in the opposite direction.
    let (mut local, mut upstream) = open_flow(base, &sidecar).await;
    upstream.shutdown().await.unwrap();
    assert_eq!(
        timeout(DEADLINE, local.read(&mut [0]))
            .await
            .unwrap()
            .unwrap(),
        0
    );
    local.write_u8(7).await.unwrap();
    assert_eq!(
        timeout(DEADLINE, upstream.read_u8())
            .await
            .unwrap()
            .unwrap(),
        7
    );
    assert_eq!(host.telemetry().tcp_streams_rejected, 0);
    client.shutdown().await;
    host.shutdown().await;
}
