"""Explicit inputs shared by the Windows portable, embedded and service runtimes."""

import hashlib
import json
from typing import NamedTuple


# Include shader headers too. Do not copy an entire directory from a build machine.
SHADERS = (
    "convert_yuv420_packed_uv_type0_ps.hlsl",
    "convert_yuv420_packed_uv_type0_ps_linear.hlsl",
    "convert_yuv420_packed_uv_type0_ps_perceptual_quantizer.hlsl",
    "convert_yuv420_packed_uv_type0_vs.hlsl",
    "convert_yuv420_packed_uv_type0s_ps.hlsl",
    "convert_yuv420_packed_uv_type0s_ps_linear.hlsl",
    "convert_yuv420_packed_uv_type0s_ps_perceptual_quantizer.hlsl",
    "convert_yuv420_packed_uv_type0s_vs.hlsl",
    "convert_yuv420_planar_y_ps.hlsl",
    "convert_yuv420_planar_y_ps_linear.hlsl",
    "convert_yuv420_planar_y_ps_perceptual_quantizer.hlsl",
    "convert_yuv420_planar_y_vs.hlsl",
    "convert_yuv444_packed_ayuv_ps.hlsl",
    "convert_yuv444_packed_ayuv_ps_linear.hlsl",
    "convert_yuv444_packed_vs.hlsl",
    "convert_yuv444_packed_y410_ps.hlsl",
    "convert_yuv444_packed_y410_ps_linear.hlsl",
    "convert_yuv444_packed_y410_ps_perceptual_quantizer.hlsl",
    "convert_yuv444_planar_ps.hlsl",
    "convert_yuv444_planar_ps_linear.hlsl",
    "convert_yuv444_planar_ps_perceptual_quantizer.hlsl",
    "convert_yuv444_planar_vs.hlsl",
    "cursor_ps.hlsl",
    "cursor_ps_normalize_white.hlsl",
    "cursor_vs.hlsl",
    "include/base_vs.hlsl",
    "include/base_vs_types.hlsl",
    "include/common.hlsl",
    "include/convert_base.hlsl",
    "include/convert_linear_base.hlsl",
    "include/convert_perceptual_quantizer_base.hlsl",
    "include/convert_yuv420_packed_uv_ps_base.hlsl",
    "include/convert_yuv420_planar_y_ps_base.hlsl",
    "include/convert_yuv444_ps_base.hlsl",
)


class Source(NamedTuple):
    path: str
    purpose: str
    license: str = "LICENSE"


ASSETS = {
    "assets/apps.json": Source("crates/host-windows/assets/desktop-apps.json", "Managed desktop entry"),
    **{f"assets/{name}.png": Source(f"engines/host/src_assets/common/assets/{name}.png",
                                   "Application artwork", "licenses/Sunshine-LICENSE")
       for name in ("box", "desktop")},
    **{f"assets/shaders/directx/{name}": Source(f"engines/host/src_assets/windows/assets/shaders/directx/{name}",
                                               "Direct3D video conversion and cursor", "licenses/Sunshine-LICENSE")
       for name in SHADERS},
}
ENGINE = "FlashLinkStream.exe"
RUNNER = "tools/sunshinesvc.exe"
MSI = "tools/flashlink-stream-runtime.msi"
MANIFEST = "flashlink-engine.json"
LEGACY = "sunshine.exe"
BRIDGE = "wan_bridge.exe"
SOURCES = {
    **ASSETS,
    ENGINE: Source("engines/host/src", "Host engine", "licenses/host/UPSTREAM.md"),
    RUNNER: Source("engines/host/tools", "Windows service", "licenses/host/UPSTREAM.md"),
    MANIFEST: Source("crates/host-windows/engine_manifest.py", "Native build identity"),
    BRIDGE: Source("tools/wan-probe/native", "WAN transport", "licenses/wan/"),
    "flashlink-player.exe": Source("tools/win-player", "Windows client", "licenses/player/"),
    MSI: Source("crates/host-windows/service_runtime.py", "Private machine runtime"),
}


def read_asset(root, name):
    path = root / name
    if path.is_symlink() or not path.is_file() or not path.stat().st_size:
        raise ValueError(f"Missing, empty or linked runtime input: {name}")
    return path.read_bytes()


def collect(root, record, binaries, wan, player):
    """Use the bytes verified by engine_manifest, not a second read of the executables."""
    files = {name: read_asset(root, source.path) for name, source in ASSETS.items()}
    files.update({
        ENGINE: binaries["sunshine.exe"],
        RUNNER: binaries["sunshinesvc.exe"],
        MANIFEST: (json.dumps(record, indent=2, sort_keys=True) + "\n").encode(),
        "flashlink-player.exe": player,
    })
    if wan is not None:
        files[BRIDGE] = wan
    return files


def asset_manifest(files):
    # Only pin files shared by both the user and the machine runtime at this path.
    # Programs and the MSI have their own role-specific hashes.
    hashes = {name: hashlib.sha256(files[name]).hexdigest() for name in (*ASSETS, MANIFEST)}
    return json.dumps(hashes, sort_keys=True, separators=(",", ":"))


def inventory(files, launcher, service):
    """Ship the inventory in licenses/ so the single-file notices carry it too."""
    def entry(source, data):
        return dict(source=source.path, purpose=source.purpose, license=source.license,
                    sha256=hashlib.sha256(data).hexdigest(), bytes=len(data))

    entries = {name: entry(SOURCES[name], data) for name, data in files.items()}
    config = Source("crates/host-windows/assets/machine-stream.conf", "Service defaults")
    legacy = Source("crates/host-windows/src/bin/portable-launcher.rs", "Portable updater compatibility")
    record = {"schema": 1, "Sunshine/": entries, "portable_only": {LEGACY: entry(legacy, launcher)},
              "service": {name: entry(config, data) if name == "machine-stream.conf"
                          else {"same_as": ENGINE if name == LEGACY else name}
                          for name, data in service.items()}}
    return json.dumps(record, indent=2, sort_keys=True) + "\n"
