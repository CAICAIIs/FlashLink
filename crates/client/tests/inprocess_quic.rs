// SPDX-License-Identifier: GPL-3.0-only
//! End-to-end tests for the cross-platform in-process QUIC client tunnel
//! (`quic_tunnel`), covering direct UDP, platform signer callbacks, revocation,
//! cancellation, 10-round port reuse, native ICE, and local personal TURN
//! without spawning `wan_bridge`.

#[cfg(feature = "native-ice")]
use flashlink_client::quic_tunnel::IceConnect;
use flashlink_client::quic_tunnel::{failure_from_tunnel, DirectConnect, QuicTunnel};
use flashlink_client::session::Failure;
use flashlink_client::transport::{Carrier, Link, Path};
use flashlink_wan_signaling::{quic as quic_wire, Envelope, Identity as SigningIdentity};
use flashlink_wan_tunnel::{
    HostBridge, HostBridgeConfig, Identity, PairedSession, TcpRoute, TransportTuning, TunnelError,
    UdpRoute,
};
use rsa::{
    pkcs8::{DecodePrivateKey, EncodePrivateKey},
    rand_core::OsRng,
    Pss, RsaPrivateKey,
};
use rustls::pki_types::PrivatePkcs8KeyDer;
use sha2::{Digest, Sha256};
use std::io;
use std::net::{Ipv4Addr, SocketAddr, TcpListener as StdTcpListener, UdpSocket as StdUdpSocket};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::watch;
use tokio::time::timeout;

struct Credentials {
    cert_der: Vec<u8>,
    key_der: Vec<u8>,
    signing: SigningIdentity,
}

impl Credentials {
    fn generate(name: &str) -> Self {
        let key = RsaPrivateKey::new(&mut OsRng, 2048).unwrap();
        let key_der = key.to_pkcs8_der().unwrap().as_bytes().to_vec();
        let pair = rcgen::KeyPair::try_from(key_der.as_slice()).unwrap();
        let cert = rcgen::CertificateParams::new(vec![name.to_owned()])
            .unwrap()
            .self_signed(&pair)
            .unwrap();
        let signing =
            SigningIdentity::from_pem(cert.pem().as_bytes(), pair.serialize_pem().as_bytes())
                .unwrap();
        Self {
            cert_der: cert.der().to_vec(),
            key_der,
            signing,
        }
    }

    fn tunnel(&self) -> Identity {
        Identity::from_der(
            self.cert_der.clone().into(),
            PrivatePkcs8KeyDer::from(self.key_der.clone()).into(),
        )
    }

    fn platform_client(&self, calls: Arc<AtomicUsize>) -> Identity {
        let key = RsaPrivateKey::from_pkcs8_der(&self.key_der).unwrap();
        Identity::from_platform_client(self.cert_der.clone().into(), move |message| {
            calls.fetch_add(1, Ordering::Relaxed);
            key.sign_with_rng(
                &mut OsRng,
                Pss::new_with_salt::<Sha256>(32),
                &Sha256::digest(message),
            )
            .map_err(io::Error::other)
        })
    }
}

fn host_creds() -> &'static Credentials {
    static HOST: OnceLock<Credentials> = OnceLock::new();
    HOST.get_or_init(|| Credentials::generate("host.inprocess.test"))
}

fn client_creds() -> &'static Credentials {
    static CLIENT: OnceLock<Credentials> = OnceLock::new();
    CLIENT.get_or_init(|| Credentials::generate("client.inprocess.test"))
}

fn find_free_base(start: u16) -> u16 {
    (start..=62000)
        .step_by(50)
        .find(|&base| {
            [-8i32, -5, 21]
                .iter()
                .all(|off| StdTcpListener::bind((Ipv4Addr::LOCALHOST, (base as i32 + off) as u16)).is_ok())
                && [9i32, 10, 11]
                    .iter()
                    .all(|off| StdUdpSocket::bind((Ipv4Addr::LOCALHOST, (base as i32 + off) as u16)).is_ok())
        })
        .expect("free loopback base port block")
}

fn signed_direct_pair(nonce: &str, endpoint: SocketAddr, host_base: u16) -> (Envelope, Envelope) {
    let offer = client_creds()
        .signing
        .sign(
            "offer",
            host_creds().signing.id(),
            client_creds().signing.id(),
            nonce,
            quic_wire::OFFER,
        )
        .unwrap();
    let answer_data = quic_wire::answer_data(endpoint, host_base).unwrap();
    let answer = host_creds()
        .signing
        .sign(
            "answer",
            host_creds().signing.id(),
            client_creds().signing.id(),
            nonce,
            &answer_data,
        )
        .unwrap();
    (offer, answer)
}

