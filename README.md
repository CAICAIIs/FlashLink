<div align="center">
  <img src="design/icon/flashlink-icon-1024.png" alt="FlashLink Logo" width="96" height="96" />
  <h1>FlashLink</h1>
  <p><strong>专注局域网高画质、低延迟的开源远程连接工具</strong></p>
  <p><em>用 Android 平板或手机连接 Windows 电脑 —— 清晰立绘、顺手触控，躺床上愉快推 Galgame。</em></p>

  <p>
    <a href="https://github.com/RicardoMin/FlashLink/releases/latest">
      <img src="https://img.shields.io/github/v/release/RicardoMin/FlashLink?label=Release&color=e0669a" alt="Latest Release" />
    </a>
    <img src="https://img.shields.io/badge/Mode-LAN%20First-4a8be0" alt="LAN First" />
    <img src="https://img.shields.io/badge/Platforms-Windows%20x64%20%7C%20Android%20arm64-2ea44f" alt="Platforms" />
    <a href="LICENSE">
      <img src="https://img.shields.io/badge/License-GPL--3.0--only-blue" alt="License" />
    </a>
  </p>

  <p>
    <a href="#-下载与快速开始">下载安装</a> ·
    <a href="#-核心特性">核心特性</a> ·
    <a href="#-支持平台">支持平台</a> ·
    <a href="docs/usage.md">使用说明</a> ·
    <a href="docs/architecture.md">架构说明</a> ·
    <a href="#-roadmap">Roadmap</a>
  </p>
</div>

***

## 💡 项目简介

很多人只是想在家里局域网里，拿起手边的平板或手机连上自己的 Windows 电脑，躺床上推推 Galgame、玩玩游戏，或者顺手操作桌面。但不少远程工具要么收费，要么配置繁琐操作别扭，要么为了省带宽把立绘和文字压糊。

**FlashLink** 专注**局域网优先、画质优先、简单顺手**的远程体验。**v1.0.0 现已正式发布**，完整打通了 **Windows 10/11 x64 → Android 手机 / 平板** 的局域网直连、高清串流、触控交互、多设备音频路由与一键防窥黑屏；后续将继续推进 iPadOS / iOS、跨局域网连接与更多平台支持。

***

## 🚀 下载与快速开始

### 下载安装包

