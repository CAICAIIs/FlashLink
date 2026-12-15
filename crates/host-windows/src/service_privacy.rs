//! Both the Windows button and remote controls use one machine-wide display transaction.
use super::{Event, PrivacyControl, PrivacySetup, SetupAction};
use crate::{
    lan::{Nearby, PrivacyOp, StreamOp, VirtualSize},
    management::{Api, MediaSession},
    privacy::{self, Guard},
    privacy_display::Topology,
    privacy_driver::Readiness,
    privacy_time::STALE,
    shortcut_capture::{self, Capture},
    shortcut_window,
};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    os::windows::io::{AsHandle, OwnedHandle},
    path::Path,
    sync::mpsc::Sender,
    time::Instant,
};

type Owner = [u8; 32];
type SessionKey = (Owner, u32);
const MULTIPLE: &str = "SHORTCUT/1 MULTIPLE\n";

fn key(session: &MediaSession) -> SessionKey {
    (session.owner, session.id)
}

// Report the desktop source in pixels, independent of the stream size, panel
// timings and Windows DPI. A selected secondary capture is not the primary.
fn desktop_reply(
    primary: Option<(u32, u32)>,
    private: bool,
    modes: &[VirtualSize],
) -> Result<String, String> {
    let (width, height) = primary.ok_or("无法读取当前主屏分辨率")?;
    let kind = if private { "VIRTUAL" } else { "PRIMARY" };
    let mut reply = format!("DESKTOP/1 OK {width} {height} {kind}");
    // Optional hints only. Leave room for the newline in Android's 512-byte reader.
    if private {
        for mode in modes {
            let (w, h) = mode.pixels();
            let field = format!(" {w}x{h}");
            if reply.len() + field.len() >= 512 {
                break;
            }
            reply.push_str(&field);
        }
    }
    reply.push('\n');
    Ok(reply)
}

fn caller(
    online: &[MediaSession],
    owner: Owner,
    received_at: Instant,
) -> Result<MediaSession, String> {
    let mut sessions = online.iter().filter(|s| s.owner == owner);
    let session = sessions
        .next()
        .ok_or("仅当前正在串流的已授权设备可以操作防窥模式。")?;
    if sessions.next().is_some() {
        return Err("同一设备身份正在多个会话中使用，请断开重复的会话后重试。".into());
    }
    if received_at < session.started_by {
        return Err("串流会话已变更，请重试。".into());
    }
    Ok(*session)
}

// Periodic status reads must not extend the viewer's lock-on-loss grace period.
fn renews_lease(op: PrivacyOp) -> bool {
    matches!(op, PrivacyOp::Enable | PrivacyOp::Disable)
}

