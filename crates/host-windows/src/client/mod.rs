//! Windows streaming client backend: discovery, LAN/WAN pairing, routing, and player supervision.
mod authorization;
pub mod discovery;
pub mod gamestream;
pub mod identity;
mod paired;
pub mod store;
pub mod turn;
pub mod wan_client;

use crate::windows_job::KillOnClose;
use discovery::FoundHost;
use flashlink_client::pairing::{self, Retry};
pub use flashlink_client::pairing::{OneTimeCode, Target};
use flashlink_client::session::{self, DirectOptions, Failure, Playback, Request};
use flashlink_client::transport::{Carrier, Channel, Link, Open, Path as NetworkPath, Transport};
use flashlink_host_core::ui_protocol::ClientStreamSizes;
use gamestream::{hex_upper, random_hex, GameStreamClient, GameStreamError};
use identity::{cert_fingerprint, encode_cert_pem, parse_cert_pem, ClientIdentity};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::net::Ipv4Addr;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use store::{PairedHost, PairedHostStore};
use turn::{ClientConfigStore, ClientStreamSettings, PersonalTurnConfig};
use wan_client::{WanBridgeSession, WanErrorKind};

pub use flashlink_host_core::ui_protocol::{
    ClientSessionInfo, ClientSessionPhase, ClientSnapshot, DiscoveredHostInfo, FailureCategory,
    PairedHostInfo,
};

fn wan_category(kind: WanErrorKind) -> FailureCategory {
    match kind {
        WanErrorKind::HostOffline => FailureCategory::HostOffline,
        WanErrorKind::AuthRevoked => FailureCategory::AuthRevoked,
        WanErrorKind::ConnectionSetupFailed => FailureCategory::ConnectionSetupFailed,
        WanErrorKind::DirectConnectFailed => FailureCategory::DirectConnectFailed,
        WanErrorKind::RelayFailed => FailureCategory::RelayFailed,
        WanErrorKind::SignalingUnavailable | WanErrorKind::Network => FailureCategory::SignalingUnavailable,
        WanErrorKind::PairCodeInvalid => FailureCategory::PairingFailed,
    }
}

pub enum ClientAction {
    ScanLan,
    Connect(Target),
    PairWanCode(OneTimeCode),
    CancelSession,
    RemovePaired {
        id: String,
    },
}

#[derive(Serialize)]
struct PlayerLaunchPayload {
    watch_direct: bool,
    address: String,
    rtsp_url: String,
    port_offset: i32,
    app_version: String,
    gfe_version: String,
    server_codec_mode_support: i32,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_kbps: u32,
    aes_key_hex: String,
    aes_iv_u32: u32,
    host_name: String,
    route_label: String,
    capture_system_keys: bool,
    accent: String,
    dark: bool,
    start_fullscreen: bool,
    show_stats_hud: bool,
    scale_mode: String,
}

#[derive(Deserialize)]
struct PlayerEvent {
    event: String,
    #[serde(default)]
    message: String,
}

// A player can report impairment, never choose a route. Only an admitted
// direct QUIC room with an unused personal TURN backup may request a switch.
fn watch_direct<T>(channel: Option<&Channel<T>>) -> bool {
    channel.is_some_and(|c| {
        c.unused_relay && c.link.path == NetworkPath::IceDirect && c.link.carrier == Carrier::QuicV2
    })
}

#[derive(Default)]
struct Degradation {
    requested: Option<Instant>,
    stopped: bool,
}

impl Degradation {
    fn observe(&mut self, event: &str, watching: bool, presented: bool) {
        match event {
            "direct_degraded" if watching && presented && !self.stopped => {
                self.requested.get_or_insert_with(Instant::now);
            }
            "network_error" | "error" | "user_closed" | "closed" => {
                self.stopped = true;
                self.requested = None;
            }
            _ => {}
        }
    }
}

pub struct ClientManager {
    state: Arc<Mutex<ClientInner>>,
    on_change: Arc<dyn Fn() + Send + Sync>,
    host_dir: PathBuf,
    client_dir: PathBuf,
    sunshine_override: Option<PathBuf>,
}

struct ClientInner {
    device_name: String,
    scanning: bool,
    discovered: Vec<FoundHost>,
    paired: Vec<PairedHost>,
    session: ClientSessionInfo,
    turn: Option<PersonalTurnConfig>,
    stream_settings: ClientStreamSettings,
    request: Option<Arc<Request>>,
    active_player_pid: Option<u32>,
    active_player_stdin: Option<ChildStdin>,
    appearance: (String, bool),
    own_host_id: Option<String>,
    retry: Option<Retry>,
}

impl ClientManager {
    pub fn new(
        host_dir: PathBuf,
        sunshine_override: Option<PathBuf>,
        on_change: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let client_dir = host_dir
            .parent()
            .unwrap_or(&host_dir)
            .join("Client");
        let _ = std::fs::create_dir_all(&client_dir);
        let store = PairedHostStore::new(&client_dir);
        let paired = store.load().unwrap_or_default();
        let cfg_store = ClientConfigStore::new(&client_dir);
        let turn = cfg_store.load_turn().ok().flatten();
        let stream_settings = cfg_store.load_stream_settings();
        let own_host_id = load_own_host_id(&host_dir);
        let device_name = client_device_name();
        Self {
            state: Arc::new(Mutex::new(ClientInner {
                device_name,
                scanning: false,
                discovered: Vec::new(),
                paired,
                session: ClientSessionInfo::default(),
                turn,
                stream_settings,
                request: None,
                active_player_pid: None,
                active_player_stdin: None,
                appearance: ("pink".to_owned(), false),
                own_host_id,
                retry: None,
            })),
            on_change: Arc::new(on_change),
            host_dir,
            client_dir,
            sunshine_override,
        }
    }

