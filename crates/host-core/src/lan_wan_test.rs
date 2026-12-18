use super::*;
use rustls::{ClientConfig, ClientConnection, RootCertStore};
use std::{fs, process::Command};

fn new_identity(dir: &Path, name: &str) -> (PathBuf, PathBuf) {
    let cert = dir.join(format!("{name}.pem"));
    let key = dir.join(format!("{name}-key.pem"));
    let config = dir.join("openssl.cnf");
    fs::write(&config, "[req]\ndistinguished_name=dn\n[dn]\n").unwrap();
    let result = Command::new("openssl")
        .env("OPENSSL_CONF", config)
        .args([
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-days",
            "1",
            "-subj",
            "/CN=localhost",
            "-addext",
            "subjectAltName=DNS:localhost",
            "-addext",
            "basicConstraints=CA:FALSE",
            "-out",
        ])
        .arg(&cert)
        .arg("-keyout")
        .arg(&key)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    (cert, key)
}

type LiveClient = BufReader<StreamOwned<ClientConnection, TcpStream>>;

fn exchange(client: &mut LiveClient, command: &[u8]) -> io::Result<String> {
    client.get_mut().write_all(command)?;
    client.get_mut().flush()?;
    let mut reply = String::new();
    client.read_line(&mut reply)?;
    Ok(reply)
}

fn expect_closed(client: &mut LiveClient, command: &[u8]) {
    match exchange(client, command) {
        Ok(reply) => assert!(reply.is_empty(), "unexpected reply {reply:?}"),
        Err(e) => assert!(
            !matches!(
                e.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
            ),
            "channel still open: {e}"
        ),
    }
}