fn heartbeat(nearby: &Nearby, session: &MediaSession) -> Option<Instant> {
    nearby
        .heartbeat(&session.owner)
        .filter(|t| *t >= session.started_by && t.elapsed() < STALE)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SessionSupport {
    Unknown,
    NoViewer,
    UnsupportedViewerOnly,
    Supported {
        total_viewers: usize,
        supported_viewers: usize,
    },
}

pub(super) fn evaluate_session_support<F>(
    online: &[MediaSession],
    mut has_heartbeat: F,
) -> SessionSupport
where
    F: FnMut(&MediaSession) -> bool,
{
    if online.is_empty() {
        return SessionSupport::NoViewer;
    }
    let supported_viewers = online.iter().filter(|s| has_heartbeat(s)).count();
    if supported_viewers == 0 {
        SessionSupport::UnsupportedViewerOnly
    } else {
        SessionSupport::Supported {
            total_viewers: online.len(),
            supported_viewers,
        }
    }
}

fn availability_notice(support: SessionSupport) -> (bool, &'static str) {
    match support {
        SessionSupport::Unknown => (false, "暂时无法确认当前会话或授权状态，正在重试。"),
        SessionSupport::NoViewer => (
            false,
            "尚无远程设备连接。请先用支持防窥心跳的已授权设备（如 Android 版 FlashLink）打开桌面。",
        ),
        SessionSupport::UnsupportedViewerOnly => (
            false,
            "当前没有收到防窥心跳。仅有 Windows 控制端时，请同时用已授权的 Android 版 FlashLink 打开桌面。",
        ),
        SessionSupport::Supported { total_viewers, .. } if total_viewers > 1 => (
            true,
            "当前多设备观看中，已有支持防窥心跳的已授权设备在线。",
        ),
        SessionSupport::Supported { .. } => (
            true,
            "当前会话已连接支持防窥心跳的已授权设备。",
        ),
    }
}

fn sole_viewer(online: &[MediaSession], request: &MediaSession, received_at: Instant) -> bool {
    matches!(online, [current] if key(current) == key(request) && received_at >= current.started_by)
}

// A controller sends LEAVE before shutting down its media transport. Two near-simultaneous
// exits must not each see the other controller's still-open transport and skip the last exit.
#[derive(Default)]
struct Viewers {
    leaving: HashSet<SessionKey>,
}

impl Viewers {
    fn active(&mut self, mut running: Vec<MediaSession>, enabled: &[Owner]) -> Vec<MediaSession> {
        running.retain(|s| enabled.contains(&s.owner));
        self.leaving
            .retain(|id| running.iter().any(|s| key(s) == *id));
        running.retain(|s| !self.leaving.contains(&key(s)));
        running
    }

    fn leave(&mut self, session: SessionKey, online: &[MediaSession]) -> bool {
        self.leaving.insert(session);
        online.iter().all(|s| key(s) == session)
    }
}

pub(super) struct PrivacySession<'a> {
    dir: &'a Path,
    nearby: &'a Nearby,
    api: &'a Api,
    ui: &'a Sender<Event>,
    engine: OwnedHandle,
    viewers: Viewers,
    shortcut: Capture,
    pub(super) guard: Option<Guard>,
    pub(super) requested_owner: Option<SessionKey>,
    pub(super) confirmed: bool,
    pub(super) last_error: Option<(String, Instant)>,
    last_support: Option<SessionSupport>,
}

impl<'a> PrivacySession<'a> {
    pub(super) fn new(
        dir: &'a Path,
        nearby: &'a Nearby,
        api: &'a Api,
        ui: &'a Sender<Event>,
        engine: OwnedHandle,
    ) -> Self {
        Self {
            dir,
            nearby,
            api,
            ui,
            engine,
            viewers: Viewers::default(),
            shortcut: Capture::default(),
            guard: None,
            requested_owner: None,
            confirmed: false,
            last_error: None,
            last_support: None,
        }
    }

    pub(super) fn invalidate_availability(&mut self) {
        self.last_support = None;
    }

    pub(super) fn sync_availability(&mut self, setup: &PrivacySetup) {
        if self.guard.is_some()
            || self.requested_owner.is_some()
            || !matches!(setup, PrivacySetup::Checked(Ok(Readiness::Ready) | Err(_)))
        {
            self.last_support = None;
            return;
        }
        let support = match self.running() {
            Ok(online) => {
                evaluate_session_support(&online, |s| heartbeat(self.nearby, s).is_some())
            }
            Err(_) => SessionSupport::Unknown,
        };
        if self.last_support == Some(support) {
            return;
        }
        self.last_support = Some(support);
        let (supported, condition) = availability_notice(support);
        let _ = self.ui.send(Event::PrivacyAvailability {
            can_enable: supported && matches!(setup, PrivacySetup::Checked(Ok(Readiness::Ready))),
            condition: condition.into(),
        });
    }

    fn running(&mut self) -> Result<Vec<MediaSession>, String> {
        self.snapshot().map(|(online, _)| online)
    }

    fn snapshot(&mut self) -> Result<(Vec<MediaSession>, bool), String> {
        let running = self.api.media_sessions()?;
        // A departing or just-revoked viewer can still see the desktop until RTSP closes.
        let single_stream = running.len() == 1;
        let enabled = self
            .nearby
            .session_controls
            .paired_clients()
            .enabled()
            .map_err(|_| "无法读取已授权设备列表。".to_owned())?
            .into_iter()
            .map(|cert| Sha256::digest(cert.as_ref()).into())
            .collect::<Vec<_>>();
        Ok((self.viewers.active(running, &enabled), single_stream))
    }