    pub fn save_personal_turn(
        &self,
        address: &str,
        username: &str,
        password: Option<&str>,
        enabled: bool,
        relay_only: bool,
    ) -> Result<(), String> {
        let store = ClientConfigStore::new(&self.client_dir);
        let saved = store.save_turn_input(address, username, password, enabled, relay_only)?;
        {
            let mut guard = self.state.lock().unwrap();
            guard.turn = Some(saved);
        }
        (self.on_change)();
        Ok(())
    }

    pub fn clear_personal_turn(&self) -> Result<(), String> {
        let store = ClientConfigStore::new(&self.client_dir);
        store.clear_turn().map_err(|e| format!("移除个人中继配置失败：{e}"))?;
        {
            let mut guard = self.state.lock().unwrap();
            guard.turn = None;
        }
        (self.on_change)();
        Ok(())
    }

    pub fn save_stream_settings(&self, settings: ClientStreamSettings) -> Result<(), String> {
        let store = ClientConfigStore::new(&self.client_dir);
        let saved = store.save_stream_settings(settings)?;
        {
            let mut guard = self.state.lock().unwrap();
            guard.stream_settings = saved;
        }
        (self.on_change)();
        Ok(())
    }

    pub fn rename_paired(&self, id: &str, name: &str) -> Result<(), String> {
        let store = PairedHostStore::new(&self.client_dir);
        let paired = store
            .rename(id, name)
            .map_err(|e| format!("重命名设备失败：{e}"))?;
        {
            let mut guard = self.state.lock().unwrap();
            guard.paired = paired;
        }
        (self.on_change)();
        Ok(())
    }

    pub fn set_appearance(&self, accent: String, dark: bool) {
        let normalized = match accent.trim() {
            "blue" => "blue",
            "yellow" => "yellow",
            "green" => "green",
            "mono" | "black" | "white" => "mono",
            _ => "pink",
        }
        .to_owned();
        if let Ok(mut guard) = self.state.lock() {
            guard.appearance = (normalized.clone(), dark);
            if let Some(stdin) = guard.active_player_stdin.as_mut() {
                let line = serde_json::json!({
                    "cmd": "set_theme",
                    "accent": normalized,
                    "dark": dark,
                });
                let _ = writeln!(stdin, "{line}");
                let _ = stdin.flush();
            }
        }
    }

    pub fn focus_player(&self) {
        if let Ok(mut guard) = self.state.lock() {
            if let Some(pid) = guard.active_player_pid {
                unsafe {
                    windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(pid);
                }
            }
            if let Some(stdin) = guard.active_player_stdin.as_mut() {
                let _ = writeln!(stdin, "{{\"cmd\":\"focus_window\"}}");
                let _ = stdin.flush();
            }
        }
    }

    pub fn snapshot(&self) -> ClientSnapshot {
        let guard = self.state.lock().unwrap();
        build_snapshot(&guard)
    }

    #[allow(dead_code)]
    pub fn refresh_own_host_id(&self) {
        let id = load_own_host_id(&self.host_dir);
        if let Ok(mut guard) = self.state.lock() {
            guard.own_host_id = id;
        }
    }

    pub fn dispatch(&self, action: ClientAction) {
        self.dispatch_for_display(action, None);
    }

    pub fn dispatch_for_display(
        &self,
        action: ClientAction,
        stream_sizes: Option<ClientStreamSizes>,
    ) {
        match action {
            ClientAction::ScanLan => self.start_scan(),
            ClientAction::RemovePaired { id } => {
                {
                    let mut guard = self.state.lock().unwrap();
                    let store = PairedHostStore::new(&self.client_dir);
                    match store.remove(&id) {
                        Ok(paired) => {
                            guard.paired = paired;
                            if guard.session.host_id.as_deref() == Some(&id)
                                && guard.session.phase == ClientSessionPhase::Failed
                            {
                                guard.retry = None;
                                guard.session = ClientSessionInfo::default();
                            }
                        }
                        Err(e) => {
                            if guard.session.phase == ClientSessionPhase::Idle
                                || guard.session.phase == ClientSessionPhase::Failed
                            {
                                guard.retry = None;
                                guard.session = ClientSessionInfo {
                                    phase: ClientSessionPhase::Failed,
                                    failure_category: FailureCategory::None,
                                    error_message: Some(format!("删除已配对设备失败：{e}")),
                                    stage: "操作未完成".into(),
                                    ..ClientSessionInfo::default()
                                };
                            }
                        }
                    }
                }
                (self.on_change)();
            }
            ClientAction::CancelSession => self.cancel_active(),
            ClientAction::Connect(target) => {
                self.start_session(Retry::Connect(target.clone()), stream_sizes, move |ctx| {
                    match target {
                        Target::Lan {
                            id,
                            name,
                            address,
                            port,
                        } => ctx.connect_lan(&id, &name, &address, port),
                        Target::Manual { address, port } => ctx.connect_manual(&address, port),
                        Target::Paired { id } => ctx.connect_paired(&id),
                    }
                });
            }
            ClientAction::PairWanCode(code) => {
                self.start_session(Retry::EnterNewCode, stream_sizes, move |ctx| {
                    ctx.pair_wan_code(code);
                });
            }
        }
    }

