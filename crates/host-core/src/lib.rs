//! Platform-independent host orchestration primitives shared by Windows and macOS hosts.
//!
//! Includes LAN discovery, mutual-TLS authorization and control protocol, Sunshine profile &
//! local management API client, audio routing policy, wallpaper cover encoding/wire protocol,
//! WAN P2P signaling/bridge supervision, and the host-UI NDJSON wire types.

pub mod audio_policy;
pub mod audio_wire;
pub mod lan;
pub mod lease;
pub mod management;
pub mod profile;
pub mod ui_protocol;
pub mod wallpaper;
pub mod wan;
pub mod wan_http;
