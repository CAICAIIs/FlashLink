use flashlink_client::session::*;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

const LOCAL: &str = "192.168.1.20";
const REMOTE: &str = "203.0.113.5";
const PORT: u16 = 47989;

#[derive(Default)]
struct Fake {
    paired_id: Option<String>,
    opens: RefCell<Vec<Open>>,
    open_results: RefCell<VecDeque<Result<(), Failure>>>,
    recoveries: Cell<usize>,
    links: RefCell<Vec<Link>>,
    live: Rc<Cell<bool>>,
    cancel_open: Option<Rc<Request>>,
    discoveries: Cell<usize>,
    on_probe: Option<Box<dyn Fn()>>,
    probes: RefCell<Vec<Probe>>,
    responses: RefCell<VecDeque<Result<Status<()>, Failure>>>,
    scripts: RefCell<VecDeque<Vec<Event>>>,
    attempts: RefCell<Vec<AttemptId>>,
    saved: RefCell<Vec<String>>,
    previous: Option<Route>,
    on_link: bool,
    undiscovered: bool,
    return_transport: bool,
    ice: bool,
    no_backup: bool,
    silent_direct: Cell<bool>,
}

impl Fake {
    fn connect(&self, options: DirectOptions<'_>) -> Result<Outcome<()>, Failure> {
        Request::default().connect(self, "pc", options)
    }
}

impl Platform for Fake {
    type Device = ();
    type Peer = ();

    fn load(&self, id: &str) -> Result<Option<Device<()>>, Failure> {
        Ok(
            (id == self.paired_id.as_deref().unwrap_or("pc")).then_some(Device {
                uuid: "paired".into(),
                local: LOCAL.into(),
                port: PORT,
                remote: Some(REMOTE.into()),
                previous: self.previous,
                handle: (),
            }),
        )
    }

    fn recovering(&self) {
        self.recoveries.set(self.recoveries.get() + 1);
    }

    fn discover(&self, _: &str) -> Option<(String, u16)> {
        self.discoveries.set(self.discoveries.get() + 1);
        (!self.undiscovered).then(|| (LOCAL.into(), PORT))
    }

    fn on_link(&self, ip: std::net::Ipv4Addr) -> bool {
        self.on_link && ip.is_private()
    }

    fn probe(&self, _: &(), probe: &Probe) -> Result<Status<()>, Failure> {
        self.probes.borrow_mut().push(probe.clone());
        if let Some(on_probe) = &self.on_probe {
            on_probe();
        }
        self.responses
            .borrow_mut()
            .pop_front()
            .unwrap_or(Ok(Status {
                paired: true,
                uuid: "paired".into(),
                handle: (),
            }))
    }

    fn stream(
        &self,
        _: &(),
        probe: &Probe,
        _: (),
        player: &mut Playback<'_>,
    ) -> Result<(), Failure> {
        let id = player.id();
        self.attempts.borrow_mut().push(id);
        let events = self
            .scripts
            .borrow_mut()
            .pop_front()
            .expect("unexpected player");
        for event in events {
            if player.event(id, event) == Some(Phase::Playing) {
                self.saved.borrow_mut().push(probe.address.clone());
            }
        }
        if self.return_transport {
            return Err(Failure::Transport("lost".into()));
        }
        player.stopped(None)
    }
}