    pub fn retry(&self, stream_sizes: Option<ClientStreamSizes>) {
        let action = {
            let state = self.state.lock().unwrap();
            if state.session.phase != ClientSessionPhase::Failed {
                return;
            }
            state.retry.clone()
        };
        if let Some(Retry::Connect(target)) = action {
            self.dispatch_for_display(ClientAction::Connect(target), stream_sizes);
        }
    }

    pub fn is_active(&self) -> bool {
        let state = self.state.lock().unwrap();
        state.active_player_pid.is_some()
            || matches!(
                state.session.phase,
                ClientSessionPhase::Connecting
                    | ClientSessionPhase::Pairing
                    | ClientSessionPhase::Streaming
            )
    }

    pub fn shutdown(&self) {
        self.cancel_active();
    }

    fn cancel_active(&self) {
        {
            let mut guard = self.state.lock().unwrap();
            if let Some(request) = guard.request.take() {
                request.cancel();
            }
            if guard.session.phase != ClientSessionPhase::Idle {
                guard.session = ClientSessionInfo::default();
            }
        };
        (self.on_change)();
    }

    fn start_scan(&self) {
        let own_host_id = {
            let mut guard = self.state.lock().unwrap();
            if guard.scanning {
                return;
            }
            guard.scanning = true;
            guard.own_host_id = load_own_host_id(&self.host_dir);
            let own = guard.own_host_id.clone();
            drop(guard);
            (self.on_change)();
            own
        };
        let state = self.state.clone();
        let on_change = self.on_change.clone();
        let _ = thread::Builder::new()
            .name("FlashLink LAN scan".into())
            .spawn(move || {
                let found =
                    discovery::scan_lan(Duration::from_millis(1500), own_host_id.as_deref())
                        .unwrap_or_default();
                {
                    let mut guard = state.lock().unwrap();
                    guard.scanning = false;
                    guard.discovered = found;
                }
                (on_change)();
            });
    }

    fn start_session(
        &self,
        retry: Retry,
        stream_sizes: Option<ClientStreamSizes>,
        task: impl FnOnce(SessionContext) + Send + 'static,
    ) {
        let request = Arc::new(Request::default());
        {
            let mut guard = self.state.lock().unwrap();
            if let Some(old) = guard.request.replace(request.clone()) {
                old.cancel();
            }
            guard.retry = Some(retry);
            guard.session = ClientSessionInfo {
                phase: ClientSessionPhase::Connecting,
                stage: "正在准备连接…".into(),
                ..ClientSessionInfo::default()
            };
            drop(guard);
            (self.on_change)();
        }

        let ctx = SessionContext {
            connection_started: std::cell::Cell::new(Instant::now()),
            interrupted: std::cell::Cell::new(None),
            stream_sizes,
            state: self.state.clone(),
            on_change: self.on_change.clone(),
            host_dir: self.host_dir.clone(),
            client_dir: self.client_dir.clone(),
            sunshine_override: self.sunshine_override.clone(),
            request,
        };
        let _ = thread::Builder::new()
            .name("FlashLink client session".into())
            .spawn(move || task(ctx));
    }
}

struct ConnectionPlan {
    bridge_only: bool,
    wait_for_registration: bool,
}

impl ConnectionPlan {
    fn new(after_pairing: Option<pairing::Next>, force_relay: bool) -> Self {
        // Either pairing path can finish before the host publishes its new grant.
        Self {
            bridge_only: force_relay || after_pairing == Some(pairing::Next::OpenPairedBridge),
            wait_for_registration: after_pairing.is_some(),
        }
    }
}

struct SessionContext {
    // Owned by the session thread. A retry does not restart the outage clock.
    connection_started: std::cell::Cell<Instant>,
    interrupted: std::cell::Cell<Option<(Instant, &'static str)>>,
    stream_sizes: Option<ClientStreamSizes>,
    state: Arc<Mutex<ClientInner>>,
    on_change: Arc<dyn Fn() + Send + Sync>,
    host_dir: PathBuf,
    client_dir: PathBuf,
    sunshine_override: Option<PathBuf>,
    request: Arc<Request>,
}

impl SessionContext {
    fn cancelled(&self) -> bool {
        self.request.check().is_err()
    }

    fn update_session(&self, f: impl FnOnce(&mut ClientSessionInfo)) {
        {
            let mut guard = self.state.lock().unwrap();
            if self.request.cancel_flag().load(std::sync::atomic::Ordering::Acquire) {
                return;
            }
            f(&mut guard.session);
        };
        (self.on_change)();
    }

    fn fail(
        &self,
        host_id: Option<String>,
        host_name: Option<String>,
        category: FailureCategory,
        message: impl Into<String>,
        diagnostic: Option<String>,
    ) {
        let message = message.into();
        self.update_session(|s| {
            paired::clear_link(s);
            s.phase = ClientSessionPhase::Failed;
            if host_id.is_some() {
                s.host_id = host_id;
            }
            if host_name.is_some() {
                s.host_name = host_name;
            }
            s.pairing_code = None;
            s.failure_category = category;
            s.error_message = Some(message);
            s.diagnostic = diagnostic;
            s.stage = "连接未完成".into();
        });
    }

