use flashlink_client::lifecycle::{
    Fallback, PlaybackRoute, Session, SessionAction, SessionAction::*, SessionEvent,
    SessionEvent::*,
};
use flashlink_client::session::{AttemptId, Event, Failure};
use std::time::Duration;

fn ms(time: u64) -> Duration {
    Duration::from_millis(time)
}

fn send(session: &mut Session, time: u64, event: impl Into<SessionEvent>) -> SessionAction {
    session.handle(session.id(), event.into(), ms(time))
}

fn prepare(session: &mut Session, time: u64, event: SessionEvent) -> AttemptId {
    let previous = session.id();
    let Prepare(id) = send(session, time, event) else {
        panic!("expected a new attempt");
    };
    assert_ne!(id, previous);
    assert_eq!(session.id(), id);
    id
}

fn present(session: &mut Session, time: u64, route: PlaybackRoute) {
    assert_eq!(send(session, time, Ready(route)), StartPlayer);
    assert_eq!(send(session, time, Event::FirstFrame), CommitRoute);
}

fn release(session: &mut Session, time: u64) -> SessionAction {
    send(session, time, Released { immediate: false })
}

fn disconnect(session: &mut Session, time: u64, at: u64, deadline: u64) {
    let lost = Event::NetworkError("lost".into());
    assert_eq!(send(session, time, lost), StopPlayer);
    assert_eq!(send(session, time, Stopped(None)), CloseChannel);
    assert_eq!(
        release(session, time),
        ScheduleRetry {
            at: Some(ms(at)),
            deadline: ms(deadline)
        }
    );
}

#[test]
fn cancelled_preparation_cannot_change_another_request() {
    let mut a = Session::default();
    let old = prepare(&mut a, 0, Connect);
    assert_eq!(send(&mut a, 1, Authorize), RequestAuthorization);
    assert_eq!(send(&mut a, 2, Cancel), CloseChannel);
    assert_eq!(send(&mut a, 2, Cancel), Ignored);
    let mut b = Session::default();
    prepare(&mut b, 3, Connect);
    assert_eq!(release(&mut a, 4), Finished(Err(Failure::Cancelled)));
    assert_eq!(b.handle(old, Ready(PlaybackRoute::Direct), ms(5)), Ignored);
    assert_eq!(b.handle(old, Cancel, ms(6)), Ignored);
    present(&mut b, 7, PlaybackRoute::Direct);
    assert_eq!(b.handle(old, Stopped(None), ms(8)), Ignored);
    assert_eq!(send(&mut b, 9, Cancel), StopPlayer);
    assert_eq!(send(&mut b, 10, Stopped(None)), CloseChannel);
    assert_eq!(release(&mut b, 11), Finished(Err(Failure::Cancelled)));
}

#[test]
fn reprepare_after_14900_ms_keeps_the_original_deadline() {
    let mut s = Session::default();
    prepare(&mut s, 0, Connect);
    present(&mut s, 0, PlaybackRoute::Direct);
    disconnect(&mut s, 1000, 1750, 16000);
    assert_eq!(send(&mut s, 1749, RetryDue), Ignored);
    let old = prepare(&mut s, 1750, RetryDue);
    prepare(&mut s, 15900, Reprepare);
    assert_eq!(s.deadline(), Some(ms(16000)));
    assert_eq!(s.retry_count(), 1);
    assert_eq!(
        s.handle(old, Ready(PlaybackRoute::Direct), ms(15950)),
        Ignored
    );
    assert_eq!(send(&mut s, 15999, Expire), Ignored);
    assert_eq!(send(&mut s, 16000, Expire), CloseChannel);
    assert_eq!(
        release(&mut s, 16001),
        Finished(Err(Failure::RecoveryExpired))
    );
}

#[test]
fn only_fifteen_seconds_of_continuous_video_renew_the_budget_and_backoff() {
    let mut s = Session::default();
    prepare(&mut s, 0, Connect);
    present(&mut s, 0, PlaybackRoute::Direct);
    disconnect(&mut s, 1000, 1750, 16000);
    prepare(&mut s, 1750, RetryDue);
    present(&mut s, 2000, PlaybackRoute::Direct);
    disconnect(&mut s, 3000, 4500, 16000);
    prepare(&mut s, 4500, RetryDue);
    present(&mut s, 5000, PlaybackRoute::Direct);
    disconnect(&mut s, 6000, 9000, 16000);
    prepare(&mut s, 9000, RetryDue);
    present(&mut s, 9000, PlaybackRoute::Direct);
    assert_eq!(send(&mut s, 16000, Expire), Ignored);
    disconnect(&mut s, 24000, 24750, 39000);
}

