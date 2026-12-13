//! Windows streaming client backend: discovery, LAN/WAN pairing, routing, and player supervision.
pub mod discovery;
pub mod gamestream;
pub mod identity;
pub mod store;
pub mod turn;
pub mod wan_client;

use crate::windows_job::KillOnClose;
use discovery::FoundHost;
use flashlink_host_core::ui_protocol::ClientStreamSizes;
use gamestream::{confirmation_code, hex_upper, random_hex, GameStreamClient, GameStreamError};
use identity::{cert_fingerprint, encode_cert_pem, parse_cert_pem, ClientIdentity};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::net::Ipv4Addr;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc, Mutex,
};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use store::{PairedHost, PairedHostStore};
use turn::{ClientConfigStore, ClientStreamSettings, PersonalTurnConfig};
use wan_client::{WanBridgeSession, WanErrorKind};

pub use flashlink_host_core::ui_protocol::{
    ClientSessionInfo, ClientSessionPhase, ClientSnapshot, DiscoveredHostInfo, FailureCategory,
    PairedHostInfo,
};

impl From<WanErrorKind> for FailureCategory {
    fn from(kind: WanErrorKind) -> Self {
        match kind {
            WanErrorKind::HostOffline => Self::HostOffline,
            WanErrorKind::AuthRevoked => Self::AuthRevoked,
            WanErrorKind::ConnectionSetupFailed => Self::ConnectionSetupFailed,
            WanErrorKind::DirectConnectFailed => Self::DirectConnectFailed,
            WanErrorKind::RelayFailed => Self::RelayFailed,
            WanErrorKind::SignalingUnavailable => Self::SignalingUnavailable,
            WanErrorKind::PairCodeInvalid => Self::PairingFailed,
        }
    }
}

#[derive(Clone, Debug)]
pub enum ClientAction {
    ScanLan,
    ConnectLan {
        id: String,
        name: String,
        address: String,
        port: u16,
    },
    ConnectManual {
        address: String,
        port: Option<u16>,
    },
    ConnectPaired {
        id: String,
    },
    PairWanCode {
        code: String,
    },
    CancelSession,
    RemovePaired {
        id: String,
    },
}

