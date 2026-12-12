//! Wire protocol v1 shared between the Rust host backends (Windows / macOS) and the Flutter
//! desktop UI (`apps/flashlink_host/lib/protocol.dart`).
use crate::wan;
use crate::wan_http;
use serde::{Deserialize, Serialize};

pub const PROTOCOL: u32 = 1;
pub const ENV_FRONTEND: &str = "FLASHLINK_HOST_UI_EXE";
pub const ENV_PORT: &str = "FLASHLINK_UI_PORT";
pub const ENV_TOKEN: &str = "FLASHLINK_UI_TOKEN";
pub const MAX_LINE: u64 = 64 * 1024;

/// UI -> backend commands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    Hello { token: String, protocol: u32 },
    RequestSnapshot,
    ListDevices,
    RevokeDevice { id: String },
    RespondConsent { id: String, allow: bool },
    TogglePrivacy,
    InstallGamepadDriver,
    #[cfg(windows)]
    Maintenance { uninstall: bool },
    RestoreDisplay,
    ConfigureFirewall,
    ImportSignaling { profile: String, activate: bool },
    RestoreSignaling,
    ExportReport,
    RequestLogs,
    RequestLicenses,
    CheckUpdate,
    RespondUpdate { accept: bool },
    RestartEngine,
    StopEngine,
    SetHostEnabled { enabled: bool },
    GenerateWanPairCode,
    CancelWanPairCode,
    ClientScanLan,
    ClientConnectLan {
        id: String,
        name: String,
        address: String,
        port: u16,
    },
    ClientConnectManual {
        address: String,
        port: Option<u16>,
    },
    ClientConnectPaired {
        id: String,
    },
    ClientPairWanCode {
        code: String,
    },
    ClientRetrySession,
    ClientCancelSession,
    ClientRemovePaired {
        id: String,
    },
    ClientRenamePaired {
        id: String,
        name: String,
    },
    ClientFocusPlayer,
    ClientSetAppearance {
        accent: String,
        dark: bool,
    },
    ClientSavePersonalTurn {
        address: String,
        username: String,
        #[serde(default)]
        password: Option<String>,
        enabled: bool,
        #[serde(default)]
        relay_only: bool,
    },
    ClientClearPersonalTurn,
    ClientSaveStreamSettings {
        width: u32,
        height: u32,
        fps: u32,
        bitrate_kbps: u32,
        relay_bitrate_kbps: u32,
        capture_system_keys: bool,
        #[serde(default)]
        start_fullscreen: bool,
        #[serde(default)]
        show_stats_hud: bool,
        #[serde(default = "default_scale_mode")]
        scale_mode: String,
    },
    WindowVisibility { visible: bool },
    QuitHost,
}

