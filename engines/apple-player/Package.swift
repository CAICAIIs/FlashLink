// swift-tools-version: 5.9
// SPDX-License-Identifier: GPL-3.0-only

import Foundation
import PackageDescription

let packageDir = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
let repoRoot = packageDir.deletingLastPathComponent().deletingLastPathComponent()
let clientCoreSrcDir = repoRoot.appendingPathComponent("engines/client-core/src").path

// Preferred cross-platform path: XCFramework built by `scripts/build-client-core.sh --xcframework`
// and staged at `engines/apple-player/.prebuilt/FlashLinkClientCore.xcframework`.
// SwiftPM / Xcode automatically selects the exact slice for macOS, iOS device, and iOS Simulator
// without relying on host architecture macros or environment variables.
let stagedXCFrameworkRelPath = ".prebuilt/FlashLinkClientCore.xcframework"
let stagedXCFrameworkAbsPath = packageDir.appendingPathComponent(stagedXCFrameworkRelPath).path
let useXCFramework = FileManager.default.fileExists(atPath: stagedXCFrameworkAbsPath)

// Fallback for macOS-only local builds without Xcode (CommandLineTools only):
// Scoped strictly to `.when(platforms: [.macOS])` so iOS device/simulator builds can NEVER
// accidentally link a macOS static archive.
func macOSFallbackLibDir() -> String {
    if let envDir = ProcessInfo.processInfo.environment["FLASHLINK_APPLE_MACOS_CLIENT_CORE_LIB_DIR"],
       !envDir.isEmpty {
        return envDir
    }
    if let envDir = ProcessInfo.processInfo.environment["FLASHLINK_APPLE_CLIENT_CORE_LIB_DIR"],
       !envDir.isEmpty {
        return envDir
    }
    #if arch(arm64)
    let macSlice = "macos-arm64"
    #else
    let macSlice = "macos-x86_64"
    #endif
    return repoRoot
        .appendingPathComponent("target/apple-player/prebuilt")
        .appendingPathComponent(macSlice)
        .path
}

var targets: [Target] = []
var cBridgeDeps: [Target.Dependency] = []
var cBridgeCSettings: [CSetting] = []
var cBridgeLinkerSettings: [LinkerSetting] = [
    // Required by the statically merged Rust flashlink-client core (ring / getrandom on Apple platforms).
    .linkedFramework("Security"),
]

if useXCFramework {
    targets.append(
        .binaryTarget(
            name: "FlashLinkClientCoreBinary",
            path: stagedXCFrameworkRelPath
        )
    )
    cBridgeDeps.append("FlashLinkClientCoreBinary")
} else {
    let stagedIncludeDir = repoRoot
        .appendingPathComponent("target/apple-player/prebuilt/include")
        .path
    cBridgeCSettings.append(
        .unsafeFlags(["-I", clientCoreSrcDir, "-I", stagedIncludeDir])
    )
    cBridgeLinkerSettings.append(
        .unsafeFlags(["-L", macOSFallbackLibDir()], .when(platforms: [.macOS]))
    )
    cBridgeLinkerSettings.append(
        .linkedLibrary("flashlink-client-core-all", .when(platforms: [.macOS]))
    )
    if let iosLibDir = ProcessInfo.processInfo.environment["FLASHLINK_APPLE_IOS_CLIENT_CORE_LIB_DIR"],
       !iosLibDir.isEmpty {
        cBridgeLinkerSettings.append(
            .unsafeFlags(["-L", iosLibDir], .when(platforms: [.iOS]))
        )
        cBridgeLinkerSettings.append(
            .linkedLibrary("flashlink-client-core-all", .when(platforms: [.iOS]))
        )
    }
}

targets.append(contentsOf: [
    .target(
        name: "CFlashLinkClientCore",
        dependencies: cBridgeDeps,
        path: "Sources/CFlashLinkClientCore",
        publicHeadersPath: "include",
        cSettings: cBridgeCSettings,
        linkerSettings: cBridgeLinkerSettings
    ),
    .target(
        name: "FlashLinkApplePlayer",
        dependencies: ["CFlashLinkClientCore"],
        path: "Sources/FlashLinkApplePlayer"
    ),
    .executableTarget(
        name: "FlashLinkApplePlayerDemo",
        dependencies: ["FlashLinkApplePlayer", "CFlashLinkClientCore"],
        path: "Sources/FlashLinkApplePlayerDemo"
    ),
    .testTarget(
        name: "FlashLinkApplePlayerTests",
        dependencies: ["FlashLinkApplePlayer", "CFlashLinkClientCore"],
        path: "Tests/FlashLinkApplePlayerTests"
    ),
])

let package = Package(
    name: "FlashLinkApplePlayer",
    platforms: [
        .iOS(.v16),
        .macOS(.v13),
    ],
    products: [
        .library(
            name: "FlashLinkApplePlayer",
            targets: ["FlashLinkApplePlayer"]
        ),
        .executable(
            name: "FlashLinkApplePlayerDemo",
            targets: ["FlashLinkApplePlayerDemo"]
        ),
    ],
    targets: targets
)