    fn remember_route(&self, host: &PairedHost, link: Link) {
        let mut updated = false;
        {
            let mut guard = self.state.lock().unwrap();
            if self.cancelled() || !guard.paired.iter().any(|p| p.id == host.id) {
                return;
            }
            let store = PairedHostStore::new(&self.client_dir);
            match store.remember_route(host, link, now_unix()) {
                Ok(paired) => {
                    guard.paired = paired;
                    updated = true;
                }
                Err(e) => eprintln!("保存已配对设备记录失败：{e}"),
            }
        }
        if updated {
            (self.on_change)();
        }
    }

    /// Persist a paired host even if the active connect/pair attempt was cancelled
    /// right after Sunshine already committed the authorization. Serializes disk I/O
    /// and in-memory state updates under `self.state`. A cancelled attempt must
    /// not change the active session's retry action.
    fn persist_paired(&self, host: PairedHost) -> Result<(), String> {
        {
            let mut guard = self.state.lock().unwrap();
            let store = PairedHostStore::new(&self.client_dir);
            let id = host.id.clone();
            let paired = store
                .upsert(host)
                .map_err(|e| format!("保存已配对设备记录失败：{e}"))?;
            if !self.cancelled() {
                guard.retry = Some(Retry::after_commit(id));
            }
            guard.paired = paired;
        };
        (self.on_change)();
        Ok(())
    }

    fn device_name(&self) -> String {
        self.state.lock().unwrap().device_name.clone()
    }

    fn turn_config(&self) -> Option<PersonalTurnConfig> {
        self.state.lock().unwrap().turn.clone()
    }

    fn stream_settings(&self) -> ClientStreamSettings {
        let settings = self.state.lock().unwrap().stream_settings.clone();
        settings.for_display(self.stream_sizes)
    }

    fn load_identity(&self) -> Result<ClientIdentity, String> {
        ClientIdentity::load_or_create(&self.client_dir)
            .map_err(|e| format!("无法加载本机客户端凭证：{e}"))
    }

    fn resolve_player(&self) -> Result<PathBuf, String> {
        crate::bundle::prepare_player(self.sunshine_override.as_deref())
            .map_err(|e| format!("无法准备 Windows 播放器 flashlink-player.exe：{e}"))
    }

    fn resolve_bridge(&self) -> Result<PathBuf, String> {
        crate::bundle::prepare_bridge(self.sunshine_override.as_deref())
            .map_err(|e| format!("无法准备跨网组件 wan_bridge.exe：{e}"))
    }

    fn resolve_tools(&self) -> Result<(PathBuf, PathBuf), String> {
        Ok((self.resolve_bridge()?, self.resolve_player()?))
    }

    fn connect_manual(&self, address: &str, port: Option<u16>) {
        if port.is_some_and(|p| !(1032..=65514).contains(&p)) {
            self.fail(
                None,
                None,
                FailureCategory::ConnectionSetupFailed,
                "基准端口须在 1032 至 65514 之间。",
                None,
            );
            return;
        }
        let Ok(ip) = address.trim().parse::<Ipv4Addr>() else {
            self.fail(
                None,
                None,
                FailureCategory::ConnectionSetupFailed,
                "请输入有效的 IPv4 地址（例如 192.168.1.100）。",
                None,
            );
            return;
        };
        self.update_session(|s| {
            s.stage = format!("正在探测 {ip} 上的 FlashLink 主机…");
        });
        match discovery::probe_host(ip, Duration::from_millis(2000)) {
            Ok(Some(found)) => {
                if self.cancelled() {
                    return;
                }
                let target_port = port.unwrap_or(found.port);
                self.connect_lan(
                    &found.id,
                    &found.name,
                    &found.address.to_string(),
                    target_port,
                );
            }
            Ok(None) => {
                self.fail(
                    None,
                    Some(ip.to_string()),
                    FailureCategory::HostOffline,
                    format!("在 {ip} 未找到设备。请核对地址，并确认对方已开启「允许其他设备连接本机」。跨网络连接可使用配对码。"),
                    None,
                );
            }
            Err(e) => {
                self.fail(
                    None,
                    Some(ip.to_string()),
                    FailureCategory::HostOffline,
                    format!("无法访问 {ip}。请检查地址和局域网连接后重试。"),
                    Some(e.to_string()),
                );
            }
        }
    }

    fn connect_lan(&self, host_id: &str, host_name: &str, address: &str, port: u16) {
        if !self.connect_saved_host(host_id, None, Some((address, port))) {
            return;
        }
        self.update_session(|s| {
            s.host_name = Some(host_name.to_owned());
            s.route = Some(LAN_ROUTE.into());
            s.stage = "正在验证本机客户端身份…".into();
        });
        let identity = match self.load_identity() {
            Ok(id) => id,
            Err(e) => {
                self.fail(
                    Some(host_id.into()),
                    Some(host_name.into()),
                    FailureCategory::ConnectionSetupFailed,
                    e,
                    None,
                );
                return;
            }
        };
        if let Err(e) = self.resolve_player() {
            return self.session_failed(Failure::Setup(e));
        }
        self.authorize_host(&identity, host_id, host_name, address, port, None);
    }

    fn connect_paired(&self, host_id: &str) {
        self.connect_saved_host(host_id, None, None);
    }