async fn start_direct_host(
    host_base: u16,
    sidecar_port: u16,
    nonce: &str,
) -> (HostBridge, SocketAddr, Envelope, Envelope, watch::Sender<bool>) {
    let socket = StdUdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let host_addr = socket.local_addr().unwrap();
    let (offer, answer) = signed_direct_pair(nonce, host_addr, host_base);
    let session = PairedSession::verify(&offer, &answer, nonce).unwrap();
    let (permit, authorized) = watch::channel(true);
    let cfg = HostBridgeConfig {
        base_port: host_base,
        sidecar_port,
        bind_addr: host_addr,
        expected_client_fingerprint: client_creds().signing.id().to_owned(),
        tuning: TransportTuning::paired_streaming(),
    };
    let bridge = HostBridge::start_bound(&host_creds().tunnel(), cfg, socket, session, authorized)
        .await
        .unwrap();
    (bridge, host_addr, offer, answer, permit)
}

async fn spawn_echo_services(host_base: u16) -> (u16, Vec<tokio::task::JoinHandle<()>>) {
    let mut tasks = Vec::new();
    let sidecar = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let sidecar_port = sidecar.local_addr().unwrap().port();
    let mut tcp_listeners = vec![sidecar];
    for route in [TcpRoute::Https, TcpRoute::Rtsp] {
        tcp_listeners.push(
            TcpListener::bind((Ipv4Addr::LOCALHOST, route.port(host_base)))
                .await
                .unwrap(),
        );
    }
    for listener in tcp_listeners {
        tasks.push(tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 256];
                    if let Ok(n) = stream.read(&mut buf).await {
                        let _ = stream.write_all(&buf[..n]).await;
                    }
                });
            }
        }));
    }
    let udp = UdpSocket::bind((Ipv4Addr::LOCALHOST, UdpRoute::Control.port(host_base)))
        .await
        .unwrap();
    tasks.push(tokio::spawn(async move {
        let mut buf = [0u8; 2048];
        while let Ok((n, from)) = udp.recv_from(&mut buf).await {
            let _ = udp.send_to(&buf[..n], from).await;
        }
    }));
    (sidecar_port, tasks)
}

