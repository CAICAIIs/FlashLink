// SPDX-License-Identifier: GPL-3.0-only
use flashlink_wan_tunnel::{HostBridge, UdpRoute};
use std::net::Ipv4Addr;
use tokio::net::UdpSocket;

/// Test the downlink on the real Video route, including the tunnel's route byte.
/// Call inside the session's timeout, before sending any other video.
pub async fn downlink(
    host: &HostBridge,
    host_base: u16,
    client_base: u16,
    wire_size: usize,
    check_limit: bool,
) {
    let ip = Ipv4Addr::LOCALHOST;
    let video = UdpRoute::Video;
    let source = UdpSocket::bind((ip, video.port(host_base))).await.unwrap();
    let player = UdpSocket::bind((ip, 0)).await.unwrap();
    player
        .send_to(b"ping", (ip, video.port(client_base)))
        .await
        .unwrap();
    let mut buf = [0; 1500];
    let (n, bridge) = source.recv_from(&mut buf).await.unwrap();
    assert_eq!(&buf[..n], b"ping");

    // The wire size includes the extra 16 bytes of RTP headers. If the
    // path or peer is the limiting factor, the next aligned step must fail.
    for marker in 1..=2 {
        if check_limit && marker == 2 {
            source
                .send_to(&vec![0; wire_size + 16], bridge)
                .await
                .unwrap();
            while host.telemetry().video.dropped_oversize == 0 {
                tokio::task::yield_now().await;
            }
        }
        let payload = vec![marker; wire_size];
        source.send_to(&payload, bridge).await.unwrap();
        let n = player.recv(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], payload);
    }
    assert_eq!(
        host.telemetry().video.dropped_oversize,
        u64::from(check_limit)
    );
}
