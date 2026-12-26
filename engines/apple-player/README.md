# FlashLink Apple 共享原生串流播放器（PR 1 + PR 2 + PR 3）

本目录实现 [Issue #147](https://github.com/RicardoMin/FlashLink/issues/147) 的共享 Apple 原生串流播放器 Swift Package（`FlashLinkApplePlayer`），面向 **iOS 16+、iPadOS 16+ 和 macOS 13+**，直接复用仓库内 [engines/client-core](../client-core/README.md) 及其配套 ENet 与单一头文件 `Limelight.h`，不向 Flutter 或 Rust 业务层传递每帧媒体数据。

## 模块边界（PR 1 + PR 2 + PR 3）

| 组件 | 职责 |
| --- | --- |
| `CFlashLinkClientCore` | 薄 C 桥接层：包含 `engines/client-core/src/Limelight.h`、`libopus` 以及与 `crates/client/include/flashlink_client.h` 逐字节同步的 `FlashLinkRustClient.h`，安全转发连接/视频/音频 C 回调、无锁 SPSC 音频环缓、输入发送函数与统一 Rust 控制端核心 C11 ABI |
| `FlashLinkApplePlayer` | 共享核心：单活动会话门禁、尝试编号（`attemptId`）过滤、`LiInterruptConnection` / 串行 `LiStopConnection` 生命周期、VideoToolbox H.264/HEVC 硬解、`AVSampleBufferDisplayLayer` 呈现、Opus 解码与 `AVAudioEngine` 音频输出、视频显示矩形坐标映射与失焦复位、前后台挂起/恢复（请求新 IDR）、资源归零诊断，以及接入 `#146` 统一 Rust 控制端核心的 `AppleRustClientCore`、`AppleClientSession` 与 `ApplePlayerSessionAdapter` |
| `FlashLinkApplePlayerDemo` | 最小测试入口（macOS CLI + 可选预览窗口），支持 `--self-test` 离线 H.264 自检、`--stress-test` 10 轮中断与释放压测，或传入已授权会话参数直连 Windows 主机 |
| `AppleStreamPlayerTestView` | 跨 iOS / iPadOS / macOS 的 SwiftUI 测试视图，集成触控/键鼠输入映射、前后台生命周期衔接、音频静音控制与实时诊断浮层 |

> 后续迭代：macOS 复用与 `#142` 差异评估（PR 4）。

## 目标架构、依赖与许可矩阵

| 平台切片 | 架构 | 最低系统 | 加密后端（`client-core`） | 音频解码（PR 2） | Rust 控制端核心（`#146`） | 工具链要求 |
| --- | --- | --- | --- | --- | --- | --- |
| iOS / iPadOS 真机 (`ios-arm64`) | `arm64` | iOS 16.0 | Mbed TLS 3.6.8（静态链接） | libopus 1.5.2（静态链接） | `aarch64-apple-ios` 静态库（合并进 `libflashlink-client-core-all.a`） | Xcode（`iphoneos` SDK）+ CMake + Rust (`rustup target add aarch64-apple-ios`) |
| iOS / iPadOS 模拟器 (`ios-sim-*`) | `arm64`, `x86_64` | iOS 16.0 | Mbed TLS 3.6.8（静态链接） | libopus 1.5.2（静态链接） | `aarch64-apple-ios-sim` / `x86_64-apple-ios` 静态库 | Xcode（`iphonesimulator` SDK）+ CMake + 对应 Rust target |
| macOS (`macos-*`) | `arm64`, `x86_64` | macOS 13.0 | Mbed TLS 3.6.8（推荐）或本地 OpenSSL（`--crypto openssl`） | libopus 1.5.2（或本地 Homebrew `opus`） | `aarch64-apple-darwin` / `x86_64-apple-darwin` 静态库 | CommandLineTools 或 Xcode + Rust |

### 第三方依赖与许可

| 依赖 | 固定版本 / 来源 | 许可证 | 说明 |
| --- | --- | --- | --- |
| `engines/client-core` (`moonlight-common-c`) | 仓库内源码（见 [UPSTREAM.md](../client-core/UPSTREAM.md)） | GPL-3.0-only | 与 Android / Windows 播放器共用 |
| `engines/client-core/enet` | 配套固定提交（见 [UPSTREAM.md](../client-core/UPSTREAM.md)） | MIT | IPv6 与重传逻辑与核心绑定 |
| `engines/client-core/reedsolomon` | 随核心源码 | 见 `engines/client-core/reedsolomon/LICENSE` | 视频 FEC 纠错 |
| Mbed TLS | `3.6.8` (`82e69999f91126589a28b70dd75b69fbcabe2711`，与 `tools/win-player` 一致) | Apache-2.0 OR GPL-2.0-or-later | Apple 全平台推荐加密后端，构建产物自动收集 `mbedtls.txt` 至 `target/apple-player/prebuilt/licenses/` |
| OpenSSL（仅 macOS 本地开发可选） | Homebrew `openssl@3` / `openssl@4` | Apache-2.0 | 与 GPL-3.0-only 兼容；仅用于无 CMake 时的 macOS 本地快速迭代，不用于 iOS 发布 |
| libopus（PR 2 接入） | `v1.5.2`（与 `tools/win-player` 一致） | BSD-3-Clause | 静态编译接入 Opus 多声道解码 |

## 干净检出后的构建命令

日常 PR 在已有的 `macOS host` 任务中检查构建脚本、Rust C 头文件同步和 Swift 包清单。改动 `crates/client`、`engines/apple-player`、`engines/client-core`、`.gitattributes` 或 [检查流程](../../.github/workflows/development.yml) 时，还会编译本机切片（含 `crates/client` 静态库）、运行 C 和 Swift 测试，并以 iOS 16 为最低部署版本做 Swift 类型检查。

需要验证 XCFramework 打包、iOS 真机与模拟器链接、离线 H.264 自检时，在 GitHub Actions 中选择 `PR checks`，点击 `Run workflow` 并选择待测分支。完整的 `Apple player` 任务只在手动运行时申请独立的 macOS 机器。

### 1. 编译 `engines/client-core` 与打包 XCFramework（并运行 C 核心测试）

在安装完整 Xcode 和 CMake 的 Mac 上，推荐一次构建 macOS、iOS 真机和 iOS 模拟器切片并生成 XCFramework（自动同步到 `engines/apple-player/.prebuilt/FlashLinkClientCore.xcframework`，`Package.swift` 将通过原生 `binaryTarget` 按目标平台自动选择切片，无需手动切换全局目录或环境变量）：

```bash
# 一次构建 macOS + iOS 真机 + iOS 模拟器并打包 XCFramework，同时运行 C 核心测试
engines/apple-player/scripts/build-client-core.sh \
  --target macos-arm64 --target ios-arm64 --target ios-sim-arm64 \
  --crypto mbedtls --xcframework --run-core-tests
```

在仅安装 CommandLineTools（无 Xcode / CMake）的 macOS 上，也可以仅构建本机 macOS 切片：

```bash
engines/apple-player/scripts/build-client-core.sh --target host --run-core-tests
```

构建产物位于 `target/apple-player/prebuilt/<target>/libflashlink-client-core-all.a`，对应许可文件位于 `target/apple-player/prebuilt/licenses/`。支持通过环境变量 `FLASHLINK_MBEDTLS_DIR` 指定离线 Mbed TLS 3.6.x 源码目录。

### 2. 编译与测试 Swift Package（macOS / iOS 16 真机与模拟器）

```bash
# macOS 单元测试
cd engines/apple-player
swift test

# 以 iOS 16 为最低部署目标分别编译 iOS 真机与模拟器（需 Xcode 与已生成的 XCFramework）
xcodebuild build -scheme FlashLinkApplePlayer -destination 'generic/platform=iOS' IPHONEOS_DEPLOYMENT_TARGET=16.0
xcodebuild build -scheme FlashLinkApplePlayer -destination 'generic/platform=iOS Simulator' IPHONEOS_DEPLOYMENT_TARGET=16.0
```

### 3. 运行最小测试入口

#### 离线 H.264 硬解与显示层入队自检（无需 Windows 主机）

使用 VideoToolbox 在本地编码一串真实 H.264 关键帧与 P 帧（含分辨率变化），送入共享播放器管线验证 Annex B 解析、VideoToolbox 解码、无窗口显示层入队与不误报上屏呈现：

```bash
cd engines/apple-player
swift run FlashLinkApplePlayerDemo --self-test
```

> 离线自检使用未挂载到窗口的 `AVSampleBufferDisplayLayer`，只验证解码与入队里程碑（`firstFrameEnqueued`），不会误报 `firstFramePresented`，不能替代真机直连 Windows 的首帧上屏验收。

#### 使用已授权会话参数连接 Windows 主机（局域网首帧验证）

优先传入主机 `/serverinfo` 返回的真实 `appversion`；若缺失，默认回退为 `7.1.431.-1`（与 Windows 端对齐，确保 `engines/client-core` 识别 Sunshine 并协商视频加密）。

```bash
cd engines/apple-player
swift run FlashLinkApplePlayerDemo \
  --address 192.168.1.100 \
  --app-version 7.1.431.-1 \
  --rtsp-url rtsp://192.168.1.100:48010 \
  --rikey 0123456789abcdef0123456789abcdef \
  --rikeyid 1 \
  --width 1920 --height 1080 --fps 60 --bitrate 20000 \
  --codec h264 \
  --attempt-id 1
```

可选参数：`--port-offset <n>`（桥接端口偏移）、`--window`（在 macOS 上弹出原生窗口实时显示画面）、`--timeout <seconds>`。

### 4. 在 iPhone / iPad 真机运行（Xcode）

1. 在装有 Xcode 与 CMake 的 Mac 上构建多平台 XCFramework（会自动同步到 `engines/apple-player/.prebuilt/FlashLinkClientCore.xcframework`）：
   ```bash
   engines/apple-player/scripts/build-client-core.sh \
     --target macos-arm64 --target ios-arm64 --target ios-sim-arm64 \
     --crypto mbedtls --xcframework
   ```
2. 新建或打开 iOS App 工程（iOS 16+），添加本地 Swift Package `engines/apple-player`（无需额外配置环境变量，Xcode 自动从 XCFramework 选择 `ios-arm64` 或 `ios-sim-*` 切片）。
3. 将根视图设为 `AppleStreamPlayerTestView()`，部署到 iPhone / iPad 真机并输入已授权会话参数点击「连接」。

## 首版呈现方案说明（`AVSampleBufferDisplayLayer` vs Metal）

PR 1 默认采用 `AVSampleBufferDisplayLayer`（通过 `AppleVideoPresenting` 协议抽象）：

- **优势**：直接承接 `CVPixelBuffer` 封装的 `CMSampleBuffer`（支持零额外着色器与系统原生合成、自动适配 HDR/色域管理与低实现成本），通过 `kCMSampleAttachmentKey_DisplayImmediately` 降低首帧与实时串流呈现延迟。
- **扩展点**：`AppleVideoPresenting` 仅依赖解码后的 `DecodedVideoFrame`（含 `CVPixelBuffer`、`formatGeneration`、尺寸与呈现时间戳），后续可在同一管线上插入 `MetalVideoPresenter`（`CVMetalTextureCache` + `MTKView`）并基于同一测试流对比呈现延迟、能耗、自定义缩放滤镜与覆盖层需求。
