#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
#
# Build engines/client-core (and its bundled ENet + crypto backend) for Apple targets:
#   macos-arm64 | macos-x86_64 | ios-arm64 | ios-sim-arm64 | ios-sim-x86_64 | host
#
# Output layout (default under target/apple-player/prebuilt/):
#   <output>/<target>/libflashlink-client-core-all.a
#   <output>/licenses/*
#   <output>/FlashLinkClientCore.xcframework   (when --xcframework is passed)
#
# Supports two modes:
#   1. CMake mode (default when cmake is installed): builds engines/apple-player/cmake/CMakeLists.txt
#      with Mbed TLS 3.6.8 (matching tools/win-player) or OpenSSL on macOS.
#   2. Direct clang fallback (macOS CommandLineTools without cmake): compiles engines/client-core
#      and enet directly with Apple clang + libtool, linking local Mbed TLS or Homebrew OpenSSL.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PLAYER_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
REPO_ROOT="$(cd "$PLAYER_DIR/../.." && pwd)"
CLIENT_CORE_DIR="$REPO_ROOT/engines/client-core"

HOST_ARCH="$(uname -m)"
TARGETS=()
CRYPTO_BACKEND="auto"   # auto | mbedtls | openssl
BUILD_TYPE="Release"
OUTPUT_DIR="$REPO_ROOT/target/apple-player/prebuilt"
MBEDTLS_DIR="${FLASHLINK_MBEDTLS_DIR:-}"
OPENSSL_PREFIX="${FLASHLINK_OPENSSL_PREFIX:-}"
MAKE_XCFRAMEWORK=0
RUN_CORE_TESTS=0
FORCE_DIRECT_CLANG=0

MACOS_DEPLOYMENT_TARGET="${MACOS_DEPLOYMENT_TARGET:-13.0}"
IOS_DEPLOYMENT_TARGET="${IOS_DEPLOYMENT_TARGET:-16.0}"

usage() {
    cat <<'EOF'
Usage: engines/apple-player/scripts/build-client-core.sh [options]

Options:
  --target <name>       Target slice: host (default), macos-arm64, macos-x86_64,
                        ios-arm64, ios-sim-arm64, ios-sim-x86_64, all-apple
                        (repeatable)
  --crypto <backend>    Crypto backend: auto (default), mbedtls, openssl
  --config <type>       Release (default) or Debug
  --output <dir>        Output directory (default: target/apple-player/prebuilt)
  --mbedtls-dir <dir>   Local Mbed TLS 3.6.x source tree for offline builds
  --openssl-prefix <d>  OpenSSL prefix for macOS OpenSSL builds
  --xcframework         Package built slices into FlashLinkClientCore.xcframework (requires Xcode)
  --run-core-tests      Build and run engines/client-core/tests on host macOS
  --direct-clang        Force direct clang build without CMake
  -h, --help            Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --target)
            TARGETS+=("$2")
            shift 2
            ;;
        --crypto)
            CRYPTO_BACKEND="$2"
            shift 2
            ;;
        --config)
            BUILD_TYPE="$2"
            shift 2
            ;;
        --output)
            OUTPUT_DIR="$2"
            shift 2
            ;;
        --mbedtls-dir)
            MBEDTLS_DIR="$2"
            shift 2
            ;;
        --openssl-prefix)
            OPENSSL_PREFIX="$2"
            shift 2
            ;;
        --xcframework)
            MAKE_XCFRAMEWORK=1
            shift
            ;;
        --run-core-tests)
            RUN_CORE_TESTS=1
            shift
            ;;
        --direct-clang)
            FORCE_DIRECT_CLANG=1
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "Unknown option: $1" >&2
            usage >&2
            exit 2
            ;;
    esac
done

