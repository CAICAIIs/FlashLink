#!/usr/bin/env bash
# Build FlashLink's native ICE/DTLS/TURN + libplum WAN bridge for macOS 14.2+.
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)
work=${1:-"$root/target/wan-probe-macos"}
mkdir -p "$work"
work=$(cd "$work" && pwd)

cmake -S "$root/tools/wan-probe/native" -B "$work/build" -G Ninja \
    -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_OSX_DEPLOYMENT_TARGET=14.2
cmake --build "$work/build" --target wan_bridge test_router_mapping --parallel "${CMAKE_BUILD_PARALLEL_LEVEL:-$(sysctl -n hw.ncpu)}"
"$work/build/test_router_mapping"
cp "$work/build/wan_bridge" "$work/wan_bridge"
strip -x "$work/wan_bridge" || true
echo "Built macOS wan_bridge at $work/wan_bridge"
