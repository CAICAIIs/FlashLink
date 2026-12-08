fn main() {
    let windows = std::env::var_os("CARGO_CFG_WINDOWS").is_some();
    let macos = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos");
    if windows || macos {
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
    if windows {
        let version = flashlink_update::WINDOWS_VERSION;
        let build = flashlink_update::WINDOWS_BUILD;
        let number = version
            .split('.')
            .map(|part| part.parse::<u64>().unwrap())
            .chain([u64::from(build)])
            .fold(0, |number, part| (number << 16) | part);
        const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity
        type="win32"
        name="Microsoft.Windows.Common-Controls"
        version="6.0.0.0"
        processorArchitecture="*"
        publicKeyToken="6595b64144ccf1df"
        language="*"/>
    </dependentAssembly>
  </dependency>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
</assembly>
"#;
        println!("cargo:rerun-if-changed=assets/app_icon.ico");
        println!("cargo:rerun-if-changed=assets/tray_icon.ico");
        winresource::WindowsResource::new()
            .set_manifest(MANIFEST)
            .set_icon_with_id("assets/app_icon.ico", "1")
            .set_icon_with_id("assets/tray_icon.ico", "2")
            .set("ProductName", "FlashLink")
            .set("FileDescription", "FlashLink Windows Host")
            .set("OriginalFilename", "FlashLink.exe")
            .set("ProductVersion", version)
            .set("FileVersion", &format!("{version}.{build}"))
            .set_version_info(winresource::VersionInfo::PRODUCTVERSION, number)
            .set_version_info(winresource::VersionInfo::FILEVERSION, number)
            .compile()
            .expect("compile Windows version resource");
        println!("cargo:rerun-if-changed=src/desktop_icons.cpp");
        println!("cargo:rerun-if-changed=src/audio_endpoint.cpp");
        println!("cargo:rerun-if-changed=src/media_transport.cpp");
        println!("cargo:rerun-if-changed=src/wallpaper_windows.cpp");
        cc::Build::new()
            .cpp(true)
            .flag_if_supported(
                if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
                    "/EHsc"
                } else {
                    "-fexceptions"
                },
            )
            .file("src/desktop_icons.cpp")
            .file("src/audio_endpoint.cpp")
            .file("src/media_transport.cpp")
            .file("src/wallpaper_windows.cpp")
            .compile("flashlink_windows");
        for lib in [
            "shell32", "ole32", "oleaut32", "uuid", "user32", "iphlpapi", "ws2_32", "mfuuid",
        ] {
            println!("cargo:rustc-link-lib={lib}");
        }
    }
}
