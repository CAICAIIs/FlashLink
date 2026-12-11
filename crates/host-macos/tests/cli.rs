#![cfg(target_os = "macos")]

#[test]
fn missing_engine_returns_failure() {
    let missing = std::env::current_exe().unwrap().join("missing-sunshine");
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_flashlink-host-macos"))
        .env_remove(flashlink_host_core::ui_protocol::ENV_FRONTEND)
        .args([std::ffi::OsStr::new("--sunshine"), missing.as_os_str()])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("指定的串流引擎不存在"), "{stderr}");
}
