use flashlink_client::discovery::{devices, parse_response, Scan};
use flashlink_client::pairing::*;
use flashlink_client::session::{Failure, Request, Status};
use std::collections::VecDeque;
use std::time::Duration;

const CERT: &[u8] = b"abc";
const HOST: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

#[test]
fn discovery_keeps_distinct_fingerprints_and_matches_saved_aliases_in_order() {
    let other = fingerprint(b"other");
    let own = fingerprint(b"self");
    let reply = |id: &str, ip| {
        let line = format!("FLASHLINK_HOST/1 nonce 47989 {id} Desktop\n");
        parse_response(line.as_bytes(), "nonce", ip).unwrap()
    };
    let ip = "192.168.1.2".parse().unwrap();
    let mut scan = Scan::List(Some(&own)).collector();
    scan.push(reply(&own, ip));
    scan.push(reply(HOST, ip));
    scan.push(reply(HOST, "10.0.0.1".parse().unwrap()));
    scan.push(reply(&other, ip));
    let found = scan.finish();
    assert_eq!(found.len(), 2);
    assert!(!found.iter().any(|h| h.id == own));
    let saved = [("missing", "Offline"), (HOST, "My PC"), (HOST, "Duplicate")];
    let mut merged = devices(&saved, &found, |s| s.0);
    assert_eq!(merged.next(), Some((&saved[0], None)));
    let (record, live) = merged.next().unwrap();
    assert_eq!(record.1, "My PC");
    assert_eq!(live.unwrap().address, ip);
    assert!(merged.next().is_none());

    let mut targeted = Scan::Paired(HOST).collector();
    targeted.push(reply(&other, ip));
    assert!(!targeted.complete());
    targeted.push(reply(HOST, ip));
    assert!(targeted.complete());
}

#[test]
fn discovery_parser_rejects_malformed_ports_format_chars_and_invalid_utf8() {
    let ip = "192.168.1.2".parse().unwrap();
    let valid = format!("FLASHLINK_HOST/1 nonce 47989 {HOST}  办公电脑 01 \n");
    let host = parse_response(valid.as_bytes(), "nonce", ip).unwrap();
    assert_eq!(host.name, "办公电脑 01");
    assert_eq!(host.port, 47989);

    for bad in [
        format!("FLASHLINK_HOST/1  47989 {HOST} PC\n"),
        format!("FLASHLINK_HOST/1 nonce +47989 {HOST} PC\n"),
        format!("FLASHLINK_HOST/1 nonce 047989 {HOST} PC\n"),
        format!("FLASHLINK_HOST/1 nonce 1031 {HOST} PC\n"),
        format!("FLASHLINK_HOST/1 nonce 65515 {HOST} PC\n"),
        format!("FLASHLINK_HOST/1 nonce 47989 {HOST} PC\u{202E}fake\n"),
        format!("FLASHLINK_HOST/1 nonce 47989 {HOST} PC\u{200B}\n"),
        format!("FLASHLINK_HOST/1 nonce 47989 {HOST} \u{FEFF}PC\n"),
        format!("FLASHLINK_HOST/1 nonce 47989 {HOST} PC\u{0007}\n"),
        format!("FLASHLINK_HOST/1 nonce 47989 {HOST} PC\u{FFFD}\n"),
        format!("FLASHLINK_HOST/1 nonce 47989 {HOST} {}\n", "a".repeat(101)),
        format!("FLASHLINK_HOST/1 nonce 47989 {HOST} PC"),
    ] {
        assert!(parse_response(bad.as_bytes(), "nonce", ip).is_none(), "{bad:?}");
    }
    assert!(parse_response(valid.as_bytes(), "", ip).is_none());
    let mut bad_utf8 = format!("FLASHLINK_HOST/1 nonce 47989 {HOST} ").into_bytes();
    bad_utf8.extend_from_slice(&[0xff, 0xfe, b'\n']);
    assert!(parse_response(&bad_utf8, "nonce", ip).is_none());
}

#[test]
fn confirmation_code_requires_valid_host_fingerprint_and_four_digit_pin() {
    assert_eq!(
        confirmation_code(HOST, "0071").as_deref(),
        Some("BA78 16BF 8F01 0071")
    );
    for (id, pin) in [
        ("short", "0071"),
        (&HOST.to_ascii_uppercase(), "0071"),
        (HOST, "071"),
        (HOST, "00710"),
        (HOST, "00a1"),
    ] {
        assert_eq!(confirmation_code(id, pin), None);
    }
}

