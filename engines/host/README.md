# FlashLink 主机引擎

这里维护 Windows 和 macOS 共用的采集、编码、会话、输入和串流实现。平台相关代码位于 `src/platform/`，Rust 主机保留设备身份、授权、生命周期和产品配置。变更协议时请同时检查 [客户端公共核心](../client-core/README.md) 和下方的互通测试。上游版本、第三方许可与裁剪范围见 [UPSTREAM.md](UPSTREAM.md)。

当前是 [#134](https://github.com/RicardoMin/FlashLink/issues/134) 的独立构建基线。现有发布流水线仍使用各平台原有入口。本目录尚未接入 `integrations/sunshine/live-settings.patch` 的运行时改动，产物仅供编译验证，请勿用于替换发布包中的引擎或系统服务。

## 产品边界

- 主机引擎负责采集、编解码、音视频传输和输入。NVENC 的四套 SDK 头文件保留。Windows 不再加载用于修改 NVIDIA 控制面板的 NVAPI，不会自动安装 Steam 音频驱动。
- [Rust 主机](../../crates/host-core/src/profile.rs) 提供桌面清单、管理凭据和启动配置。设备发现走 [FlashLink UDP 47980](../../crates/host-core/src/lan.rs)。旧播放器通过 `_nvstream._tcp` 自动发现的路径已移除。WAN 路由映射仍由独立的 Rust 链路负责。
- [本机 HTTPS 管理服务](src/confighttp.cpp) 只监听 `127.0.0.1`，保留 PIN 查询、确认、取消以及设备列表、启停和解绑。原版浏览器界面、应用编辑、驱动管理、日志下载和重启入口已移除。[Rust 管理客户端](../../crates/host-core/src/management.rs) 使用独立凭据和证书校验。
- 后续接入发布前仍需迁入 FlashLink 的显示器管理、配对授权令牌、进程和会话信息等扩展，验证配对、输入、声音和升级。现有补丁中的托盘、NVPrefs 和 mDNS 相关差异已失去对应代码，需要按功能逐项核对。

## 构建

在仓库根目录执行。需要 CMake 3.24+、Ninja 和支持 C++23 的编译器。首次配置会联网下载 [固定的第三方源码和 FFmpeg](cmake/dependencies/flashlink.cmake)，本机没有精确版本的 Boost 时还会下载 [Boost 1.89.0](cmake/dependencies/Boost_Sunshine.cmake)。同一构建目录可以复用依赖和中间文件。

### Windows x64

打开 MSYS2 UCRT64 终端，更新系统并准备依赖。完整包名与原生构建步骤见 [CI](../../.github/workflows/host-engine.yml)。

```bash
pacman -S --needed git mingw-w64-ucrt-x86_64-{gcc,cmake,ninja,cppwinrt,nlohmann-json,onevpl,openssl,opus,MinHook,pkgconf}
bash engines/host/build.sh target/host-baseline
```

产物为 `target/host-baseline/sunshine.exe` 和 `target/host-baseline/tools/sunshinesvc.exe`。脚本沿用内部目标名，构建过程不会安装服务。

### macOS

使用 Xcode 命令行工具和 Homebrew，最低部署版本为 macOS 14.2。

```bash
brew install cmake ninja pkgconf openssl@3 opus nlohmann-json
bash engines/host/build.sh target/host-baseline
```

产物为命令行程序 `target/host-baseline/sunshine`。签名、应用打包与权限申请由后续主机接入处理。

## 主机和客户端互通测试

只需 CMake 3.18+ 和 C11 编译器，无需下载原生依赖、启动桌面服务或连接设备。可在 Linux 上执行。

```bash
cmake -S engines/host/tests/flashlink -B target/host-wire -DCMAKE_BUILD_TYPE=Release
cmake --build target/host-wire --parallel 4
ctest --test-dir target/host-wire --output-on-failure
```

两个进程分别编译主机和客户端实际使用的协议头、RTSP 解析器和纠错实现，避免同名符号冲突。主机写出音频 4+2、视频 8+2 的校验分片，客户端用这些分片恢复数据。测试覆盖报文布局和选定的纠错组合，无法代替硬件编码、端到端串流和弱网实测。

新增的 `host-management` 测试静态检查管理路由和回环地址。两端原生 CI 还会实际调用 `--creds`，校验凭据与 Rust 客户端约定的格式、缺失参数被拒绝以及原有字段被保留。CI 另对 `rtsp.cpp` 进行增量重建，并报告去除符号后的可执行文件字节数。不要用这些数据推算串流延迟或帧率。