async fn verify_loopback_forwarding(client_base: u16) {
    for (route, payload) in [
        (TcpRoute::Session, b"ping-session".as_slice()),
        (TcpRoute::Https, b"ping-https".as_slice()),
        (TcpRoute::Rtsp, b"ping-rtsp".as_slice()),
    ] {
        let mut stream = timeout(
            Duration::from_secs(3),
            TcpStream::connect((Ipv4Addr::LOCALHOST, route.port(client_base))),
        )
        .await
        .unwrap()
        .unwrap();
        stream.write_all(payload).await.unwrap();
        let mut reply = vec![0u8; payload.len()];
        timeout(Duration::from_secs(3), stream.read_exact(&mut reply))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reply, payload);
    }
    let local_udp = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let dst = SocketAddr::from((Ipv4Addr::LOCALHOST, UdpRoute::Control.port(client_base)));
    let probe = b"ctrl-echo-inprocess";
    local_udp.send_to(probe, dst).await.unwrap();
    let mut recv = [0u8; 128];
    let (n, _) = timeout(Duration::from_secs(3), local_udp.recv_from(&mut recv))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&recv[..n], probe);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inprocess_direct_quic_platform_signer_forwarding_and_revocation() {
    let host_base = find_free_base(49100);
    let client_base = find_free_base(host_base + 100);
    let (sidecar_port, echo_tasks) = spawn_echo_services(host_base).await;
    let nonce = "a1b2c3d4e5f60718293a4b5c6d7e8f90";
    let (host_bridge, host_addr, offer, answer, permit) =
        start_direct_host(host_base, sidecar_port, nonce).await;

    let calls = Arc::new(AtomicUsize::new(0));
    let tunnel = QuicTunnel::new().unwrap();
    let link = tunnel
        .connect_direct(
            DirectConnect {
                offer: &offer,
                answer: &answer,
                nonce,
                host_pin: host_creds().signing.id(),
                remote_addr: host_addr,
                local_base: client_base,
                automatic: true,
            },
            client_creds().platform_client(calls.clone()),
        )
        .unwrap();

    assert_eq!(
        link,
        Link {
            path: Path::DirectUdp,
            carrier: Carrier::QuicV2,
        }
    );
    assert_eq!(tunnel.link(), Some(link));
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert!(tunnel.video_packet_size().unwrap_or(0) >= 1024);

    verify_loopback_forwarding(client_base).await;

    let stats = tunnel.stats();
    assert!(stats.contains("state=ready") && stats.contains("path=direct_udp"));
    assert!(stats.contains("transport=quic-v2") && !stats.contains("127.0.0.1"));
    assert!(tunnel.path_metrics().is_some());

    permit.send_replace(false);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tunnel.close_reason().is_none() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(tunnel.close_reason(), Some(TunnelError::Revoked));
    assert_eq!(failure_from_tunnel(TunnelError::Revoked, false), Failure::Revoked);

    tunnel.close();
    host_bridge.shutdown().await;
    for t in echo_tasks {
        t.abort();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wrong_host_pin_rejects_without_invoking_platform_signer() {
    let host_base = find_free_base(49400);
    let client_base = find_free_base(host_base + 100);
    let nonce = "11223344556677889900aabbccddeeff";
    let (host_bridge, host_addr, offer, answer, _permit) =
        start_direct_host(host_base, host_base - 8, nonce).await;

    let calls = Arc::new(AtomicUsize::new(0));
    let tunnel = QuicTunnel::new().unwrap();
    let err = tunnel
        .connect_direct(
            DirectConnect {
                offer: &offer,
                answer: &answer,
                nonce,
                host_pin: client_creds().signing.id(),
                remote_addr: host_addr,
                local_base: client_base,
                automatic: false,
            },
            client_creds().platform_client(calls.clone()),
        )
        .unwrap_err();
    assert_eq!(err, TunnelError::Identity);
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert_eq!(failure_from_tunnel(err, false), Failure::Identity);
    host_bridge.shutdown().await;
}

#[test]
fn cancelling_in_flight_direct_connect_returns_cancelled_promptly() {
    let silent = StdUdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let silent_addr = silent.local_addr().unwrap();
    let client_base = find_free_base(49700);
    let nonce = "fedcba98765432100123456789abcdef";
    let (offer, answer) = signed_direct_pair(nonce, silent_addr, client_base);

    let tunnel = Arc::new(QuicTunnel::new().unwrap());
    let canceller = tunnel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(120));
        canceller.cancel();
    });

    let started = std::time::Instant::now();
    let err = tunnel
        .connect_direct(
            DirectConnect {
                offer: &offer,
                answer: &answer,
                nonce,
                host_pin: host_creds().signing.id(),
                remote_addr: silent_addr,
                local_base: client_base,
                automatic: false,
            },
            client_creds().tunnel(),
        )
        .unwrap_err();
    assert_eq!(err, TunnelError::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(2));
    tunnel.close();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ten_round_connect_and_drop_reuses_exact_same_loopback_base_port() {
    let host_base = find_free_base(50000);
    let client_base = find_free_base(host_base + 100);
    let (sidecar_port, echo_tasks) = spawn_echo_services(host_base).await;

    for round in 0..10u8 {
        let nonce = format!("{:032x}", 0x1000u128 + u128::from(round));
        let (host_bridge, host_addr, offer, answer, _permit) =
            start_direct_host(host_base, sidecar_port, &nonce).await;

        let tunnel = QuicTunnel::new().unwrap();
        let link = tunnel
            .connect_direct(
                DirectConnect {
                    offer: &offer,
                    answer: &answer,
                    nonce: &nonce,
                    host_pin: host_creds().signing.id(),
                    remote_addr: host_addr,
                    local_base: client_base,
                    automatic: false,
                },
                client_creds().tunnel(),
            )
            .unwrap();
        assert_eq!(link.carrier, Carrier::QuicV2);
        verify_loopback_forwarding(client_base).await;

        // Exercise both explicit close() and Drop inside a Tokio worker thread.
        if round % 2 == 0 {
            tunnel.close();
        }
        drop(tunnel);
        host_bridge.shutdown().await;
    }
    for t in echo_tasks {
        t.abort();
    }
}