    // Only a selected, previously unknown LAN computer may enter fresh pairing.
    fn connect_saved_host(
        &self,
        host_id: &str,
        after_pairing: Option<pairing::Next>,
        selected: Option<(&str, u16)>,
    ) -> bool {
        self.connection_started.set(Instant::now());
        self.interrupted.set(None);
        let turn_cfg = self.turn_config();
        let force_relay = turn_cfg.as_ref().is_some_and(|t| t.enabled && t.relay_only);
        let plan = ConnectionPlan::new(after_pairing, force_relay);
        let direct = DirectOptions {
            bridge_only: plan.bridge_only,
            selected,
        };
        let open = Open {
            relay_only: force_relay,
            wait_for_registration: plan.wait_for_registration,
        };
        match self.request.run(self, host_id, direct, open) {
            Err(Failure::MissingPairing) if selected.is_some() && !self.cancelled() => return true,
            Err(error) => self.session_failed(error),
            Ok(()) => {}
        }
        false
    }

    fn pair_wan_code(&self, code: OneTimeCode) {
        if !crate::bundle::LEGACY_BRIDGE_ENABLED {
            return self.fail(
                None,
                None,
                FailureCategory::ConnectionSetupFailed,
                "跨网配对需要兼容桥。请先在局域网配对，或使用完整版本。",
                None,
            );
        }
        self.update_session(|s| {
            s.route = None;
            s.stage = "正在使用配对码查找被控电脑…".into();
        });
        let identity = match self.load_identity() {
            Ok(id) => id,
            Err(e) => {
                self.fail(None, None, FailureCategory::ConnectionSetupFailed, e, None);
                return;
            }
        };
        let (bridge_exe, _) = match self.resolve_tools() {
            Ok(pair) => pair,
            Err(e) => {
                self.fail(None, None, FailureCategory::ConnectionSetupFailed, e, None);
                return;
            }
        };

        let turn_cfg = self.turn_config();
        let (located, bridge) = match code.redeem(|code| {
            wan_client::open_pairing_session(
                &self.client_dir,
                &self.host_dir,
                &bridge_exe,
                &identity,
                code,
                turn_cfg.as_ref(),
                &self.request,
                &|stage| self.update_session(|s| s.stage = stage.into()),
            )
        }) {
            Ok(pair) => pair,
            Err(err) => {
                let category = wan_category(err.kind);
                self.fail(None, None, category, err.message, Some(err.detail));
                return;
            }
        };

        if self.cancelled() {
            return;
        }
        self.authorize_host(
            &identity,
            &located.host_id,
            &located.host_name,
            "127.0.0.1",
            bridge.local_base,
            Some((bridge, located.host_cert_der)),
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_and_stream(
        &self,
        gs: &GameStreamClient<'_>,
        info: &gamestream::ServerInfo,
        player_exe: &Path,
        record: &PairedHost,
        connect_host: &str,
        channel: Option<&Channel<wan_client::PairedTunnel>>,
        link: Link,
        player: &mut Playback<'_>,
    ) -> Result<(), Failure> {
        let tunnel = channel.map(|c| &c.handle);
        let port_offset = tunnel.map_or(0, |t| t.port_offset);
        self.request.check()?;
        self.update_session(|s| s.stage = "正在获取可用的桌面…".into());
        let apps = gs.app_list()?;
        self.request.check()?;
        let (desktop_id, resume) = match session::desktop(
            info.running_game_id,
            apps.iter().map(|app| (app.id, app.title.as_str())),
        )? {
            session::Desktop::Launch(id) => (id, false),
            session::Desktop::Resume(id) => (id, true),
        };

        let mut rikey = [0u8; 16];
        let mut rikey_id_bytes = [0u8; 4];
        getrandom::fill(&mut rikey)
            .and_then(|_| getrandom::fill(&mut rikey_id_bytes))
            .map_err(|e| Failure::Setup(format!("无法生成串流密钥：{e}")))?;
        let rikey_id = u32::from_be_bytes(rikey_id_bytes);

        let settings = self.stream_settings();
        let (width, height, fps) = (settings.width, settings.height, settings.fps);
        let bitrate_kbps = settings.effective_bitrate_kbps(link.path == NetworkPath::Relay);
        self.update_session(|s| {
            s.stage = "正在启动远程桌面串流…".into();
        });
        self.request.check()?;
        let launch = gs.launch_or_resume(
            resume,
            desktop_id,
            width,
            height,
            fps,
            &rikey,
            rikey_id,
            true,
            port_offset,
        )?;
        // Sunshine /cancel would also terminate other clients' sessions.
        self.request.check()?;

        let (accent, dark) = self
            .state
            .lock()
            .map(|g| g.appearance.clone())
            .unwrap_or_else(|_| ("pink".to_owned(), false));
        let payload = PlayerLaunchPayload {
            watch_direct: watch_direct(channel),
            address: connect_host.to_owned(),
            rtsp_url: launch.rtsp_session_url,
            port_offset,
            app_version: info.app_version.clone(),
            gfe_version: info.gfe_version.clone(),
            server_codec_mode_support: info.server_codec_mode_support,
            width,
            height,
            fps,
            bitrate_kbps,
            aes_key_hex: hex_upper(&rikey),
            aes_iv_u32: rikey_id,
            host_name: record.name.clone(),
            route_label: paired::label(link.path).to_owned(),
            capture_system_keys: settings.capture_system_keys,
            accent,
            dark,
            start_fullscreen: settings.start_fullscreen,
            show_stats_hud: settings.show_stats_hud,
            scale_mode: settings.scale_mode,
        };

        self.run_player(player_exe, &payload, record, link, player, tunnel)
    }

    fn run_player(
        &self,
        player_exe: &Path,
        payload: &PlayerLaunchPayload,
        record: &PairedHost,
        link: Link,
        player: &mut Playback<'_>,
        tunnel: Option<&wan_client::PairedTunnel>,
    ) -> Result<(), Failure> {
        self.request.check()?;
        let job = KillOnClose::new()
            .map_err(|e| Failure::Player(format!("无法初始化播放器进程组：{e}")))?;
        self.request.check()?;
        let mut child = Command::new(player_exe)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(0x08000000)
            .spawn()
            .map_err(|e| Failure::Player(format!("无法启动 Windows 播放器：{e}")))?;
        if let Err(e) = job.attach(&child) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Failure::Player(format!("挂载播放器进程失败：{e}")));
        }
        if self.cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Failure::Cancelled);
        }
        let player_pid = child.id();
        let mut stdin = child.stdin.take();
        if let Some(stdin_pipe) = stdin.as_mut() {
            let line = serde_json::to_string(payload).unwrap_or_default();
            let _ = writeln!(stdin_pipe, "{line}");
            let _ = stdin_pipe.flush();
        }
        {
            let mut guard = self.state.lock().unwrap();
            if self.cancelled() {
                drop(guard);
                let _ = child.kill();
                let _ = child.wait();
                return Err(Failure::Cancelled);
            }
            guard.active_player_pid = Some(player_pid);
            guard.active_player_stdin = stdin;
        }

