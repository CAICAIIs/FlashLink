// SPDX-License-Identifier: GPL-3.0-only
//! Integration tests exercising the cross-platform C11 ABI (`crates/client/src/c_api.rs`
//! and `crates/client/include/flashlink_client.h`) shared by Apple / iOS / macOS and Dart/Android.

use flashlink_client as _;
use std::ptr;
use std::sync::Mutex;

#[repr(C)]
struct FlClientDiscoveredHost {
    port: u16,
    name_len: u16,
    address: [u8; 4],
    id: [u8; 65],
    name: [u8; 401],
    reserved: [u8; 2],
}

#[repr(C)]
struct FlClientAppEntry {
    id: i32,
    name: *const u8,
    name_len: usize,
}

#[repr(C)]
struct FlClientSessionSnapshot {
    session_id: u64,
    attempt_generation: u64,
    phase: i32,
    switching_to: i32,
    path: i32,
    carrier: i32,
    failure: i32,
    retry_count: i32,
    deadline_ms: i64,
    retry_at_ms: i64,
    can_retry: u8,
    can_cancel: u8,
    needs_pair_code: u8,
    reserved: [u8; 5],
}

extern "C" {
    fn fl_client_abi_version() -> u32;
    fn fl_client_session_abi_version() -> u32;
    fn fl_client_begin(host: *const u8, length: usize) -> i64;
    fn fl_client_target(attempt: i64, out: *mut u8, capacity: usize) -> i32;
    fn fl_client_phase() -> i32;
    fn fl_client_event(attempt: i64, event: i32) -> i32;

    fn fl_client_parse_discovery(
        packet: *const u8,
        packet_len: usize,
        nonce: *const u8,
        nonce_len: usize,
        source_ipv4: *const u8,
        expected_id: *const u8,
        expected_id_len: usize,
        out_host: *mut FlClientDiscoveredHost,
    ) -> i32;
    fn fl_client_certificate_fingerprint(
        der: *const u8,
        der_len: usize,
        out: *mut u8,
        capacity: usize,
    ) -> i32;
    fn fl_client_verify_certificate(
        expected_id: *const u8,
        expected_id_len: usize,
        der: *const u8,
        der_len: usize,
    ) -> i32;
    fn fl_client_confirmation_code(
        host_id: *const u8,
        host_id_len: usize,
        pin: *const u8,
        pin_len: usize,
        out: *mut u8,
        capacity: usize,
    ) -> i32;
    fn fl_client_peer_status(same_device: u8, paired: u8) -> i32;
    fn fl_client_verify_peer(
        expected_uuid: *const u8,
        expected_uuid_len: usize,
        actual_uuid: *const u8,
        actual_uuid_len: usize,
        paired: u8,
    ) -> i32;
    fn fl_client_normalize_pair_code(
        raw: *const u8,
        raw_len: usize,
        out: *mut u8,
        capacity: usize,
    ) -> i32;
    fn fl_client_format_pair_code(
        raw: *const u8,
        raw_len: usize,
        out: *mut u8,
        capacity: usize,
    ) -> i32;
    fn fl_client_bridge_probe_decision(
        saved_uuid: *const u8,
        saved_uuid_len: usize,
        actual_uuid: *const u8,
        actual_uuid_len: usize,
        paired: u8,
        failure_kind: i32,
    ) -> i32;
    fn fl_client_registration_retry_delay(
        just_paired: u8,
        http_status: i32,
        elapsed_ms: i64,
    ) -> i64;
    fn fl_client_select_desktop(
        running_app_id: i32,
        apps: *const FlClientAppEntry,
        app_count: usize,
        out_app_id: *mut i32,
    ) -> i32;
    fn fl_client_address_priority(on_link: u8, recent: u8, manual: u8, private_v4: u8) -> i32;
    fn fl_client_try_addresses(bridge_only: u8, relay_only: u8) -> i32;
    fn fl_client_retry_delay(step: i32, remaining_ms: i64, immediate: u8) -> i64;

    fn fl_client_session_stage_pair_code(request: i64, raw_code: *const u8, raw_len: usize) -> i32;
    fn fl_client_session_redeem_pair_code(
        request: i64,
        attempt: i64,
        out: *mut u8,
        capacity: usize,
    ) -> i32;
    fn fl_client_session_commit_pairing(
        request: i64,
        attempt: i64,
        host_id: *const u8,
        host_id_len: usize,
        host_name: *const u8,
        host_name_len: usize,
    ) -> i32;
    fn fl_client_session_committed_host_id(request: i64, out: *mut u8, capacity: usize) -> i32;
    fn fl_client_session_committed_host_name(request: i64, out: *mut u8, capacity: usize) -> i32;
    fn fl_client_session_prepare(
        request: i64,
        previous_attempt: i64,
        mode: i32,
        now_ms: i64,
    ) -> i64;
    fn fl_client_session_authorizing(request: i64, attempt: i64) -> i32;
    fn fl_client_session_open_link(
        request: i64,
        attempt: i64,
        route: i32,
        now_ms: i64,
        selected: *const u8,
        selected_len: usize,
    ) -> i64;
    fn fl_client_session_preparation_failed(
        request: i64,
        attempt: i64,
        now_ms: i64,
        kind: i32,
        alternative: i32,
    ) -> i64;
    fn fl_client_session_event(
        request: i64,
        attempt: i64,
        kind: i32,
        now_ms: i64,
        relay_available: u8,
    ) -> i64;
    fn fl_client_session_active(request: i64, attempt: i64) -> i32;
    fn fl_client_session_finished(
        request: i64,
        attempt: i64,
        now_ms: i64,
        resume: u8,
        immediate_relay: u8,
    ) -> i64;
    fn fl_client_session_cancel(request: i64, attempt: i64, now_ms: i64) -> i64;
    fn fl_client_session_snapshot(
        request: i64,
        attempt: i64,
        out_snapshot: *mut FlClientSessionSnapshot,
    ) -> i32;
}