#[test]
fn selected_lan_host_can_authorize_then_reenter_verified_playback_on_the_same_request() {
    use flashlink_client::pairing::{self, Consent};
    use std::time::Duration;

    struct Pairing<'a>(&'a mut Fake);
    impl pairing::Platform for Pairing<'_> {
        type Record = String;
        fn probe(&mut self, _: &[u8], _: Duration) -> Result<Status<String>, Failure> {
            panic!("unexpected temporary bridge")
        }
        fn consent(&mut self) -> Result<Consent, Failure> {
            Ok(Consent {
                certificate: b"pc".to_vec(),
                pin: "1234".into(),
            })
        }
        fn waiting(&mut self, _: String) {}
        fn authorize(&mut self, cert: &[u8]) -> Result<String, Failure> {
            Ok(pairing::fingerprint(cert))
        }
        fn save(&mut self, record: String) -> Result<(), Failure> {
            self.0.paired_id = Some(record);
            Ok(())
        }
        fn confirm_lan(&mut self) -> Result<(), Failure> {
            Ok(())
        }
    }

    let mut fake = Fake::default();
    let request = Request::default();
    let host = pairing::fingerprint(b"pc");
    let run = |platform: &Fake| {
        let direct = DirectOptions {
            selected: Some((LOCAL, PORT)),
            ..Default::default()
        };
        request.run(platform, &host, direct, Open::default())
    };
    assert_eq!(run(&fake), Err(Failure::MissingPairing));
    assert_eq!(
        pairing::pair(
            &request,
            &host,
            pairing::Channel::Lan,
            &mut Pairing(&mut fake)
        ),
        Ok(pairing::Next::VerifyLan)
    );
    fake.scripts
        .borrow_mut()
        .push_back(vec![Event::FirstFrame, Event::UserClosed]);
    assert_eq!(run(&fake), Ok(()));
    // The initial lookup failed. Authorization and the first verified probe
    // share the next attempt instead of allocating a third one for playback.
    assert_eq!(fake.attempts.borrow()[0].generation(), 2);
    assert_eq!(fake.probes.borrow().len(), 1);
    assert_eq!(*fake.saved.borrow(), [LOCAL]);
}

#[test]
fn first_frame_alone_commits_the_path_and_transport_loss_before_it_advances_once() {
    use Event::*;
    let fake = Fake::default();
    fake.scripts.borrow_mut().extend([
        vec![Connected, NetworkError("timeout".into()), FirstFrame],
        vec![Connected, FirstFrame, FirstFrame, Connected, UserClosed],
    ]);
    assert!(matches!(
        fake.connect(Default::default()),
        Ok(Outcome::Finished)
    ));
    let probes = fake.probes.borrow();
    assert_eq!(probes.len(), 2);
    assert_eq!(probes[0].address, LOCAL);
    assert_eq!(probes[0].route, Route::Lan);
    assert_eq!(probes[0].timeout.as_secs(), 3);
    assert_eq!(probes[1].address, REMOTE);
    assert_ne!(fake.attempts.borrow()[0], fake.attempts.borrow()[1]);
    assert_eq!(*fake.saved.borrow(), [REMOTE]);
}

#[test]
fn transport_returned_by_platform_after_a_frame_never_advances() {
    for events in [
        vec![Event::FirstFrame],
        vec![Event::FirstFrame, Event::NetworkError("lost".into())],
    ] {
        let fake = Fake {
            return_transport: true,
            ..Fake::default()
        };
        fake.scripts.borrow_mut().push_back(events);
        assert_eq!(
            fake.connect(Default::default()).err(),
            Some(Failure::Interrupted("lost".into()))
        );
        assert_eq!(fake.probes.borrow().len(), 1);
    }
}

#[test]
fn missing_pairing_or_forced_bridge_never_probes() {
    let fake = Fake::default();
    assert!(matches!(
        Request::default().connect(&fake, "unknown", Default::default()),
        Err(Failure::MissingPairing)
    ));
    assert!(matches!(
        fake.connect(DirectOptions {
            bridge_only: true,
            selected: Some((LOCAL, PORT)),
        }),
        Ok(Outcome::Fallback { reason: None, .. })
    ));
    assert_eq!(fake.discoveries.get(), 0);
    assert!(fake.probes.borrow().is_empty());
}

#[test]
fn identity_errors_never_fall_through_to_another_address_or_bridge() {
    for (response, expected) in [
        (Err(Failure::Identity), Failure::Identity),
        (Err(Failure::Revoked), Failure::Revoked),
        (
            Ok(Status {
                paired: true,
                uuid: "different".into(),
                handle: (),
            }),
            Failure::Identity,
        ),
        (
            Ok(Status {
                paired: false,
                uuid: "paired".into(),
                handle: (),
            }),
            Failure::Revoked,
        ),
    ] {
        let fake = Fake::default();
        fake.responses.borrow_mut().push_back(response);
        assert_eq!(fake.connect(Default::default()).err(), Some(expected));
        assert_eq!(fake.probes.borrow().len(), 1);
        assert!(fake.attempts.borrow().is_empty());
    }
}