#[test]
fn relay_switch_waits_for_release_and_cannot_loop() {
    let mut s = Session::default();
    prepare(&mut s, 0, Connect);
    let failed = PreparationFailed {
        error: Failure::Transport("public".into()),
        alternative: Some(Fallback::Bridge),
    };
    assert_eq!(send(&mut s, 0, failed), CloseChannel);
    assert_eq!(release(&mut s, 0), Switch(Fallback::Bridge));
    let bridge = prepare(&mut s, 0, RetryDue);
    assert_eq!(send(&mut s, 1, Ready(PlaybackRoute::Bridge)), StartPlayer);
    assert_eq!(send(&mut s, 2, Event::Connected), AwaitFirstFrame);
    let lost = Player {
        event: Event::NetworkError("RTSP".into()),
        alternative: Some(Fallback::Relay),
    };
    assert_eq!(send(&mut s, 3, lost), StopPlayer);
    assert_eq!(send(&mut s, 4, Stopped(None)), CloseChannel);
    assert_eq!(send(&mut s, 5, RetryDue), Ignored);
    assert_eq!(release(&mut s, 6), Switch(Fallback::Relay));
    assert_eq!(release(&mut s, 7), Ignored);
    prepare(&mut s, 8, RetryDue);
    assert_eq!(s.handle(bridge, Cancel, ms(9)), Ignored);
    assert_eq!(send(&mut s, 9, Authorize), Ignored);
    let failed = PreparationFailed {
        error: Failure::Transport("relay".into()),
        alternative: Some(Fallback::Relay),
    };
    assert_eq!(send(&mut s, 10, failed), CloseChannel);
    assert_eq!(
        release(&mut s, 11),
        Finished(Err(Failure::Transport("relay".into())))
    );
}

#[test]
fn manual_retry_requires_a_terminal_result_and_clears_recovery() {
    let mut s = Session::default();
    prepare(&mut s, 0, Connect);
    present(&mut s, 0, PlaybackRoute::Bridge);
    disconnect(&mut s, 1000, 1750, 66000);
    let old = prepare(&mut s, 1750, RetryDue);
    assert_eq!(send(&mut s, 1751, Authorize), Ignored);
    let failed = PreparationFailed {
        error: Failure::Transport("timeout".into()),
        alternative: Some(Fallback::Relay),
    };
    assert_eq!(send(&mut s, 64499, failed), CloseChannel);
    // The next 1500 ms backoff would land exactly at expiry.
    assert_eq!(
        release(&mut s, 64500),
        ScheduleRetry {
            at: None,
            deadline: ms(66000)
        }
    );
    assert_eq!(send(&mut s, 64501, Retry), Ignored);
    assert_eq!(
        send(&mut s, 64502, Cancel),
        Finished(Err(Failure::Cancelled))
    );
    assert_eq!(send(&mut s, 64503, RetryDue), Ignored);
    prepare(&mut s, 64504, Retry);
    assert_eq!(s.deadline(), None);
    assert_eq!(s.retry_count(), 0);
    assert_eq!(s.handle(old, Expire, ms(66000)), Ignored);
    present(&mut s, 66001, PlaybackRoute::Direct);
}

#[test]
fn cancellation_during_channel_release_vetoes_a_pending_switch() {
    let mut s = Session::default();
    prepare(&mut s, 0, Connect);
    assert_eq!(send(&mut s, 1, Ready(PlaybackRoute::Public)), StartPlayer);
    assert_eq!(
        send(&mut s, 2, Event::NetworkError("lost".into())),
        StopPlayer
    );
    assert_eq!(send(&mut s, 3, Stopped(None)), CloseChannel);
    assert_eq!(send(&mut s, 4, Cancel), Updated);
    assert_eq!(send(&mut s, 4, Cancel), Ignored);
    assert_eq!(release(&mut s, 5), Finished(Err(Failure::Cancelled)));
    assert_eq!(send(&mut s, 6, RetryDue), Ignored);
    assert_eq!(release(&mut s, 7), Ignored);
}