static SEAT_LOCK: Mutex<()> = Mutex::new(());

fn lock_seat() -> std::sync::MutexGuard<'static, ()> {
    SEAT_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn zero_snapshot() -> FlClientSessionSnapshot {
    FlClientSessionSnapshot {
        session_id: 0,
        attempt_generation: 0,
        phase: 0,
        switching_to: 0,
        path: 0,
        carrier: 0,
        failure: 0,
        retry_count: 0,
        deadline_ms: 0,
        retry_at_ms: 0,
        can_retry: 0,
        can_cancel: 0,
        needs_pair_code: 0,
        reserved: [0; 5],
    }
}

#[test]
fn abi_versions_struct_sizes_and_null_safety() {
    assert_eq!(std::mem::size_of::<FlClientSessionSnapshot>(), 64);
    unsafe {
        assert_eq!(fl_client_abi_version(), 1);
        assert_eq!(fl_client_session_abi_version(), 1);

        // Null and zero-length guards never panic or crash.
        assert_eq!(
            fl_client_parse_discovery(
                ptr::null(),
                0,
                ptr::null(),
                0,
                ptr::null(),
                ptr::null(),
                0,
                ptr::null_mut(),
            ),
            0
        );
        assert_eq!(
            fl_client_certificate_fingerprint(ptr::null(), 0, ptr::null_mut(), 0),
            0
        );
        assert_eq!(
            fl_client_verify_certificate(ptr::null(), 0, ptr::null(), 0),
            0
        );
        assert_eq!(
            fl_client_confirmation_code(ptr::null(), 0, ptr::null(), 0, ptr::null_mut(), 0),
            0
        );
        assert_eq!(
            fl_client_normalize_pair_code(ptr::null(), 0, ptr::null_mut(), 0),
            0
        );
        assert_eq!(
            fl_client_format_pair_code(ptr::null(), 0, ptr::null_mut(), 0),
            0
        );
        assert_eq!(
            fl_client_select_desktop(0, ptr::null(), 1, ptr::null_mut()),
            0
        );
        assert_eq!(fl_client_session_snapshot(1, 1, ptr::null_mut()), 0);
    }
}

