# FlashLink macOS 被控端（macOS 14.2+）

对应 Roadmap Issue：[#96](https://github.com/RicardoMin/FlashLink/issues/96)

## 架构概览

- **`crates/host-core`**：Windows 与 macOS 共享的纯 Rust 核心层（局域网 UDP 发现、双向 TLS 授权与控制通道、FlashLink 本机管理 API、`rustls` 证书固定、音频路由状态机、壁纸封面编码与协议、WAN P2P 信令协调与 `ui_protocol` NDJSON 协议）。
- **`crates/host-macos`**：macOS 14.2+ 平台适配层（Rust + Objective-C++ 原生桥接）：
  - `src/native/permissions.mm`：macOS 版本校验（>= 14.2）、屏幕录制 & 辅助功能 TCC 权限检测与申请、本机名称读取；
  - `src/native/desktop_session.mm`：锁屏 / 控制台状态监测（锁屏自动暂停，解锁自动恢复）；
  - `src/native/power.mm`：`IOPMAssertion` 防止远程主机空闲休眠；
  - `src/process_guard.rs`：POSIX 进程组隔离（退出或信号中断时可靠清理 FlashLinkStream 和子进程）；
  - `src/ui_bridge.rs`：复用与 Windows 端一致的本机回环 NDJSON 协议（支持信号退出与握手失败清理），供后续 macOS 控制面板接入。

## 快速运行（阶段一局域网 CLI 预览）

在 macOS 14.2 或更高版本安装 Xcode 命令行工具、Homebrew 和 Rust 1.89+。从仓库根目录执行以下命令。

```sh
brew install cmake ninja pkgconf openssl@3 opus nlohmann-json
bash crates/host-macos/build-engine.sh
cargo run --locked -p flashlink-host-macos -- --check-engine
```

脚本复用 [Windows 与 macOS 共用源码](../../engines/host/README.md)，将编译目录与产物分开。首次运行会下载校验过的第三方依赖。去除符号后给命令行程序做本地临时签名，再生成 `target/host-macos/engine/flashlink-engine.json`。构建清单记录源码、引擎版本、架构、工具链和文件摘要。用 `python3 crates/host-macos/engine_manifest.py verify target/host-macos/engine` 可复核当前源码与构建产物。

`--check-engine` 输出实际绝对路径、版本和构建 ID，不启动引擎或申请录屏权限。启动器从自身所在位置查找应用内的 `Contents/Helpers/FlashLinkStream`、同目录程序或 Cargo 构建目录同级的 `host-macos/engine/FlashLinkStream`。不再扫描当前工作目录、Homebrew 和 Sunshine.app。使用自定义构建目录时可传 `--engine /绝对路径/FlashLinkStream`。旧选项 `--sunshine` 仍可解析，两者都要求相邻清单。移动时保留整个 engine 目录。摘要与嵌入标识用于防止版本混用，不提供发行者身份验证。

```sh
cargo run --locked -p flashlink-host-macos -- --check-permissions
# 若缺少权限，触发屏幕录制与辅助功能授权提示
cargo run --locked -p flashlink-host-macos -- --request-permissions
cargo run --locked -p flashlink-host-macos
```

终端显示局域网地址、端口和配对确认码。核对设备后输入 `y` 允许连接。默认配置保存在 `~/Library/Application Support/FlashLink/Host`，可用 `--state-dir` 覆盖。锁屏期间保留配置锁，解锁后重新验证引擎并选择可用端口。

## 无屏测试

```sh
cargo test --locked -p flashlink-host-macos
cargo build --locked -p flashlink-host-macos
python3 crates/host-macos/test_engine.py target/debug/flashlink-host-macos target/host-macos/engine
python3 engines/host/tests/flashlink/bench_macos.py --candidate target/host-macos/engine/FlashLinkStream --runs 30
```

可用 `--baseline PATH` 增加旧版对照。脚本交替启动两个版本，分别记录命令耗时、进程 CPU 时间与峰值内存。[原生工作流](../../.github/workflows/host-engine.yml) 另用 CoreVideo 内存帧测试图像复用和编码器持有像素的生命周期。真实授权、采集、硬编、音频输入、断线重连和锁屏恢复仍需实机验收。

## 阶段一限制

- CLI 与 `--ui-bridge` 均支持 `q`、Ctrl+C（`SIGINT`）或 `SIGTERM` 正常退出并回收子进程组。若串流引擎启动或运行失败，CLI 会打印原因并返回非零退出码。
- 使用仓内引擎的配对、管理与授权路径。当前后端支持建流前设置画质，暂不支持会话内切换显示器、码率、帧率、分辨率和指针显示。未支持的请求直接返回不可用。多个控制端共享 VideoToolbox 采集时需要相同的画面尺寸和位深。配置不匹配时拒绝新会话，保留已有会话的采集设置。
- 基础系统音频串流默认可用，自动主机静音与崩溃恢复在阶段一暂关闭（待后续补齐多声道静音与基于 CoreAudio Device UID 的持久恢复后开启）。
- 跨网 P2P（WAN）在 macOS 阶段一为实验性能力且**默认关闭**（需手动传入 `--experimental-wan` 或 `FLASHLINK_EXPERIMENTAL_WAN=1`，且需先验证 macOS 回环地址与完整 TCP/UDP 转发路径后再默认启用）。
- 请保持 Mac 唤醒、屏幕解锁。当前只阻止空闲休眠；不支持防窥、合盖或无屏串流，也未提供面向用户的签名安装包。