if [[ ${#TARGETS[@]} -eq 0 ]]; then
    TARGETS=("host")
fi

# Expand aliases
EXPANDED_TARGETS=()
for t in "${TARGETS[@]}"; do
    case "$t" in
        host)
            EXPANDED_TARGETS+=("macos-${HOST_ARCH}")
            ;;
        all-apple)
            EXPANDED_TARGETS+=("macos-arm64" "macos-x86_64" "ios-arm64" "ios-sim-arm64" "ios-sim-x86_64")
            ;;
        macos-arm64|macos-x86_64|ios-arm64|ios-sim-arm64|ios-sim-x86_64)
            EXPANDED_TARGETS+=("$t")
            ;;
        *)
            echo "Unsupported target: $t" >&2
            exit 2
            ;;
    esac
done

detect_openssl_prefix() {
    if [[ -n "$OPENSSL_PREFIX" && -d "$OPENSSL_PREFIX/include/openssl" ]]; then
        echo "$OPENSSL_PREFIX"
        return 0
    fi
    local candidates=(
        "/opt/homebrew/opt/openssl@3"
        "/opt/homebrew/opt/openssl@4"
        "/opt/homebrew/opt/openssl"
        "/usr/local/opt/openssl@3"
        "/usr/local/opt/openssl"
    )
    for c in "${candidates[@]}"; do
        if [[ -d "$c/include/openssl" && -f "$c/lib/libcrypto.a" ]]; then
            echo "$c"
            return 0
        fi
    done
    return 1
}

sdk_for_target() {
    local target="$1"
    case "$target" in
        macos-*)
            xcrun --sdk macosx --show-sdk-path 2>/dev/null || xcrun --show-sdk-path
            ;;
        ios-arm64)
            xcrun --sdk iphoneos --show-sdk-path
            ;;
        ios-sim-*)
            xcrun --sdk iphonesimulator --show-sdk-path
            ;;
    esac
}

arch_for_target() {
    case "$1" in
        *-arm64) echo "arm64" ;;
        *-x86_64) echo "x86_64" ;;
    esac
}

min_version_flag_for_target() {
    case "$1" in
        macos-*) echo "-mmacosx-version-min=${MACOS_DEPLOYMENT_TARGET}" ;;
        ios-arm64) echo "-miphoneos-version-min=${IOS_DEPLOYMENT_TARGET}" ;;
        ios-sim-*) echo "-mios-simulator-version-min=${IOS_DEPLOYMENT_TARGET}" ;;
    esac
}

cmake_sysname_for_target() {
    case "$1" in
        macos-*) echo "Darwin" ;;
        ios-*) echo "iOS" ;;
    esac
}

resolve_crypto_for_target() {
    local target="$1"
    if [[ "$CRYPTO_BACKEND" != "auto" ]]; then
        if [[ "$CRYPTO_BACKEND" == "openssl" && "$target" == ios-* ]]; then
            echo "Error: --crypto openssl is not supported for iOS targets; use --crypto mbedtls." >&2
            exit 1
        fi
        echo "$CRYPTO_BACKEND"
        return 0
    fi

    if [[ "$target" == ios-* ]]; then
        echo "mbedtls"
        return 0
    fi

    if command -v cmake >/dev/null 2>&1 && [[ "$FORCE_DIRECT_CLANG" -eq 0 ]]; then
        echo "mbedtls"
    elif [[ -n "$MBEDTLS_DIR" && -d "$MBEDTLS_DIR/library" ]]; then
        echo "mbedtls"
    elif detect_openssl_prefix >/dev/null 2>&1; then
        echo "openssl"
    else
        echo "mbedtls"
    fi
}

collect_base_licenses() {
    local lic_dir="$OUTPUT_DIR/licenses"
    mkdir -p "$lic_dir"
    cp "$CLIENT_CORE_DIR/LICENSE.txt" "$lic_dir/moonlight-common-c.txt"
    cp "$CLIENT_CORE_DIR/enet/LICENSE" "$lic_dir/enet.txt"
    cp "$CLIENT_CORE_DIR/reedsolomon/LICENSE" "$lic_dir/reedsolomon.txt"
    cp "$CLIENT_CORE_DIR/UPSTREAM.md" "$lic_dir/client-core-UPSTREAM.md"
}

