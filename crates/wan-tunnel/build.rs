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
    let target = env::var("CARGO_CFG_TARGET_OS").unwrap();
    let windows = target == "windows";
    println!("cargo:rustc-check-cfg=cfg(flashlink_router)");
    // Keep Android and pre-existing ICE builds independent of desktop libplum.
    // Follow the configured target even if both dependency trees exist.
    let layout = root.join("juice-path.txt");
    let juice = match std::fs::read_to_string(&layout) {
        Ok(path) => {
            println!("cargo:rerun-if-changed={}", layout.display());
            root.join(path.trim())
        }
        // Older dual-carrier builds predate the standalone CMake option.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            root.join("_deps/libdatachannel-build/deps/libjuice")
        }
        Err(e) => panic!("Cannot read {}: {e}", layout.display()),
    };
    let mut libraries = vec![(root.clone(), "ice_lab"), (juice, "juice")];
    let lease = if windows {
        root.join("Release/router_lease.lib").is_file() || root.join("router_lease.lib").is_file()
    } else {
        target == "macos" && root.join("librouter_lease.a").is_file()
    };
    if lease {
        println!("cargo:rustc-cfg=flashlink_router");
        libraries.push((root.clone(), "router_lease"));
        libraries.push((root.join("_deps/libplum-build"), "plum-static"));
        if windows {
            println!("cargo:rustc-link-lib=iphlpapi");
        }
    }
    for (path, name) in libraries {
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
fn main() {
    println!("cargo:rustc-check-cfg=cfg(flashlink_router)");
}
