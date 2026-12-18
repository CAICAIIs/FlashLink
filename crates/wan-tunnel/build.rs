// SPDX-License-Identifier: GPL-3.0-only
// Packaged Windows and Android builds link the same pinned libjuice as wan_bridge.
#[cfg(feature = "native-ice")]
fn main() {
    use std::{env, path::PathBuf};
    println!("cargo:rerun-if-env-changed=FLASHLINK_ICE_NATIVE_DIR");
    let root = PathBuf::from(
        env::var_os("FLASHLINK_ICE_NATIVE_DIR")
            .expect("Set FLASHLINK_ICE_NATIVE_DIR to the CMake build containing ice_lab and juice"),
    );
    let windows = env::var("CARGO_CFG_TARGET_OS").unwrap() == "windows";
    for (path, name) in [
        (root.clone(), "ice_lab"),
        (
            root.join("_deps/libdatachannel-build/deps/libjuice"),
            "juice",
        ),
    ] {
        let dir = if windows && path.join("Release").is_dir() {
            path.join("Release")
        } else {
            path
        };
        let file = dir.join(if windows {
            format!("{name}.lib")
        } else {
            format!("lib{name}.a")
        });
        assert!(file.is_file(), "Missing {}", file.display());
        println!("cargo:rerun-if-changed={}", file.display());
        println!("cargo:rustc-link-search=native={}", dir.display());
        println!("cargo:rustc-link-lib=static={name}");
    }
    if windows {
        println!("cargo:rustc-link-lib=ws2_32");
        println!("cargo:rustc-link-lib=bcrypt");
    }
}

#[cfg(not(feature = "native-ice"))]
fn main() {}