#[test]
fn decoder_exit_and_interruption_are_terminal() {
    use Event::*;
    for (events, expected) in [
        (
            vec![
                Connected,
                NetworkError("loss".into()),
                PlayerError("decoder".into()),
            ],
            Some(Failure::Player("decoder".into())),
        ),
        (
            vec![Connected, FirstFrame, NetworkError("loss".into())],
            Some(Failure::Interrupted("loss".into())),
        ),
        (
            vec![
                NetworkError("loss".into()),
                UserClosed,
                PlayerError("exit".into()),
            ],
            None,
        ),
    ] {
        let fake = Fake::default();
        fake.scripts.borrow_mut().push_back(events);
        let result = fake.connect(Default::default());
        assert!(!matches!(result, Ok(Outcome::Fallback { .. })));
        assert_eq!(result.err(), expected);
        assert_eq!(fake.probes.borrow().len(), 1);
    }
}

#[test]
fn a_second_driver_cannot_take_over_a_probe_or_its_player() {
    let request = std::sync::Arc::new(Request::default());
    let other = request.clone();
    let fake = Fake {
        on_probe: Some(Box::new(move || {
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    let busy = other.run(
                        &Fake::default(),
                        "pc",
                        DirectOptions::default(),
                        Open::default(),
                    );
                    assert_eq!(busy, Err(Failure::Busy));
                    let mut stale = other.next_attempt();
                    assert_eq!(stale.event(stale.id(), Event::FirstFrame), None);
                });
            });
        })),
        ..Fake::default()
    };
    fake.scripts
        .borrow_mut()
        .push_back(vec![Event::FirstFrame, Event::UserClosed]);
    request
        .connect(&fake, "pc", DirectOptions::default())
        .unwrap();
    assert_eq!(*fake.saved.borrow(), [LOCAL]);
}

#[test]
fn cancelled_or_superseded_attempts_cannot_change_the_next_player() {
    let a = Request::default();
    let mut old = a.next_attempt();
    a.cancel();
    a.cancel();
    let b = Request::default();
    let mut player = b.next_attempt();
    assert_eq!(old.event(old.id(), Event::FirstFrame), None);
    assert_eq!(old.stopped(None), Err(Failure::Cancelled));
    assert_eq!(
        player.event(old.id(), Event::PlayerError("late".into())),
        None
    );
    assert_eq!(
        player.event(player.id(), Event::Connected),
        Some(Phase::WaitingForFrame)
    );
    let mut next = b.next_attempt();
    assert_eq!(next.id().generation(), player.id().generation() + 1);
    assert_eq!(player.event(player.id(), Event::FirstFrame), None);
    assert_eq!(next.event(player.id(), Event::FirstFrame), None);
    assert_eq!(
        next.event(next.id(), Event::FirstFrame),
        Some(Phase::Playing)
    );
    assert_eq!(next.stopped(None), Ok(()));
}

#[test]
fn desktop_selection_never_replaces_another_running_app() {
    let apps = || [(3, "Game"), (5, "dEsKtOp")].into_iter();
    assert_eq!(desktop(0, apps()), Ok(Desktop::Launch(5)));
    assert_eq!(desktop(5, apps()), Ok(Desktop::Resume(5)));
    assert_eq!(desktop(3, apps()), Err(Failure::Busy));
    assert_eq!(desktop(0, apps().take(1)), Err(Failure::DesktopMissing));
}

#[test]
fn cached_routes_prefer_the_current_link_and_keep_off_link_vpn_addresses_as_fallback() {
    for (previous, on_link, first, second, local_ms) in [
        (None, false, Route::Public, Route::Ip, 750),
        // A successful LAN address before a network change is now off-link.
        (Some(Route::Lan), false, Route::Public, Route::Ip, 1200),
        (Some(Route::Ip), false, Route::Public, Route::Ip, 1200),
        (Some(Route::Public), true, Route::Lan, Route::Public, 1200),
    ] {
        let fake = Fake {
            previous,
            on_link,
            undiscovered: true,
            ..Default::default()
        };
        fake.responses.borrow_mut().extend([
            Err(Failure::Transport("timeout".into())),
            Err(Failure::Transport("offline".into())),
        ]);
        assert!(
            matches!(fake.connect(Default::default()), Ok(Outcome::Fallback {
            reason: Some(reason), ..
        }) if reason == "offline")
        );
        let probes = fake.probes.borrow();
        assert_eq!([probes[0].route, probes[1].route], [first, second]);
        let local = probes.iter().find(|p| p.address == LOCAL).unwrap();
        assert_eq!(local.timeout.as_millis(), local_ms);
    }
}

