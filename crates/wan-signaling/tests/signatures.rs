use flashlink_wan_signaling::{Envelope, CLOCK_SKEW_SECS};

// Independently signed with OpenSSL. Only the public test certificate is in the fixture.
#[test]
fn accepts_the_wire_format_and_authenticates_every_field() {
    let offer: Envelope = serde_json::from_str(include_str!("offer.json")).unwrap();
    assert!(offer.verify(offer.time).is_ok());
    for now in [
        offer.time - CLOCK_SKEW_SECS - 1,
        offer.time + CLOCK_SKEW_SECS + 1,
    ] {
        assert!(offer.verify(now).is_err());
    }
    let mutate: [fn(&mut Envelope); 7] = [
        |v| v.data.push('\n'),
        |v| v.op = "answer".into(),
        |v| v.host = "1".repeat(64),
        |v| v.client = "2".repeat(64),
        |v| v.session = "3".repeat(32),
        |v| v.time += 1,
        |v| v.sig.clear(),
    ];
    for change in mutate {
        let mut message = offer.clone();
        change(&mut message);
        assert!(message.verify(offer.time).is_err());
    }
}