#[test]
#[ignore = "requires OpenSSL"]
fn quic_live_reports_reuse_only_an_authorized_room() {
    let dir = std::env::temp_dir().join(format!("flashlink-quic-live-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let (host, key) = new_identity(&dir, "host");
    let (phone, phone_key) = new_identity(&dir, "phone");
    let leaf = CertificateDer::from_pem_file(&phone).unwrap();
    let owner: [u8; 32] = Sha256::digest(leaf.as_ref()).into();
    let paired_devices = dir.join("devices.json");
    let enable = |enabled| {
        let roster = serde_json::json!({"root": {"named_devices": [
            {"cert": fs::read_to_string(&phone).unwrap(), "enabled": enabled}
        ]}});
        fs::write(&paired_devices, roster.to_string()).unwrap();
    };
    enable(true);
    let restricted = Arc::new(AtomicBool::new(false));
    let status = restricted.clone();
    let controls = SessionControls {
        cert: ControlCertificates {
            host: CertificateDer::from_pem_file(host).unwrap(),
            paired_devices: paired_devices.clone(),
        },
        key,
        streams: Arc::default(),
        controls: mpsc::sync_channel(1).0,
        wallpapers: Arc::new(NoopWallpaperProvider),
        desktop_restricted: Arc::new(move || status.load(Ordering::Relaxed)),
        audio_control: true,
        inbox: Arc::default(),
        host_code: String::new(),
    };
    let connect = |room: &SessionListener, auth: bool, live: bool| {
        let mut roots = RootCertStore::empty();
        roots.add(controls.cert.host.clone()).unwrap();
        // In TLS 1.2 the server sends Finished after verifying the client's
        // certificate. This lets us revoke a fully authenticated old socket.
        let builder = if live {
            ClientConfig::builder()
        } else {
            ClientConfig::builder_with_protocol_versions(&[&rustls::version::TLS12])
        }
        .with_root_certificates(roots);
        let mut config = if auth {
            builder
                .with_client_auth_cert(
                    vec![leaf.clone()],
                    PrivateKeyDer::from_pem_file(&phone_key).unwrap(),
                )
                .unwrap()
        } else {
            builder.with_no_client_auth()
        };
        if live {
            config.alpn_protocols.push(LIVE_ALPN.to_vec());
        }
        let socket = TcpStream::connect((Ipv4Addr::LOCALHOST, room.port().unwrap())).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        room.accept();
        let client =
            ClientConnection::new(Arc::new(config), "localhost".try_into().unwrap()).unwrap();
        BufReader::new(StreamOwned::new(client, socket))
    };
    let beat = || controls.streams.lock().unwrap().privacy_beats[&owner];
    let plain = b"FLASHLINK_STREAM/3\n";
    let first = b"FLASHLINK_STREAM/3 42 1 live controller sync 40 0\n";
    let caps = b"FLASHLINK_AUDIO_CAPS/2\n";
    let room = controls.listen_quic(owner).unwrap();
    expect_closed(&mut connect(&room, false, true), plain);
    let wrong_room = controls.listen_quic([0; 32]).unwrap();
    expect_closed(&mut connect(&wrong_room, true, true), plain);
    assert!(controls.streams.lock().unwrap().privacy_beats.is_empty());

    // A new client talking to an old listener and the reverse are both
    // single-use. No live protocol privilege is inherited by either case.
    let old = controls.listen(owner).unwrap();
    for mut one in [connect(&old, true, true), connect(&room, true, false)] {
        assert_eq!(exchange(&mut one, caps).unwrap(), "OK\n");
        assert!(one.get_ref().conn.alpn_protocol().is_none());
        expect_closed(&mut one, caps);
    }

    let pending = |room: &SessionListener| {
        let mut one = connect(room, true, false);
        one.get_mut().write_all(b"FLASHLINK_STREAM/3").unwrap();
        one.get_mut().flush().unwrap();
        assert!(!one.get_ref().conn.is_handshaking());
        one
    };
    let mut revoked = pending(&room);
    enable(false);
    expect_closed(&mut revoked, b"\n");
    enable(true);
    let replaced = controls.listen_quic(owner).unwrap();
    let mut stale = pending(&replaced);
    drop(replaced);
    expect_closed(&mut stale, b"\n");
    assert!(controls.streams.lock().unwrap().privacy_beats.is_empty());

    let mut live = connect(&room, true, true);
    assert_eq!(
        exchange(&mut live, &[plain.as_slice(), first].concat()).unwrap(),
        "READY OK\n"
    );
    assert_eq!(live.get_ref().conn.alpn_protocol(), Some(LIVE_ALPN));
    assert_eq!(exchange(&mut live, b"").unwrap(), "READY OK\n");
    assert_eq!(
        exchange(&mut connect(&room, true, false), caps).unwrap(),
        "OK\n"
    );
    let initial = beat();
    expect_closed(&mut connect(&room, true, true), plain);
    restricted.store(true, Ordering::Relaxed);
    let next = b"FLASHLINK_STREAM/3 42 2 live controller sync 43 0\n";
    assert_eq!(exchange(&mut live, next).unwrap(), "RESTRICTED OK\n");
    assert!(beat() > initial);
    assert_eq!(
        controls
            .streams
            .lock()
            .unwrap()
            .audio
            .unwrap()
            .sample
            .volume,
        43
    );
    let latest = beat();
    expect_closed(
        &mut live,
        b"FLASHLINK_STREAM/3 42 3 end controller sync 43 0\n",
    );
    assert!(!controls.streams.lock().unwrap().audio.unwrap().ended);
    expect_closed(&mut connect(&room, true, true), caps);
    expect_closed(&mut connect(&room, true, true), &[b'x'; 512]);
    assert_eq!(beat(), latest);

    let mut live = connect(&room, true, true);
    assert_eq!(exchange(&mut live, plain).unwrap(), "RESTRICTED OK\n");
    let latest = beat();
    enable(false);
    expect_closed(&mut live, plain);
    assert_eq!(beat(), latest);
    enable(true);

    let mut stale = connect(&room, true, true);
    assert_eq!(exchange(&mut stale, plain).unwrap(), "RESTRICTED OK\n");
    let latest = beat();
    drop(room);
    let next_room = controls.listen_quic(owner).unwrap();
    expect_closed(&mut stale, plain);
    assert_eq!(beat(), latest);

    // Partial bytes midway through the six-second idle interval cannot
    // restart it. Our five-second read timeout would fire if they could.
    let mut client = connect(&next_room, true, true);
    assert_eq!(exchange(&mut client, plain).unwrap(), "RESTRICTED OK\n");
    thread::sleep(Duration::from_secs(3));
    expect_closed(&mut client, b"FLASHLINK_STREAM/3");
    fs::remove_dir_all(dir).unwrap();
}

// Use the same TCP listener, TLS verifier and message parser as the packaged host.
// Local IPv4 takes the LAN path. IPv6 loopback is outside the IPv4 LAN discovery subnets,
// so it exercises the public listener without publishing a port or changing a firewall.
#[test]
#[ignore = "requires OpenSSL and dual-stack networking"]
fn direct_control_authenticates_paired_clients_and_refuses_remote_enrollment() {
    let dir = std::env::temp_dir().join(format!("flashlink-wan-control-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let (cert, key) = new_identity(&dir, "host");
    let (paired, paired_key) = new_identity(&dir, "phone");
    let (unknown, unknown_key) = new_identity(&dir, "unknown");
    // Keep the engine roster separate from user-profile files. A stale copy next
    // to the host certificate must never restore access after revocation.
    let engine_dir = dir.join("engine");
    fs::create_dir_all(&engine_dir).unwrap();
    let paired_devices = engine_dir.join("flashlink-state.json");
    let set_enabled = |enabled: bool| {
        fs::write(&paired_devices, serde_json::json!({
            "root":{"named_devices":[{"cert":fs::read_to_string(&paired).unwrap(),"enabled":enabled}]}
        }).to_string()).unwrap();
    };
    set_enabled(true);
    fs::copy(&paired_devices, dir.join("flashlink-state.json")).unwrap();
    let port = control_listener(Ipv4Addr::UNSPECIFIED, 0)
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let nearby = Nearby::listen(
        Ipv4Addr::UNSPECIFIED,
        port.checked_add(8).unwrap(),
        0,
        "Test",
        &cert,
        &key,
        &paired_devices,
        Arc::new(|| false),
    )
    .unwrap();
    let request =
        |ip: IpAddr, identity: Option<(&Path, &Path)>, command: &str| -> io::Result<String> {
            let mut roots = RootCertStore::empty();
            roots
                .add(CertificateDer::from_pem_file(&cert).unwrap())
                .unwrap();
            let config = ClientConfig::builder().with_root_certificates(roots);
            let config = match identity {
                Some((cert, key)) => config
                    .with_client_auth_cert(
                        vec![CertificateDer::from_pem_file(cert).unwrap()],
                        PrivateKeyDer::from_pem_file(key).unwrap(),
                    )
                    .unwrap(),
                None => config.with_no_client_auth(),
            };
            let socket = TcpStream::connect((ip, port))?;
            socket.set_read_timeout(Some(Duration::from_secs(5)))?;
            let client =
                ClientConnection::new(Arc::new(config), "localhost".try_into().unwrap()).unwrap();
            let mut stream = StreamOwned::new(client, socket);
            stream.write_all(command.as_bytes())?;
            stream.flush()?;
            let mut reply = String::new();
            BufReader::new(stream).read_line(&mut reply)?;
            Ok(reply)
        };
    let local = Ipv4Addr::LOCALHOST.into();
    let external = Ipv6Addr::LOCALHOST.into();
    let caps = "FLASHLINK_AUDIO_CAPS/2\n";
    let pair = "FLASHLINK_PAIR/1 281202ee7c001f0281202ee7c001f02a 0123 Smartphone\n";
    let phone: Option<(&Path, &Path)> = Some((&paired, &paired_key));
    assert_eq!(request(local, None, pair).unwrap(), "OK\n");
    assert_eq!(request(external, phone, caps).unwrap(), "OK\n");
    for address in [local, external] {
        assert_eq!(
            request(address, phone, "FLASHLINK_STREAM/3\n").unwrap(),
            "READY OK\n"
        );
    }
    assert_eq!(request(external, phone, pair).unwrap(), "NO\n");
    assert!(request(external, None, caps).is_err());
    assert!(request(external, Some((&unknown, &unknown_key)), caps).is_err());
    set_enabled(false);
    assert!(request(external, phone, caps).is_err());
    drop(nearby);
    fs::remove_dir_all(dir).unwrap();
}