/// Backend -> UI messages.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    Welcome {
        protocol: u32,
        snapshot: Box<Snapshot>,
    },
    Snapshot {
        snapshot: Box<Snapshot>,
    },
    Devices {
        devices: Vec<DeviceInfo>,
    },
    Logs {
        text: String,
        truncated: bool,
    },
    Licenses {
        text: String,
    },
    ReportResult {
        ok: bool,
        message: String,
    },
    FirewallResult {
        message: String,
    },
    UpdateOffer {
        from: String,
        version: String,
        notes: String,
    },
    UpdateNotice {
        message: String,
    },
    Navigate {
        page: String,
    },
    Error {
        code: String,
        message: String,
    },
    ShowWindow,
    HideWindow,
    Quit,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub enabled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineState {
    Starting,
    Online,
    Paused,
    Failed,
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineInfo {
    pub state: EngineState,
    pub title: String,
    pub details: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsentRequest {
    pub id: String,
    pub name: String,
    pub address: String,
    pub code: String,
}

/// What the privacy button would do next; `busy` means it cannot be pressed now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlKind {
    Enable,
    Disable,
    Busy,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivacyInfo {
    pub control: ControlKind,
    pub active: bool,
    pub message: String,
}

/// What the gamepad control would do next; `busy` means it cannot be pressed now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GamepadKind {
    Ready,
    Install,
    Busy,
}

/// Virtual gamepad driver status shown by the control panel.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GamepadInfo {
    pub control: GamepadKind,
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateState {
    Idle,
    Checking,
    Available,
    Downloading,
    Ready,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateProgress {
    pub done: u64,
    pub total: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfferInfo {
    pub from: String,
    pub version: String,
    pub notes: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateInfo {
    pub state: UpdateState,
    pub text: String,
    pub progress: Option<UpdateProgress>,
    pub offer: Option<OfferInfo>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredHostInfo {
    pub id: String,
    pub name: String,
    pub address: String,
    pub port: u16,
    pub paired: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedHostInfo {
    pub id: String,
    pub name: String,
    pub address: String,
    pub port: u16,
    pub last_route: Option<String>,
    pub online_lan: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientSessionPhase {
    Idle,
    Connecting,
    Pairing,
    Streaming,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureCategory {
    None,
    HostOffline,
    AuthRevoked,
    ConnectionSetupFailed,
    DirectConnectFailed,
    RelayFailed,
    StreamConnectionFailed,
    SignalingUnavailable,
    PairingFailed,
    PlayerFailed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientSessionInfo {
    pub phase: ClientSessionPhase,
    pub host_id: Option<String>,
    pub host_name: Option<String>,
    pub route: Option<String>,
    pub stage: String,
    pub pairing_code: Option<String>,
    pub failure_category: FailureCategory,
    pub error_message: Option<String>,
    pub diagnostic: Option<String>,
    #[serde(default)]
    pub can_retry: bool,
    #[serde(default)]
    pub needs_pair_code: bool,
}

impl Default for ClientSessionInfo {
    fn default() -> Self {
        Self {
            phase: ClientSessionPhase::Idle,
            host_id: None,
            host_name: None,
            route: None,
            stage: String::new(),
            pairing_code: None,
            failure_category: FailureCategory::None,
            error_message: None,
            diagnostic: None,
            can_retry: false,
            needs_pair_code: false,
        }
    }
}

/// Public snapshot view of personal TURN settings. Never includes the password.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonalTurnPublic {
    pub configured: bool,
    pub address: String,
    pub username: String,
    pub enabled: bool,
    pub relay_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientStreamSettings {
    #[serde(default = "default_stream_width")]
    pub width: u32,
    #[serde(default = "default_stream_height")]
    pub height: u32,
    #[serde(default = "default_stream_fps")]
    pub fps: u32,
    #[serde(default = "default_stream_bitrate_kbps")]
    pub bitrate_kbps: u32,
    #[serde(default = "default_stream_relay_bitrate_kbps")]
    pub relay_bitrate_kbps: u32,
    #[serde(default = "default_true")]
    pub capture_system_keys: bool,
    #[serde(default)]
    pub start_fullscreen: bool,
    #[serde(default)]
    pub show_stats_hud: bool,
    #[serde(default = "default_scale_mode")]
    pub scale_mode: String,
}

fn default_stream_width() -> u32 {
    1920
}
fn default_stream_height() -> u32 {
    1080
}
fn default_stream_fps() -> u32 {
    60
}
fn default_stream_bitrate_kbps() -> u32 {
    15000
}
fn default_stream_relay_bitrate_kbps() -> u32 {
    6000
}
fn default_true() -> bool {
    true
}
fn default_scale_mode() -> String {
    "fit".into()
}

impl Default for ClientStreamSettings {
    fn default() -> Self {
        Self {
            width: default_stream_width(),
            height: default_stream_height(),
            fps: default_stream_fps(),
            bitrate_kbps: default_stream_bitrate_kbps(),
            relay_bitrate_kbps: default_stream_relay_bitrate_kbps(),
            capture_system_keys: true,
            start_fullscreen: false,
            show_stats_hud: false,
            scale_mode: default_scale_mode(),
        }
    }
}

impl ClientStreamSettings {
    pub fn validate(&self) -> Result<(), String> {
        if !(640..=3840).contains(&self.width) || !(480..=2160).contains(&self.height) {
            return Err("分辨率须在 640x480 至 3840x2160 之间。".into());
        }
        if !matches!(self.fps, 30 | 60 | 90 | 120 | 144) {
            return Err("帧率仅支持 30 / 60 / 90 / 120 / 144 FPS。".into());
        }
        if !(2000..=80000).contains(&self.bitrate_kbps) {
            return Err("直连码率须在 2000 至 80000 Kbps 之间。".into());
        }
        if !(1000..=30000).contains(&self.relay_bitrate_kbps) {
            return Err("中继码率须在 1000 至 30000 Kbps 之间。".into());
        }
        if !matches!(self.scale_mode.as_str(), "fit" | "fill" | "original") {
            return Err("画面缩放模式仅支持 fit / fill / original。".into());
        }
        Ok(())
    }

    pub fn effective_bitrate_kbps(&self, is_relay: bool) -> u32 {
        if is_relay {
            self.relay_bitrate_kbps.min(self.bitrate_kbps)
        } else {
            self.bitrate_kbps
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientSnapshot {
    pub device_name: String,
    pub scanning: bool,
    pub discovered: Vec<DiscoveredHostInfo>,
    pub paired: Vec<PairedHostInfo>,
    pub session: ClientSessionInfo,
    #[serde(default)]
    pub turn: PersonalTurnPublic,
    #[serde(default)]
    pub stream_settings: ClientStreamSettings,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    #[serde(default)]
    pub signaling: Option<wan_http::SignalSettings>,
    #[serde(default)]
    pub wan: Option<wan::Status>,
    #[serde(default)]
    pub wan_pair: Option<wan::WanPairInfo>,
    #[serde(default = "default_true")]
    pub host_enabled: bool,
    #[serde(default)]
    pub client: Option<ClientSnapshot>,
    pub host_name: String,
    pub host_version: String,
    pub engine: EngineInfo,
    pub address: Option<String>,
    pub port: Option<u16>,
    pub consent: Option<ConsentRequest>,
    pub privacy: PrivacyInfo,
    pub gamepad: GamepadInfo,
    pub devices: Option<Vec<DeviceInfo>>,
    pub update: UpdateInfo,
    pub firewall_available: bool,
    pub firewall_busy: bool,
    pub report_busy: bool,
}
