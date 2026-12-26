// SPDX-License-Identifier: GPL-3.0-only
//! Entry point for tools/wan-probe/test_windows_quic.py. No user state or player.
use super::*;
use crate::client::identity::parse_cert_pem;
use std::env;
use std::io::Write;

#[test]
#[ignore = "requires the local Windows signed signaling and echo fixture"]
fn windows_paired_probe() {
    let case = env::var("FLASHLINK_TEST_CASE").unwrap();
    let dir = PathBuf::from(env::var_os("FLASHLINK_TEST_DIR").unwrap());
    let profile = dir.join("client-profile.json");
    assert_eq!(env::var_os("FLASHLINK_WAN_CONFIG").unwrap(), profile);
    let config: serde_json::Value = serde_json::from_slice(&fs::read(profile).unwrap()).unwrap();
    assert!(config["url"]
        .as_str()
        .unwrap()
        .starts_with("https://127.0.0.1:"));
    assert!(config["stun"]
        .as_str()
        .unwrap()
        .starts_with("stun:127.0.0.1:"));
    let read = |file: &str| fs::read(dir.join(file)).unwrap();
    let identity = ClientIdentity::from_pem(
        read("client.key"),
        read("client.pem"),
        "1234567890abcdef".into(),
    )
    .unwrap();
    let cert = parse_cert_pem(&read("host.pem")).unwrap();
    let host = flashlink_wan_signaling::fingerprint(&cert);
    let turn = dir
        .join("turn.json")
        .exists()
        .then(|| serde_json::from_slice::<PersonalTurnConfig>(&read("turn.json")).unwrap());
    let cancel = Request::default();
    let req = PairedRequest {
        state_dir: &dir,
        signal_config_dir: &dir,
        identity: &identity,
        host_id: &host,
        host_cert_der: if case == "badcert" {
            identity.cert_der()
        } else {
            &cert
        },
        turn: turn.as_ref(),
        compatibility: matches!(case.as_str(), "compat" | "compat_relay"),
        wait_for_registration: false,
        cancel: &cancel,
        progress: &|_| {},
    };
    let bridge = matches!(
        case.as_str(),
        "compat" | "compat_relay" | "legacy" | "legacy_signal" | "silent"
    );
    let start = Instant::now();
    let result = open_paired_session(req, || {
        assert!(bridge, "unexpected bridge fallback");
        Ok(PathBuf::from(env::var_os("FLASHLINK_TEST_BRIDGE").unwrap()))
    });
    if bridge && env::var_os("FLASHLINK_TEST_BRIDGE").is_none() {
        if case == "silent" {
            assert!(
                matches!(result, Err(Failure::Channel(e)) if e.kind == WanErrorKind::DirectConnectFailed)
            );
        } else {
            assert!(matches!(result, Err(Failure::Setup(s)) if s.contains("仅支持 QUIC")));
        }
        println!("win_probe rejected");
        return;
    }
    if let Some(kind) = match case.as_str() {
        "badpin" => Some(WanErrorKind::SignalingUnavailable),
        "badcert" => Some(WanErrorKind::AuthRevoked),
        "badturn" => Some(WanErrorKind::RelayFailed),
        _ => None,
    } {
        let Err(Failure::Channel(error)) = result else {
            panic!("expected rejection")
        };
        assert_eq!(error.kind, kind);
        if case == "badcert" {
            assert_eq!(error.detail, "answer cert mismatch");
        }
        println!("win_probe rejected");
        return;
    }
    let channel = result.unwrap();
    let ready_ms = start.elapsed().as_millis();
    assert_eq!(
        channel.link.carrier,
        if bridge {
            Carrier::BridgeV1
        } else {
            Carrier::QuicV2
        }
    );
    assert_eq!(
        channel.link.path == NetworkPath::Relay,
        matches!(case.as_str(), "relay" | "compat_relay" | "silent_relay")
    );
    assert_eq!(channel.unused_relay, case == "backup");
    let tunnel = channel.handle;
    println!(
        "win_probe ready {ready_ms} {} {} {}",
        tunnel.local_base, tunnel.port_offset, tunnel.selection
    );
    io::stdout().flush().unwrap();
    let mut command = String::new();
    io::stdin().read_line(&mut command).unwrap();
    if bridge {
        assert_eq!(command.trim(), "close");
    } else {
        assert_eq!(command.trim(), "revoked");
        let deadline = Instant::now() + Duration::from_secs(10);
        while tunnel.failure().is_none() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        let interrupted: Result<(), _> = Err(Failure::Transport("loopback closed".into()));
        assert_eq!(tunnel.check_result(interrupted), Err(Failure::Revoked));
    }
}
