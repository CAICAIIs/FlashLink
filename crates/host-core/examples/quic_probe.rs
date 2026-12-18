// SPDX-License-Identifier: GPL-3.0-only
//! Local emulator fixture. Real host supervisor and sidecar, loopback echo
//! endpoints in place of Sunshine. No default server or legacy bridge.
use flashlink_host_core::{lan::Nearby, wan};
use flashlink_wan_signaling::fingerprint;
use flashlink_wan_tunnel::validate_base_port;
use rustls::pki_types::{pem::PemObject, CertificateDer};
use serde_json::json;
use std::io::{self, BufRead};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, UdpSocket};
use std::path::PathBuf;
use std::process::{Child, Command};
use std::{env, fs, sync::Arc, thread};

struct RejectLegacy;

impl wan::BridgeSpawner for RejectLegacy {
    fn spawn(&self, _: &mut Command) -> io::Result<(Child, Box<dyn Send>)> {
        eprintln!("unexpected legacy bridge launch");
        Err(io::Error::other("QUIC probe cannot start a legacy bridge"))
    }
}

fn echo(base: u16) -> io::Result<()> {
    for port in [base - 5, base + 21] {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                if stream.peer_addr().map(|p| p.ip()).ok()
                    != Some(Ipv4Addr::new(127, 0, 0, 2).into())
                {
                    continue;
                }
                thread::spawn(move || {
                    let _ = io::copy(&mut &stream, &mut &stream);
                });
            }
        });
    }
    for port in [base + 9, base + 10, base + 11] {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, port))?;
        thread::spawn(move || {
            let mut data = [0; 16384];
            while let Ok((n, peer)) = socket.recv_from(&mut data) {
                if peer.ip() == Ipv4Addr::new(127, 0, 0, 2) {
                    let _ = socket.send_to(&data[..n], peer);
                }
            }
        });
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    let [folder, port, endpoint, base] = args.as_slice() else {
        return Err("expected <temporary folder> <HTTPS port> <loopback IP:port> <base>".into());
    };
    let folder = PathBuf::from(folder);
    let port: u16 = port.parse()?;
    let endpoint: SocketAddr = endpoint.parse()?;
    let base = validate_base_port(base.parse()?)?;
    if !endpoint.ip().is_loopback() || port == 0 || endpoint.port() == 0 {
        return Err("expected local test endpoints".into());
    }
    let dir = folder.join(format!("probe-{}", std::process::id()));
    fs::create_dir(&dir)?;
    let cert = dir.join("flashlink-cert.pem");
    let key = dir.join("flashlink-key.pem");
    fs::copy(folder.join("host.pem"), &cert)?;
    fs::copy(folder.join("host.key"), &key)?;
    let client = fs::read_to_string(folder.join("client.pem"))?;
    let roster = dir.join("devices.json");
    fs::write(
        &roster,
        json!({"root":{"named_devices":[{"cert":client}]}}).to_string(),
    )?;
    let server = fs::read_to_string(folder.join("server.pem"))?;
    let pin = fingerprint(CertificateDer::from_pem_slice(server.as_bytes())?.as_ref());
    let profile = dir.join("local.json");
    fs::write(
        &profile,
        json!({
            "url": format!("https://127.0.0.1:{port}"),
            "stun": "stun:127.0.0.1:3478", "certSha256": pin, "caPem": server
        })
        .to_string(),
    )?;
    env::set_var("FLASHLINK_WAN_CONFIG", profile);
    env::set_var("FLASHLINK_QUIC_LISTEN", endpoint.to_string());
    echo(base)?;
    let nearby = Nearby::listen(
        Ipv4Addr::LOCALHOST,
        base,
        0,
        "probe",
        &cert,
        &key,
        &roster,
        Arc::new(|| false),
    )?;
    println!("listening");
    let _host = wan::Host::start(
        &dir,
        Ok(dir.join("disabled")),
        base,
        nearby.session_controls.clone(),
        RejectLegacy,
        |s| {
            if s.registration == wan::Registration::Registered {
                println!("registered");
            } else {
                eprintln!("registration={:?}", s.registration);
            }
        },
    )
    .ok_or("could not start host worker")?;
    for line in io::stdin().lock().lines() {
        match line?.trim() {
            "revoke" => fs::write(&roster, b"{}")?,
            "quit" => break,
            _ => return Err("unexpected input".into()),
        }
    }
    Ok(())
}