build_target_with_cmake() {
    local target="$1"
    local crypto="$2"
    local arch sdk sysname min_ver
    arch="$(arch_for_target "$target")"
    sdk="$(sdk_for_target "$target")"
    sysname="$(cmake_sysname_for_target "$target")"

    local build_dir="$REPO_ROOT/target/apple-player/cmake-${target}-${crypto}"
    local out_slice_dir="$OUTPUT_DIR/$target"
    mkdir -p "$build_dir" "$out_slice_dir"

    local cmake_args=(
        -S "$PLAYER_DIR/cmake"
        -B "$build_dir"
        -DCMAKE_BUILD_TYPE="$BUILD_TYPE"
        -DCMAKE_SYSTEM_NAME="$sysname"
        -DCMAKE_OSX_SYSROOT="$sdk"
        -DCMAKE_OSX_ARCHITECTURES="$arch"
    )

    if [[ "$target" == macos-* ]]; then
        cmake_args+=(-DCMAKE_OSX_DEPLOYMENT_TARGET="$MACOS_DEPLOYMENT_TARGET")
    else
        cmake_args+=(
            -DCMAKE_OSX_DEPLOYMENT_TARGET="$IOS_DEPLOYMENT_TARGET"
            -DCMAKE_TRY_COMPILE_TARGET_TYPE=STATIC_LIBRARY
            -DCMAKE_XCODE_ATTRIBUTE_CODE_SIGNING_ALLOWED=NO
        )
    fi

    if [[ "$crypto" == "mbedtls" ]]; then
        cmake_args+=(-DFLASHLINK_APPLE_USE_MBEDTLS=ON)
        if [[ -n "$MBEDTLS_DIR" ]]; then
            cmake_args+=(-DFLASHLINK_MBEDTLS_DIR="$MBEDTLS_DIR")
        fi
    else
        local openssl_dir
        openssl_dir="$(detect_openssl_prefix)"
        cmake_args+=(
            -DFLASHLINK_APPLE_USE_MBEDTLS=OFF
            -DOPENSSL_ROOT_DIR="$openssl_dir"
            -DOPENSSL_USE_STATIC_LIBS=ON
        )
    fi

    echo "[apple-player] CMake configure ($target, crypto=$crypto, sdk=$sdk)"
    cmake "${cmake_args[@]}"

    echo "[apple-player] CMake build ($target)"
    cmake --build "$build_dir" --target flashlink-client-core --parallel "$(sysctl -n hw.ncpu 2>/dev/null || echo 4)"

    local core_lib="$build_dir/client-core/libflashlink-client-core.a"
    local enet_lib="$build_dir/client-core/enet/libenet.a"
    local merge_inputs=("$core_lib" "$enet_lib")

    if [[ "$crypto" == "mbedtls" ]]; then
        local mbedcrypto_lib
        mbedcrypto_lib="$(find "$build_dir" -name 'libmbedcrypto.a' | head -n 1)"
        if [[ -z "$mbedcrypto_lib" ]]; then
            echo "Error: libmbedcrypto.a not found under $build_dir" >&2
            exit 1
        fi
        merge_inputs+=("$mbedcrypto_lib")
    else
        local openssl_dir
        openssl_dir="$(detect_openssl_prefix)"
        merge_inputs+=("$openssl_dir/lib/libcrypto.a")
    fi

    libtool -static -o "$out_slice_dir/libflashlink-client-core-all.a" "${merge_inputs[@]}"
    collect_base_licenses
    if [[ -d "$build_dir/player-licenses" ]]; then
        cp -f "$build_dir/player-licenses/"* "$OUTPUT_DIR/licenses/"
    fi
    echo "[apple-player] Built $out_slice_dir/libflashlink-client-core-all.a"
}

