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
        stream_sizes: Option<ClientStreamSizes>,
    },
    ClientConnectManual {
        address: String,
        port: Option<u16>,
        stream_sizes: Option<ClientStreamSizes>,
    },
    ClientConnectPaired {
        id: String,
        stream_sizes: Option<ClientStreamSizes>,
    },
    ClientPairWanCode {
        code: String,
        stream_sizes: Option<ClientStreamSizes>,
    },
    ClientRetrySession {
        stream_sizes: Option<ClientStreamSizes>,
    },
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
        #[serde(default)]
        resolution_mode: ClientResolutionMode,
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
        #[serde(default)]
        compatibility_mode: bool,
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
    #[cfg(windows)]
    LanStatus {
        status: LanStatus,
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

#[cfg(windows)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkCategory {
    Public,
    Private,
    Domain,
    Unknown,
}

#[cfg(windows)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanProfile {
    pub token: String,
    pub name: String,
    pub adapter: String,
    pub address: String,
    pub category: NetworkCategory,
}

#[cfg(windows)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FirewallStatus {
    Ready,
    Missing,
    Blocked,
    #[default]
    Unknown,
}

/// The local listener checks do not imply reachability from another device.
/// Only a running host can supply ports and process IDs.
#[cfg(windows)]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanStatus {
    pub busy: bool,
    pub profiles: Vec<LanProfile>,
    pub error: Option<String>,
    pub message: Option<String>,
    pub firewall: FirewallStatus,
    pub discovery: Option<bool>,
    pub approval: Option<bool>,
    pub stream: Option<bool>,
    pub base: Option<u16>,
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
    Install,
    Enable,
    Disable,
    Busy,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivacyInfo {
    pub control: ControlKind,
    pub active: bool,
    pub message: String,
    #[serde(default = "default_true")]
    pub can_enable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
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
    #[serde(default)]
    pub actual_path: Option<String>,
    #[serde(default)]
    pub transport: Option<String>,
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
            actual_path: None,
            transport: None,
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

/// Missing in pre-adaptive settings. Keep explicit sizes from these versions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientResolutionMode {
    #[default]
    Legacy,
    Auto,
    // Preserve the actual pixels saved by the old monitor-relative presets.
    #[serde(alias = "smooth", alias = "hd", alias = "ultra")]
    Fixed,
}

/// Auto needs the monitor size at connection time. Fixed sizes already live
/// in the saved settings. Extra fields from earlier clients are ignored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientStreamSizes {
    pub auto: [u32; 2],
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientStreamSettings {
    #[serde(default)]
    pub resolution_mode: ClientResolutionMode,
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
    /// Prefer the legacy bridge for paired WAN tunnels. Independent of relay policy.
    #[serde(default)]
    pub compatibility_mode: bool,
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
            resolution_mode: ClientResolutionMode::Auto,
            width: default_stream_width(),
            height: default_stream_height(),
            fps: default_stream_fps(),
            bitrate_kbps: default_stream_bitrate_kbps(),
            relay_bitrate_kbps: default_stream_relay_bitrate_kbps(),
            capture_system_keys: true,
            start_fullscreen: false,
            show_stats_hud: false,
            scale_mode: default_scale_mode(),
            compatibility_mode: false,
        }
    }
}

impl ClientStreamSettings {
    pub fn for_display(mut self, sizes: Option<ClientStreamSizes>) -> Self {
        let (ClientResolutionMode::Auto, Some(sizes)) = (self.resolution_mode, sizes) else {
            return self;
        };
        let [width, height] = sizes.auto;
        if (640..=3840).contains(&width)
            && (480..=2160).contains(&height)
            && width.is_multiple_of(2)
            && height.is_multiple_of(2)
        {
            self.width = width;
            self.height = height;
        }
        self
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_command_accepts_legacy_clients_and_explicit_wan_mode() {
        let mut command = serde_json::json!({
            "type": "client_save_stream_settings", "width": 1920, "height": 1080,
            "fps": 60, "bitrate_kbps": 15000, "relay_bitrate_kbps": 6000,
            "capture_system_keys": true
        });
        for expected in [None, Some(true), Some(false)] {
            if let Some(mode) = expected {
                command["compatibility_mode"] = mode.into();
            }
            let ClientMsg::ClientSaveStreamSettings {
                compatibility_mode, ..
            } = serde_json::from_value(command.clone()).unwrap()
            else {
                panic!("expected stream settings");
            };
            assert_eq!(compatibility_mode, expected.unwrap_or(false));
        }
    }

    #[test]
    fn stream_size_uses_the_saved_mode_and_this_connection_only() {
        let msg: ClientMsg = serde_json::from_str(
            r#"{"type":"client_connect_paired","id":"desktop","stream_sizes":{
                "auto":[2560,1600],"smooth":[1152,720],"hd":[1728,1080],"ultra":[2304,1440]
            }}"#,
        )
        .unwrap();
        let ClientMsg::ClientConnectPaired { stream_sizes, .. } = msg else {
            panic!("expected a paired connection");
        };
        let mut settings = ClientStreamSettings::default();
        for (mode, size) in [
            (ClientResolutionMode::Auto, (2560, 1600)),
            (ClientResolutionMode::Fixed, (1920, 1080)),
            (ClientResolutionMode::Legacy, (1920, 1080)),
        ] {
            settings.resolution_mode = mode;
            let resolved = settings.clone().for_display(stream_sizes);
            assert_eq!((resolved.width, resolved.height), size);
            assert_eq!(settings.clone().for_display(None), settings);
        }
        let mut bad = stream_sizes.unwrap();
        bad.auto = [123, 9999];
        settings.resolution_mode = ClientResolutionMode::Auto;
        assert_eq!(settings.clone().for_display(Some(bad)), settings);
        let ClientMsg::ClientRetrySession { stream_sizes } = serde_json::from_str(
            r#"{"type":"client_retry_session","stream_sizes":{"auto":[1280,720]}}"#,
        )
        .unwrap() else {
            panic!("expected retry");
        };
        for (width, height) in [
            (1280, 720),
            (1920, 1080),
            (2560, 1440),
            (3840, 2160),
            (2240, 1400),
        ] {
            let fixed = ClientStreamSettings {
                resolution_mode: ClientResolutionMode::Fixed,
                width,
                height,
                ..Default::default()
            };
            assert!(fixed.validate().is_ok());
            assert_eq!(fixed.clone().for_display(stream_sizes), fixed);
        }
        assert_eq!(
            serde_json::from_str::<ClientMsg>(r#"{"type":"client_retry_session"}"#).unwrap(),
            ClientMsg::ClientRetrySession { stream_sizes: None }
        );
    }
}
