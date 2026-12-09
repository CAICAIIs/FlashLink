//! macOS state directory, Sunshine engine discovery, and `wan_bridge` location resolution.
use flashlink_host_core::profile::Options;
use std::path::{Path, PathBuf};
use std::{env, io};

pub struct Engine {
    pub path: PathBuf,
    pub isolated: bool,
}

/// Default macOS profile directory: `~/Library/Application Support/FlashLink/Host`.
pub fn profile_dir(options: &Options) -> Result<PathBuf, String> {
    if let Some(dir) = &options.state_dir {
        return Ok(dir.clone());
    }
    env::var_os("HOME")
        .map(|home| {
            PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("FlashLink")
                .join("Host")
        })
        .ok_or_else(|| "找不到当前 macOS 用户主目录（HOME）。".into())
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn candidate_engine_paths(exe_dir: Option<&Path>) -> Vec<(PathBuf, bool)> {
    let mut candidates = Vec::new();
    if let Some(dir) = exe_dir {
        // Inside FlashLink.app/Contents/MacOS -> ../Helpers/FlashLinkStream
        if let Some(contents) = dir.parent() {
            candidates.push((contents.join("Helpers").join("FlashLinkStream"), true));
        }
        candidates.push((dir.join("FlashLinkStream"), true));
        candidates.push((dir.join("sunshine"), false));
    }
    if let Some(dev_engine) = env::var_os("FLASHLINK_SUNSHINE_BIN") {
        candidates.push((PathBuf::from(dev_engine), false));
    }
    // Workspace dev build or extracted upstream Sunshine.app under target/sunshine-macos.
    candidates.push((
        PathBuf::from("target/sunshine-macos/engine/FlashLinkStream"),
        true,
    ));
    candidates.push((
        PathBuf::from("target/sunshine-macos/engine/sunshine"),
        true,
    ));
    candidates.push((
        PathBuf::from("target/sunshine-macos/app/Sunshine.app/Contents/MacOS/Sunshine"),
        true,
    ));
    // Standard Homebrew & upstream macOS Sunshine installations for Phase 1 local MVP testing.
    for path in [
        "/opt/homebrew/bin/sunshine",
        "/usr/local/bin/sunshine",
        "/Applications/Sunshine.app/Contents/MacOS/Sunshine",
        "/Applications/Sunshine.app/Contents/MacOS/sunshine",
    ] {
        candidates.push((PathBuf::from(path), false));
    }
    candidates
}

pub fn resolve_engine(explicit: Option<&Path>) -> Result<Engine, String> {
    if let Some(path) = explicit {
        if !is_executable_file(path) {
            return Err(format!("指定的串流引擎不存在或不可执行：{}", path.display()));
        }
        let path = std::path::absolute(path).map_err(|e| e.to_string())?;
        return Ok(Engine {
            path,
            isolated: false,
        });
    }
    let current_exe = env::current_exe().ok();
    let exe_dir = current_exe.as_deref().and_then(Path::parent);
    for (candidate, isolated) in candidate_engine_paths(exe_dir) {
        if is_executable_file(&candidate) {
            let path = std::path::absolute(&candidate).map_err(|e| e.to_string())?;
            return Ok(Engine { path, isolated });
        }
    }
    Err(
        "未找到 macOS 串流引擎（FlashLinkStream / sunshine）。\n\
         请运行 `bash crates/host-macos/build-sunshine.sh` 编译内置引擎，或使用 `--sunshine PATH` 指定路径。"
            .into(),
    )
}

pub fn resolve_wan_bridge(engine: &Path) -> io::Result<PathBuf> {
    if let Some(custom) = env::var_os("FLASHLINK_WAN_BRIDGE") {
        let path = PathBuf::from(custom);
        if is_executable_file(&path) {
            return std::path::absolute(path);
        }
    }
    let mut candidates = Vec::new();
    if let Some(dir) = engine.parent() {
        candidates.push(dir.join("wan_bridge"));
    }
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            if let Some(contents) = dir.parent() {
                candidates.push(contents.join("Helpers").join("wan_bridge"));
            }
            candidates.push(dir.join("wan_bridge"));
        }
    }
    candidates.push(PathBuf::from("target/wan-probe-macos/wan_bridge"));
    for candidate in candidates {
        if is_executable_file(&candidate) {
            return std::path::absolute(candidate);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "未找到 macOS 跨网桥接组件 wan_bridge（局域网串流不受影响）。",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_state_dir_overrides_default_library_path() {
        let opts = Options {
            state_dir: Some(PathBuf::from("/tmp/custom-state")),
            ..Options::default()
        };
        assert_eq!(profile_dir(&opts).unwrap(), PathBuf::from("/tmp/custom-state"));
    }

    #[test]
    fn missing_explicit_engine_reports_clear_error() {
        let err = resolve_engine(Some(Path::new("/nonexistent/flashlink-sunshine")))
            .err()
            .unwrap();
        assert!(err.contains("不存在"));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_non_executable_engine_file() {
        use std::os::unix::fs::PermissionsExt;

        let path = std::env::temp_dir().join(format!(
            "flashlink-engine-mode-test-{}",
            std::process::id()
        ));
        std::fs::write(&path, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(resolve_engine(Some(&path)).is_err());

        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(resolve_engine(Some(&path)).is_ok());
        std::fs::remove_file(path).unwrap();
    }
}