        let stdout = child.stdout.take().expect("piped player stdout");
        let (tx, rx) = mpsc::channel::<PlayerEvent>();
        let reader_thread = thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                if let Ok(ev) = serde_json::from_str::<PlayerEvent>(&line) {
                    if tx.send(ev).is_err() {
                        break;
                    }
                }
            }
        });

        let attempt = player.id();
        let presented = std::cell::Cell::new(false);
        let mut degradation = Degradation::default();
        let mut handle_event = |ev: PlayerEvent| {
            use session::{Event, Phase};
            degradation.observe(&ev.event, payload.watch_direct, presented.get());
            let event = match ev.event.as_str() {
                "connected" => Event::Connected,
                "network_error" => Event::NetworkError(ev.message),
                "error" => Event::PlayerError(ev.message),
                "user_closed" => Event::UserClosed,
                "first_frame" => Event::FirstFrame,
                "stage" | "network_stage" => {
                    self.update_session(|s| s.stage = ev.message);
                    return;
                }
                _ => return,
            };
            let lost = matches!(event, Event::NetworkError(_));
            match player.event(attempt, event) {
                Some(Phase::WaitingForFrame) => {
                    self.update_session(|s| s.stage = "已连接，正在等待桌面画面…".into())
                }
                Some(Phase::Playing) => {
                    presented.set(true);
                    let timing = if let Some((since, _)) = self.interrupted.take() {
                        format!("recovery_first_frame_ms={}", since.elapsed().as_millis())
                    } else {
                        format!("first_frame_ms={}", self.connection_started.get().elapsed().as_millis())
                    };
                    if let Some(tunnel) = tunnel {
                        tunnel.mark_first_frame(timing);
                    }
                    self.remember_route(record, link);
                    self.update_session(|s| {
                        if let Some(tunnel) = tunnel {
                            s.diagnostic = Some(tunnel.diagnostic_summary());
                        }
                        s.phase = ClientSessionPhase::Streaming;
                        paired::report(s, link);
                        s.stage = "点击串流画面使用键盘，移到顶部「操控」切换输入法。按 Alt + Enter 切换全屏。".into();
                    });
                }
                Some(Phase::Stopping) if lost && presented.get() => self.mark_interruption(link),
                _ => {}
            }
        };
        // A stalled RTSP or control handshake may take several socket timeouts. Only
        // bound those network stages; local decoder setup and playback own their errors.
        let mut network_deadline = None;
        let mut network_timeout = false;
        let mut tunnel_failure = None;
        let mut last_sample = Instant::now();
        loop {
            if self.cancelled() {
                let _ = child.kill();
                break;
            }
            for ev in rx.try_iter() {
                network_deadline = (ev.event == "network_stage")
                    .then(|| Instant::now() + Duration::from_secs(35));
                handle_event(ev);
            }
            if let Some(error) = tunnel.and_then(wan_client::PairedTunnel::failure) {
                if presented.get() && matches!(error, Failure::Transport(_)) {
                    self.mark_interruption(link);
                }
                tunnel_failure = Some(error);
                let _ = child.kill();
                break;
            }
            if network_deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                network_timeout = true;
                let _ = child.kill();
                break;
            }
            // Keep one current sample in the existing status card. The player
            // loop owns the room, so no background timer can outlive it.
            if presented.get() && link.carrier == Carrier::QuicV2
                && last_sample.elapsed() >= Duration::from_secs(15)
            {
                last_sample = Instant::now();
                if let Some(tunnel) = tunnel {
                    let report = tunnel.diagnostic_summary();
                    self.update_session(|s| {
                        if s.phase == ClientSessionPhase::Streaming {
                            s.diagnostic = Some(report);
                        }
                    });
                }
            }
            match child.try_wait() {
                Ok(Some(_status)) => break,
                Ok(None) => thread::sleep(Duration::from_millis(60)),
                Err(_) => break,
            }
        }
        let exit_status = child.wait();
        let _ = reader_thread.join();
        for ev in rx.try_iter() {
            handle_event(ev);
        }
        // Check again after draining the player. A revocation can appear as
        // a network error on the loopback socket before the child exits.
        tunnel_failure = tunnel.and_then(wan_client::PairedTunnel::failure).or(tunnel_failure);
        if network_timeout && tunnel_failure.is_none() {
            player.event(
                attempt,
                session::Event::NetworkError(
                    "等待串流响应超时。请检查两端的网络连接后重试。".into(),
                ),
            );
        }
        let exit_error = match exit_status {
            Ok(status) if !status.success() => Some(format!("播放器异常退出（{status}）")),
            Err(e) => Some(format!("读取播放器退出状态失败：{e}")),
            _ => None,
        };
        if let Ok(mut guard) = self.state.lock() {
            if guard.active_player_pid == Some(player_pid) {
                guard.active_player_pid = None;
                guard.active_player_stdin = None;
            }
        }

        if let Some(error) = tunnel_failure {
            if presented.get() && matches!(error, Failure::Transport(_)) {
                self.mark_interruption(link);
            }
            // The common driver records the transport result after teardown.
            // Killing the child because of a lost tunnel is not a decoder error.
            return Err(error);
        }
        // Wait for the child and all pending terminal events, including a
        // concurrent revocation, before entering the normal recovery driver.
        if let (None, Some(at)) = (&exit_error, degradation.requested) {
            self.request.check()?;
            let lost = session::Event::NetworkError("直连持续丢帧".into());
            if player.event(attempt, lost) == Some(session::Phase::Stopping) {
                self.interrupted.set(Some((at, "direct_degraded")));
            }
        }
        player.stopped(exit_error)?;
        self.update_session(|s| *s = ClientSessionInfo::default());
        Ok(())
    }

    fn mark_interruption(&self, link: Link) {
        if self.interrupted.get().is_none() {
            let reason = if link.path == NetworkPath::Relay { "relay_reconnect" } else { "direct_lost" };
            self.interrupted.set(Some((Instant::now(), reason)));
        }
    }
}

