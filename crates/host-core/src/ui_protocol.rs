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
pub struct Snapshot {
    #[serde(default)]
    pub signaling: Option<wan_http::SignalSettings>,
    #[serde(default)]
    pub wan: Option<wan::Status>,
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
