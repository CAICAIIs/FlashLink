// SPDX-License-Identifier: GPL-3.0-only
//! Local emulator fixture. Real host supervisor and sidecar, loopback echo
//! endpoints in place of Sunshine. Allow the old bridge only for fallback tests.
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

struct TestBridge(bool);

impl wan::BridgeSpawner for TestBridge {
    fn spawn(&self, command: &mut Command) -> io::Result<(Child, Box<dyn Send>)> {
        if !self.0 {
            return Err(io::Error::other("unexpected legacy bridge launch"));
        }
        Ok((command.spawn()?, Box::new(())))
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
    let [folder, port, endpoint, base, bridge @ ..] = args.as_slice() else {
        return Err(
            "expected <temporary folder> <HTTPS port> <loopback IP:port> <base> [wan_bridge stun_port fallback|legacy|compat | --ice stun_port [alternate_port]]"
                .into(),
        );
    };
    // Keep the legacy fixture incapable of ICE even in a native-ice build.
    env::set_var("FLASHLINK_QUIC_ICE", "0");
    let (bridge, stun, direct, alternate) = match bridge {
        [] => (None, 3478, true, None),
        [mode, stun, extra @ ..]
            if mode == "--ice" && cfg!(feature = "native-ice") && extra.len() <= 1 =>
        {
            env::remove_var("FLASHLINK_QUIC_ICE");
            (
                None,
                stun.parse::<u16>()?,
                false,
                extra.first().map(|s| s.parse::<u16>()).transpose()?,
            )
        }
        // The compatibility preference must also work on a dual-capable host.
        [path, stun, mode] if mode == "compat" && cfg!(feature = "native-ice") => {
            env::remove_var("FLASHLINK_QUIC_ICE");
            (
                Some(fs::canonicalize(path)?),
                stun.parse::<u16>()?,
                false,
                None,
            )
        }
        [path, stun, mode] if matches!(mode.as_str(), "fallback" | "legacy") => (
            Some(fs::canonicalize(path)?),
            stun.parse::<u16>()?,
            mode == "fallback",
            None,
        ),
        _ => return Err("unexpected arguments".into()),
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
    let mut config = json!({
        "url": format!("https://127.0.0.1:{port}"),
        "stun": format!("stun:127.0.0.1:{stun}"), "certSha256": pin, "caPem": server
    });
    if let Some(extra) = alternate {
        config["stunAlternate"] = format!("stun:127.0.0.1:{extra}").into();
    }
    fs::write(&profile, config.to_string())?;
    env::set_var("FLASHLINK_WAN_CONFIG", profile);
    env::remove_var("FLASHLINK_QUIC_LISTEN");
    if direct {
        fs::write(dir.join("quic-listen.txt"), endpoint.to_string())?;
    }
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
    let (pair_tx, pair_rx) = std::sync::mpsc::channel();
    let host = wan::Host::start_with_pairing(
        &dir,
        bridge
            .clone()
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound)),
        base,
        "probe".into(),
        nearby.session_controls.clone(),
        TestBridge(bridge.is_some()),
        |s| {
            if s.registration == wan::Registration::Registered {
                println!("registered");
            } else if s.registration == wan::Registration::ComponentUnavailable {
                println!("unavailable");
            } else {
                eprintln!("registration={:?}", s.registration);
            }
        },
        move |status| {
            let _ = pair_tx.send(status);
        },
    )
    .ok_or("could not start host worker")?;
    // Exercise the supervisor directly so a platform UI guard cannot hide a
    // pairing slot that would be unusable without a bridge.
    if bridge.is_none() {
        assert!(host.open_pair_code());
        let info = pair_rx
            .recv_timeout(std::time::Duration::from_secs(5))?
            .ok_or("missing pairing refusal")?;
        assert!(
            info.code.is_empty() && info.expires_in_secs == 0 && info.status.contains("兼容桥")
        );
    }
    for line in io::stdin().lock().lines() {
        match line?.trim() {
            "revoke" => fs::write(&roster, b"{}")?,
            "quit" => break,
            _ => return Err("unexpected input".into()),
        }
    }
    Ok(())
}
