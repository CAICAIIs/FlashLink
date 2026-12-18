use flashlink_client::session::*;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

const LOCAL: &str = "192.168.1.20";
const REMOTE: &str = "203.0.113.5";
const PORT: u16 = 47989;

#[derive(Default)]
struct Fake {
    discoveries: Cell<usize>,
    probes: RefCell<Vec<Probe>>,
    responses: RefCell<VecDeque<Result<Status<()>, Failure>>>,
    scripts: RefCell<VecDeque<Vec<Event>>>,
    attempts: RefCell<Vec<AttemptId>>,
    saved: RefCell<Vec<String>>,
    previous: Option<Route>,
    on_link: bool,
    undiscovered: bool,
    return_transport: bool,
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
        Ok((id == "pc").then_some(Device {
            uuid: "paired".into(),
            local: LOCAL.into(),
            port: PORT,
            remote: Some(REMOTE.into()),
            previous: self.previous,
            handle: (),
        }))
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
            ..Default::default()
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
fn cached_routes_prefer_the_current_link_then_last_success_and_keep_vpn_addresses() {
    for (previous, on_link, first, second, local_ms) in [
        (None, false, Route::Public, Route::Ip, 750),
        (Some(Route::Lan), false, Route::Ip, Route::Public, 1200),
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
