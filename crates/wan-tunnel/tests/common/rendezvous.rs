// SPDX-License-Identifier: GPL-3.0-only
//! Only signed metadata reaches the local HTTPS service. Terminate it before
//! the QUIC handshake to prove that neither endpoint needs it to relay bytes.
use super::*;
use flashlink_host_core::wan_http::Coordinator;
use flashlink_wan_signaling::{fingerprint, unix_time, Operation};
use rsa::rand_core::{OsRng, RngCore};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

struct LocalServer {
    process: Child,
    dir: PathBuf,
}

impl Drop for LocalServer {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
        let _ = fs::remove_file(self.dir.join("cert.pem"));
        let _ = fs::remove_file(self.dir.join("key.pem"));
        let _ = fs::remove_dir(&self.dir);
    }
}

fn local_server(nonce: &str) -> (LocalServer, Coordinator) {
    let binary = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tools/wan-probe/server/target/debug")
        .join(format!("wan-coordinator{}", std::env::consts::EXE_SUFFIX));
    assert!(binary.is_file(), "build the local debug coordinator first");
    let dir = std::env::temp_dir().join(format!("flashlink-https-{nonce}"));
    let tls = rcgen::generate_simple_self_signed(vec![IP.to_string()]).unwrap();
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("cert.pem"), tls.cert.pem()).unwrap();
    fs::write(dir.join("key.pem"), tls.key_pair.serialize_pem()).unwrap();
    let process = Command::new(binary)
        .env_remove("FLASHLINK_PROBE_TOKEN")
        .current_dir(&dir)
        .args([
            "--https",
            "127.0.0.1:0",
            "--cert",
            "cert.pem",
            "--key",
            "key.pem",
        ])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut server = LocalServer { process, dir };
    let mut line = String::new();
    BufReader::new(server.process.stderr.as_mut().unwrap())
        .read_line(&mut line)
        .unwrap();
    let addr: SocketAddr = line
        .trim()
        .strip_prefix("HTTPS coordinator listening on ")
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(addr.ip(), IP);
    let profile = serde_json::json!({
        "url": format!("https://{addr}"), "stun": "stun:127.0.0.1:3478",
        "certSha256": fingerprint(tls.cert.der()), "caPem": tls.cert.pem()
    });
    let service = Coordinator::from_profile(&serde_json::to_vec(&profile).unwrap()).unwrap();
    (server, service)
}

#[tokio::test]
#[ignore = "requires cargo build --manifest-path tools/wan-probe/server/Cargo.toml"]
async fn signed_https_then_quic_without_coordinator() {
    let session = format!("{:016x}{:016x}", OsRng.next_u64(), OsRng.next_u64());
    let (server, service) = local_server(&session);
    let socket = StdUdpSocket::bind((IP, 0)).unwrap();
    let endpoint = socket.local_addr().unwrap();
    let sidecar = TcpListener::bind((IP, 0)).await.unwrap();
    let base = free_base(31000);
    let local = free_base(32500);
    let host = &host().signing;
    let viewer = &client().signing;
    let roster = format!("{base}\n{}", viewer.id());
    assert_eq!(
        service.paired_presence(true, false).unwrap(),
        Operation::PollTurn
    );
    let op = service.paired_presence(true, true).unwrap();
    assert_eq!(op, Operation::PollTurnTransportV2);
    let poll = || host.sign(op.as_str(), host.id(), "", "", &roster).unwrap();
    let first = poll();
    assert!(service.exchange(&first).unwrap().is_none());
    assert!(service.supports_paired_transport_v2().unwrap());
    let client_request = |op| {
        viewer
            .sign(op, host.id(), viewer.id(), &session, "")
            .unwrap()
    };
    let location = service
        .exchange_json(&client_request("locate"))
        .unwrap()
        .unwrap();
    assert_eq!(location["pairedTransportV2"], true);
    assert_eq!(location["base"], base);
    let request = offer(&session);
    assert!(service.exchange(&request).unwrap().is_none());
    // A signed poll replay must not refresh presence or take delivery twice.
    assert!(service.exchange(&first).unwrap().is_none());
    while unix_time() == first.time {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let delivery = service.exchange(&poll()).unwrap().unwrap();
    let received = delivery.offer();
    assert_eq!(received.client, viewer.id());
    assert_eq!(received.host, host.id());
    let data = PairedSession::answer_data(received, endpoint, base).unwrap();
    let response = answer(&received.session, &data);
    let (permit, authorized) = watch::channel(true);
    let bridge = HostBridge::start_bound(
        &identity::host().tunnel(),
        host_config(endpoint, base, &sidecar),
        socket,
        PairedSession::verify(received, &response, &session).unwrap(),
        authorized,
    )
    .await
    .unwrap();
    assert!(service.exchange(&response).unwrap().is_none());
    let reply = service.exchange(&client_request("read")).unwrap().unwrap();
    let verified = PairedSession::verify(&request, reply.offer(), &session).unwrap();
    drop(server);
    assert!(service.supports_paired_transport_v2().is_err());
    // An inactive direct backend must never probe the capability URL.
    assert_eq!(
        service.paired_presence(false, false).unwrap(),
        Operation::Poll
    );
    let tunnel =
        ClientBridge::connect_bound(&client().tunnel(), client_config(endpoint, local), verified)
            .await
            .unwrap();
    timeout(LIMIT, async {
        let mut control = TcpStream::connect((IP, TcpRoute::Session.port(local)))
            .await
            .unwrap();
        control.write_u8(26).await.unwrap();
        let (mut remote, _) = sidecar.accept().await.unwrap();
        assert_eq!(remote.read_u8().await.unwrap(), 26);
        let route = UdpRoute::Video;
        let source = UdpSocket::bind((IP, route.port(base))).await.unwrap();
        let player = UdpSocket::bind((IP, 0)).await.unwrap();
        player
            .send_to(b"ping", (IP, route.port(local)))
            .await
            .unwrap();
        let mut buf = [0; 16];
        let (n, peer) = source.recv_from(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"ping");
        source.send_to(b"video", peer).await.unwrap();
        let (n, _) = player.recv_from(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"video");
        permit.send(false).unwrap();
        bridge.wait_closed().await;
        tunnel.wait_closed().await;
        assert_eq!(tunnel.close_reason(), Some(TunnelError::Revoked));
    })
    .await
    .unwrap();
}
