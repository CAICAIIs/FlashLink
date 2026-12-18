#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Build the shared engine. Windows packaging calls this from build-engine.sh.
set -euo pipefail

src=$(cd "$(dirname "$0")" && pwd)
build=${1:-"$src/../../target/host-baseline"}
args=("-DFLASHLINK_ENGINE_BUILD_ID=${FLASHLINK_ENGINE_BUILD_ID:-local}"
      "-DFLASHLINK_MANAGEMENT_TEST=OFF")
targets=(sunshine)
case "$(uname -s)" in
    MINGW*|MSYS*)
        [[ ${MSYSTEM:-} == UCRT64 ]] || { echo "Use the MSYS2 UCRT64 shell" >&2; exit 1; }
        targets+=(sunshinesvc)
        ;;
    Darwin)
        prefix=$(brew --prefix)
        ssl=$(brew --prefix openssl@3)
        export PKG_CONFIG_PATH="$ssl/lib/pkgconfig:${PKG_CONFIG_PATH:-}"
        args+=("-DCMAKE_OSX_DEPLOYMENT_TARGET=14.2"
               "-DCMAKE_PREFIX_PATH=$prefix;$ssl"
               "-DOPENSSL_ROOT_DIR=$ssl" "-DOpus_ROOT_DIR=$(brew --prefix opus)"
               "-DCMAKE_INSTALL_PREFIX=$build")
        ;;
    *) echo "Use macOS or the MSYS2 UCRT64 shell" >&2; exit 1 ;;
esac

export SOURCE_DATE_EPOCH=1789428973
cmake -S "$src" -B "$build" -G Ninja -DCMAKE_BUILD_TYPE=Release "${args[@]}"
cmake --build "$build" --target "${targets[@]}" --parallel "${CMAKE_BUILD_PARALLEL_LEVEL:-4}"
if [[ ${MSYSTEM:-} == UCRT64 ]]; then
    test -s "$build/sunshine.exe"
    test -s "$build/tools/sunshinesvc.exe"
else
    test -x "$build/sunshine"
fi