build_target_direct_clang() {
    local target="$1"
    local crypto="$2"
    local arch sdk min_flag
    arch="$(arch_for_target "$target")"
    sdk="$(sdk_for_target "$target")"
    min_flag="$(min_version_flag_for_target "$target")"

    local obj_dir="$REPO_ROOT/target/apple-player/obj-${target}-${crypto}"
    local out_slice_dir="$OUTPUT_DIR/$target"
    rm -rf "$obj_dir"
    mkdir -p "$obj_dir/enet" "$obj_dir/core" "$out_slice_dir"

    local opt_flag="-O2"
    local def_flags=("-DHAS_SOCKLEN_T" "-DNDEBUG")
    if [[ "$BUILD_TYPE" == "Debug" ]]; then
        opt_flag="-O0"
        def_flags=("-DHAS_SOCKLEN_T" "-DLC_DEBUG" "-g")
    fi

    local common_flags=(
        -std=c11 "$opt_flag" -fPIC
        -arch "$arch"
        -isysroot "$sdk"
        "$min_flag"
    )

    echo "[apple-player] Direct clang compile ($target, crypto=$crypto, sdk=$sdk)"

    for f in "$CLIENT_CORE_DIR"/enet/*.c; do
        clang -c "${common_flags[@]}" \
            -DHAS_FCNTL=1 -DHAS_IOCTL=1 -DHAS_POLL=1 \
            -DHAS_GETADDRINFO=1 -DHAS_GETNAMEINFO=1 \
            -DHAS_INET_PTON=1 -DHAS_INET_NTOP=1 \
            -DHAS_MSGHDR_FLAGS=1 -DHAS_SOCKLEN_T=1 \
            -I"$CLIENT_CORE_DIR/enet/include" -Wno-error \
            "$f" -o "$obj_dir/enet/$(basename "$f" .c).o"
    done

    local crypto_inc_flags=()
    local crypto_libs=()

    if [[ "$crypto" == "openssl" ]]; then
        local openssl_dir
        openssl_dir="$(detect_openssl_prefix)" || {
            echo "Error: OpenSSL not found. Install via Homebrew or pass --openssl-prefix / --crypto mbedtls." >&2
            exit 1
        }
        crypto_inc_flags=(-isystem "$openssl_dir/include")
        crypto_libs=("$openssl_dir/lib/libcrypto.a")
        if [[ -f "$openssl_dir/LICENSE.txt" ]]; then
            mkdir -p "$OUTPUT_DIR/licenses"
            cp "$openssl_dir/LICENSE.txt" "$OUTPUT_DIR/licenses/openssl.txt"
        fi
    else
        if [[ -z "$MBEDTLS_DIR" || ! -d "$MBEDTLS_DIR/library" ]]; then
            echo "Error: direct clang mode with --crypto mbedtls requires --mbedtls-dir <path> (or install cmake to fetch Mbed TLS 3.6.8 automatically)." >&2
            exit 1
        fi
        mkdir -p "$obj_dir/mbedtls"
        for f in "$MBEDTLS_DIR"/library/*.c; do
            clang -c "${common_flags[@]}" \
                -I"$MBEDTLS_DIR/include" -I"$MBEDTLS_DIR/library" \
                "$f" -o "$obj_dir/mbedtls/$(basename "$f" .c).o"
        done
        libtool -static -o "$obj_dir/libmbedcrypto.a" "$obj_dir"/mbedtls/*.o
        crypto_inc_flags=(-DUSE_MBEDTLS -isystem "$MBEDTLS_DIR/include")
        crypto_libs=("$obj_dir/libmbedcrypto.a")
        if [[ -f "$MBEDTLS_DIR/LICENSE" ]]; then
            mkdir -p "$OUTPUT_DIR/licenses"
            cp "$MBEDTLS_DIR/LICENSE" "$OUTPUT_DIR/licenses/mbedtls.txt"
        fi
    fi

    for f in "$CLIENT_CORE_DIR"/src/*.c "$CLIENT_CORE_DIR/reedsolomon/rs.c"; do
        clang -c "${common_flags[@]}" "${def_flags[@]}" \
            -Wall -Wextra -Wno-unused-parameter -Werror \
            -I"$CLIENT_CORE_DIR/src" \
            -I"$CLIENT_CORE_DIR/reedsolomon" \
            -isystem "$CLIENT_CORE_DIR/enet/include" \
            "${crypto_inc_flags[@]}" \
            "$f" -o "$obj_dir/core/$(basename "$f" .c).o"
    done

    libtool -static -o "$out_slice_dir/libflashlink-client-core-all.a" \
        "$obj_dir"/core/*.o "$obj_dir"/enet/*.o "${crypto_libs[@]}"
    collect_base_licenses
    echo "[apple-player] Built $out_slice_dir/libflashlink-client-core-all.a"
}

run_host_client_core_tests() {
    local host_target="macos-${HOST_ARCH}"
    local crypto
    crypto="$(resolve_crypto_for_target "$host_target")"
    local sdk
    sdk="$(sdk_for_target "$host_target")"
    local lib_path="$OUTPUT_DIR/$host_target/libflashlink-client-core-all.a"
    local bin_dir="$REPO_ROOT/target/apple-player/core-tests"
    mkdir -p "$bin_dir"

    local extra_inc=()
    if [[ "$crypto" == "openssl" ]]; then
        local openssl_dir
        openssl_dir="$(detect_openssl_prefix)"
        extra_inc=(-isystem "$openssl_dir/include")
    else
        local mbedtls_root="$MBEDTLS_DIR"
        if [[ -z "$mbedtls_root" ]]; then
            local fetched_dir="$REPO_ROOT/target/apple-player/cmake-${host_target}-mbedtls/_deps/mbedtls-src"
            if [[ -d "$fetched_dir/include" ]]; then
                mbedtls_root="$fetched_dir"
            fi
        fi
        if [[ -n "$mbedtls_root" && -d "$mbedtls_root/include" ]]; then
            extra_inc=(-DUSE_MBEDTLS -isystem "$mbedtls_root/include")
        else
            echo "Error: cannot locate Mbed TLS headers for running client-core tests." >&2
            exit 1
        fi
    fi

    echo "[apple-player] Running engines/client-core/tests against $lib_path"
    for t in control rtsp video video_queue connection audio; do
        clang -std=c11 -O2 -arch "$HOST_ARCH" -isysroot "$sdk" \
            -DHAS_SOCKLEN_T -DNDEBUG \
            -I"$CLIENT_CORE_DIR/src" \
            -I"$CLIENT_CORE_DIR/reedsolomon" \
            -isystem "$CLIENT_CORE_DIR/enet/include" \
            "${extra_inc[@]}" \
            "$CLIENT_CORE_DIR/tests/test_${t}.c" \
            "$lib_path" -lpthread \
            -o "$bin_dir/test-${t}"
        "$bin_dir/test-${t}"
        echo "  PASS client-core-${t}"
    done
}

package_xcframework() {
    if ! command -v xcodebuild >/dev/null 2>&1; then
        echo "Error: xcodebuild is required to create an XCFramework. Install full Xcode.app." >&2
        exit 1
    fi

    local xcfw="$OUTPUT_DIR/FlashLinkClientCore.xcframework"
    local headers_dir="$OUTPUT_DIR/xcframework-headers"
    rm -rf "$xcfw" "$headers_dir"
    mkdir -p "$headers_dir"
    cp "$CLIENT_CORE_DIR/src/Limelight.h" "$headers_dir/Limelight.h"
    cat > "$headers_dir/module.modulemap" <<'EOF'
module FlashLinkClientCoreBinary {
    header "Limelight.h"
    export *
}
EOF

    local args=()
    # Merge universal macOS slice if both architectures exist
    if [[ -f "$OUTPUT_DIR/macos-arm64/libflashlink-client-core-all.a" && -f "$OUTPUT_DIR/macos-x86_64/libflashlink-client-core-all.a" ]]; then
        mkdir -p "$OUTPUT_DIR/macos-universal"
        lipo -create \
            "$OUTPUT_DIR/macos-arm64/libflashlink-client-core-all.a" \
            "$OUTPUT_DIR/macos-x86_64/libflashlink-client-core-all.a" \
            -output "$OUTPUT_DIR/macos-universal/libflashlink-client-core-all.a"
        args+=(-library "$OUTPUT_DIR/macos-universal/libflashlink-client-core-all.a" -headers "$headers_dir")
    elif [[ -f "$OUTPUT_DIR/macos-arm64/libflashlink-client-core-all.a" ]]; then
        args+=(-library "$OUTPUT_DIR/macos-arm64/libflashlink-client-core-all.a" -headers "$headers_dir")
    elif [[ -f "$OUTPUT_DIR/macos-x86_64/libflashlink-client-core-all.a" ]]; then
        args+=(-library "$OUTPUT_DIR/macos-x86_64/libflashlink-client-core-all.a" -headers "$headers_dir")
    fi

    if [[ -f "$OUTPUT_DIR/ios-arm64/libflashlink-client-core-all.a" ]]; then
        args+=(-library "$OUTPUT_DIR/ios-arm64/libflashlink-client-core-all.a" -headers "$headers_dir")
    fi

    if [[ -f "$OUTPUT_DIR/ios-sim-arm64/libflashlink-client-core-all.a" && -f "$OUTPUT_DIR/ios-sim-x86_64/libflashlink-client-core-all.a" ]]; then
        mkdir -p "$OUTPUT_DIR/ios-sim-universal"
        lipo -create \
            "$OUTPUT_DIR/ios-sim-arm64/libflashlink-client-core-all.a" \
            "$OUTPUT_DIR/ios-sim-x86_64/libflashlink-client-core-all.a" \
            -output "$OUTPUT_DIR/ios-sim-universal/libflashlink-client-core-all.a"
        args+=(-library "$OUTPUT_DIR/ios-sim-universal/libflashlink-client-core-all.a" -headers "$headers_dir")
    elif [[ -f "$OUTPUT_DIR/ios-sim-arm64/libflashlink-client-core-all.a" ]]; then
        args+=(-library "$OUTPUT_DIR/ios-sim-arm64/libflashlink-client-core-all.a" -headers "$headers_dir")
    elif [[ -f "$OUTPUT_DIR/ios-sim-x86_64/libflashlink-client-core-all.a" ]]; then
        args+=(-library "$OUTPUT_DIR/ios-sim-x86_64/libflashlink-client-core-all.a" -headers "$headers_dir")
    fi

    if [[ ${#args[@]} -eq 0 ]]; then
        echo "Error: no built libraries found under $OUTPUT_DIR" >&2
        exit 1
    fi

    xcodebuild -create-xcframework "${args[@]}" -output "$xcfw"
    echo "[apple-player] Created $xcfw"

    local spm_stage_dir="$PLAYER_DIR/.prebuilt"
    local spm_xcfw="$spm_stage_dir/FlashLinkClientCore.xcframework"
    mkdir -p "$spm_stage_dir"
    rm -rf "$spm_xcfw"
    cp -R "$xcfw" "$spm_xcfw"
    echo "[apple-player] Staged XCFramework for SwiftPM at $spm_xcfw"
}

for target in "${EXPANDED_TARGETS[@]}"; do
    crypto="$(resolve_crypto_for_target "$target")"
    if command -v cmake >/dev/null 2>&1 && [[ "$FORCE_DIRECT_CLANG" -eq 0 ]]; then
        build_target_with_cmake "$target" "$crypto"
    else
        build_target_direct_clang "$target" "$crypto"
    fi
done

if [[ "$RUN_CORE_TESTS" -eq 1 ]]; then
    run_host_client_core_tests
fi

if [[ "$MAKE_XCFRAMEWORK" -eq 1 ]]; then
    package_xcframework
fi
