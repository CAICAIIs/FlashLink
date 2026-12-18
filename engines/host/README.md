# FlashLink 主机引擎

这里维护 Windows 和 macOS 共用的采集、编码、会话、输入和串流实现。平台相关代码位于 `src/platform/`，Rust 主机保留设备身份、授权、生命周期和产品配置。变更协议时请同时检查 [客户端公共核心](../client-core/README.md) 和下方的互通测试。上游版本、第三方许可与裁剪范围见 [UPSTREAM.md](UPSTREAM.md)。

[Windows 发布构建](../../crates/host-windows/build-engine.sh) 直接编译这里的主程序和 Windows 服务。[macOS 被控端](../../crates/host-macos/README.md) 从这里生成受管的 `FlashLinkStream`。双平台共用源码的变更都要运行下文的构建和回归测试。迁移进度见 [#134](https://github.com/RicardoMin/FlashLink/issues/134)。

## 产品边界

- 主机引擎负责采集、编解码、音视频传输和输入。NVENC 的四套 SDK 头文件保留。Windows 不再加载用于修改 NVIDIA 控制面板的 NVAPI，不会自动安装 Steam 音频驱动。
- [Rust 主机](../../crates/host-core/src/profile.rs) 提供桌面清单、管理凭据和启动配置。设备发现走 [FlashLink UDP 47980](../../crates/host-core/src/lan.rs)。旧播放器通过 `_nvstream._tcp` 自动发现的路径已移除。WAN 路由映射仍由独立的 Rust 链路负责。
- [本机 HTTPS 管理服务](src/confighttp.cpp) 只监听 `127.0.0.1`，保留 PIN 查询、确认、取消、设备列表、启停、解绑和 Windows 显示器查询。原版浏览器界面、应用编辑、驱动管理、日志下载和重启入口已移除。[Rust 管理客户端](../../crates/host-core/src/management.rs) 使用独立凭据和证书校验。
- Windows 运行时修改直接维护在 [会话与授权](src/nvhttp.cpp)、[控制通道](src/stream.cpp)、[编码](src/video.cpp)、[平台适配](src/platform/windows/) 和 [服务](tools/sunshinesvc.cpp)。修改配对逻辑时，请同时验证证书去重、停用、撤销和已建立连接上的授权检查。

## 构建

在仓库根目录执行。需要 CMake 3.24+、Ninja 和支持 C++23 的编译器。首次配置会联网下载 [固定的第三方源码和 FFmpeg](cmake/dependencies/flashlink.cmake)，本机没有精确版本的 Boost 时还会下载 [Boost 1.89.0](cmake/dependencies/Boost_Sunshine.cmake)。同一构建目录可以复用依赖和中间文件。

### Windows x64

打开 MSYS2 UCRT64 终端，更新系统并准备依赖。完整包名与原生构建步骤见 [CI](../../.github/workflows/host-engine.yml)。

```bash
pacman -S --needed git mingw-w64-ucrt-x86_64-{gcc,cmake,ninja,cppwinrt,python,nlohmann-json,libvpl,openssl,opus,MinHook,pkgconf}
bash crates/host-windows/build-engine.sh
```

中间文件保留在 `target/sunshine/cmake-build`。脚本将去除符号的 `sunshine.exe`、`sunshinesvc.exe`、许可证和 `flashlink-engine.json` 放进 `target/sunshine/engine`，不会安装服务。[打包工具](../../crates/host-windows/bundle.py) 会重新计算输入摘要，核对两个程序的角色、构建 ID 和文件摘要，将主程序命名为 `FlashLinkStream.exe`。新增源文件请先加入 Git 索引。构建记录用于检测混用或过期的产物，不能代替发行签名。

Windows 打包从[运行清单](../../crates/host-windows/runtime_assets.py)取用 `src_assets/windows/assets/shaders/directx/` 下的 25 个着色器入口、9 个包含文件及 `src_assets/common/assets/` 下的两张图片。增删着色器时同步调整清单和整包验证。服务和普通主机均使用[桌面清单](../../crates/host-windows/assets/desktop-apps.json)。便携包的 `Sunshine/sunshine.exe` 是历史更新器需要的界面启动器。MSI 内的 `sunshine.exe` 则对应 `FlashLinkStream.exe`。

便携包的 `licenses/host/windows-runtime.json` 记录每个运行文件的仓内来源、用途、许可位置和 SHA-256，单文件版将同一份记录嵌入声明。当前引擎没有同目录 DLL。若新增运行库，应同时固定其来源和摘要，更新清单、许可及缓存和 MSI 检查。打包步骤见[使用说明](../../docs/usage.md#从源码构建)。

只做增量开发时也可以运行 `bash engines/host/build.sh target/host-baseline`。此时 ID 为 `local`，产物不可用于打包。

### macOS

使用 Xcode 命令行工具和 Homebrew，最低部署版本为 macOS 14.2。

```bash
brew install cmake ninja pkgconf openssl@3 opus nlohmann-json
bash crates/host-macos/build-engine.sh
cargo run --locked -p flashlink-host-macos -- --check-engine
```

中间目录为 `target/host-macos/cmake-build`。受管引擎、资源和构建清单位于 `target/host-macos/engine`。脚本使用本地临时签名，尚未提供签名公证的应用安装包。

## 主机和客户端互通测试

只需 CMake 3.18+ 和 C11 编译器，无需下载原生依赖、启动桌面服务或连接设备。可在 Linux 上执行。

```bash
cmake -S engines/host/tests/flashlink -B target/host-wire -DCMAKE_BUILD_TYPE=Release
cmake --build target/host-wire --parallel 4
ctest --test-dir target/host-wire --output-on-failure
```

两个进程分别编译主机和客户端实际使用的协议头、RTSP 解析器和纠错实现，避免同名符号冲突。主机写出音频 4+2、视频 8+2 的校验分片，客户端用这些分片恢复数据。测试覆盖报文布局和选定的纠错组合，无法代替硬件编码、端到端串流和弱网实测。

[原生 CI](../../.github/workflows/host-engine.yml) 还检查 `--creds` 生成的管理凭据与 Rust 客户端约定一致，重编 `rtsp.cpp`，并在单独的测试构建里运行原生回归及回环 TLS 测试。按上文完成 Windows 编译后，在 MSYS2 UCRT64 中执行以下命令。macOS 使用 `target/host-macos/cmake-build` 和 `sunshine`，配合 `python3`，按 CI 指定 Homebrew 的 OpenSSL。

```bash
build=target/sunshine/cmake-build
cmake -S engines/host -B "$build" -DFLASHLINK_ENGINE_BUILD_ID=local -DFLASHLINK_MANAGEMENT_TEST=ON
cmake --build "$build" --target sunshine --parallel 4
"$build/sunshine.exe" --test-native
python engines/host/tests/flashlink/management.py "$build/sunshine.exe"
```

测试构建仅允许 `local` 标识。回环测试使用临时证书和独立配置，不启动桌面采集、输入或系统服务。正式构建脚本会显式关闭测试入口。
