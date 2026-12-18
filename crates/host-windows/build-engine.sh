#!/usr/bin/env bash
# Stage the Windows host and its service for bundle.py in MSYS2 UCRT64.
set -euo pipefail

[[ ${MSYSTEM:-} == UCRT64 ]] || { echo "Use the MSYS2 UCRT64 shell" >&2; exit 1; }
root=$(cd "$(dirname "$0")/../.." && pwd)
work=${1:-"$root/target/sunshine"}
mkdir -p "$work/engine"
work=$(cd "$work" && pwd)
build="$work/cmake-build"
output="$work/engine"
manifest="$root/crates/host-windows/engine_manifest.py"

export CC=gcc CXX=g++
FLASHLINK_ENGINE_BUILD_ID=$(python "$manifest" prepare "$output")
export FLASHLINK_ENGINE_BUILD_ID
bash "$root/engines/host/build.sh" "$build"

# Leave Ninja's outputs intact for the next incremental build.
strip -o "$output/sunshine.exe" "$build/sunshine.exe"
strip -o "$output/sunshinesvc.exe" "$build/tools/sunshinesvc.exe"
cp "$root/engines/host/LICENSE" "$output/Sunshine-LICENSE"
python "$manifest" record "$output"
