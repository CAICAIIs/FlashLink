#!/usr/bin/env bash
# Build the CLI host without installing anything into /Applications or Homebrew.
set -euo pipefail
[[ $(uname -s) == Darwin ]] || { echo 'Use macOS 14.2 or later' >&2; exit 1; }
root=$(cd "$(dirname "$0")/../.." && pwd)
work=${1:-"$root/target/host-macos"}
mkdir -p "$work"
work=$(cd "$work" && pwd)
build="$work/cmake-build"
stage="$work/engine"
manifest="$root/crates/host-macos/engine_manifest.py"

FLASHLINK_ENGINE_BUILD_ID=$(python3 "$manifest" prepare)
export FLASHLINK_ENGINE_BUILD_ID
bash "$root/engines/host/build.sh" "$build"
# Keep Ninja's output intact. Sign after stripping, before hashing the staged binary.
mkdir -p "$stage/assets"
tmp=$(mktemp "$stage/.FlashLinkStream.XXXXXX")
trap 'rm -f "$tmp"' EXIT
strip -S -x -o "$tmp" "$build/sunshine"
chmod 755 "$tmp"
codesign --force --sign - --identifier io.github.ricardomin.flashlink.host "$tmp"
codesign --verify --strict "$tmp"
mv -f "$tmp" "$stage/FlashLinkStream"
cp "$root/engines/host/src_assets/common/assets/"{box,desktop}.png "$stage/assets/"
cp "$root/engines/host/LICENSE" "$stage/Sunshine-LICENSE"
cp "$root/engines/host/NOTICE" "$stage/NOTICE"
python3 "$manifest" record "$stage"
