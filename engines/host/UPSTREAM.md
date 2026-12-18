# FlashLink 主机引擎来源与维护

[导入提交 b912123](https://github.com/RicardoMin/FlashLink/commit/b9121234f6696a07f69f6c0e751400eecb49c3d3) 保存了 Sunshine `v2026.914.233613` 及其主机协议依赖的原始文件。下表的版本链接指向完整提交。导入时逐一核对了 274 个文件的 Git blob ID，均与对应上游一致。后续构建调整与本地功能修改单独提交，便于定位差异。

| 上游与固定版本 | 仓内位置及用途 | 许可与声明 |
| --- | --- | --- |
| [Sunshine 63d35f70](https://github.com/SunshineStream/Sunshine/tree/63d35f702ee9e362e43263742981836ec0710384) | 本目录下的主机代码、构建输入、资源和测试 | [GPL-3.0-only](LICENSE)、[NOTICE](NOTICE) 及文件内声明 |
| [moonlight-common-c 62e06638](https://github.com/moonlight-stream/moonlight-common-c/tree/62e066388f1a1b133e0bee947b9a374311a3354b) | [协议头及 RTSP 解析器](third-party/moonlight-common-c/src/) | [GPLv3](third-party/moonlight-common-c/LICENSE.txt) 及文件内声明 |
| [cgutman/enet aca87840](https://github.com/cgutman/enet/tree/aca87840b57f045a1f7f9299e4b1b9b8e2a5e2f1) | [主机控制通道依赖](third-party/moonlight-common-c/enet/) | [MIT](third-party/moonlight-common-c/enet/LICENSE) |
| [sleepybishop/nanors b1e3c22c](https://github.com/sleepybishop/nanors/tree/b1e3c22ca0cdc0bb83e3cd6ed1a2fc77869ed99a) | [纠错编码与配套 OBL 运算](third-party/moonlight-common-c/nanors/) | [MIT](third-party/moonlight-common-c/nanors/LICENSE) |

## 源码范围

- `src/` 保存共用媒体、协议和输入实现，`src/platform/` 区分 Windows 与 macOS。保留 Windows 编码器、`tools/` 中的 Windows 服务、`src_assets/` 中的桌面图像、平台配置、着色器和 macOS 构建输入。未引入其他平台后端、上游网站、Web 管理前端、托盘依赖和发行打包工程。
- `tests/` 只保留有独立运行入口的 [FlashLink 测试](tests/flashlink/)。上游未接入的单元测试可从导入提交或上表固定版本逐项恢复。Windows 音频、授权及视频回归用例已接入原生 CI。
- `third-party/moonlight-common-c/` 只保留主机使用的协议子集和配套依赖。[客户端公共核心](../client-core/UPSTREAM.md) 基于 `8af4562a`，使用另一版本的 ENet 和 Reed-Solomon 实现。两侧的 `Input.h`、`Video.h` 字段及控制消息定义有差异。同步前应对照报文布局、RTSP 解析和纠错向量，避免整目录互换。

[产品边界](README.md#产品边界) 记录了后续裁剪。导入后的主机删除了上游 Web 管理界面、系统托盘、自动端口映射、mDNS 广播、Windows 控制面板修改与自动安装音频驱动等路径。依赖同步时请检查这些已删除的路径是否被重新引入。

## FlashLink 构建与依赖

FlashLink 维护 [CMake 入口](CMakeLists.txt)、[构建脚本](build.sh) 和 `cmake/` 下的双平台配置。构建直接读取仓内源码。[依赖清单](cmake/dependencies/flashlink.cmake) 记录 Simple-Web-Server、LizardByte 公共库、显示和输入库、Windows NVENC 编码头文件与手柄依赖、macOS TPCircularBuffer 的来源及 SHA-256。FFmpeg 预编译包来自 [build-deps v2026.910.121303](https://github.com/LizardByte/build-deps/releases/tag/v2026.910.121303)，按架构校验。依赖解压到构建目录的 `third-party/`。Boost 的系统查找与固定版本回退见 [Boost_Sunshine.cmake](cmake/dependencies/Boost_Sunshine.cmake)，系统库要求见 [构建说明](README.md)。分发前应核对实际链接的依赖、归档内或对应上游的许可文件与版权声明，并保留与产物匹配的源码和构建记录。

Windows 已迁入旧补丁中的会话内设置、配对授权、采集与音频路由、输入、UTF-8 路径和服务适配。迁移依据为 [9e309df 中保留的补丁](https://github.com/RicardoMin/FlashLink/blob/9e309df/integrations/sunshine/live-settings.patch)，已裁剪功能的相关差异未恢复。[Windows 构建](../../crates/host-windows/build-engine.sh) 直接读取本目录，[Windows 运行清单](../../crates/host-windows/runtime_assets.py) 仅从仓内取用着色器、两张图片和 FlashLink 桌面清单。原先包含 Steam 启动命令的两份上游应用示例已移除。[macOS CLI 构建](../../crates/host-macos/build-engine.sh) 同样使用仓内代码，携带本目录的许可、声明与两张桌面资源图片。

## 同步上游

1. 从仓库根目录执行 `git diff b912123 HEAD -- engines/host` 审阅导入后的本地修改。比较新旧上游提交时，按上表分别检查主仓与嵌套依赖的 Git 记录，确认版本和许可变化。
2. 单独提交选取的上游变更，保留原有声明。依赖更新同步修改来源记录、校验摘要和构建配置。将 FlashLink 行为调整与上游同步分开审阅。
3. 运行 [互通测试和双平台构建](README.md)，分别核对干净检出和增量编译。涉及协议、编码、输入或显示的改动还需验证真实设备串流。