#[test]
fn discovery_identity_confirmation_desktop_and_routing_helpers() {
    let cert_der = b"flashlink-apple-test-certificate-der";
    let mut fp = [0u8; 64];
    unsafe {
        // Capacity too small fails safely.
        assert_eq!(
            fl_client_certificate_fingerprint(cert_der.as_ptr(), cert_der.len(), fp.as_mut_ptr(), 63),
            0
        );
        assert_eq!(
            fl_client_certificate_fingerprint(cert_der.as_ptr(), cert_der.len(), fp.as_mut_ptr(), 64),
            64
        );
    }
    let host_id = std::str::from_utf8(&fp).unwrap();
    assert_eq!(host_id.len(), 64);

    unsafe {
        assert_eq!(
            fl_client_verify_certificate(host_id.as_ptr(), host_id.len(), cert_der.as_ptr(), cert_der.len()),
            1
        );
        assert_eq!(
            fl_client_verify_certificate(host_id.as_ptr(), host_id.len(), b"other".as_ptr(), 5),
            0
        );

        let mut confirm = [0u8; 19];
        assert_eq!(
            fl_client_confirmation_code(host_id.as_ptr(), host_id.len(), b"4829".as_ptr(), 4, confirm.as_mut_ptr(), 19),
            19
        );
        let confirm_str = std::str::from_utf8(&confirm).unwrap();
        assert!(confirm_str.ends_with(" 4829"));
        assert_eq!(
            fl_client_confirmation_code(host_id.as_ptr(), host_id.len(), b"12ab".as_ptr(), 4, confirm.as_mut_ptr(), 19),
            0
        );

        assert_eq!(fl_client_peer_status(1, 1), 1);
        assert_eq!(fl_client_peer_status(1, 0), 2);
        assert_eq!(fl_client_peer_status(0, 1), 0);
        assert_eq!(fl_client_verify_peer(b"uuid-1".as_ptr(), 6, b"uuid-1".as_ptr(), 6, 1), 1);
        assert_eq!(fl_client_verify_peer(b"uuid-1".as_ptr(), 6, b"uuid-2".as_ptr(), 6, 1), 0);
        assert_eq!(fl_client_verify_peer(b"uuid-1".as_ptr(), 6, b"uuid-1".as_ptr(), 6, 0), 2);

        // Discovery parsing with optional expected_id filter.
        let nonce = "nonce42";
        let packet = format!("FLASHLINK_HOST/1 {nonce} 47989 {host_id} Living Room PC\n");
        let ip = [192u8, 168, 1, 77];
        let mut found = FlClientDiscoveredHost {
            port: 0,
            name_len: 0,
            address: [0; 4],
            id: [0; 65],
            name: [0; 401],
            reserved: [0; 2],
        };
        assert_eq!(
            fl_client_parse_discovery(
                packet.as_ptr(),
                packet.len(),
                nonce.as_ptr(),
                nonce.len(),
                ip.as_ptr(),
                ptr::null(),
                0,
                &mut found,
            ),
            1
        );
        assert_eq!(found.port, 47989);
        assert_eq!(found.address, ip);
        assert_eq!(std::str::from_utf8(&found.id[..64]).unwrap(), host_id);
        assert_eq!(
            std::str::from_utf8(&found.name[..found.name_len as usize]).unwrap(),
            "Living Room PC"
        );
        let wrong_id = "0".repeat(64);
        assert_eq!(
            fl_client_parse_discovery(
                packet.as_ptr(),
                packet.len(),
                nonce.as_ptr(),
                nonce.len(),
                ip.as_ptr(),
                wrong_id.as_ptr(),
                wrong_id.len(),
                &mut found,
            ),
            0
        );

        // Pair code normalize/format, bridge probe, registration retry.
        let mut norm = [0u8; 8];
        let mut formatted = [0u8; 9];
        let raw_code = " ab23-cd45 ";
        assert_eq!(
            fl_client_normalize_pair_code(raw_code.as_ptr(), raw_code.len(), norm.as_mut_ptr(), 8),
            8
        );
        assert_eq!(&norm, b"AB23CD45");
        assert_eq!(
            fl_client_format_pair_code(raw_code.as_ptr(), raw_code.len(), formatted.as_mut_ptr(), 9),
            9
        );
        assert_eq!(&formatted, b"AB23-CD45");
        assert_eq!(
            fl_client_normalize_pair_code(b"00001111".as_ptr(), 8, norm.as_mut_ptr(), 8),
            0
        );

        // Bridge probe policy: never downgrade saved identity or identity error.
        assert_eq!(fl_client_bridge_probe_decision(ptr::null(), 0, b"u1".as_ptr(), 2, 1, 0), 1); // Restore
        assert_eq!(fl_client_bridge_probe_decision(ptr::null(), 0, b"u1".as_ptr(), 2, 0, 0), 2); // Authorize
        assert_eq!(fl_client_bridge_probe_decision(b"u1".as_ptr(), 2, b"u2".as_ptr(), 2, 1, 0), 3); // Identity error
        assert_eq!(fl_client_bridge_probe_decision(b"u1".as_ptr(), 2, b"u1".as_ptr(), 2, 0, 0), 4); // Revoked
        assert_eq!(fl_client_bridge_probe_decision(ptr::null(), 0, ptr::null(), 0, 0, 3), 3); // Identity error

        assert_eq!(fl_client_registration_retry_delay(1, 404, 500), 400);
        assert_eq!(fl_client_registration_retry_delay(1, 404, 2_000), 1500);
        assert_eq!(fl_client_registration_retry_delay(1, 404, 29_500), 500);
        assert_eq!(fl_client_registration_retry_delay(1, 404, 30_000), -1);
        assert_eq!(fl_client_registration_retry_delay(0, 404, 500), -1);
        assert_eq!(fl_client_registration_retry_delay(1, 403, 500), -1);

        // Desktop selection.
        let entries = [
            FlClientAppEntry { id: 10, name: b"Steam".as_ptr(), name_len: 5 },
            FlClientAppEntry { id: 42, name: b"Desktop".as_ptr(), name_len: 7 },
        ];
        let mut chosen = -1i32;
        assert_eq!(fl_client_select_desktop(0, entries.as_ptr(), entries.len(), &mut chosen), 1);
        assert_eq!(chosen, 42);
        assert_eq!(fl_client_select_desktop(42, entries.as_ptr(), entries.len(), &mut chosen), 2);
        assert_eq!(chosen, 42);
        assert_eq!(fl_client_select_desktop(10, entries.as_ptr(), entries.len(), &mut chosen), 3);
        assert_eq!(chosen, 0);

        // Routing policy & retry delays.
        assert!(fl_client_address_priority(1, 1, 0, 1) < fl_client_address_priority(0, 1, 0, 0));
        assert!(fl_client_address_priority(0, 1, 0, 0) < fl_client_address_priority(0, 1, 0, 1));
        assert_eq!(fl_client_try_addresses(0, 0), 1);
        assert_eq!(fl_client_try_addresses(1, 0), 0);
        assert_eq!(fl_client_try_addresses(0, 1), 0);
        assert_eq!(fl_client_retry_delay(0, 15_000, 0), 750);
        assert_eq!(fl_client_retry_delay(0, 15_000, 1), 0);
        assert_eq!(fl_client_retry_delay(1, 15_000, 1), 1500);
        assert_eq!(fl_client_retry_delay(0, 750, 0), -1);
    }
}