#[cfg(feature = "native-ice")]
mod native_ice_tests {
    use super::*;
    use flashlink_wan_signaling::ice as ice_wire;
    use flashlink_wan_tunnel::{ice_agent::Agent, NetworkIce};
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Child, Command, Stdio};

    async fn run_ice_pair(
        tunnel: &QuicTunnel,
        offer_data: &str,
        relay: bool,
        host_base: u16,
        client_base: u16,
        sidecar_port: u16,
        nonce: &str,
    ) -> (HostBridge, Link, watch::Sender<bool>) {
        let offer = client_creds()
            .signing
            .sign(
                "offer",
                host_creds().signing.id(),
                client_creds().signing.id(),
                nonce,
                offer_data,
            )
            .unwrap();
        let verify_offer = if relay {
            NetworkIce::verify_turn_offer
        } else {
            NetworkIce::verify_offer
        };
        let remote_desc = verify_offer(
            &offer,
            nonce,
            host_creds().signing.id(),
            client_creds().signing.id(),
        )
        .unwrap()
        .to_owned();
        let host_agent = if relay {
            Agent::answer_turn(&remote_desc, "stun:127.0.0.1:1").unwrap()
        } else {
            Agent::answer(&remote_desc, "stun:127.0.0.1:1").unwrap()
        };
        let answer_data = if relay {
            ice_wire::turn_answer_data(&offer.data, &host_agent.description().unwrap(), host_base)
        } else {
            ice_wire::answer_data(&offer.data, &host_agent.description().unwrap(), host_base)
        }
        .unwrap();
        let answer = host_creds()
            .signing
            .sign(
                "answer",
                host_creds().signing.id(),
                client_creds().signing.id(),
                nonce,
                &answer_data,
            )
            .unwrap();

        let (host_offer, host_answer, nonce_owned) =
            (offer.clone(), answer.clone(), nonce.to_owned());
        let (permit, authorized) = watch::channel(true);
        let host_task = tokio::spawn(async move {
            let verify = if relay {
                NetworkIce::verify_turn
            } else {
                NetworkIce::verify
            };
            let pair = verify(
                &host_offer,
                &host_answer,
                &nonce_owned,
                host_creds().signing.id(),
                client_creds().signing.id(),
                host_base,
            )?;
            let (session, path) = pair.nominate(host_agent, &host_creds().tunnel()).await?;
            let cfg = HostBridgeConfig {
                base_port: host_base,
                sidecar_port,
                bind_addr: path.local_addr().map_err(|_| TunnelError::Local)?,
                expected_client_fingerprint: client_creds().signing.id().to_owned(),
                tuning: TransportTuning::paired_streaming(),
            };
            HostBridge::start_ice(&host_creds().tunnel(), cfg, path, session, authorized).await
        });

        let calls = Arc::new(AtomicUsize::new(0));
        let link = tunnel
            .connect_ice(
                IceConnect {
                    offer: &offer,
                    answer: &answer,
                    nonce,
                    host_pin: host_creds().signing.id(),
                    remote_base: host_base,
                    local_base: client_base,
                },
                client_creds().platform_client(calls.clone()),
            )
            .unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        let host_bridge = timeout(Duration::from_secs(10), host_task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        (host_bridge, link, permit)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn inprocess_native_ice_direct_quic_with_platform_signer() {
        let host_base = find_free_base(50800);
        let client_base = find_free_base(host_base + 100);
        let (sidecar_port, echo_tasks) = spawn_echo_services(host_base).await;
        let tunnel = QuicTunnel::new().unwrap();
        let offer_data = tunnel.offer_ice_observed("stun:127.0.0.1:1", "", false).unwrap();
        assert_eq!(tunnel.quic_handshake_ms(), -1);
        assert!(ice_wire::parse_offer(&offer_data).is_ok());
        assert!(ice_wire::parse_turn_offer(&offer_data).is_err());

        let (host_bridge, link, _permit) = run_ice_pair(
            &tunnel,
            &offer_data,
            false,
            host_base,
            client_base,
            sidecar_port,
            "aabbccddeeff00112233445566778899",
        )
        .await;
        assert_eq!(
            link,
            Link {
                path: Path::IceDirect,
                carrier: Carrier::QuicV2,
            }
        );
        assert!(tunnel.ice_nomination_ms() >= 0);
        assert!(tunnel.quic_handshake_ms() >= 0);
        verify_loopback_forwarding(client_base).await;
        assert!(tunnel.stats().contains("path=ice_direct"));

        tunnel.close();
        host_bridge.shutdown().await;
        for t in echo_tasks {
            t.abort();
        }
    }

    #[test]
    fn cancel_after_gather_and_dialect_mismatch_are_rejected() {
        let tunnel = QuicTunnel::new().unwrap();
        let offer_data = tunnel.offer_ice("stun:127.0.0.1:1").unwrap();
        let nonce = "1234567890abcdef1234567890abcdef";
        let offer = client_creds()
            .signing
            .sign(
                "offer",
                host_creds().signing.id(),
                client_creds().signing.id(),
                nonce,
                &offer_data,
            )
            .unwrap();
        tunnel.cancel();
        let err = tunnel
            .connect_ice(
                IceConnect {
                    offer: &offer,
                    answer: &offer,
                    nonce,
                    host_pin: host_creds().signing.id(),
                    remote_base: 47989,
                    local_base: 51100,
                },
                client_creds().tunnel(),
            )
            .unwrap_err();
        assert_eq!(err, TunnelError::Cancelled);
        tunnel.close();

        // Direct ICE gather must reject a tampered TURN dialect answer.
        let tunnel = QuicTunnel::new().unwrap();
        let offer_data = tunnel.offer_ice("stun:127.0.0.1:1").unwrap();
        let offer = client_creds()
            .signing
            .sign(
                "offer",
                host_creds().signing.id(),
                client_creds().signing.id(),
                nonce,
                &offer_data,
            )
            .unwrap();
        let fake_turn_answer = host_creds()
            .signing
            .sign(
                "answer",
                host_creds().signing.id(),
                client_creds().signing.id(),
                nonce,
                &offer_data.replace("offer quic-v2 ice-udp", "answer quic-v2 ice-turn-udp"),
            )
            .unwrap();
        let err = tunnel
            .connect_ice(
                IceConnect {
                    offer: &offer,
                    answer: &fake_turn_answer,
                    nonce,
                    host_pin: host_creds().signing.id(),
                    remote_base: 47989,
                    local_base: 51800,
                },
                client_creds().tunnel(),
            )
            .unwrap_err();
        assert_eq!(err, TunnelError::Binding);
        tunnel.close();
    }

    struct TurnFixture(Child);
    impl Drop for TurnFixture {
        fn drop(&mut self) {
            drop(self.0.stdin.take());
            let _ = self.0.wait();
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "requires FLASHLINK_TEST_TURN_SERVER and FLASHLINK_TEST_TURN_IP"]
    async fn inprocess_personal_turn_quic_and_release() {
        use rsa::rand_core::RngCore;

        let ip: Ipv4Addr = std::env::var("FLASHLINK_TEST_TURN_IP").unwrap().parse().unwrap();
        assert!(ip.is_private());
        let mut secret_bytes = [0u8; 32];
        OsRng.fill_bytes(&mut secret_bytes);
        let secret = flashlink_wan_signaling::fingerprint(&secret_bytes);

        let mut fixture = TurnFixture(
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
        let turn_url = format!("turn:{ip}:{}", line.trim());

        let host_base = find_free_base(51300);
        let client_base = find_free_base(host_base + 100);
        let (sidecar_port, echo_tasks) = spawn_echo_services(host_base).await;
        let tunnel = QuicTunnel::new().unwrap();
        let offer_data = tunnel.offer_turn(&turn_url, "flashlink-test", &secret).unwrap();
        assert!(!offer_data.contains(&secret) && !offer_data.contains("flashlink-test"));
        assert!(ice_wire::parse_turn_offer(&offer_data).is_ok());
        assert!(ice_wire::parse_offer(&offer_data).is_err());

        let (host_bridge, link, _permit) = run_ice_pair(
            &tunnel,
            &offer_data,
            true,
            host_base,
            client_base,
            sidecar_port,
            "99887766554433221100ffeeddccbbaa",
        )
        .await;
        assert_eq!(
            link,
            Link {
                path: Path::Relay,
                carrier: Carrier::QuicV2,
            }
        );
        verify_loopback_forwarding(client_base).await;
        assert!(tunnel.stats().contains("path=personal_turn"));

        tunnel.close();
        host_bridge.shutdown().await;
        for t in echo_tasks {
            t.abort();
        }
    }
}