#[test]
fn bridge_probe_and_registration_retry_rules_match_across_platforms() {
    assert_eq!(normalize_code(" abcd-2345 ").as_deref(), Some("ABCD2345"));
    assert_eq!(format_code("ABCD2345"), "ABCD-2345");
    assert_eq!(normalize_code("ABCD-0001"), None);

    assert_eq!(
        decide_bridge_probe(None, Ok(("host-uuid", true))),
        Ok(BridgeProbe::Restore)
    );
    assert_eq!(
        decide_bridge_probe(Some("host-uuid"), Ok(("host-uuid", true))),
        Ok(BridgeProbe::Restore)
    );
    assert_eq!(
        decide_bridge_probe(Some("old-uuid"), Ok(("host-uuid", true))),
        Err(Failure::Identity)
    );
    assert_eq!(
        decide_bridge_probe(Some("host-uuid"), Ok(("host-uuid", false))),
        Err(Failure::Revoked)
    );
    assert_eq!(
        decide_bridge_probe(Some("host-uuid"), Err(Failure::Transport("lost".into()))),
        Err(Failure::Transport("lost".into()))
    );
    assert_eq!(
        decide_bridge_probe(None, Ok(("host-uuid", false))),
        Ok(BridgeProbe::Authorize)
    );
    assert_eq!(
        decide_bridge_probe(None, Err(Failure::Revoked)),
        Ok(BridgeProbe::Authorize)
    );
    assert_eq!(
        decide_bridge_probe(None, Err(Failure::Transport("lost".into()))),
        Ok(BridgeProbe::Authorize)
    );
    assert_eq!(
        decide_bridge_probe(None, Err(Failure::Identity)),
        Err(Failure::Identity)
    );

    assert_eq!(
        registration_retry_delay(false, Some(404), Duration::ZERO),
        None
    );
    assert_eq!(
        registration_retry_delay(true, Some(403), Duration::ZERO),
        None
    );
    assert_eq!(
        registration_retry_delay(true, Some(404), Duration::from_millis(500)),
        Some(Duration::from_millis(400))
    );
    assert_eq!(
        registration_retry_delay(true, Some(404), Duration::from_secs(2)),
        Some(Duration::from_millis(1500))
    );
    assert_eq!(
        registration_retry_delay(true, Some(404), Duration::from_millis(29_500)),
        Some(Duration::from_millis(500))
    );
    assert_eq!(
        registration_retry_delay(true, Some(404), Duration::from_secs(30)),
        None
    );
}

#[derive(Default)]
struct Fake<'a> {
    responses: VecDeque<Result<bool, Failure>>,
    steps: Vec<&'static str>,
    error: Option<Failure>,
    cancel_at_commit: Option<&'a Request>,
    changed_leaf: bool,
    retry: Option<Retry>,
}

impl Platform for Fake<'_> {
    type Record = &'static str;

    fn probe(&mut self, cert: &[u8], timeout: Duration) -> Result<Status<Self::Record>, Failure> {
        assert_eq!(cert, CERT);
        self.steps.push(match timeout.as_secs() {
            4 => "probe",
            8 => "retry status",
            _ => panic!("unexpected timeout"),
        });
        Ok(Status {
            paired: self.responses.pop_front().unwrap()?,
            uuid: "uuid".into(),
            handle: "restore",
        })
    }

    fn consent(&mut self) -> Result<Consent, Failure> {
        self.steps.push("consent");
        Ok(Consent {
            certificate: if self.changed_leaf {
                b"different".to_vec()
            } else {
                CERT.to_vec()
            },
            pin: "0071".into(),
        })
    }

    fn waiting(&mut self, code: String) {
        assert_eq!(code, "BA78 16BF 8F01 0071");
        self.steps.push("waiting");
    }

    fn authorize(&mut self, cert: &[u8]) -> Result<Self::Record, Failure> {
        assert_eq!(cert, CERT);
        self.steps.push("challenge");
        if let Some(request) = self.cancel_at_commit {
            request.cancel();
        }
        self.error.take().map_or(Ok("save"), Err)
    }

    fn save(&mut self, record: Self::Record) -> Result<(), Failure> {
        self.steps.push(record);
        self.retry = Some(Retry::after_commit(HOST.into()));
        Ok(())
    }

    fn confirm_lan(&mut self) -> Result<(), Failure> {
        self.steps.push("confirm");
        Ok(())
    }
}