前往 [**GitHub Releases 最新版本**](https://github.com/RicardoMin/FlashLink/releases/latest) 下载对应安装包：

| 端侧 | 系统要求 | 下载文件 | 说明 |
| :--- | :--- | :--- | :--- |
| **Windows 被控端** | Windows 10 / 11 x64（桌面已登录解锁） | `FlashLink-Windows-x64.exe` 或 `FlashLink-Windows-x64.zip` | 单文件版双击即用；便携 ZIP 完整解压后运行 `FlashLink.exe` |
| **Android 控制端** | Android 7.0 及以上，arm64 | `FlashLink-Android-arm64.apk` | 正式签名安装包，支持后续应用内覆盖升级 |

> [!NOTE]
> Windows 安装包内含基于 Sunshine 二次开发的 **FlashLink 串流引擎**（`FlashLinkStream.exe`）与按需启用的防窥虚拟屏驱动，Android 端内含 Moonlight 原生播放器。若电脑已安装 Sunshine，两者可和平共存。

### 三步上手

1. **启动电脑主机**：在 Windows 上运行 `FlashLink-Windows-x64.exe`（或便携版 `FlashLink.exe`），等待界面显示「已就绪，等待手机或平板连接」。
2. **发现并选择电脑**：手机或平板连接同一局域网 Wi-Fi 后打开 FlashLink，在「我的设备」中点击在线电脑（搜不到时可点 `+` 手动输入局域网 IPv4 地址）。
3. **核对授权即连**：核对电脑与手机上显示的**完整确认码**，在 Windows 上点击「允许连接」即可进入桌面。首次授权后会记住设备，下次打开一点即连。

更多细节（手势表、防窥设置、故障排查与卸载步骤）请查阅 [完整使用说明](docs/usage.md)。

***

## ✨ 核心特性

### 🎨 原画优先，不偷偷降画质

* **清晰立绘与文字**：坚持原画优先，默认按设备屏幕自动选择 720p / 1080p / 1440p（亦支持本机分辨率），高码率传输保留立绘与小字细节。
* **高帧率低延迟与实时监控**：支持 60–120 FPS+ 高刷串流，优先调用显卡硬件编解码；控制中心支持开启「串流状态」，实时查看网络往返延迟与实际渲染帧率。
* **会话内实时调画质**：串流中轻点悬浮球进入「画面设置」，可在**流畅（10 Mbps）/ 高清（20 Mbps）/ 超清（40 Mbps）**或 **0.5–150 Mbps 自定义码率**间切换，并独立调整分辨率与帧率（NVIDIA NVENC 主机支持不停流实时生效）。
* **精细音频路由与断开音量策略**：支持**两端同时播放（默认）**、**仅手机或平板播放**、**仅电脑播放**，连接前和串流中均可切换。「仅手机或平板播放」覆盖电脑全桌面应用输出并临时静音本机耳机与音箱（保留原音量刻度）；断开后可选择让电脑跟随手机或平板媒体音量，或保持电脑静音。

### 📱 为手机、平板与推 Gal 打磨的触控与键盘体验

* **手机与平板同样顺手**：针对 Android 手机与平板大屏分别优化布局（平板支持列表/详情双栏）；支持多套主题色，已配对电脑卡片自动读取 Windows 桌面壁纸封面（支持 Wallpaper Engine 动态循环预览与 Lively 静态封面）。
* **直接触控**：轻点推进对白，原地长按打开右键菜单；单指可滚动网页或拖动滑块，1× 画面下双指上下滑动发送滚轮翻阅历史对白；悬浮球内可一键隐藏 Windows 系统鼠标指针，避免遮挡对白。
* **全屏触控板**：整幅画面均可作触控板使用，支持单指移动指针、双指轻点右击、三指拖动窗口，并可在控制中心实时调节 **0.3×–6.0×** 触控板灵敏度。详见 [完整手势表](docs/usage.md#串流中的操作)。
* **悬浮控制中心、75% 内置 PC 键盘与自定义快捷按键**：
  * 闪电悬浮球支持任意拖动与闲置半透明，收放自如。
  * **内置 75% 配列悬浮 PC 虚拟键盘**（控制中心打开或三指轻点呼出），支持修饰键单击组合 / 双击锁定、方向键长按、拖拽位置、调节大小与透明度及边缘收起；中文或长文本可通过「输入文字」调用系统输入法。
  * **自定义屏幕快捷按键**：在「快捷键」页添加预设组合键或直接录制按键，固定为画面上的半透明悬浮按钮并自由排版，下次连接自动恢复。
* **多显示器无缝切换**：在控制中心直接切换「显示屏1」「显示屏2」等屏幕，同时连接的设备会同步切换；关闭防窥后会优先恢复之前选择的显示器。

### ⚡ 局域网开箱即用与隐私保护

* **免云端局域网直连**：支持局域网自动发现、手动输入 IPv4 地址以及尝试上次地址；基于主机证书与完整确认码完成首次加密配对，多台同型号手机按独立设备 ID 分别管理与撤销。断网或画中画返回后支持 15 秒自动重连。
* **一键隐私防窥黑屏**：普通串流无需管理员权限；按需准备随包内置的虚拟显示驱动后，可在手机、平板或主机端一键关闭电脑实体屏（仅虚拟屏输出），躺床上推 Gal 不怕桌面社死。支持多设备协同、主动断开自动锁屏及异常掉线超时锁屏恢复。[了解防窥模式](docs/usage.md#防窥模式)
* **轻量省事，支持签名更新**：Windows 提供单文件 EXE 与便携 ZIP 两种形态，关闭主窗口后自动驻留系统托盘。Windows 与 Android 均支持应用内签名校验检查更新（Windows 自动沿用系统代理设置），局域网串流完全可离线使用。[检查更新说明](docs/usage.md#检查更新)

***

## 📋 支持平台

| 平台 | 角色 | 当前状态 |
| :--- | :--- | :---: |
| **Windows 10 / 11 (x64)** | 被控端（Host） | ✅ v1.0 已发布 |
| **Android 7.0+ (arm64)** | 平板 / 手机控制端（Client） | ✅ v1.0 已发布 |
| **iPadOS / iOS** | 平板 / 手机控制端（Client） | 🗓️ 规划中 |
| **Windows** | 控制端（Client） | 🗓️ 规划中 |
| **macOS / Linux** | 被控端（Host） | 🗓️ 规划中 |

***

## 🗺️ Roadmap

### ✅ V1.0（已发布）· Windows → Android 局域网高画质直连

* [x] Windows → Android 端到端低延迟高画质音视频串流与触控
* [x] 局域网自动发现、手动 IPv4 连接、主机证书核验与首次确认码授权
* [x] 画质档位 / 自定义码率、分辨率适配、60–120 FPS+ 与 NVENC 会话内实时调参
* [x] 直接触控、全屏触控板（灵敏度可调）、多指手势与系统鼠标指针开关
* [x] 悬浮控制中心、内置 75% PC 虚拟键盘与自定义屏幕快捷按键浮层
* [x] 多显示器切换、全桌面多路径音频路由与断开后电脑音量策略
* [x] Windows 托盘后台、一键防窥虚拟屏、单文件版 / 便携版与应用内签名更新
* [x] 已配对电脑壁纸封面（含 Wallpaper Engine 动态循环预览）与实时延迟/帧率浮窗

### 🚧 后续规划

* [ ] iPadOS / iOS 控制端
* [ ] 跨局域网连接（P2P 直连 + 中继回退）
* [ ] 文件传输与剪贴板同步
* [ ] 虚拟游戏手柄
* [ ] Windows 控制端与 macOS / Linux 被控端
* [ ] 完整 HDR / 10-bit 优化与更多硬件编码器实时调参支持

***

## 📚 文档与源码构建

* [使用说明（docs/usage.md）](docs/usage.md)：安装配对、手势表、防窥、声音设置、常见问题、卸载指南与[从源码构建](docs/usage.md#从源码构建)
* [技术架构（docs/architecture.md）](docs/architecture.md)：Windows 主机（Rust + Flutter + Sunshine 定制引擎）与 Android 端（Flutter + Rust + Moonlight 原生播放器）的协议与模块说明
* [发布流程（docs/releasing.md）](docs/releasing.md)：版本号管理、更新清单签名与 Release 发布步骤

***

## 🤝 参与贡献

欢迎试用 FlashLink v1.0！如果遇到连接、画面、声音或防窥相关问题，可以通过 Windows 主机「主机 → 导出测试报告…」收集本地诊断信息，前往 [Issues](https://github.com/RicardoMin/FlashLink/issues) 反馈，也非常欢迎直接提交 Pull Request 一起完善项目。

***

## 🙏 致谢

FlashLink 的实现离不开以下优秀的开源项目与组件：

* **[Sunshine](https://github.com/SunshineStream/Sunshine)**（GPL-3.0）：提供 Windows 桌面采集、硬件编码与低延迟串流引擎基座，FlashLink 串流引擎基于其进行二次开发。
* **[Moonlight Android](https://github.com/moonlight-stream/moonlight-android)** & **[moonlight-common-c](https://github.com/moonlight-stream/moonlight-common-c)**（GPL-3.0）：提供 Android 端原生串流协议、硬件解码与低延迟播放能力。
* **[Virtual Display Driver (MttVDD)](https://github.com/VirtualDrivers/Virtual-Display-Driver)**（MIT）：提供 Windows 虚拟显示驱动，支撑防窥黑屏模式的虚拟屏输出。
* **[Flutter](https://github.com/flutter/flutter)**（BSD-3-Clause）：驱动 Android 客户端与 Windows 主机控制面板的跨平台 UI 框架。
* **[Rust](https://www.rust-lang.org/)**（MIT / Apache-2.0）：驱动 Windows 主机服务编排、局域网发现与授权、防窥守护、签名更新校验及客户端核心状态层。
* **[IBM Plex](https://github.com/IBM/plex)**（SIL OFL 1.1）：提供应用内置的 `IBM Plex Sans SC` 与 `IBM Plex Mono` 字体。

***

## 📄 License

FlashLink 采用 [GNU GPL 第 3 版（GPL-3.0-only）](LICENSE)。上述第三方开源组件沿用各自的许可证，完整版权与许可声明详见 [Windows 第三方声明](crates/host-windows/assets/NOTICE.txt) 与 [Android 第三方声明](apps/android/NOTICE.txt)。