#[test]
fn c_abi_lifecycle_switches_recovery_and_stale_attempt_isolation() {
    let _guard = lock_seat();
    unsafe {
        assert_eq!(fl_client_phase(), 0);
        let host = b"Game-PC.local";
        let req = fl_client_begin(host.as_ptr(), host.len());
        assert!(req > 0);
        assert_eq!(fl_client_phase(), 1);
        // Second concurrent seat is rejected.
        assert_eq!(fl_client_begin(host.as_ptr(), host.len()), -2);

        let mut target = [0u8; 64];
        let target_len = fl_client_target(req, target.as_mut_ptr(), target.len());
        assert_eq!(&target[..target_len as usize], b"game-pc.local");

        // Attempt 1: Public -> Connected -> NetworkError before first frame -> TRY_BRIDGE after finished.
        let a1 = fl_client_session_prepare(req, 0, 1, 0);
        assert!(a1 > 0);
        assert_eq!(fl_client_session_open_link(req, a1, 2, 10, b"public".as_ptr(), 6), -1);
        assert_eq!(fl_client_event(req, 1), 1);
        assert_eq!(fl_client_phase(), 2);
        assert_eq!(fl_client_session_active(req, a1), 1);

        let mut snap = zero_snapshot();
        assert_eq!(fl_client_session_snapshot(req, a1, &mut snap), 1);
        assert_eq!(snap.phase, 3); // Starting
        assert_eq!(snap.path, 3); // Public
        assert_eq!(snap.carrier, 1); // Native

        assert_eq!(fl_client_session_event(req, a1, 1, 20, 0), -1); // Connected
        assert_eq!(fl_client_session_snapshot(req, a1, &mut snap), 1);
        assert_eq!(snap.phase, 4); // WaitingForFrame

        assert_eq!(fl_client_session_event(req, a1, 3, 30, 0), -4); // NetworkError -> TRY_BRIDGE hint
        assert_eq!(fl_client_session_prepare(req, a1, 3, 31), 0); // Must wait for finished!
        assert_eq!(fl_client_session_finished(req, a1, 35, 1, 0), -4); // TRY_BRIDGE
        assert_eq!(fl_client_session_snapshot(req, a1, &mut snap), 1);
        assert_eq!(snap.phase, 8); // Switching
        assert_eq!(snap.switching_to, 2); // Bridge
        assert_eq!(snap.path, 0); // Link cleared on release

        // Attempt 2: Bridge QUIC -> FirstFrame -> NetworkError -> 65s recovery window.
        let a2 = fl_client_session_prepare(req, a1, 3, 40);
        assert!(a2 > a1);
        assert_eq!(fl_client_session_authorizing(req, a2), 0); // No re-auth during switch
        assert_eq!(fl_client_session_snapshot(req, a1, &mut snap), 0); // Stale snapshot rejected
        assert_eq!(fl_client_session_open_link(req, a2, 3, 45, b"ice_direct".as_ptr(), 10), -1);
        assert_eq!(fl_client_session_event(req, a2, 2, 100, 0), -1); // FirstFrame commits route
        assert_eq!(fl_client_session_snapshot(req, a2, &mut snap), 1);
        assert_eq!(snap.phase, 5); // Playing
        assert_eq!(snap.path, 5); // IceDirect
        assert_eq!(snap.carrier, 3); // QuicV2

        // Stale event from attempt 1 is ignored.
        assert_eq!(fl_client_session_event(req, a1, 5, 105, 0), 0);

        // Network loss at 1000ms starts 65_000ms bridge recovery budget -> deadline 66_000ms.
        assert_eq!(fl_client_session_event(req, a2, 3, 1_000, 1), 66_000);
        assert_eq!(fl_client_session_finished(req, a2, 1_000, 1, 1), 66_000);
        assert_eq!(fl_client_session_snapshot(req, a2, &mut snap), 1);
        assert_eq!(snap.phase, 9); // Backoff
        assert_eq!(snap.deadline_ms, 66_000);
        assert_eq!(snap.retry_at_ms, 1_000); // Immediate first relay retry

        // Attempt 3: Local decode failure (PLAYER_ERROR) stops recovery terminally.
        let a3 = fl_client_session_prepare(req, a2, 3, 1_000);
        assert!(a3 > a2);
        assert_eq!(fl_client_session_open_link(req, a3, 3, 1_010, b"personal_turn".as_ptr(), 13), -1);
        assert_eq!(fl_client_session_event(req, a3, 4, 1_020, 1), -1); // PlayerError
        assert_eq!(fl_client_session_finished(req, a3, 1_030, 0, 0), -3); // STOP
        assert_eq!(fl_client_session_snapshot(req, a3, &mut snap), 1);
        assert_eq!(snap.phase, 10); // Finished
        assert_eq!(snap.failure, 11); // Player
        assert_eq!(snap.can_retry, 1);
        assert_eq!(snap.can_cancel, 0);

        assert_eq!(fl_client_event(req, 2), 1);
        assert_eq!(fl_client_phase(), 0);
    }
}