fn build_snapshot(inner: &ClientInner) -> ClientSnapshot {
    let discovered = inner
        .discovered
        .iter()
        .map(|h| DiscoveredHostInfo {
            id: h.id.clone(),
            name: h.name.clone(),
            address: h.address.to_string(),
            port: h.port,
            paired: inner.paired.iter().any(|p| p.id == h.id),
        })
        .collect();
    let paired = flashlink_client::discovery::devices(&inner.paired, &inner.discovered, |p| &p.id)
        .map(|(p, lan)| PairedHostInfo {
            id: p.id.clone(),
            name: p.name.clone(),
            address: lan.map_or_else(|| lan_address(Some(&p.address)), |d| d.address.to_string()),
            port: lan.map_or(p.port, |d| d.port),
            last_route: p.last_route.clone(),
            online_lan: lan.is_some(),
        })
        .collect();
    let mut session = inner.session.clone();
    // Keep localized preparation and pairing messages in the adapter. The
    // core owns playback, including the gap between release and the next probe.
    if matches!(session.phase, ClientSessionPhase::Connecting | ClientSessionPhase::Streaming) {
        use flashlink_client::lifecycle::SessionPhase;
        if let Some(request) = &inner.request {
            let view = request.snapshot();
            match view.phase {
                SessionPhase::Player(phase) => {
                    if let Some(link) = view.link {
                        paired::report(&mut session, link);
                    }
                    if phase == session::Phase::Playing {
                        session.phase = ClientSessionPhase::Streaming;
                    }
                }
                SessionPhase::Backoff | SessionPhase::Switching(_) => {
                    session.phase = ClientSessionPhase::Connecting;
                    paired::clear_link(&mut session);
                }
                _ => {}
            }
        }
    }
    let failed = session.phase == ClientSessionPhase::Failed;
    session.needs_pair_code = failed
        && crate::bundle::LEGACY_BRIDGE_ENABLED
        && matches!(inner.retry, Some(Retry::EnterNewCode));
    session.can_retry = failed && matches!(inner.retry, Some(Retry::Connect(_)));
    ClientSnapshot {
        device_name: inner.device_name.clone(),
        scanning: inner.scanning,
        discovered,
        paired,
        session,
        turn: inner
            .turn
            .as_ref()
            .map(PersonalTurnConfig::to_public)
            .unwrap_or_default(),
        stream_settings: inner.stream_settings.clone(),
    }
}

fn load_own_host_id(host_dir: &Path) -> Option<String> {
    let pem = std::fs::read(host_dir.join("flashlink-cert.pem")).ok()?;
    let der = parse_cert_pem(&pem).ok()?;
    Some(cert_fingerprint(&der))
}

fn client_device_name() -> String {
    let name = std::env::var("COMPUTERNAME")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Windows".into());
    format!("FlashLink Windows {}", name.chars().take(32).collect::<String>())
}

// These labels are persisted in last_route on first_frame. Distinguish the
// advertised external IP from a local address reachable via a routed subnet.
const LAN_ROUTE: &str = "局域网直连";
const IP_ROUTE: &str = "IP 直连";
const PUBLIC_ROUTE: &str = "公网地址直连";

fn lan_address(address: Option<&str>) -> String {
    address
        .and_then(|s| s.parse::<Ipv4Addr>().ok())
        .filter(|ip| {
            !ip.is_loopback() && !ip.is_unspecified() && !ip.is_multicast() && !ip.is_broadcast()
        })
        .map(|ip| ip.to_string())
        .unwrap_or_default()
}