fn bridge(saved_uuid: Option<&str>) -> Channel<'_> {
    Channel::TemporaryBridge {
        certificate: CERT,
        saved_uuid,
    }
}

#[test]
fn first_lan_authorization_saves_before_the_final_challenge() {
    let mut fake = Fake::default();
    assert_eq!(
        pair(&Request::default(), HOST, Channel::Lan, &mut fake),
        Ok(Next::VerifyLan)
    );
    assert_eq!(
        fake.steps,
        ["consent", "waiting", "challenge", "save", "confirm"]
    );
}

#[test]
fn failed_consent_ends_the_attempt_before_an_explicit_retry() {
    let request = Request::default();
    let mut refused = Fake {
        error: Some(Failure::Revoked),
        ..Fake::default()
    };
    assert_eq!(
        pair(&request, HOST, Channel::Lan, &mut refused),
        Err(Failure::Revoked)
    );
    assert_eq!(refused.steps, ["consent", "waiting", "challenge"]);
    let mut retried = Fake::default();
    assert_eq!(
        pair(&request, HOST, Channel::Lan, &mut retried),
        Ok(Next::VerifyLan)
    );
    assert_eq!(retried.steps.last(), Some(&"confirm"));
}

#[test]
fn cancellation_after_commit_still_preserves_the_host_without_launching() {
    let request = Request::default();
    let mut fake = Fake {
        cancel_at_commit: Some(&request),
        ..Fake::default()
    };
    assert_eq!(
        pair(&request, HOST, Channel::Lan, &mut fake),
        Err(Failure::Cancelled)
    );
    assert_eq!(fake.steps.last(), Some(&"save"));
}

#[test]
fn code_is_only_for_the_temporary_bridge_and_never_for_a_normal_retry() {
    let mut fake = Fake {
        retry: Some(Retry::EnterNewCode),
        responses: [Ok(false)].into(),
        ..Fake::default()
    };
    let code = OneTimeCode::new("ABCD2345".into());
    let channel = code.redeem(|value| {
        assert_eq!(value, "ABCD2345");
        bridge(None)
    });
    assert_eq!(
        pair(&Request::default(), HOST, channel, &mut fake),
        Ok(Next::OpenPairedBridge)
    );
    assert_eq!(
        fake.steps,
        ["probe", "consent", "waiting", "challenge", "save"]
    );
    assert_eq!(
        fake.retry,
        Some(Retry::Connect(Target::Paired { id: HOST.into() }))
    );
}

#[test]
fn lost_restore_response_retries_only_the_pinned_status_on_the_same_bridge() {
    let mut fake = Fake {
        responses: [Err(Failure::Transport("lost".into())), Ok(true)].into(),
        ..Fake::default()
    };
    assert_eq!(
        pair(&Request::default(), HOST, bridge(None), &mut fake),
        Ok(Next::OpenPairedBridge)
    );
    assert_eq!(fake.steps, ["probe", "retry status", "restore"]);
}

#[test]
fn bad_pin_signature_or_refusal_cannot_save_or_start_a_desktop() {
    let mut changed = Fake {
        changed_leaf: true,
        ..Fake::default()
    };
    assert_eq!(
        pair(&Request::default(), HOST, Channel::Lan, &mut changed),
        Err(Failure::Identity)
    );
    assert_eq!(changed.steps, ["consent"]);
    for failure in [Failure::Identity, Failure::Revoked] {
        let mut fake = Fake {
            retry: Some(Retry::EnterNewCode),
            responses: [Ok(false)].into(),
            error: Some(failure),
            ..Fake::default()
        };
        assert!(pair(&Request::default(), HOST, bridge(None), &mut fake).is_err());
        assert_eq!(fake.steps.last(), Some(&"challenge"));
        assert_eq!(fake.retry, Some(Retry::EnterNewCode));
    }
}

#[test]
fn restoring_cannot_silently_reauthorize_or_overwrite_a_changed_device() {
    for (response, uuid, expected) in [
        (Err(Failure::Identity), None, Failure::Identity),
        (Ok(true), Some("old-uuid"), Failure::Identity),
        (Ok(false), Some("uuid"), Failure::Revoked),
        (Err(Failure::Revoked), Some("uuid"), Failure::Revoked),
    ] {
        let mut fake = Fake {
            responses: [response].into(),
            ..Fake::default()
        };
        assert_eq!(
            pair(&Request::default(), HOST, bridge(uuid), &mut fake),
            Err(expected)
        );
        assert_eq!(fake.steps, ["probe"]);
    }
}