#[test]
fn a_selected_lan_path_is_not_repeated_when_also_cached() {
    let fake = Fake::default();
    fake.scripts.borrow_mut().extend([
        vec![Event::NetworkError("timeout".into())],
        vec![Event::FirstFrame, Event::UserClosed],
    ]);
    let options = DirectOptions {
        selected: Some((LOCAL, PORT)),
        ..Default::default()
    };
    assert!(matches!(fake.connect(options), Ok(Outcome::Finished)));
    assert_eq!(fake.discoveries.get(), 0);
    assert_eq!(fake.probes.borrow().len(), 2);
    assert_eq!(*fake.saved.borrow(), [REMOTE]);
}

#[test]
fn cancelling_interrupts_only_the_current_wait_and_cannot_arm_another() {
    let request = Request::default();
    let other = Request::default();
    drop(request.pending(|| panic!("finished operation")).unwrap());
    let _other = other.pending(|| panic!("unrelated request")).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let _guard = request.pending(move || tx.send(()).unwrap()).unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            request.cancel();
            request.cancel();
        });
        rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap();
    });
    assert!(matches!(request.pending(|| {}), Err(Failure::Cancelled)));
    assert_eq!(other.check(), Ok(()));
}

use flashlink_client::transport::{Carrier, Channel, Link, Open, Path, Transport};
use std::rc::Rc;

struct Lease(Rc<Cell<bool>>);

impl Drop for Lease {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

impl Transport for Fake {
    type Handle = Lease;

    fn open(&self, _: &(), options: Open) -> Result<Channel<Lease>, Failure> {
        assert!(!self.live.replace(true), "previous channel is still open");
        self.opens.borrow_mut().push(options);
        let handle = Lease(self.live.clone());
        self.open_results.borrow_mut().pop_front().unwrap_or(Ok(()))?;
        if let Some(cancel) = &self.cancel_open {
            cancel.cancel();
        }
        let relay = options.relay_only || self.silent_direct.take();
        Ok(Channel {
            handle,
            link: Link {
                path: if relay {
                    Path::Relay
                } else if self.ice {
                    Path::IceDirect
                } else {
                    Path::Ipv6
                },
                carrier: if self.ice { Carrier::QuicV2 } else { Carrier::BridgeV1 },
            },
            unused_relay: !relay && !self.no_backup,
        })
    }

    fn diagnostic(&self, _: &Channel<Lease>) -> String {
        assert!(self.live.get(), "bridge already released");
        "ice_ready".into()
    }

    fn status(&self, _: &(), _: &Channel<Lease>) -> Result<Status<()>, Failure> {
        self.responses.borrow_mut().pop_front().unwrap_or(Ok(Status {
            uuid: "paired".into(),
            paired: true,
            handle: (),
        }))
    }

