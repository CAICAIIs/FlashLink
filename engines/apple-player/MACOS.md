# 在 Mac 上验证 Apple 共享播放器

[#147 第四阶段](https://github.com/RicardoMin/FlashLink/issues/147) 复用 `FlashLinkApplePlayer`。Mac 和移动端使用同一套会话生命周期、VideoToolbox 解码、系统显示层和 Opus 音频输出。[AppKit 视图](Sources/FlashLinkApplePlayer/SwiftUI/AppleStreamPlayerView.swift) 处理本地事件和坐标。[Demo 窗口](Sources/FlashLinkApplePlayerDemo/MacPlayerWindow.swift) 管理应用菜单、前后台和退出，供单独验证。接入现有应用时保留应用自己的事件循环。

## 在 Mac 上复现

需要 macOS 13+、CMake 和匹配的 Apple 工具链。先从仓库根目录构建本机切片。装有多个 SDK 时，可在构建前将 `SDKROOT` 设为兼容的 Mac SDK 绝对路径。iOS 仍按目标切片选取 SDK。

```sh
engines/apple-player/scripts/build-client-core.sh --target host --run-core-tests
cd engines/apple-player
swift test
swift run FlashLinkApplePlayerDemo --self-test
swift run FlashLinkApplePlayerDemo --stress-test
swift run FlashLinkApplePlayerDemo --self-test --window --timeout 10
```

最后一条需要已登录的图形桌面和可用的音频输出设备，会短暂打开窗口。测试后端重复发送带递增时间戳的本地 H.264 关键帧和 48 kHz 立体声 Opus 数据。播放器在启动前静音，系统音量保持原样。测试检查以下结果。

- 可见窗口收到 `firstFramePresented`。单独运行 `--self-test` 时显示层未挂载，只应报告 `firstFrameEnqueued`。
- 依次调成 800×360 和 640×480 点。每次都检查显示层大小、视频矩形、中心和左上角的坐标、黑边过滤，并等待入队和呈现计数继续增长。
- 音频回调从环形缓冲区拉取有效 PCM 帧。静音后输出的帧计入 `renderedFrames`，欠载补零、清空和丢弃的帧不计入。
- 自动关窗后收到 `stopped`，资源检查为 `clean=true`，最终输出 `[mac-self-test] PASS`。超时或提前关闭返回非零。模拟后端没有注册真实 C 网络回调。

<details>
<summary>仅有 Command Line Tools 且 SwiftPM 无法启动时，直接构建 Demo</summary>

在 `engines/apple-player` 下运行。先按上面的命令构建本机 C 切片。本次使用 `export SDKROOT=/Library/Developer/CommandLineTools/SDKs/MacOSX26.5.sdk`。下面的命令只构建共享模块与 Demo，单元测试需另行运行。

```sh
set -e
out=../../target/apple-player/mac-demo
core=../../target/apple-player/prebuilt
bridge=Sources/CFlashLinkClientCore
arch_name=$(uname -m)
sdk_path=${SDKROOT:-$(xcrun --sdk macosx --show-sdk-path)}
mkdir -p "$out"
clang -std=c11 -mmacosx-version-min=13.0 -isysroot "$sdk_path" \
  -I "$bridge/include" -I ../client-core/src -I "$core/include" \
  -c "$bridge/FlashLinkClientCoreBridge.c" -o "$out/bridge.o"
swiftc -target "$arch_name-apple-macosx13.0" -sdk "$sdk_path" -I "$bridge/include" \
  -emit-module -emit-module-path "$out/FlashLinkApplePlayer.swiftmodule" \
  -emit-library -static -module-name FlashLinkApplePlayer \
  Sources/FlashLinkApplePlayer/*.swift Sources/FlashLinkApplePlayer/SwiftUI/*.swift \
  -o "$out/libFlashLinkApplePlayer.a"
swiftc -target "$arch_name-apple-macosx13.0" -sdk "$sdk_path" -I "$bridge/include" -I "$out" \
  Sources/FlashLinkApplePlayerDemo/*.swift "$out/bridge.o" -L "$out" -lFlashLinkApplePlayer \
  -L "$core/macos-$arch_name" -lflashlink-client-core-all -framework Security -o "$out/FlashLinkApplePlayerDemo"
"$out/FlashLinkApplePlayerDemo" --self-test --window --timeout 10
```

</details>

## 已授权 Windows 桌面联调

由会话侧完成主机验证和配对，并取得刚刚启动或恢复 Desktop 的参数。以下变量均取自同一次尝试，示例假设协商结果为 H.264、1920×1080、60 fps、20 Mbps 和局域网直连。把 `demo` 指向本机构建的可执行文件，SwiftPM 可用时可通过 `swift build --show-bin-path` 查找。通过管道把本次输入密钥作为一行 32 位十六进制字符串传入，避免写入命令行参数或验收记录。

```sh
printf '%s\n' "$RIKEY" | "$demo" --window --timeout 600 \
  --address "$HOST" --app-version "$APP_VERSION" --rtsp-url "$RTSP_URL" \
  --rikey - --rikeyid "$RIKEY_ID" --attempt-id "$ATTEMPT_ID" \
  --port-offset 0 --width 1920 --height 1080 --fps 60 --bitrate 20000 --codec h264
```

1. 对照同一 `attemptId` 的建流、首次解码、入队和呈现耗时。仅把呈现当作业务首帧。窗口副标题显示首帧耗时、掉帧、音频状态和已读取的 PCM 帧数。
2. 在 Windows 播放能辨认声道的音频。确认 Mac 可听到左右声道，用 ⌘U 切换静音，再切换输出设备。核对 `decodedPackets`、`renderedFrames` 和 `decodeErrors`。即使窗口返回 0，也要单独确认听感。
3. 在窗口、全屏和两种黑边布局中点按四角与中心，拖动到黑边后松开，检查右键、中键和双轴滚轮。窗口日志使用 AppKit 点，远端鼠标使用视频参考像素，Retina 缩放系数无需再次乘入坐标。
4. 在 Windows 文本编辑器中验证 Ctrl+A、左右 Shift、Option 对应的 Alt、方向键和长按。当前按美式物理键位映射，重复由主机处理。Command 组合键留在 Mac，本轮未接入远端 Win 键和输入法文本组合。
5. 按住按键或拖动时切走焦点，确认远端没有卡键。用 ⌘M 最小化或 ⌘H 隐藏并恢复，检查恢复关键帧和声音。用 ⌘W 或 ⌘Q 退出，再分别验证连接中关闭、主机中断和超时。每次检查 `stopped` 和 `clean=true`。

`--timeout` 限制整次运行时长，默认 30 秒。实时窗口成功退出要求已有呈现、正常终止、资源已释放。无 PCM 时另有警告。记录 Mac 型号与系统、Windows 版本、主机版本与编码器、协商分辨率与帧率、实际路径、四个时间点、硬解状态、掉帧、音频、键鼠偏差和退出结果。新尝试使用新的会话参数与编号。

## 与 #142 的差异和 #126 迁移建议

对照 [#142 的 SwiftUI 入口](https://github.com/NeverENG/FlashLink/blob/a538e737fad13c00cb5abee6fd885764a34c521b/apps/flashlink-macos/Sources/FlashLinkMacApp/main.swift#L82-L110) 和 [MoonlightRuntime](https://github.com/NeverENG/FlashLink/blob/a538e737fad13c00cb5abee6fd885764a34c521b/apps/flashlink-macos/Sources/FlashLinkMacCore/MoonlightRuntime.swift#L20-L81)，版本为 `a538e737`。[该 PR 的验证记录](https://github.com/RicardoMin/FlashLink/pull/142) 涵盖本机授权、配对和 Desktop 启动请求，未给出 Windows 真机播放验收结果。

| 环节 | #142 原型 | #147 共享播放器 | 给 [#126](https://github.com/RicardoMin/FlashLink/issues/126) 的建议 |
| --- | --- | --- | --- |
| 设备和授权 | SwiftUI 设备列表、发现、指纹核对、主机批准，内置 Moonlight 处理配对 | 接收已授权的 `AppleStreamLaunchParameters`，不持久化凭据 | 保留设备界面和授权交互。先接通配对身份存储、撤销处理与 Desktop 启动或恢复，再切换播放器 |
| 播放 | 启动独立 Moonlight.app，指定窗口模式和绝对鼠标 | 应用进程内运行仓库的 C 核心、VideoToolbox、系统显示层和 AVAudioEngine | 应用持有播放器和视图，向公共会话层传递事件，音视频帧留在播放器内 |
| 状态和退出 | 依据子进程退出码决定是否重新授权，无法从该接口区分解码和上屏 | 每次尝试有独立时间线，主动停止也会发出 `stopped` | 以实际呈现确认播放，等释放完毕再启动下一次尝试 |
| 键鼠和窗口 | 交由外部客户端处理 | AppKit 负责焦点、键码、黑边、拖动和缩放，复用移动端的坐标映射和输入复位 | 保留原型作对照，先核验真实 Windows 桌面、声音和键鼠，再决定默认路径 |

对接 [#146](https://github.com/RicardoMin/FlashLink/issues/146) 时，按 [session.rs](../../crates/client/src/session.rs) 的 `Platform::stream` 和 `Playback` 生命周期适配。Rust `AttemptId` 包含请求号和尝试号，Swift 使用单个 `UInt64`。每次分配唯一的非零编号并保存对应关系，丢弃过期事件。建议映射如下。

- `connectionStarted` 对应 `Connected`，只有 `firstFramePresented` 对应 `FirstFrame`。解码和入队用于诊断，恢复帧不重复提交首帧。
- 将传输错误和本地解码失败分别送到 `NetworkError`、`PlayerError`。用户关闭或启动中主动取消对应 `UserClosed`。收到 `stopped` 后结束本次播放，把后续选路和恢复交给 [transport.rs](../../crates/client/src/transport.rs)。
- [跨平台 C11 ABI](../../crates/client/include/flashlink_client.h) 在保留 v1 席位接口（`fl_client_abi_version() == 1`）的同时提供完整控制端核心与会话生命周期接口（`fl_client_session_abi_version() == 1`），由 `AppleRustClientCore`、`AppleClientSession` 与 `ApplePlayerSessionAdapter` 直接接入 `AppleStreamPlayer`（见 `AppleClientCoreSessionTests.swift`）。

## 本机结果

2026-12-19，Mac17,9，arm64，macOS 26.6 (25G72)，显示缩放 2×，Swift 6.3.3，基线 `88ba921`。以下是一轮离线结果，使用本机 VideoToolbox 编码，H.264 640×360，配置 60 fps，模拟后端按约 15 ms 间隔送帧。无 Windows 主机、网络路径或真实桌面流量。时间以播放器启动为起点，不含生成测试素材的时间。

| 检查 | 结果 |
| --- | --- |
| 模拟建流 / 首次解码 / 入队 / 呈现 | 95.48 / 139.11 / 142.59 / 177.49 ms，`hw=true` |
| 显示与缩放 | 15 帧入队，13 次呈现确认，掉帧计数 0。两次缩放后视频矩形分别为 (80, 0, 640, 360) 和 (0, 60, 640, 360) 点 |
| 静音硬件输出 | 45 个 Opus 包，拉取 10,800 帧 PCM，解码错误 0，自动关窗后 `clean=true` |
| 输入 | 隐藏的 AppKit 测试窗口、合成事件和模拟接收端验证左右修饰键、组合键、重复、焦点释放、黑边、缩放拖动、中键与双轴滚轮。另模拟输入队列满，验证松键重试及会话隔离 |
| 退出 | 极短超时触发启动取消，另以本机未监听的 RTSP 端口验证真实 C 核心建流失败，均未误报首帧且资源归零。临时测试程序另验证了应用退出请求及最小化 2.5 秒后恢复播放 |
| 构建与回归 | C 核心 6 组通过，Swift 54 项通过，无窗口自检和 10 轮释放压测通过。Swift 5 与 6 语言模式均编译通过，另用 macOS 15.4 SDK 编译通过 |

呈现时间来自[显示层可见性与 Core Animation 事务完成检查](Sources/FlashLinkApplePlayer/VideoPresenter.swift)，macOS 14.4 及以上还要求 `isReadyForDisplay`。它不测量物理屏幕扫描或网络端到端延迟。入队和呈现确认是独立计数，关闭或显示层就绪前的帧可能没有呈现确认。

本机 SwiftPM 因 `BuildServerProtocol` 动态库符号不匹配无法启动，Command Line Tools 缺少 XCTest。实际通过 `swiftc` 直接编译，并在临时目录使用 [swift-corelibs-xctest](https://github.com/swiftlang/swift-corelibs-xctest/tree/18494ea84411109c3bc124fe94d93ac2521b30d4) 运行仓内测试。尚未验证标准 SwiftPM 流程、iOS 与 iPadOS、Intel Mac、Windows 真机局域网画面和实际听感、物理键鼠在远端的响应及两条路径的性能差异。