    fn shortcut_desktop(&self, pairing: bool) -> Result<(), &'static str> {
        if pairing {
            return Err("SHORTCUT/1 PAIRING\n");
        }
        if self.guard.is_some()
            || self.requested_owner.is_some()
            || self.dir.join(privacy::MARKER).try_exists().unwrap_or(true)
        {
            return Err("SHORTCUT/1 PRIVACY\n");
        }
        if privacy::locked() != Some(false) || privacy::input_desktop_restricted() {
            return Err("SHORTCUT/1 LOCKED\n");
        }
        Ok(())
    }

    fn shortcut_viewer(
        &self,
        online: &[MediaSession],
        single_stream: bool,
        pairing: bool,
    ) -> Result<MediaSession, &'static str> {
        let [s] = online else {
            return Err(shortcut_capture::UNAVAILABLE);
        };
        if !single_stream {
            return Err(MULTIPLE);
        }
        self.shortcut_desktop(pairing)?;
        if heartbeat(self.nearby, s).is_none() {
            return Err("SHORTCUT/1 NOT_READY\n");
        }
        Ok(*s)
    }

    fn check_shortcut(
        &mut self,
        snapshot: &Result<(Vec<MediaSession>, bool), String>,
        pairing: bool,
    ) {
        if !self.shortcut.active() {
            return;
        }
        match snapshot {
            Ok((online, single)) => {
                let live = self.shortcut_viewer(online, *single, pairing).ok();
                self.shortcut.check(live, Instant::now());
            }
            Err(_) if self.shortcut_desktop(pairing).is_ok() => {
                self.shortcut.snapshot_failed(Instant::now());
            }
            Err(_) => self.shortcut.cancel(),
        }
    }

    fn start(&mut self, beat: Instant, pairing: bool) -> Result<(), String> {
        if privacy::locked() != Some(false) {
            return Err("请先在本机解锁 Windows。".into());
        }
        if pairing {
            return Err("请先在电脑上处理待授权请求。".into());
        }
        if privacy::reconcile_deferred_restore(self.dir) {
            return Err("正在恢复原显示器布局，请稍后再开启防窥。".into());
        }
        self.shortcut.cancel();
        self.guard = Some(Guard::start(self.dir, self.engine.as_handle(), beat)?);
        self.confirmed = false;
        self.last_error = None;
        self.last_support = None;
        self.show(PrivacyControl::Busy, "正在切换到防窥模式…");
        Ok(())
    }

    fn start_for(&mut self, session: &MediaSession, pairing: bool) -> Result<(), String> {
        let beat = heartbeat(self.nearby, session)
            .ok_or("请先用已配对的安卓 FlashLink 打开桌面，再开启防窥模式。")?;
        self.start(beat, pairing)
    }

    pub(super) fn setup_finished(&mut self, owner: SessionKey, pairing: bool) {
        let result = self.running().and_then(|online| {
            let session = online
                .iter()
                .find(|s| key(s) == owner)
                .ok_or("原设备已断开，请重新开启防窥模式。")?;
            self.start_for(session, pairing)
        });
        if let Err(e) = result {
            self.show(PrivacyControl::Enable, &e);
        }
    }

    fn show(&self, control: PrivacyControl, message: &str) {
        let _ = self.ui.send(Event::Privacy(control, message.to_owned()));
    }

    fn end(&mut self, lock: bool) {
        self.requested_owner = None;
        if let Some(g) = self.guard.as_mut().filter(|g| !g.ending()) {
            if lock {
                g.finish(self.dir, "guard_lock_on_exit");
            } else {
                g.end_by_user(self.dir);
            }
            self.confirmed = false;
            self.show(
                PrivacyControl::Busy,
                if lock {
                    "正在锁定 Windows 并恢复实体屏…"
                } else {
                    "正在恢复实体屏…"
                },
            );
        }
    }

    pub(super) fn local(&mut self, enable: bool, setup: &mut PrivacySetup, pairing: bool) {
        if !enable {
            self.end(false);
            return;
        }
        if self.guard.is_some() || self.requested_owner.is_some() {
            return;
        }
        if matches!(
            setup,
            PrivacySetup::Checked(Ok(Readiness::RestartRequired)) | PrivacySetup::Checking(..)
        ) {
            setup.show(self.ui);
            return;
        }
        // Only the local Windows UI can initiate or retry elevated driver provisioning.
        let owner = self.running().and_then(|online| {
            online
                .into_iter()
                .find(|s| heartbeat(self.nearby, s).is_some())
                .ok_or_else(|| "请先用已配对的安卓 FlashLink 打开桌面，再开启防窥模式。".into())
        });
        if matches!(setup, PrivacySetup::Checked(Ok(Readiness::Ready))) {
            if let Err(e) = owner.and_then(|s| self.start_for(&s, pairing)) {
                self.last_support = None;
                self.show(PrivacyControl::Enable, &e);
            }
        } else {
            self.last_support = None;
            self.shortcut.cancel();
            self.requested_owner = owner.ok().as_ref().map(key);
            setup.start(SetupAction::Enable);
            setup.show(self.ui);
        }
    }

    fn readiness(setup: &PrivacySetup) -> Result<(), String> {
        match setup {
            PrivacySetup::Checked(Ok(Readiness::Ready)) => Ok(()),
            PrivacySetup::Checked(Ok(Readiness::RestartRequired)) => {
                Err("驱动已安装，请先重启电脑。".into())
            }
            PrivacySetup::Checked(Err(e)) => {
                Err(format!("{e} 请在 Windows 主机上点击“准备防窥组件”。"))
            }
            PrivacySetup::Checking(SetupAction::Enable, _) => {
                Err("电脑正在准备防窥组件，请在本机确认 Windows 管理员授权。".into())
            }
            _ => Err("电脑正在检查本机防窥组件，请稍后重试。".into()),
        }
    }

    fn status(&self, setup: &PrivacySetup) -> Result<&'static str, String> {
        if let Some(g) = &self.guard {
            return Ok(if self.confirmed && !g.ending() {
                "ON"
            } else {
                "PREPARING"
            });
        }
        if self.requested_owner.is_some() {
            return Ok("PREPARING");
        }
        Self::readiness(setup)?;
        // The phone and tablet poll independently. Give both a chance to see why
        // an asynchronous topology change failed before inviting either to retry.
        if let Some((e, at)) = &self.last_error {
            if at.elapsed() < STALE {
                return Err(e.clone());
            }
        }
        Ok("OFF")
    }

    pub(super) fn remote(&mut self, setup: &PrivacySetup, pairing: bool, gamepad_reply: &str) {
        if pairing {
            self.shortcut.cancel();
        }
        // Use one authenticated engine snapshot for this batch of simultaneous viewers.
        // Reflect a LEAVE immediately in the rest of the batch, before RTSP teardown.
        let requests: Vec<_> = self.nearby.control_requests().take(8).collect();
        if requests.is_empty() {
            return;
        }
        let mut snapshot = self.snapshot();
        self.check_shortcut(&snapshot, pairing);
        for request in requests {
            let reply = (|| {
                if Instant::now() >= request.deadline {
                    return Err("请求已超时，请重试。".into());
                }
                if let StreamOp::Shortcut(op, token) = &request.op {
                    let Ok((online, single)) = &snapshot else {
                        return Ok(self
                            .shortcut
                            .unverified_request(request.owner, *op, *token)
                            .into());
                    };
                    // Disclose a reason only to an active caller, including a duplicated
                    // certificate that caller() must reject for every operation.
                    if !*single
                        && online.iter().any(|s| {
                            s.owner == request.owner && s.started_by <= request.received_at
                        })
                    {
                        self.shortcut.cancel();
                        return Ok(MULTIPLE.into());
                    }
                }
                let (online, single) = snapshot.as_mut().map_err(|e| e.clone())?;
                let session = caller(online, request.owner, request.received_at)?;
                if !matches!(request.op, StreamOp::Shortcut(..)) && privacy::locked() != Some(false)
                {
                    return Err("请先在本机解锁 Windows。".into());
                }
                let op = match &request.op {
                    StreamOp::Privacy(op) => *op,
                    StreamOp::Gamepad => return Ok(gamepad_reply.to_owned()),
                    StreamOp::Shortcut(op, token) => {
                        if let Err(reason) = self.shortcut_viewer(online, *single, pairing) {
                            self.shortcut.cancel();
                            return Ok(reason.into());
                        }
                        return Ok(self.shortcut.request(
                            session,
                            *op,
                            *token,
                            request.received_at,
                            shortcut_window::capture,
                        ));
                    }
                    StreamOp::VirtualDesktop(size) => {
                        // A mode change affects all viewers. Recheck the live engine and
                        // pairing list after any earlier command in this batch.
                        if !self.confirmed
                            || !sole_viewer(online, &session, request.received_at)
                            || !sole_viewer(&self.running()?, &session, request.received_at)
                        {
                            return Err("防窥模式未就绪或有其他串流会话".into());
                        }
                        let beat = heartbeat(self.nearby, &session).ok_or("串流连接已过期")?;
                        let guard = self
                            .guard
                            .as_mut()
                            .filter(|g| !g.ending())
                            .ok_or("防窥模式未就绪")?;
                        guard.beat(beat);
                        if !guard.resize(*size, request.deadline) {
                            return Err("无法切换防窥桌面分辨率".into());
                        }
                        return desktop_reply(Some(size.pixels()), true, &[]);
                    }
                    StreamOp::Desktop => {
                        let now = Topology::active()?;
                        if let Some(guard) = &self.guard {
                            if !self.confirmed
                                || guard.ending()
                                || now.path_count() != 1
                                || now.primary_is_physical()
                            {
                                return Err("防窥显示器正在切换".into());
                            }
                        }
                        let modes = if self.guard.is_some() {
                            now.virtual_sizes()
                        } else {
                            Vec::new()
                        };
                        return desktop_reply(
                            now.primary_resolution(),
                            self.guard.is_some(),
                            &modes,
                        );
                    }
                    StreamOp::Displays(selection) => {
                        if self.guard.is_some()
                            || self.requested_owner.is_some()
                            || self.dir.join(privacy::MARKER).try_exists().unwrap_or(true)
                        {
                            return Ok("DISPLAYS/1 PRIVATE\n".to_owned());
                        }
                        return self.api.displays(
                            session.id,
                            selection.as_deref(),
                            request.deadline,
                        );
                    }
                };
                if renews_lease(op) {
                    self.nearby.privacy_beat(session.owner, request.received_at);
                }
                match op {
                    PrivacyOp::Status => (),
                    PrivacyOp::Enable if self.guard.is_none() && self.requested_owner.is_none() => {
                        Self::readiness(setup)?;
                        self.start_for(&session, pairing)?;
                    }
                    PrivacyOp::Enable => (),
                    PrivacyOp::Disable => self.end(false),
                    PrivacyOp::LeaveVisible | PrivacyOp::LeaveLocked => {
                        self.shortcut.cancel();
                        if self.requested_owner == Some(key(&session)) {
                            self.requested_owner = None;
                        }
                        if self.viewers.leave(key(&session), online) {
                            self.end(matches!(op, PrivacyOp::LeaveLocked));
                        }
                        online.retain(|s| key(s) != key(&session));
                        return Ok("PRIVACY/1 LEAVING\n".to_owned());
                    }
                }
                self.status(setup)
                    .map(|status| format!("PRIVACY/1 {status}\n"))
            })();
            let _ = request
                .reply
                .send(reply.unwrap_or_else(|e| match request.op {
                    StreamOp::Shortcut(..) => shortcut_capture::UNAVAILABLE.into(),
                    StreamOp::Displays(_) => "DISPLAYS/1 UNAVAILABLE\n".to_owned(),
                    StreamOp::Desktop | StreamOp::VirtualDesktop(_) => {
                        "DESKTOP/1 UNAVAILABLE\n".to_owned()
                    }
                    StreamOp::Gamepad => {
                        format!("GAMEPAD/1 UNAVAILABLE {}\n", e.replace(['\r', '\n'], " "))
                    }
                    StreamOp::Privacy(_) => {
                        format!("PRIVACY/1 UNAVAILABLE {}\n", e.replace(['\r', '\n'], " "))
                    }
                }));
        }
    }

    pub(super) fn heartbeat(&mut self) {
        if self.guard.is_none() && self.requested_owner.is_none() && !self.shortcut.active() {
            return;
        }
        let snapshot = self.snapshot();
        // Pairing cancels the recording in remote(), even on an empty request queue.
        self.check_shortcut(&snapshot, false);
        let (online, _) = snapshot.unwrap_or_default();
        if self
            .requested_owner
            .is_some_and(|owner| !online.iter().any(|s| key(s) == owner))
        {
            self.requested_owner = None;
            self.show(PrivacyControl::Busy, "串流已中断，已取消本次开启。");
        }
        if let Some(g) = self.guard.as_mut() {
            if let Some(beat) = online
                .iter()
                .filter_map(|s| heartbeat(self.nearby, s))
                .max()
            {
                g.beat(beat);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_queries_and_departures_never_renew_privacy() {
        assert!(!renews_lease(PrivacyOp::Status));
        assert!(!renews_lease(PrivacyOp::LeaveLocked));
        assert!(!renews_lease(PrivacyOp::LeaveVisible));
        assert!(renews_lease(PrivacyOp::Enable));
        assert!(renews_lease(PrivacyOp::Disable));
    }

    #[test]
    fn desktop_reply_distinguishes_main_and_current_private_desktop() {
        assert_eq!(
            desktop_reply(Some((2560, 1600)), false, &[]).unwrap(),
            "DESKTOP/1 OK 2560 1600 PRIMARY\n"
        );
        assert_eq!(
            desktop_reply(Some((1920, 1200)), true, &[]).unwrap(),
            "DESKTOP/1 OK 1920 1200 VIRTUAL\n"
        );
        assert!(desktop_reply(None, false, &[]).is_err());
        let phone = VirtualSize::new(2400, 1080).unwrap();
        assert_eq!(
            desktop_reply(Some((1920, 1200)), true, &[phone]).unwrap(),
            "DESKTOP/1 OK 1920 1200 VIRTUAL 2400x1080\n"
        );
        let bounded = desktop_reply(Some((1920, 1200)), true, &[phone; 100]).unwrap();
        assert!(bounded.len() <= 512 && bounded.ends_with(" 2400x1080\n"));
    }

    fn stream(owner: u8, id: u32, started_by: Instant) -> MediaSession {
        MediaSession {
            owner: [owner; 32],
            id,
            started_by,
        }
    }

    #[test]
    fn a_virtual_mode_change_requires_the_same_single_live_session() {
        let now = Instant::now();
        let phone = stream(1, 10, now);
        let tablet = stream(2, 11, now);
        assert!(sole_viewer(&[phone], &phone, now));
        assert!(!sole_viewer(&[], &phone, now));
        assert!(!sole_viewer(&[tablet, phone], &phone, now));
        assert!(!sole_viewer(&[tablet], &phone, now));
        assert!(!sole_viewer(&[stream(1, 11, now)], &phone, now));
        assert!(!sole_viewer(&[stream(1, 10, now + STALE)], &phone, now));
    }

    #[test]
    fn only_running_paired_viewers_participate_and_last_leave_is_unambiguous() {
        let now = Instant::now();
        let (phone, tablet, revoked) = (stream(1, 1, now), stream(2, 2, now), stream(4, 3, now));
        let idle = [3; 32];
        let paired = [phone.owner, tablet.owner, idle];
        let mut viewers = Viewers::default();
        let live = vec![phone, tablet, revoked];
        let first = viewers.active(live.clone(), &paired);
        assert_eq!(first, vec![phone, tablet]);
        assert!(caller(&first, idle, now).is_err());
        assert!(caller(&first, revoked.owner, now).is_err());
        assert!(!viewers.leave(key(&phone), &first));
        let remaining = viewers.active(live.clone(), &paired);
        assert_eq!(remaining, vec![tablet]);
        assert!(viewers.leave(key(&tablet), &remaining));
        assert!(viewers.active(live, &paired).is_empty());
        // Reconnect between polls: only the new RTSP launch can act.
        let reconnect = stream(1, 4, now + STALE);
        let active = viewers.active(vec![reconnect, tablet], &paired);
        assert_eq!(active, vec![reconnect]);
        assert!(caller(&active, phone.owner, now).is_err());
        assert_eq!(caller(&active, phone.owner, now + STALE), Ok(reconnect));
    }

    #[test]
    fn ambiguous_duplicate_certificate_cannot_end_another_launch() {
        let now = Instant::now();
        let (one, two) = (stream(1, 1, now), stream(1, 2, now));
        assert!(caller(&[one, two], one.owner, now).is_err());
        assert_eq!(caller(&[two], two.owner, now), Ok(two));
    }

    #[test]
    fn unavailable_viewer_data_never_permits_activation() {
        let (can_enable, reason) = availability_notice(SessionSupport::Unknown);
        assert!(!can_enable);
        assert!(reason.contains("重试"));
    }

    #[test]
    fn session_support_tracks_windows_only_android_only_and_multi_device_transitions() {
        let now = Instant::now();
        let windows = stream(1, 10, now);
        let android = stream(2, 20, now);
        let paired = [windows.owner, android.owner];
        let mut viewers = Viewers::default();

        // 1. No viewers connected.
        let none = evaluate_session_support(&[], |_| false);
        assert_eq!(none, SessionSupport::NoViewer);
        let (can_enable, condition) = availability_notice(none);
        assert!(!can_enable);
        assert!(condition.contains("防窥心跳"));

        // 2. Only Windows client connected (no privacy heartbeat).
        let win_only = viewers.active(vec![windows], &paired);
        let support = evaluate_session_support(&win_only, |s| s.owner == android.owner);
        assert_eq!(support, SessionSupport::UnsupportedViewerOnly);
        let (can_enable, condition) = availability_notice(support);
        assert!(!can_enable);
        assert!(condition.contains("Windows"));
        assert!(condition.contains("Android"));

        // 3. Multi-device viewing: Windows + Android simultaneously.
        let multi = viewers.active(vec![windows, android], &paired);
        let support = evaluate_session_support(&multi, |s| s.owner == android.owner);
        assert_eq!(
            support,
            SessionSupport::Supported {
                total_viewers: 2,
                supported_viewers: 1,
            }
        );
        let (can_enable, condition) = availability_notice(support);
        assert!(can_enable);
        assert!(condition.contains("多设备"));

        // 4. Android leaves while Windows stays connected -> reverts to unsupported.
        assert!(!viewers.leave(key(&android), &multi));
        let remaining = viewers.active(vec![windows, android], &paired);
        let support = evaluate_session_support(&remaining, |s| s.owner == android.owner);
        assert_eq!(support, SessionSupport::UnsupportedViewerOnly);
        let (can_enable, _) = availability_notice(support);
        assert!(!can_enable);

        // 5. Only Android connected -> supported.
        let mut solo_viewers = Viewers::default();
        let solo_android = solo_viewers.active(vec![android], &paired);
        let support = evaluate_session_support(&solo_android, |s| s.owner == android.owner);
        assert_eq!(
            support,
            SessionSupport::Supported {
                total_viewers: 1,
                supported_viewers: 1,
            }
        );
        let (can_enable, condition) = availability_notice(support);
        assert!(can_enable);
        assert!(condition.contains("支持防窥心跳"));
    }
}