#[test]
fn late_expiry_cannot_replace_a_terminal_result_during_teardown() {
    let mut s = Session::default();
    prepare(&mut s, 0, Connect);
    present(&mut s, 0, PlaybackRoute::Direct);
    disconnect(&mut s, 1000, 1750, 16000);
    prepare(&mut s, 1750, RetryDue);
    let rejected = PreparationFailed {
        error: Failure::Revoked,
        alternative: Some(Fallback::Relay),
    };
    assert_eq!(send(&mut s, 15999, rejected), CloseChannel);
    assert_eq!(send(&mut s, 16000, Expire), Ignored);
    assert_eq!(release(&mut s, 16001), Finished(Err(Failure::Revoked)));
}

#[test]
fn public_fallback_cannot_restart_an_address_or_commit_twice() {
    let mut s = Session::default();
    let old = prepare(&mut s, 0, Connect);
    assert_eq!(send(&mut s, 1, Ready(PlaybackRoute::Public)), StartPlayer);
    assert_eq!(
        send(&mut s, 2, Event::NetworkError("timeout".into())),
        StopPlayer
    );
    assert_eq!(send(&mut s, 3, Stopped(None)), CloseChannel);
    assert_eq!(release(&mut s, 3), Switch(Fallback::Bridge));
    prepare(&mut s, 4, RetryDue);
    assert_eq!(send(&mut s, 5, Ready(PlaybackRoute::Direct)), Ignored);
    assert_eq!(s.handle(old, Event::FirstFrame.into(), ms(6)), Ignored);
    present(&mut s, 7, PlaybackRoute::Bridge);
    assert_eq!(send(&mut s, 8, Ready(PlaybackRoute::Bridge)), Ignored);
    assert_eq!(send(&mut s, 9, Event::FirstFrame), Ignored);
    assert_eq!(send(&mut s, 10, Event::UserClosed), StopPlayer);
    assert_eq!(send(&mut s, 11, Event::UserClosed), Ignored);
    assert_eq!(send(&mut s, 12, Stopped(None)), CloseChannel);
    assert_eq!(release(&mut s, 13), Finished(Ok(())));
}

#[test]
fn snapshots_isolate_generations_and_never_copy_platform_error_text() {
    use flashlink_client::lifecycle::{FailureKind, SessionPhase};
    use flashlink_client::transport::{Carrier, Link, Path};

    let mut s = Session::default();
    let first = prepare(&mut s, 0, Connect);
    let link = Link { path: Path::Relay, carrier: Carrier::QuicV2 };
    assert_eq!(s.open(first, PlaybackRoute::Bridge, link, ms(1)), StartPlayer);
    let initial = s.snapshot();
    assert_eq!(initial.link, Some(link));
    assert!(initial.can_cancel() && !initial.can_retry());
    assert_eq!(send(&mut s, 2, Event::FirstFrame), CommitRoute);
    disconnect(&mut s, 100, 850, 65_100);
    let backoff = s.snapshot();
    assert_eq!(backoff.phase, SessionPhase::Backoff);
    assert_eq!(backoff.link, None);
    assert_eq!(backoff.retry_at, Some(ms(850)));
    assert!(!backoff.can_retry());
    let next = prepare(&mut s, 850, RetryDue);
    assert_eq!(s.open(first, PlaybackRoute::Bridge, link, ms(851)), Ignored);
    assert_eq!(s.snapshot().id, next);
    assert_eq!(s.snapshot().link, None);
    let error = Failure::Setup("sensitive detail".into());
    assert_eq!(send(&mut s, 852, PreparationFailed { error, alternative: None }), CloseChannel);
    assert!(matches!(release(&mut s, 853), Finished(Err(Failure::Setup(_)))));
    let done = s.snapshot();
    assert_eq!(done.failure, Some(FailureKind::Setup));
    assert!(!format!("{done:?}").contains("sensitive detail"));
    assert!(done.can_retry() && !done.can_cancel());
    prepare(&mut s, 854, Retry);
    assert_eq!(s.snapshot().failure, None);
    assert_eq!(s.snapshot().deadline, None);
}
