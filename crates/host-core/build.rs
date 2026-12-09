fn main() {
    let config = std::env::var_os("FLASHLINK_WAN_BUILD_CONFIG")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| "../../release/wan-service.json".into())
        .canonicalize()
        .expect("WAN service configuration is unavailable");
    println!("cargo:rerun-if-env-changed=FLASHLINK_WAN_BUILD_CONFIG");
    println!("cargo:rerun-if-changed={}", config.display());
    println!(
        "cargo:rustc-env=FLASHLINK_EMBEDDED_WAN_CONFIG={}",
        config.display()
    );
}