    fn play(
        &self,
        _: &(),
        channel: &Channel<Lease>,
        _: (),
        player: &mut Playback<'_>,
    ) -> Result<(), Failure> {
        let id = player.id();
        self.attempts.borrow_mut().push(id);
        for event in self.scripts.borrow_mut().pop_front().expect("unexpected player") {
            if player.event(id, event) == Some(Phase::Playing) {
                self.links.borrow_mut().push(channel.link);
            }
        }
        player.stopped(None)
    }
}

fn bridge(request: &Request, fake: &Fake, relay_only: bool) -> Result<(), Failure> {
    request.run(
        fake,
        "pc",
        DirectOptions {
            bridge_only: !relay_only,
            selected: Some((LOCAL, PORT)),
        },
        Open {
            relay_only,
            wait_for_registration: true,
        },
    )
}

#[test]
fn direct_bridge_loss_before_video_releases_then_forces_relay_once() {
    let fake = Fake::default();
    fake.scripts.borrow_mut().extend([
        vec![Event::NetworkError("RTSP".into())],
        vec![Event::FirstFrame, Event::UserClosed],
    ]);
    bridge(&Request::default(), &fake, false).unwrap();
    assert!(!fake.live.get());
    let opens = fake.opens.borrow();
    assert_eq!(opens.len(), 2);
    assert!(!opens[0].relay_only && opens[0].wait_for_registration);
    assert!(opens[1].relay_only && !opens[1].wait_for_registration);
    assert_eq!(fake.links.borrow()[0].path, Path::Relay);
    assert_eq!(fake.links.borrow()[0].carrier, Carrier::BridgeV1);
}

#[test]
fn forced_relay_reopens_after_video_loss_and_checks_grant_again() {
    let fake = Fake::default();
    fake.scripts.borrow_mut().push_back(vec![
        Event::FirstFrame,
        Event::NetworkError("lost".into()),
    ]);
    fake.responses.borrow_mut().extend([true, false].map(|paired| {
        Ok(Status { uuid: "paired".into(), paired, handle: () })
    }));
    assert_eq!(bridge(&Request::default(), &fake, true), Err(Failure::Revoked));
    assert_eq!(fake.opens.borrow().len(), 2);
    assert!(fake.opens.borrow().iter().all(|o| o.relay_only));
    assert!(fake.probes.borrow().is_empty());
    assert!(!fake.live.get());
}

#[test]
fn cancelled_open_and_terminal_errors_release_without_switching() {
    let request = Rc::new(Request::default());
    let cancelled = Fake {
        cancel_open: Some(request.clone()),
        ..Fake::default()
    };
    assert_eq!(bridge(&request, &cancelled, false), Err(Failure::Cancelled));
    assert!(!cancelled.live.get());

    let fake = Fake::default();
    fake.responses.borrow_mut().push_back(Ok(Status {
        uuid: "other".into(),
        paired: true,
        handle: (),
    }));
    assert_eq!(bridge(&Request::default(), &fake, false), Err(Failure::Identity));
    assert_eq!(fake.opens.borrow().len(), 1);
    assert!(!fake.live.get());

    let fake = Fake::default();
    fake.scripts.borrow_mut().push_back(vec![
        Event::FirstFrame,
        Event::PlayerError("decoder".into()),
    ]);
    assert_eq!(bridge(&Request::default(), &fake, false), Err(Failure::Player("decoder".into())));
    assert_eq!(fake.opens.borrow().len(), 1);
    assert!(!fake.live.get());
}

#[test]
fn interrupted_native_session_recovers_the_same_endpoint_with_a_new_attempt() {
    let fake = Fake::default();
    fake.scripts.borrow_mut().extend([
        vec![Event::FirstFrame, Event::NetworkError("lost".into())],
        vec![Event::FirstFrame, Event::UserClosed],
    ]);
    Request::default().run(&fake, "pc", DirectOptions::default(), Open::default()).unwrap();
    assert_eq!(*fake.saved.borrow(), [LOCAL, LOCAL]);
    assert_ne!(fake.attempts.borrow()[0], fake.attempts.borrow()[1]);
    assert!(fake.opens.borrow().is_empty());
}

#[test]
fn recovery_retries_gather_timeout_but_not_an_invalid_relay() {
    use flashlink_client::transport::{ChannelError, ChannelErrorKind};
    for temporary in [true, false] {
        let fake = Fake::default();
        let error = ChannelError::new(ChannelErrorKind::RelayFailed, "gather", "trace");
        let failure = if temporary { error.network_timeout() } else { error };
        fake.open_results.borrow_mut().extend([Ok(()), Err(Failure::Channel(failure))]);
        fake.scripts.borrow_mut().extend([
            vec![Event::FirstFrame, Event::NetworkError("lost".into())],
            vec![Event::FirstFrame, Event::UserClosed],
        ]);
        let result = bridge(&Request::default(), &fake, true);
        if temporary {
            result.unwrap();
            assert_eq!(fake.opens.borrow().len(), 3);
            assert_eq!(fake.recoveries.get(), 2);
        } else {
            assert!(matches!(result, Err(Failure::Channel(_))));
            assert_eq!(fake.opens.borrow().len(), 2);
        }
        assert!(fake.opens.borrow().iter().all(|o| o.relay_only));
        assert!(!fake.live.get());
    }
}

#[test]
fn lost_handshake_during_recovery_keeps_automatic_routing_and_backoff() {
    let fake = Fake::default();
    fake.scripts.borrow_mut().extend([
        vec![Event::FirstFrame, Event::NetworkError("lost".into())],
        vec![Event::NetworkError("RTSP".into())],
        vec![Event::FirstFrame, Event::UserClosed],
    ]);
    bridge(&Request::default(), &fake, false).unwrap();
    assert_eq!(fake.recoveries.get(), 2);
    assert_eq!(fake.opens.borrow().len(), 3);
    assert!(fake.opens.borrow().iter().all(|o| !o.relay_only));
}

#[test]
fn failed_tls_after_direct_keeps_trace_and_original_error() {
    let fake = Fake::default();
    fake.responses.borrow_mut().extend([
        Err(Failure::Transport("LAN".into())),
        Err(Failure::Transport("public".into())),
        Err(Failure::Transport("HTTPS".into())),
        Err(Failure::Transport("relay HTTPS".into())),
    ]);
    let request = Request::default();
    let result = request.run(&fake, "pc", DirectOptions::default(), Open::default());
    assert_eq!(result, Err(Failure::Transport("relay HTTPS".into())));
    assert!(!fake.live.get());
    assert_eq!(
        request.take_diagnostic().as_deref(),
        Some("public\nice_ready\nHTTPS\nice_ready\nrelay HTTPS")
    );
}

#[test]
fn verified_ice_loss_uses_the_backup_only_during_this_run() {
    let fake = Fake { ice: true, ..Fake::default() };
    fake.scripts.borrow_mut().extend([
        vec![Event::FirstFrame, Event::NetworkError("lost".into())],
        vec![Event::FirstFrame, Event::NetworkError("relay interrupted".into())],
        vec![Event::FirstFrame, Event::UserClosed],
        vec![Event::FirstFrame, Event::UserClosed],
    ]);
    bridge(&Request::default(), &fake, false).unwrap();
    bridge(&Request::default(), &fake, false).unwrap();
    let choices: Vec<_> = fake.opens.borrow().iter().map(|o| o.relay_only).collect();
    assert_eq!(choices, [false, true, true, false]);
    assert_eq!(fake.recoveries.get(), 2);
    assert!(!fake.live.get());
}

#[test]
fn already_relayed_quic_reopens_only_the_relay_after_video_loss() {
    let fake = Fake {
        ice: true,
        silent_direct: Cell::new(true),
        ..Fake::default()
    };
    fake.scripts.borrow_mut().extend([
        vec![Event::FirstFrame, Event::NetworkError("lost".into())],
        vec![Event::FirstFrame, Event::UserClosed],
        vec![Event::FirstFrame, Event::UserClosed],
    ]);
    bridge(&Request::default(), &fake, false).unwrap();
    bridge(&Request::default(), &fake, false).unwrap();
    let choices: Vec<_> = fake.opens.borrow().iter().map(|o| o.relay_only).collect();
    assert_eq!(choices, [false, true, false]);
    assert_eq!(fake.links.borrow()[1].path, Path::Relay);
}

#[test]
fn recovering_ice_without_a_backup_retries_direct_and_rechecks_grant() {
    let fake = Fake { ice: true, no_backup: true, ..Fake::default() };
    fake.scripts.borrow_mut().push_back(vec![
        Event::FirstFrame, Event::NetworkError("lost".into()),
    ]);
    fake.responses.borrow_mut().extend([
        Ok(Status { uuid: "paired".into(), paired: true, handle: () }),
        Err(Failure::Revoked),
    ]);
    assert_eq!(bridge(&Request::default(), &fake, false), Err(Failure::Revoked));
    assert_eq!(fake.opens.borrow().len(), 2);
    assert!(fake.opens.borrow().iter().all(|o| !o.relay_only));
}

#[test]
fn startup_relay_fallback_is_only_for_one_attempt() {
    let fake = Fake::default();
    fake.scripts.borrow_mut().extend([
        vec![Event::NetworkError("RTSP".into())],
        vec![Event::FirstFrame, Event::NetworkError("lost".into())],
        vec![Event::FirstFrame, Event::UserClosed],
    ]);
    bridge(&Request::default(), &fake, false).unwrap();
    let forced: Vec<_> = fake.opens.borrow().iter().map(|o| o.relay_only).collect();
    assert_eq!(forced, [false, true, false]);
}
