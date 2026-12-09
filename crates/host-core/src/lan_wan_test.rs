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