#[test]
fn c_abi_one_time_pair_code_enforces_single_use_and_commit_transition() {
    let _guard = lock_seat();
    let committed_id = "a".repeat(64);
    let committed_name = "Studio PC";

    unsafe {
        // Pre-commit failure forces entering a new code and blocks manual retry.
        let host = b"wan-pair.flashlink.local";
        let req1 = fl_client_begin(host.as_ptr(), host.len());
        assert!(req1 > 0);
        assert_eq!(fl_client_session_stage_pair_code(req1, b"bad!".as_ptr(), 4), 0);
        assert_eq!(fl_client_session_stage_pair_code(req1, b"ab23-cd45".as_ptr(), 9), 1);
        // Staging a second time on the same seat is rejected.
        assert_eq!(fl_client_session_stage_pair_code(req1, b"ef67-gh89".as_ptr(), 9), 0);

        let a1 = fl_client_session_prepare(req1, 0, 1, 10);
        assert!(a1 > 0);
        let mut redeemed = [0u8; 8];
        assert_eq!(fl_client_session_redeem_pair_code(req1, a1, redeemed.as_mut_ptr(), 8), 8);
        assert_eq!(&redeemed, b"AB23CD45");
        // One-time code cannot be redeemed twice.
        assert_eq!(fl_client_session_redeem_pair_code(req1, a1, redeemed.as_mut_ptr(), 8), 0);

        assert_eq!(fl_client_session_authorizing(req1, a1), 1);
        assert_eq!(fl_client_session_preparation_failed(req1, a1, 50, 5, 0), -3); // PairingTimeout -> STOP

        let mut snap = zero_snapshot();
        assert_eq!(fl_client_session_snapshot(req1, a1, &mut snap), 1);
        assert_eq!(snap.phase, 10); // Finished
        assert_eq!(snap.failure, 3); // PairingTimeout
        assert_eq!(snap.needs_pair_code, 1);
        assert_eq!(snap.can_retry, 0);
        // Manual retry is blocked while needs_pair_code is true.
        assert_eq!(fl_client_session_prepare(req1, a1, 2, 60), 0);
        assert_eq!(fl_client_event(req1, 2), 1);

        // Post-commit: pairing succeeds, persists host ID/name, and unlocks normal retry.
        let req2 = fl_client_begin(host.as_ptr(), host.len());
        assert!(req2 > req1);
        assert_eq!(fl_client_session_stage_pair_code(req2, b"ef67-gh89".as_ptr(), 9), 1);
        let b1 = fl_client_session_prepare(req2, 0, 1, 100);
        assert!(b1 > 0);
        assert_eq!(fl_client_session_redeem_pair_code(req2, b1, redeemed.as_mut_ptr(), 8), 8);
        assert_eq!(&redeemed, b"EF67GH89");
        assert_eq!(fl_client_session_authorizing(req2, b1), 1);
        assert_eq!(
            fl_client_session_commit_pairing(
                req2,
                b1,
                committed_id.as_ptr(),
                committed_id.len(),
                committed_name.as_ptr(),
                committed_name.len(),
            ),
            1
        );

        let mut out_id = [0u8; 64];
        let mut out_name = [0u8; 64];
        assert_eq!(fl_client_session_committed_host_id(req2, out_id.as_mut_ptr(), 64), 64);
        assert_eq!(std::str::from_utf8(&out_id).unwrap(), committed_id);
        let name_len = fl_client_session_committed_host_name(req2, out_name.as_mut_ptr(), 64);
        assert_eq!(std::str::from_utf8(&out_name[..name_len as usize]).unwrap(), committed_name);

        // Even if the post-commit link fails, retry is now allowed without re-entering a code.
        assert_eq!(fl_client_session_preparation_failed(req2, b1, 120, 2, 0), -3);
        assert_eq!(fl_client_session_snapshot(req2, b1, &mut snap), 1);
        assert_eq!(snap.needs_pair_code, 0);
        assert_eq!(snap.can_retry, 1);
        let b2 = fl_client_session_prepare(req2, b1, 2, 130);
        assert!(b2 > b1);
        assert_eq!(fl_client_session_cancel(req2, b2, 140), -3);
        assert_eq!(fl_client_event(req2, 2), 1);
    }
}
