//! macOS state directory, managed engine discovery, and `wan_bridge` location resolution.
use flashlink_host_core::profile::Options;
use std::path::{Path, PathBuf};
use std::{env, io};

pub struct Engine {
    pub path: PathBuf,
    pub build_id: String,
    pub version: String,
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

// Resolve managed engines relative to the launcher, never the caller's working
// directory, PATH or a third-party application installed on this machine.
fn candidate_engine_paths(dir: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(parent) = dir.parent() {
        if dir.ends_with("MacOS") && parent.ends_with("Contents") {
            paths.push(parent.join("Helpers/FlashLinkStream"));
        }
    }
    paths.push(dir.join("FlashLinkStream"));
    if dir.ends_with("debug") || dir.ends_with("release") {
        if let Some(target) = dir.parent() {
            paths.push(target.join("host-macos/engine/FlashLinkStream"));
        }
    }
    paths
}

#[derive(serde::Deserialize)]
struct Manifest {
    schema: u32,
    inputs: serde_json::Value,
    build_id: String,
    marker_offset: u64,
    sha256: String,
}

fn verified_engine(path: &Path) -> Result<Engine, String> {
    use sha2::{Digest, Sha256};
    use std::io::{Read, Seek, SeekFrom};

    if !is_executable_file(path) || path.is_symlink() {
        return Err(format!(
            "指定的串流引擎不存在、是符号链接或不可执行：{}",
            path.display()
        ));
    }
    let path = path.canonicalize().map_err(|e| e.to_string())?;
    let source = path.with_file_name("flashlink-engine.json");
    let manifest = std::fs::read(&source)
        .map_err(|e| format!("无法读取引擎清单 {}：{e}", source.display()))?;
    let record: Manifest =
        serde_json::from_slice(&manifest).map_err(|e| format!("引擎清单格式错误：{e}"))?;
    let inputs = &record.inputs;
    // The producer writes sorted keys. Hash the compact UTF-8 representation.
    let bytes = serde_json::to_vec(inputs).map_err(|e| e.to_string())?;
    let version = inputs["version"].as_str().unwrap_or_default();
    if record.schema != 1
        || inputs["platform"] != "macos"
        || inputs["configuration"] != "Release"
        || version.is_empty()
        || format!("{:x}", Sha256::digest(bytes)) != record.build_id
    {
        return Err(format!(
            "FlashLink 引擎构建记录不匹配：{}",
            source.display()
        ));
    }

    // Verify without executing a candidate, prompting for TCC or allocating a
    // second copy of the entire Mach-O. The marker binds the image to its recipe.
    let mut file = std::fs::File::open(&path).map_err(|e| e.to_string())?;
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash).map_err(|e| e.to_string())?;
    let marker = format!("FlashLink-Build-ID={}\0", record.build_id);
    let mut stored = vec![0; marker.len()];
    if format!("{:x}", hash.finalize()) != record.sha256
        || file.seek(SeekFrom::Start(record.marker_offset)).is_err()
        || file.read_exact(&mut stored).is_err()
        || stored != marker.as_bytes()
    {
        return Err(format!(
            "引擎校验失败，请重新构建 FlashLinkStream：{}",
            path.display()
        ));
    }
    Ok(Engine {
        path,
        version: version.to_owned(),
        build_id: record.build_id,
    })
}

fn discover_engine(dir: &Path) -> Result<Engine, String> {
    for path in candidate_engine_paths(dir) {
        match std::fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("无法读取 {}：{e}", path.display())),
            // Never fall through to a second binary on a bad or incomplete install.
            Ok(_) => return verified_engine(&path),
        }
    }
    Err("未找到 FlashLinkStream。请运行 `bash crates/host-macos/build-engine.sh`，或使用 --engine 指定已构建的引擎。".into())
}

pub fn resolve_engine(explicit: Option<&Path>) -> Result<Engine, String> {
    if let Some(path) = explicit {
        return verified_engine(path);
    }
    let exe = env::current_exe().map_err(|e| e.to_string())?;
    discover_engine(exe.parent().ok_or("主程序目录无效")?)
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
        assert_eq!(
            profile_dir(&opts).unwrap(),
            PathBuf::from("/tmp/custom-state")
        );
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
    fn verifies_identity_and_never_falls_back_from_a_broken_install() {
        use sha2::{Digest, Sha256};
        use std::fs;
        use std::os::unix::fs::{symlink, PermissionsExt};

        let root = env::temp_dir().join(format!(
            "flashlink-engine-{}-{}",
            std::process::id(),
            getrandom::u64().unwrap()
        ));
        let dir = root.join("中文 空格.app/Contents/MacOS");
        let helpers = dir.parent().unwrap().join("Helpers");
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir(&helpers).unwrap();
        let binary = dir.join("FlashLinkStream");
        let inputs =
            serde_json::json!({"platform":"macos", "configuration":"Release", "version":"1.2.3"});
        let id = format!("{:x}", Sha256::digest(serde_json::to_vec(&inputs).unwrap()));
        let image = format!("prefix-FlashLink-Build-ID={id}\0");
        let manifest = dir.join("flashlink-engine.json");
        let mut record = serde_json::json!({"schema":1, "build_id":id, "inputs":inputs,
            "marker_offset":7, "sha256":format!("{:x}", Sha256::digest(image.as_bytes()))});
        let save = |value: &serde_json::Value| fs::write(&manifest, value.to_string()).unwrap();

        fs::write(dir.join("sunshine"), &image).unwrap();
        fs::set_permissions(dir.join("sunshine"), fs::Permissions::from_mode(0o755)).unwrap();
        assert!(discover_engine(&dir).is_err());
        fs::write(&binary, &image).unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(verified_engine(&binary).is_err());
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(verified_engine(&binary).is_err());
        save(&record);
        let found = discover_engine(&dir).unwrap();
        assert_eq!(found.path, binary.canonicalize().unwrap());
        assert_eq!(found.build_id, id);
        assert_eq!(found.version, "1.2.3");

        let bad = helpers.join("FlashLinkStream");
        symlink(&binary, &bad).unwrap();
        assert!(discover_engine(&dir).is_err());
        fs::remove_file(&bad).unwrap();
        record["inputs"]["version"] = "different".into();
        save(&record);
        assert!(discover_engine(&dir).is_err());
        record["inputs"]["version"] = "1.2.3".into();
        record["marker_offset"] = 0.into();
        save(&record);
        assert!(discover_engine(&dir).is_err());
        record["marker_offset"] = 7.into();
        save(&record);
        fs::write(&binary, format!("{image}altered")).unwrap();
        assert!(discover_engine(&dir).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
