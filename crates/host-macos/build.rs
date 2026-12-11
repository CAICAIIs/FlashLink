fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let sources = [
            "src/native/permissions.mm",
            "src/native/desktop_session.mm",
            "src/native/power.mm",
        ];
        for src in sources {
            println!("cargo:rerun-if-changed={src}");
        }
        let mut build = cc::Build::new();
        build
            .cpp(true)
            .flag("-std=c++17")
            .flag("-fobjc-arc")
            .flag("-mmacosx-version-min=14.2");
        for src in sources {
            build.file(src);
        }
        build.compile("flashlink_macos_native");
        for framework in [
            "Foundation",
            "CoreGraphics",
            "ApplicationServices",
            "IOKit",
            "SystemConfiguration",
        ] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
    }
}