fn random_pin() -> std::io::Result<String> {
    let mut buf = [0u8; 2];
    getrandom::fill(&mut buf).map_err(|e| std::io::Error::other(e.to_string()))?;
    let value = u16::from_le_bytes(buf) % 10000;
    Ok(format!("{value:04}"))
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod routing_tests {
    use super::*;

    #[test]
    fn only_presented_direct_quic_with_a_backup_can_report_degradation() {
        let mut channel = Channel {
            handle: (),
            link: Link { path: NetworkPath::IceDirect, carrier: Carrier::QuicV2 },
            unused_relay: true,
        };
        assert!(watch_direct(Some(&channel)));
        assert!(!watch_direct::<()>(None));
        channel.unused_relay = false;
        assert!(!watch_direct(Some(&channel)));
        channel.unused_relay = true;
        channel.link.carrier = Carrier::BridgeV1;
        assert!(!watch_direct(Some(&channel)));
        channel.link.carrier = Carrier::QuicV2;
        for path in [NetworkPath::Relay, NetworkPath::DirectUdp, NetworkPath::Unknown] {
            channel.link.path = path;
            assert!(!watch_direct(Some(&channel)));
        }
        for terminal in ["user_closed", "closed", "error", "network_error"] {
            let mut evidence = Degradation::default();
            evidence.observe("direct_degraded", false, true);
            evidence.observe("direct_degraded", true, false);
            assert!(evidence.requested.is_none());
            evidence.observe("direct_degraded", true, true);
            assert!(evidence.requested.is_some());
            evidence.observe(terminal, true, true);
            evidence.observe("direct_degraded", true, true);
            assert!(evidence.requested.is_none());
        }
    }

    #[test]
    fn released_relay_is_absent_from_a_failed_windows_snapshot() {
        let root = std::env::temp_dir().join(format!("flashlink-relay-{}", random_hex(8).unwrap()));
        let manager = ClientManager::new(root.join("DemoHost"), None, || {});
        let (tx, rx) = mpsc::channel();
        manager.start_session(Retry::after_commit("pc".into()), None, move |ctx| {
            let channel = Channel {
                handle: (),
                link: Link { path: NetworkPath::Relay, carrier: Carrier::BridgeV1 },
                unused_relay: false,
            };
            let error = ctx.verify_bridge(channel.link, || {
                let live = ctx.state.lock().unwrap().session.clone();
                assert_eq!(live.actual_path.as_deref(), Some("personal_turn"));
                assert_eq!(live.transport.as_deref(), Some("bridge-v1"));
                Err::<(), _>(GameStreamError::AuthRejected(403, "revoked".into()))
            }).unwrap_err();
            drop(channel);
            ctx.session_failed(error);
            tx.send(()).unwrap();
        });
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let failed = manager.snapshot().session;
        assert_eq!(failed.phase, ClientSessionPhase::Failed);
        assert_eq!(failed.failure_category, FailureCategory::AuthRevoked);
        assert!(failed.error_message.is_some() && failed.can_retry);
        assert!(failed.route.is_none() && failed.actual_path.is_none() && failed.transport.is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn wan_code_retry_requires_a_bridge_and_commit_only_retries_the_saved_id() {
        let root = std::env::temp_dir().join(format!("flashlink-code-{}", random_hex(8).unwrap()));
        let (tx, rx) = mpsc::channel();
        let manager = ClientManager::new(root.join("DemoHost"), None, move || {
            let _ = tx.send(());
        });
        // Fail before contacting a coordinator. Use the real dispatch and UI snapshot.
        std::fs::write(manager.client_dir.join(identity::IDENTITY_FILE), "{}").unwrap();
        manager.dispatch(ClientAction::PairWanCode(OneTimeCode::new(
            "ABCD2345".into(),
        )));
        let wait_for_failure = || loop {
            rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let session = manager.snapshot().session;
            if session.phase == ClientSessionPhase::Failed {
                break session;
            }
        };
        let failed = wait_for_failure();
        assert!(!failed.can_retry);
        if crate::bundle::LEGACY_BRIDGE_ENABLED {
            assert!(failed.needs_pair_code);
        } else {
            assert!(!failed.needs_pair_code);
            assert!(failed
                .error_message
                .as_deref()
                .unwrap()
                .contains("局域网配对"));
        }
        assert!(!serde_json::to_string(&failed).unwrap().contains("ABCD2345"));
        manager.retry(None);
        assert_eq!(manager.snapshot().session, failed);

        manager.start_session(Retry::EnterNewCode, None, |ctx| {
            ctx.persist_paired(PairedHost {
                id: "paired-id".into(),
                name: "PC".into(),
                uuid: "uuid".into(),
                address: String::new(),
                port: 47989,
                remote_address: None,
                cert_pem: "invalid".into(),
                last_route: None,
                last_path: None,
                last_transport: None,
                last_connected_unix: 0,
            })
            .unwrap();
            ctx.session_failed(Failure::Transport("lost bridge".into()));
        });
        let committed = wait_for_failure();
        assert!(!committed.needs_pair_code && committed.can_retry);
        manager.retry(None);
        let retried = wait_for_failure();
        assert_eq!(retried.host_id.as_deref(), Some("paired-id"));
        assert_eq!(retried.failure_category, FailureCategory::AuthRevoked);
        manager.dispatch(ClientAction::RemovePaired {
            id: "paired-id".into(),
        });
        assert!(!manager.snapshot().session.can_retry);
        std::fs::remove_dir_all(root).unwrap();
    }
}