#[derive(Serialize)]
struct PlayerLaunchPayload {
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
    cancel: Option<Arc<AtomicBool>>,
    active_player_pid: Option<u32>,
    active_player_stdin: Option<ChildStdin>,
    appearance: (String, bool),
    own_host_id: Option<String>,
    retry: Option<ClientAction>,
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
                cancel: None,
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
        let retry = retry_action(&action);
        match action {
            ClientAction::ScanLan => self.start_scan(),
            ClientAction::RemovePaired { id } => {
                {
                    let mut guard = self.state.lock().unwrap();
                    let store = PairedHostStore::new(&self.client_dir);
                    match store.remove(&id) {
                        Ok(paired) => {
                            guard.paired = paired;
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
            ClientAction::ConnectLan {
                id,
                name,
                address,
                port,
            } => {
                self.start_session(retry, stream_sizes, move |ctx| {
                    ctx.connect_lan(&id, &name, &address, port);
                });
            }
            ClientAction::ConnectManual { address, port } => {
                self.start_session(retry, stream_sizes, move |ctx| {
                    ctx.connect_manual(&address, port);
                });
            }
            ClientAction::ConnectPaired { id } => {
                self.start_session(retry, stream_sizes, move |ctx| {
                    ctx.connect_paired(&id);
                });
            }
            ClientAction::PairWanCode { code } => {
                self.start_session(retry, stream_sizes, move |ctx| {
                    ctx.pair_wan_code(&code);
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
        if let Some(action) = action {
            self.dispatch_for_display(action, stream_sizes);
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
            if let Some(cancel) = guard.cancel.take() {
                cancel.store(true, Ordering::Release);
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
        retry: Option<ClientAction>,
        stream_sizes: Option<ClientStreamSizes>,
        task: impl FnOnce(SessionContext) + Send + 'static,
    ) {
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut guard = self.state.lock().unwrap();
            if let Some(old) = guard.cancel.replace(cancel.clone()) {
                old.store(true, Ordering::Release);
            }
            guard.retry = retry;
            guard.session = ClientSessionInfo {
                phase: ClientSessionPhase::Connecting,
                stage: "正在准备连接…".into(),
                ..ClientSessionInfo::default()
            };
            drop(guard);
            (self.on_change)();
        }

        let ctx = SessionContext {
            stream_sizes,
            state: self.state.clone(),
            on_change: self.on_change.clone(),
            host_dir: self.host_dir.clone(),
            client_dir: self.client_dir.clone(),
            sunshine_override: self.sunshine_override.clone(),
            cancel,
        };
        let _ = thread::Builder::new()
            .name("FlashLink client session".into())
            .spawn(move || task(ctx));
    }
}

struct SessionContext {
    stream_sizes: Option<ClientStreamSizes>,
    state: Arc<Mutex<ClientInner>>,
    on_change: Arc<dyn Fn() + Send + Sync>,
    host_dir: PathBuf,
    client_dir: PathBuf,
    sunshine_override: Option<PathBuf>,
    cancel: Arc<AtomicBool>,
}

impl SessionContext {
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    fn update_session(&self, f: impl FnOnce(&mut ClientSessionInfo)) {
        {
            let mut guard = self.state.lock().unwrap();
            if self.cancelled() {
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

    fn remember_route(&self, host: PairedHost) {
        let mut updated = false;
        {
            let mut guard = self.state.lock().unwrap();
            if self.cancelled() || !guard.paired.iter().any(|p| p.id == host.id) {
                return;
            }
            let store = PairedHostStore::new(&self.client_dir);
            match store.upsert(host) {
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
                guard.retry = Some(ClientAction::ConnectPaired { id });
                guard.session.needs_pair_code = false;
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

    fn resolve_tools(&self) -> Result<(PathBuf, PathBuf), String> {
        let engine = crate::bundle::prepare_engine(self.sunshine_override.as_deref())
            .map_err(|e| format!("无法准备运行时组件：{e}"))?;
        let bridge = crate::bundle::wan_bridge(&engine.path)
            .map_err(|e| format!("缺少跨网组件 wan_bridge.exe：{e}"))?;
        let player = crate::bundle::win_player(&engine.path)
            .map_err(|e| format!("缺少 Windows 播放器组件 flashlink-player.exe：{e}"))?;
        Ok((bridge, player))
    }

    fn resolve_player_only(&self) -> Result<PathBuf, String> {
        let engine = crate::bundle::prepare_engine(self.sunshine_override.as_deref())
            .map_err(|e| format!("无法准备运行时组件：{e}"))?;
        crate::bundle::win_player(&engine.path)
            .map_err(|e| format!("缺少 Windows 播放器组件 flashlink-player.exe：{e}"))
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
        self.update_session(|s| {
            s.host_id = Some(host_id.to_owned());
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
        let player_exe = match self.resolve_player_only() {
            Ok(p) => p,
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
        let store = PairedHostStore::new(&self.client_dir);
        let saved = store.find(host_id).ok().flatten();

        if let Some(saved_host) = saved {
            if self.turn_config().is_some_and(|t| t.enabled && t.relay_only) {
                // A manual IP lookup can rediscover an already paired computer.
                self.connect_saved_host(host_id, false, true, None);
                return;
            }
            if let Ok(cert_der) = parse_cert_pem(saved_host.cert_pem.as_bytes()) {
                let gs = GameStreamClient::new(&identity, address, port, Some(cert_der.clone()));
                self.update_session(|s| s.stage = "正在校验已配对主机…".into());
                match gs.server_info_https(Duration::from_secs(4)) {
                    Ok(info) if info.paired => {
                        if self.cancelled() {
                            return;
                        }
                        let mut record = saved_host;
                        record.address = address.to_owned();
                        record.port = port;
                        record.remote_address = info.external_ip.clone();
                        if let Err(reason) = self.launch_and_stream(
                            &gs,
                            &info,
                            &player_exe,
                            &record,
                            address,
                            0,
                            LAN_ROUTE,
                            false,
                        ) {
                            self.connect_saved_host(
                                host_id,
                                false,
                                false,
                                Some((address, port, reason)),
                            );
                        }
                        return;
                    }
                    Ok(_) | Err(GameStreamError::AuthRejected(_, _)) => {
                        // Authorization was revoked on host; proceed directly to fresh LAN pairing.
                    }
                    Err(GameStreamError::CertMismatch(msg)) => {
                        self.fail(
                            Some(host_id.into()),
                            Some(host_name.into()),
                            FailureCategory::AuthRevoked,
                            format!("主机证书已变更：{msg}"),
                            None,
                        );
                        return;
                    }
                    Err(e) => {
                        self.fail(
                            Some(host_id.into()),
                            Some(host_name.into()),
                            FailureCategory::HostOffline,
                            format!("无法连接局域网主机：{e}"),
                            None,
                        );
                        return;
                    }
                }
            }
        }

        if self.cancelled() {
            return;
        }
        // First-time LAN pairing.
        self.perform_pairing_and_stream(
            &identity,
            &player_exe,
            host_id,
            host_name,
            address,
            port,
            0,
            LAN_ROUTE,
            None,
        );
    }

    fn connect_paired(&self, host_id: &str) {
        self.connect_saved_host(host_id, false, false, None);
    }

    fn connect_saved_host(
        &self,
        host_id: &str,
        wait_for_registration: bool,
        prefer_wan_only: bool,
        failed_direct: Option<(&str, u16, String)>,
    ) {
        let store = PairedHostStore::new(&self.client_dir);
        let Some(saved) = store.find(host_id).ok().flatten() else {
            self.fail(
                Some(host_id.into()),
                None,
                FailureCategory::AuthRevoked,
                "本机没有这台电脑的配对记录。请重新配对。",
                None,
            );
            return;
        };
        let host_name = saved.name.clone();
        self.update_session(|s| {
            s.host_id = Some(host_id.to_owned());
            s.host_name = Some(host_name.clone());
            s.route = None;
            s.stage = "正在读取配对记录…".into();
        });
        let identity = match self.load_identity() {
            Ok(id) => id,
            Err(e) => {
                self.fail(
                    Some(host_id.into()),
                    Some(host_name),
                    FailureCategory::ConnectionSetupFailed,
                    e,
                    None,
                );
                return;
            }
        };
        let cert_der = match parse_cert_pem(saved.cert_pem.as_bytes()) {
            Ok(der) => der,
            Err(e) => {
                self.fail(
                    Some(host_id.into()),
                    Some(host_name),
                    FailureCategory::AuthRevoked,
                    "无法读取已保存的设备证书。请核实被控电脑的身份后重新配对。",
                    Some(e.to_string()),
                );
                return;
            }
        };
        let (bridge_exe, player_exe) = match self.resolve_tools() {
            Ok(pair) => pair,
            Err(e) => {
                self.fail(
                    Some(host_id.into()),
                    Some(host_name),
                    FailureCategory::ConnectionSetupFailed,
                    e,
                    None,
                );
                return;
            }
        };

        let turn_cfg = self.turn_config();
        let force_relay = turn_cfg.as_ref().is_some_and(|t| t.enabled && t.relay_only);

        // Forced relay and the first session after WAN pairing skip discovery and direct IPs.
        let mut candidates = if prefer_wan_only || force_relay {
            Vec::new()
        } else {
            self.update_session(|s| s.stage = "正在检查局域网直连…".into());
            let found = discovery::find_host(host_id, Duration::from_millis(900))
                .ok()
                .flatten();
            direct_probes(&saved, found, discovery::is_on_local_link)
        };

        let mut direct_error = None;
        if let Some((addr, port, error)) = failed_direct {
            candidates.retain(|other| other.address != addr || other.port != port);
            direct_error = Some(error);
        }
        for candidate in candidates {
            if self.cancelled() {
                return;
            }
            let addr = candidate.address;
            let port = candidate.port;
            let route_label = candidate.route;
            self.update_session(|s| {
                s.route = Some(route_label.into());
                s.stage = format!("正在尝试{route_label}（{addr}）…");
            });
            let gs = GameStreamClient::new(&identity, &addr, port, Some(cert_der.clone()));
            match gs.server_info_https(candidate.timeout) {
                Ok(info) if info.paired && info.unique_id == saved.uuid => {
                    if self.cancelled() {
                        return;
                    }
                    let mut updated = saved.clone();
                    if route_label == LAN_ROUTE {
                        updated.address = addr.clone();
                        updated.port = port;
                    }
                    match self.launch_and_stream(
                        &gs,
                        &info,
                        &player_exe,
                        &updated,
                        &addr,
                        0,
                        route_label,
                        false,
                    ) {
                        Ok(()) => return,
                        Err(reason) => direct_error = Some(reason),
                    }
                }
                Ok(info) if !info.paired => {
                    self.fail(
                        Some(host_id.into()),
                        Some(host_name),
                        FailureCategory::AuthRevoked,
                        "被控电脑未确认本机的配对记录，请重新配对。",
                        Some(format!("direct {addr}:{port} PairStatus=0")),
                    );
                    return;
                }
                Err(GameStreamError::AuthRejected(code, msg)) => {
                    self.fail(
                        Some(host_id.into()),
                        Some(host_name),
                        FailureCategory::AuthRevoked,
                        "被控电脑未接受本机的授权凭据，请检查设备授权或重新配对。",
                        Some(format!("direct {addr}:{port} HTTP {code}: {msg}")),
                    );
                    return;
                }
                Err(GameStreamError::CertMismatch(_)) => {
                    // Another host may now occupy a cached LAN or public IP; skip this
                    // candidate so remaining candidates and WAN signaling can still succeed.
                    continue;
                }
                _ => continue,
            }
        }

        if self.cancelled() {
            return;
        }

        // ICE may find a direct path that cannot carry the HTTPS or media traffic.
        // A retry is a fresh authenticated session, never a replay of a pairing code.
        let mut relay_retry = None;
        loop {
            if self.cancelled() {
                return;
            }
            let turn = relay_retry.as_ref().or(turn_cfg.as_ref());
            self.update_session(|s| {
                s.route = None;
                s.stage = if relay_retry.is_some() {
                    "直连未能开始串流，正在改用个人中继…".into()
                } else if force_relay {
                    "正在查找被控电脑，准备通过个人中继连接…".into()
                } else if prefer_wan_only {
                    "正在准备跨网串流…".into()
                } else {
                    "正在通过信令服务器查找被控电脑…".into()
                };
            });
            let bridge = match wan_client::open_paired_session(
                &self.client_dir,
                &self.host_dir,
                &bridge_exe,
                &identity,
                host_id,
                &cert_der,
                turn,
                wait_for_registration && relay_retry.is_none(),
                &self.cancel,
                &|stage| self.update_session(|s| s.stage = stage.into()),
            ) {
                Ok(session) => session,
                Err(err) => {
                    let diagnostic = match direct_error {
                        Some(reason) => format!("直连串流失败：{reason}\n跨网连接：{}", err.detail),
                        None => err.detail,
                    };
                    self.fail(
                        Some(host_id.into()),
                        Some(host_name),
                        err.kind.into(),
                        err.message,
                        Some(diagnostic),
                    );
                    return;
                }
            };

            if self.cancelled() {
                return;
            }
            self.update_session(|s| {
                s.route = Some(bridge.route_label.clone());
                s.stage = format!("已建立{}，正在验证主机身份…", bridge.route_label);
            });
            let gs = GameStreamClient::new(
                &identity,
                "127.0.0.1",
                bridge.local_base,
                Some(cert_der.clone()),
            );
            let (error, message) = match gs.server_info_https(Duration::from_secs(8)) {
                Ok(info) if info.paired && info.unique_id == saved.uuid => {
                    // launch_and_stream returns Err only on transport loss before
                    // the first frame. It handles player failures and exits itself.
                    match self.launch_and_stream(
                        &gs,
                        &info,
                        &player_exe,
                        &saved,
                        "127.0.0.1",
                        bridge.port_offset(),
                        &bridge.route_label,
                        bridge.is_relay,
                    ) {
                        Ok(()) => return,
                        Err(reason) => (GameStreamError::Unreachable(reason.clone()), reason),
                    }
                }
                Ok(_) | Err(GameStreamError::AuthRejected(_, _)) => {
                    self.fail(
                        Some(host_id.into()),
                        Some(host_name),
                        FailureCategory::AuthRevoked,
                        "被控电脑未确认本机的授权。请检查对方的「已授权设备」，必要时重新配对。",
                        Some(bridge.diagnostic_summary()),
                    );
                    return;
                }
                Err(e) => (
                    e,
                    "已建立跨网连接，但无法获取被控电脑的状态。请检查对方的串流服务后重试。".into(),
                ),
            };
            if self.cancelled() {
                return;
            }
            let diagnostic = format!("{}\n{error}", bridge.diagnostic_summary());
            if let Some(retry) = relay_after_transport_failure(turn, bridge.has_unused_relay(), &error) {
                // Close the original bridge (including its TURN allocation)
                // before binding a new block of ports and gathering again.
                drop(bridge);
                direct_error = Some(diagnostic);
                relay_retry = Some(retry);
                continue;
            }
            let diagnostic = match direct_error {
                Some(reason) => format!("直连串流失败：{reason}\n跨网连接：{diagnostic}"),
                None => diagnostic,
            };
            self.fail(
                Some(host_id.into()),
                Some(host_name),
                FailureCategory::StreamConnectionFailed,
                message,
                Some(diagnostic),
            );
            return;
        }
    }

    fn pair_wan_code(&self, code: &str) {
        self.update_session(|s| {
            s.needs_pair_code = true;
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
        let (bridge_exe, player_exe) = match self.resolve_tools() {
            Ok(pair) => pair,
            Err(e) => {
                self.fail(None, None, FailureCategory::ConnectionSetupFailed, e, None);
                return;
            }
        };

        let turn_cfg = self.turn_config();
        let (located, bridge) = match wan_client::open_pairing_session(
            &self.client_dir,
            &self.host_dir,
            &bridge_exe,
            &identity,
            code,
            turn_cfg.as_ref(),
            &self.cancel,
            &|stage| self.update_session(|s| s.stage = stage.into()),
        ) {
            Ok(pair) => pair,
            Err(err) => {
                let category = err.kind.into();
                self.fail(None, None, category, err.message, Some(err.detail));
                return;
            }
        };

        if self.cancelled() {
            return;
        }
        let route_label = bridge.route_label.clone();
        let local_base = bridge.local_base;
        let port_offset = bridge.port_offset();
        // A client may have forgotten this host while the host still trusts its identity.
        // Recover the record only after a pinned mutual-TLS request confirms PairStatus.
        let pinned = GameStreamClient::new(
            &identity,
            "127.0.0.1",
            local_base,
            Some(located.host_cert_der.clone()),
        );
        if let Ok(info) = probe_pair_status(&self.cancel, |timeout| pinned.server_info_https(timeout)) {
            if info.paired {
                if self.cancelled() {
                    return;
                }
                let record = PairedHost {
                    id: located.host_id.clone(),
                    name: located.host_name.clone(),
                    uuid: info.unique_id,
                    address: lan_address(info.local_ip.as_deref()),
                    port: bridge.remote_base,
                    remote_address: info.external_ip,
                    cert_pem: String::from_utf8(encode_cert_pem(&located.host_cert_der))
                        .expect("PEM is ASCII"),
                    last_route: None,
                    last_connected_unix: 0,
                };
                if let Err(e) = self.persist_paired(record) {
                    self.fail(
                        Some(located.host_id),
                        Some(located.host_name),
                        FailureCategory::PairingFailed,
                        e,
                        None,
                    );
                    return;
                }
                drop(bridge);
                self.connect_saved_host(&located.host_id, true, true, None);
                return;
            }
        }
        self.perform_pairing_and_stream(
            &identity,
            &player_exe,
            &located.host_id,
            &located.host_name,
            "127.0.0.1",
            local_base,
            port_offset,
            &route_label,
            Some(bridge),
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn perform_pairing_and_stream(
        &self,
        identity: &ClientIdentity,
        player_exe: &Path,
        host_id: &str,
        host_name: &str,
        connect_host: &str,
        connect_port: u16,
        port_offset: i32,
        route_label: &str,
        bridge: Option<WanBridgeSession>,
    ) {
        if self.cancelled() {
            return;
        }
        let token = match random_hex(16) {
            Ok(t) => t,
            Err(e) => {
                self.fail(
                    Some(host_id.into()),
                    Some(host_name.into()),
                    FailureCategory::PairingFailed,
                    format!("生成配对令牌失败：{e}"),
                    None,
                );
                return;
            }
        };
        let pin = match random_pin() {
            Ok(pin) => pin,
            Err(e) => {
                self.fail(
                    Some(host_id.into()),
                    Some(host_name.into()),
                    FailureCategory::PairingFailed,
                    format!("无法生成配对 PIN：{e}"),
                    None,
                );
                return;
            }
        };
        let code_display = confirmation_code(host_id, &pin);
        let device_name = self.device_name();

        self.update_session(|s| {
            s.host_id = Some(host_id.to_owned());
            s.host_name = Some(host_name.to_owned());
            s.route = Some(route_label.to_owned());
            s.stage = "正在向主机发送加密授权请求…".into();
        });

        let leaf_cert = match gamestream::send_consent_request(
            identity,
            connect_host,
            connect_port,
            host_id,
            &token,
            &pin,
            &device_name,
        ) {
            Ok(cert) => cert,
            Err(e) => {
                self.fail(
                    Some(host_id.into()),
                    Some(host_name.into()),
                    FailureCategory::PairingFailed,
                    format!("发送授权请求失败：{e}"),
                    bridge.as_ref().map(WanBridgeSession::diagnostic_summary),
                );
                return;
            }
        };

        if self.cancelled() {
            return;
        }
        self.update_session(|s| {
            s.phase = ClientSessionPhase::Pairing;
            s.pairing_code = Some(code_display.clone());
            s.stage = format!("本机名称为「{device_name}」。确认两端的确认码一致后，在被控电脑上选择「允许连接」。");
        });

        let mut gs = GameStreamClient::new(identity, connect_host, connect_port, None);
        let http_info = match gs.server_info_http(Duration::from_secs(6)) {
            Ok(info) => info,
            Err(e) => {
                self.fail(
                    Some(host_id.into()),
                    Some(host_name.into()),
                    FailureCategory::PairingFailed,
                    format!("读取主机串流信息失败：{e}"),
                    bridge.as_ref().map(WanBridgeSession::diagnostic_summary),
                );
                return;
            }
        };
        if self.cancelled() {
            return;
        }

        let saved_port = bridge.as_ref().map_or(connect_port, |b| b.remote_base);
        let initial_address = if bridge.is_some() {
            lan_address(http_info.local_ip.as_deref())
        } else {
            connect_host.to_owned()
        };
        let paired_cert = match gs.pair(
            &pin,
            &token,
            &leaf_cert,
            &self.cancel,
            bridge.is_some(),
            |cert_der| {
                // Sunshine persists this client's certificate upon accepting Step 4
                // (`clientpairingsecret`). Save the recoverable paired-host entry right
                // away so a disconnect or cancel during Step 5 (`pairchallenge`) leaves
                // host and client consistent and allows retrying directly via mTLS.
                let cert_pem = String::from_utf8(encode_cert_pem(cert_der)).unwrap_or_default();
                self.persist_paired(PairedHost {
                    id: host_id.to_owned(),
                    name: host_name.to_owned(),
                    uuid: http_info.unique_id.clone(),
                    address: initial_address.clone(),
                    port: saved_port,
                    remote_address: http_info.external_ip.clone(),
                    cert_pem,
                    last_route: None,
                    last_connected_unix: 0,
                })
            },
        ) {
            Ok(cert) => cert,
            Err(GameStreamError::Cancelled) => return,
            Err(e) => {
                self.fail(
                    Some(host_id.into()),
                    Some(host_name.into()),
                    FailureCategory::PairingFailed,
                    format!("配对未完成：{e}"),
                    bridge.as_ref().map(WanBridgeSession::diagnostic_summary),
                );
                return;
            }
        };
        if self.cancelled() {
            return;
        }
        self.update_session(|s| {
            s.phase = ClientSessionPhase::Connecting;
            s.pairing_code = None;
            s.stage = "配对成功，正在准备远程桌面…".into();
        });

        if bridge.is_some() || self.turn_config().is_some_and(|t| t.enabled && t.relay_only) {
            drop(bridge);
            self.connect_saved_host(host_id, true, true, None);
            return;
        }
        let cert_pem = String::from_utf8(encode_cert_pem(&paired_cert)).unwrap_or_default();

        let info = match gs.server_info_https(Duration::from_secs(8)) {
            Ok(info) if info.paired => info,
            Ok(_) => {
                self.fail(
                    Some(host_id.into()),
                    Some(host_name.into()),
                    FailureCategory::PairingFailed,
                    "主机未确认配对状态，请重新配对。",
                    None,
                );
                return;
            }
            Err(e) => {
                self.fail(
                    Some(host_id.into()),
                    Some(host_name.into()),
                    FailureCategory::PairingFailed,
                    format!("校验配对状态失败：{e}"),
                    None,
                );
                return;
            }
        };

        let record = PairedHost {
            id: host_id.to_owned(),
            name: host_name.to_owned(),
            uuid: info.unique_id.clone(),
            address: connect_host.to_owned(),
            port: saved_port,
            remote_address: info.external_ip.clone(),
            cert_pem,
            last_route: None,
            last_connected_unix: 0,
        };
        if let Err(reason) = self.launch_and_stream(
            &gs,
            &info,
            player_exe,
            &record,
            connect_host,
            port_offset,
            route_label,
            false,
        ) {
            self.connect_saved_host(
                host_id,
                false,
                false,
                Some((connect_host, connect_port, reason)),
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_and_stream(
        &self,
        gs: &GameStreamClient<'_>,
        info: &gamestream::ServerInfo,
        player_exe: &Path,
        record: &PairedHost,
        connect_host: &str,
        port_offset: i32,
        route_label: &str,
        is_relay: bool,
    ) -> Result<(), String> {
        let host_id = record.id.as_str();
        let host_name = record.name.as_str();
        if self.cancelled() {
            return Ok(());
        }
        self.update_session(|s| {
            s.stage = "正在获取可用的桌面…".into();
        });
        let apps = match gs.app_list() {
            Ok(list) => list,
            Err(GameStreamError::Unreachable(reason)) => return Err(reason),
            Err(e) => {
                self.fail(
                    Some(host_id.into()),
                    Some(host_name.into()),
                    FailureCategory::StreamConnectionFailed,
                    format!("读取主机桌面列表失败：{e}"),
                    None,
                );
                return Ok(());
            }
        };
        if self.cancelled() {
            return Ok(());
        }
        let Some(desktop) = apps
            .iter()
            .find(|a| a.title.eq_ignore_ascii_case("Desktop"))
        else {
            self.fail(
                Some(host_id.into()),
                Some(host_name.into()),
                FailureCategory::StreamConnectionFailed,
                "被控电脑未提供可用的桌面。请检查被控端的串流服务。",
                None,
            );
            return Ok(());
        };

        if info.running_game_id != 0 && info.running_game_id != desktop.id {
            self.fail(
                Some(host_id.into()),
                Some(host_name.into()),
                FailureCategory::StreamConnectionFailed,
                "被控电脑正在串流其他应用，请先结束当前串流。",
                None,
            );
            return Ok(());
        }

        let mut rikey = [0u8; 16];
        let mut rikey_id_bytes = [0u8; 4];
        if let Err(e) =
            getrandom::fill(&mut rikey).and_then(|_| getrandom::fill(&mut rikey_id_bytes))
        {
            self.fail(
                Some(host_id.into()),
                Some(host_name.into()),
                FailureCategory::StreamConnectionFailed,
                format!("无法生成串流密钥：{e}"),
                None,
            );
            return Ok(());
        }
        let rikey_id = u32::from_be_bytes(rikey_id_bytes);

        let settings = self.stream_settings();
        let (width, height, fps) = (settings.width, settings.height, settings.fps);
        let bitrate_kbps = settings.effective_bitrate_kbps(is_relay);
        let resume = info.running_game_id == desktop.id;
        self.update_session(|s| {
            s.stage = "正在启动远程桌面串流…".into();
        });
        if self.cancelled() {
            return Ok(());
        }
        let launch = match gs.launch_or_resume(
            resume,
            desktop.id,
            width,
            height,
            fps,
            &rikey,
            rikey_id,
            true,
            port_offset,
        ) {
            Ok(res) => res,
            Err(GameStreamError::Unreachable(reason)) => return Err(reason),
            Err(e) => {
                self.fail(
                    Some(host_id.into()),
                    Some(host_name.into()),
                    FailureCategory::StreamConnectionFailed,
                    format!("启动远程桌面失败：{e}"),
                    None,
                );
                return Ok(());
            }
        };
        if self.cancelled() {
            // Never call Sunshine's /cancel here: /cancel terminates all active RTSP
            // sessions and the running host app, which would kick other connected
            // devices off the host (especially when `resume` was true). Simply return
            // so only this attempt's local bridge and resources are cleaned up.
            return Ok(());
        }

        let (accent, dark) = self
            .state
            .lock()
            .map(|g| g.appearance.clone())
            .unwrap_or_else(|_| ("pink".to_owned(), false));
        let payload = PlayerLaunchPayload {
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
            host_name: host_name.to_owned(),
            route_label: route_label.to_owned(),
            capture_system_keys: settings.capture_system_keys,
            accent,
            dark,
            start_fullscreen: settings.start_fullscreen,
            show_stats_hud: settings.show_stats_hud,
            scale_mode: settings.scale_mode,
        };

        self.run_player(player_exe, &payload, record, route_label)
    }

    fn run_player(
        &self,
        player_exe: &Path,
        payload: &PlayerLaunchPayload,
        record: &PairedHost,
        route_label: &str,
    ) -> Result<(), String> {
        let host_id = record.id.as_str();
        let host_name = record.name.as_str();
        if self.cancelled() {
            return Ok(());
        }
        let job = match KillOnClose::new() {
            Ok(j) => j,
            Err(e) => {
                self.fail(
                    Some(host_id.into()),
                    Some(host_name.into()),
                    FailureCategory::PlayerFailed,
                    format!("无法初始化播放器进程组：{e}"),
                    None,
                );
                return Ok(());
            }
        };
        if self.cancelled() {
            return Ok(());
        }
        let mut child = match Command::new(player_exe)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(0x08000000)
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                self.fail(
                    Some(host_id.into()),
                    Some(host_name.into()),
                    FailureCategory::PlayerFailed,
                    format!("无法启动 Windows 播放器：{e}"),
                    None,
                );
                return Ok(());
            }
        };
        if let Err(e) = job.attach(&child) {
            let _ = child.kill();
            let _ = child.wait();
            self.fail(
                Some(host_id.into()),
                Some(host_name.into()),
                FailureCategory::PlayerFailed,
                format!("挂载播放器进程失败：{e}"),
                None,
            );
            return Ok(());
        }
        if self.cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(());
        }
        let player_pid = child.id();
        let mut stdin = child.stdin.take();
        if let Some(stdin_pipe) = stdin.as_mut() {
            let line = serde_json::to_string(payload).unwrap_or_default();
            let _ = writeln!(stdin_pipe, "{line}");
            let _ = stdin_pipe.flush();
        }
        if let Ok(mut guard) = self.state.lock() {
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

        let mut last_error: Option<String> = None;
        let mut saw_stream = false;
        let mut network_error = None;
        let mut user_closed = false;
        let mut handle_event = |ev: PlayerEvent| match ev.event.as_str() {
            "connected" if !saw_stream => {
                self.update_session(|s| s.stage = "已连接，正在等待桌面画面…".into())
            }
            "network_error" => network_error = Some(ev.message),
            "user_closed" => user_closed = true,
            "first_frame" if !saw_stream => {
                saw_stream = true;
                let mut updated = record.clone();
                updated.last_route = Some(route_label.to_owned());
                updated.last_connected_unix = now_unix();
                self.remember_route(updated);
                self.update_session(|s| {
                    s.phase = ClientSessionPhase::Streaming;
                    s.route = Some(route_label.to_owned());
                    s.stage = "点击串流画面使用键盘，移到顶部「操控」切换输入法。按 Alt + Enter 切换全屏。".into();
                });
            }
            "stage" | "network_stage" => {
                self.update_session(|s| {
                    s.stage = ev.message.clone();
                });
            }
            "error" => {
                last_error = Some(ev.message);
            }
            _ => {}
        };
        // A stalled RTSP or control handshake may take several socket timeouts. Only
        // bound those network stages; local decoder setup and playback own their errors.
        let mut network_deadline = None;
        let mut network_timeout = false;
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
            if network_deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                network_timeout = true;
                let _ = child.kill();
                break;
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
        if network_timeout {
            network_error.get_or_insert_with(|| "等待串流响应超时。请检查两端的网络连接后重试。".into());
        } else if last_error.is_none() {
            last_error = match exit_status {
                Ok(status) if !status.success() => Some(format!("播放器异常退出（{status}）")),
                Err(e) => Some(format!("读取播放器退出状态失败：{e}")),
                _ => None,
            };
        }
        if let Ok(mut guard) = self.state.lock() {
            if guard.active_player_pid == Some(player_pid) {
                guard.active_player_pid = None;
                guard.active_player_stdin = None;
            }
        }

        if self.cancelled() {
            return Ok(());
        }
        if let Some((category, err)) =
            player_outcome(saw_stream, user_closed, last_error, network_error)?
        {
            self.fail(
                Some(host_id.into()),
                Some(host_name.into()),
                category,
                err,
                None,
            );
        } else {
            self.update_session(|s| {
                *s = ClientSessionInfo::default();
            });
        }
        Ok(())
    }
}

// A restore bridge does not expose the new-pairing HTTP endpoint. Give a
// transiently lost mTLS response one more chance before starting fresh pairing.
fn probe_pair_status<T>(
    cancel: &AtomicBool,
    mut probe: impl FnMut(Duration) -> Result<T, GameStreamError>,
) -> Result<T, GameStreamError> {
    match probe(Duration::from_secs(4)) {
        Err(GameStreamError::Unreachable(_)) if !cancel.load(Ordering::Acquire) => {
            probe(Duration::from_secs(8))
        }
        result => result,
    }
}

fn relay_after_transport_failure(
    turn: Option<&PersonalTurnConfig>,
    unused_relay: bool,
    error: &GameStreamError,
) -> Option<PersonalTurnConfig> {
    if !unused_relay || !matches!(error, GameStreamError::Unreachable(_)) {
        return None;
    }
    let cfg = turn.filter(|t| t.enabled && !t.relay_only)?;
    Some(PersonalTurnConfig {
        relay_only: true,
        ..cfg.clone()
    })
}

// Only a transport failure before playback started may advance to another route.
fn player_outcome(
    saw_frame: bool,
    user_closed: bool,
    player_error: Option<String>,
    network_error: Option<String>,
) -> Result<Option<(FailureCategory, String)>, String> {
    if user_closed {
        return Ok(None);
    }
    if let Some(err) = player_error {
        return Ok(Some((FailureCategory::PlayerFailed, err)));
    }
    match network_error {
        Some(err) if !saw_frame => Err(err),
        Some(err) => Ok(Some((FailureCategory::StreamConnectionFailed, err))),
        None => Ok(None),
    }
}

// A pair-offer claims the code for this session only. Never retain or replay
// the code. After authorization, persist_paired installs a normal paired retry.
fn retry_action(action: &ClientAction) -> Option<ClientAction> {
    match action {
        ClientAction::ConnectLan { .. }
        | ClientAction::ConnectManual { .. }
        | ClientAction::ConnectPaired { .. } => Some(action.clone()),
        _ => None,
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
    let paired = inner
        .paired
        .iter()
        .map(|p| {
            let lan = inner.discovered.iter().find(|d| d.id == p.id);
            PairedHostInfo {
                id: p.id.clone(),
                name: lan.map_or_else(|| p.name.clone(), |d| d.name.clone()),
                address: lan
                    .map_or_else(|| lan_address(Some(&p.address)), |d| d.address.to_string()),
                port: lan.map_or(p.port, |d| d.port),
                last_route: p.last_route.clone(),
                online_lan: lan.is_some(),
            }
        })
        .collect();
    let mut session = inner.session.clone();
    session.needs_pair_code &= session.phase == ClientSessionPhase::Failed;
    session.can_retry = session.phase == ClientSessionPhase::Failed && inner.retry.is_some();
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

struct DirectProbe {
    address: String,
    port: u16,
    route: &'static str,
    timeout: Duration,
}

fn direct_probes(
    saved: &PairedHost,
    found: Option<FoundHost>,
    on_link: impl Fn(Ipv4Addr) -> bool,
) -> Vec<DirectProbe> {
    let mut probes = Vec::new();
    if let Some(host) = found {
        probes.push(DirectProbe {
            address: host.address.to_string(),
            port: host.port,
            route: LAN_ROUTE,
            timeout: Duration::from_secs(3),
        });
    }

    // Prefer the current subnet, then the endpoint that actually produced a frame.
    // Off-link private addresses can still work over a routed VPN.
    let local = lan_address(Some(&saved.address));
    let remote = saved.remote_address.as_deref().unwrap_or_default();
    let previous = match saved.last_route.as_deref() {
        Some(LAN_ROUTE | IP_ROUTE) => local.as_str(),
        Some(PUBLIC_ROUTE) => remote,
        _ => "",
    };
    let mut cached = [local.as_str(), remote].map(|address| {
        let nearby = address.parse().is_ok_and(&on_link);
        let last = previous == address;
        let priority = (!nearby, !last, address == local);
        let probe = DirectProbe {
            address: address.to_owned(),
            port: saved.port,
            route: if address != local {
                PUBLIC_ROUTE
            } else if nearby {
                LAN_ROUTE
            } else {
                IP_ROUTE
            },
            timeout: Duration::from_millis(if nearby || last { 1200 } else { 750 }),
        };
        (priority, probe)
    });
    cached.sort_by_key(|(priority, _)| *priority);
    for (_, probe) in cached {
        if !probe.address.is_empty()
            && !probes
                .iter()
                .any(|p| p.address == probe.address && p.port == probe.port)
        {
            probes.push(probe);
        }
    }
    probes
}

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

    fn saved_host() -> PairedHost {
        serde_json::from_str(
            r#"{
                "id":"host","name":"PC","uuid":"uuid","cert_pem":"cert",
                "address":"192.168.1.20","port":47989,"remote_address":"203.0.113.5"
            }"#,
        )
        .unwrap()
    }

    #[test]
    fn discovered_endpoint_wins_and_is_only_probed_once() {
        let mut host = saved_host();
        host.last_route = Some(PUBLIC_ROUTE.into());
        let fresh = FoundHost {
            id: host.id.clone(),
            name: host.name.clone(),
            address: host.address.parse().unwrap(),
            port: host.port,
        };
        let probes = direct_probes(&host, Some(fresh), |_| false);
        assert_eq!(probes.len(), 2);
        assert_eq!(probes[0].address, host.address);
        assert_eq!(probes[0].route, "局域网直连");
        assert_eq!(probes[0].timeout, Duration::from_secs(3));
    }

    #[test]
    fn current_link_then_last_success_rank_cached_ips_without_discarding_vpn_routes() {
        let mut host = saved_host();
        let remote = host.remote_address.clone().unwrap();
        let probes = direct_probes(&host, None, |_| false);
        assert_eq!(probes[0].address, remote);
        assert_eq!(probes[1].address, host.address);
        assert_eq!(probes[1].timeout, Duration::from_millis(750));

        host.last_route = Some(LAN_ROUTE.into());
        let vpn = direct_probes(&host, None, |_| false);
        assert_eq!(vpn[0].address, host.address);
        assert_eq!(vpn[0].route, "IP 直连");
        assert_eq!(vpn[0].timeout, Duration::from_millis(1200));

        host.last_route = Some(PUBLIC_ROUTE.into());
        let local = direct_probes(&host, None, |ip| ip.is_private());
        assert_eq!(local[0].address, host.address);
        assert_eq!(local[0].route, "局域网直连");
        assert_eq!(local[1].route, PUBLIC_ROUTE);
        assert_eq!(local[1].timeout, Duration::from_millis(1200));

        host.remote_address = None;
        let removed = direct_probes(&host, None, |_| false);
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].address, host.address);
    }

    #[test]
    fn a_one_time_code_is_never_retained_for_replay() {
        assert!(retry_action(&ClientAction::PairWanCode { code: "ABCD2345".into() }).is_none());
        let paired = ClientAction::ConnectPaired { id: "host".into() };
        assert!(matches!(retry_action(&paired), Some(ClientAction::ConnectPaired { id }) if id == "host"));
    }

    #[test]
    fn restore_retries_a_lost_status_response_but_not_auth_or_cancellation() {
        let cancel = AtomicBool::new(false);
        let mut timeouts = Vec::new();
        let recovered = probe_pair_status(&cancel, |timeout| {
            timeouts.push(timeout);
            if timeouts.len() == 1 {
                Err(GameStreamError::Unreachable("timeout".into()))
            } else {
                Ok("paired")
            }
        });
        assert_eq!(recovered.unwrap(), "paired");
        assert_eq!(timeouts, [Duration::from_secs(4), Duration::from_secs(8)]);

        let mut probes = 0;
        let denied = probe_pair_status::<()>(&cancel, |_| {
            probes += 1;
            Err(GameStreamError::AuthRejected(401, "unpaired".into()))
        });
        assert!(matches!(denied, Err(GameStreamError::AuthRejected(..))));
        assert_eq!(probes, 1);
        let cancelled = probe_pair_status::<()>(&cancel, |_| {
            probes += 1;
            cancel.store(true, Ordering::Release);
            Err(GameStreamError::Unreachable("reset".into()))
        });
        assert!(cancelled.is_err());
        assert_eq!(probes, 2);
    }

    #[test]
    fn automatic_relay_is_attempted_once_only_for_a_failed_direct_transport() {
        let auto = PersonalTurnConfig {
            host: "turn.example.org".into(),
            port: 3478,
            username: "u".into(),
            password: "p".into(),
            enabled: true,
            relay_only: false,
        };
        let lost = GameStreamError::Unreachable("RTSP timeout".into());
        let retry = relay_after_transport_failure(Some(&auto), true, &lost).unwrap();
        assert!(retry.relay_only);
        assert!(!auto.relay_only);
        assert!(relay_after_transport_failure(Some(&retry), true, &lost).is_none());
        assert!(relay_after_transport_failure(Some(&auto), false, &lost).is_none());
        assert!(relay_after_transport_failure(None, true, &lost).is_none());
        let disabled = PersonalTurnConfig { enabled: false, ..auto.clone() };
        assert!(relay_after_transport_failure(Some(&disabled), true, &lost).is_none());
        for terminal in [
            GameStreamError::AuthRejected(401, "revoked".into()),
            GameStreamError::CertMismatch("changed".into()),
            GameStreamError::Protocol("invalid response".into()),
            GameStreamError::Cancelled,
        ] {
            assert!(relay_after_transport_failure(Some(&auto), true, &terminal).is_none());
        }
    }

    #[test]
    fn only_first_frame_transport_failure_advances_the_route() {
        let network = || Some(String::from("network"));
        assert!(player_outcome(false, false, None, network()).is_err());
        assert!(matches!(
            player_outcome(true, false, None, network()),
            Ok(Some((FailureCategory::StreamConnectionFailed, _)))
        ));
        assert!(matches!(
            player_outcome(false, false, Some("decoder".into()), network()),
            Ok(Some((FailureCategory::PlayerFailed, _)))
        ));
        assert_eq!(player_outcome(false, true, None, network()), Ok(None));
    }
}
