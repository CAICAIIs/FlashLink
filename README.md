<div align="center">
  <img src="design/icon/flashlink-icon-1024.png" alt="FlashLink Logo" width="96" height="96" />
  <h1>FlashLink</h1>
  <p><strong>高画质、低延迟的开源远程连接工具 —— 局域网高清直连，出门也能远程畅玩</strong></p>
  <p><em>用 Android 手机或平板连接 Windows 电脑 —— 清晰立绘、顺手触控，在家躺床上、出门用流量都能愉快推 Galgame。</em></p>

  <p>
    <a href="https://github.com/RicardoMin/FlashLink/releases/latest">
      <img src="https://img.shields.io/github/v/release/RicardoMin/FlashLink?label=Release&color=e0669a" alt="Latest Release" />
    </a>
    <img src="https://img.shields.io/badge/Mode-LAN%20%2B%20WAN%20P2P-4a8be0" alt="LAN + WAN P2P" />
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
    <a href="tools/wan-probe/README.md">自建服务端</a> ·
    <a href="#-roadmap">Roadmap</a>
  </p>
</div>

***

## 💡 项目简介

想用手机或平板连上 Windows 电脑推 Galgame、玩游戏或操作桌面，却不想忍受收费、繁琐配置或被压糊的立绘与小字？

**FlashLink** 专注**高画质、低延迟、开箱即用**的远程连接体验：在家通过局域网免云端直连，出门切移动数据或其他 Wi-Fi 仍点同一张电脑卡片远程连接。默认由官方信令协助建立端到端加密 **P2P 直连**（画面、声音与操作不经手官方服务器），并支持**自建 VPS 信令**与独立启停的**个人 TURN 中继**。

使用过程中有任何问题欢迎加qq群1139047506交流反馈，亦可提issue反馈。
***

## 🚀 下载与快速开始

前往 [**GitHub Releases 最新版本**](https://github.com/RicardoMin/FlashLink/releases/latest) 下载：

| 端侧 | 系统要求 | 安装包 |
| :--- | :--- | :--- |
| **Windows 被控端** | Windows 10 / 11 x64（桌面已解锁） | `FlashLink-Windows-x64.exe`（单文件）或 `FlashLink-Windows-x64.zip`（便携解压） |
| **Android 控制端** | Android 7.0+，arm64 | `FlashLink-Android-arm64.apk`（正式签名包） |
| **自建服务器（可选）** | Linux x64（Ubuntu 22.04 / Debian 12+） | `FlashLink-Server-linux-x64.tar.gz` · [部署信令或个人中继](tools/wan-probe/README.md#自建信令服务器) |

> [!NOTE]
> Windows 端内置基于 Sunshine 二次开发的串流引擎和防窥驱动，Android 端内置基于 Moonlight Android 的 FlashLink 播放器。电脑已有 Sunshine 时可共存。

1. **在电脑上**双击 `FlashLink-Windows-x64.exe`。看到[安装向导](docs/usage.md#安装-windows-主机)后，选择目录、快捷方式和开机自启选项，确认 Windows 管理员授权，完成后打开主机。便携版请完整解压 ZIP，运行 `FlashLink.exe`。等主机显示「已就绪」。
2. **局域网首次配对**：同一局域网打开 Android 端，在「我的设备」选择电脑（搜不到可点 `+` 手动填 IPv4）。
3. **确认授权即连**：核对两端完整确认码并在电脑点「允许连接」进入桌面，后续一点即连。
4. **出门跨网连接**：保持家里的电脑开机联网并运行主机，出门切换移动数据或异地 Wi-Fi 后，直接点同一张已配对卡片即可 P2P 远程连接；按需可配置[自建信令或个人 TURN 中继](docs/usage.md#从外网连接已配对的电脑)。

如果安装完成页提示「公用网络」，请核对被控电脑使用的网络。只在可信的家庭或办公网络上选择「设为专用网络」。仅用这台电脑控制其他设备时可直接跳过。详见[安装与网络检查](docs/usage.md#安装-windows-主机)。

带安装向导的版本可在主机「设置 → 常规设置 → 安装与维护」中修复或卸载。升级沿用原目录，默认保留配对与配置。详见[使用说明](docs/usage.md)。

***

## ✨ 核心特性

### 🎨 原画画质与全桌面声音

* **分辨率**可选「自动」或 1280×720、1920×1080、2560×1440、3840×2160。自动档显示适配后的像素尺寸，无需选择宽高比。防窥默认沿用电脑桌面布局，安卓也可按需同步虚拟屏，减少黑边。
* **高刷与延迟监控**支持硬件编解码 60–120 FPS+，可开启顶部实时延迟与帧率浮窗。
* **会话内实时调参**支持在 NVIDIA NVENC 和 Intel Quick Sync 主机上独立切换分辨率、帧率和码率。可选**流畅（10M）/ 高清（20M）/ 超清（40M）**或自定义 0.5–150 Mbps。
* **全桌面音频路由**：支持**两端同时**、**仅手机/平板**、**仅电脑**随时切换；「仅手机/平板」覆盖全桌面多设备音频且保留电脑原音量刻度，断开后可跟随移动设备音量或保持静音。

<p align="center">
  <img src="docs/assets/demo-quality-audio.svg" alt="会话内实时调画质与全桌面音频路由演示" width="860" />
</p>

### 📱 手机、平板与推 Gal 顺手交互

* **双端适配与壁纸封面**：针对手机与平板分别优化布局（平板支持双栏），支持多套主题色；已配对电脑自动展示桌面壁纸封面（支持 Wallpaper Engine 动态循环预览与 Lively）。
* **直接触控 + 全屏触控板**：直接触控轻点推对白、长按右键、双指滚轮翻历史，可隐藏系统指针；触控板模式支持双指右击、单指长按拖动、三指拖窗与 **0.3×–6.0×** 灵敏度调节。[完整手势表](docs/usage.md#串流中的操作)
* **悬浮控制中心、75% PC 键盘与自定义快捷键**：可拖动半透明闪电悬浮球；内置 75% 悬浮 PC 键盘（三指轻点呼出，支持修饰键锁定、缩放与边缘收起）和中文「输入文字」；支持录制并固定半透明屏幕快捷按键。
* **多显示器切换**：控制中心直接切换「显示屏1」「显示屏2」等屏幕，多设备同步切换，关闭防窥后优先恢复原屏。

<p align="center">
  <img src="docs/assets/demo-controls.svg" alt="悬浮控制中心、75% 内置 PC 虚拟键盘与自定义快捷按键演示" width="860" />
</p>

### 🌐 局域网 + 跨网直连与隐私防窥

* **局域网免云端直连**：自动发现 + 手动 IPv4 + 尝试上次地址；证书指纹与确认码双向校验，同型号多设备按独立 ID 管理，断网或画中画返回支持 15 秒自动重连。
* **跨网 P2P 直连、自建信令与个人中继**：在家配对一次，出门直接点原电脑卡片连接。默认通过官方信令协助打洞直连，画面与操作端到端直传；支持导入 `client.json` 切换自建 VPS 信令，并可为单台电脑独立启停个人 TURN 中继（直连失败回退，或开启「始终使用此中继」）。[跨网使用说明](docs/usage.md#从外网连接已配对的电脑)
* 虚拟屏驱动就绪后，可在手机、平板或主机端**一键开启隐私防窥**，熄灭实体屏，支持多设备协同及断开/掉线自动锁屏恢复。[防窥说明](docs/usage.md#防窥模式)
* **轻量驻留与签名更新**：Windows 关闭窗口驻留托盘；双端支持应用内签名校验自动检查更新（Windows 自动读取系统代理），局域网串流完全可离线使用。[检查更新](docs/usage.md#检查更新)

<p align="center">
  <img src="docs/assets/demo-wan-connect.svg" alt="跨网 P2P 加密直连、自建信令与个人 TURN 中继演示" width="860" />
</p>

***

### ⌨️🖱️ 外接键盘与鼠标

* **蓝牙 / USB 键盘即插即用**：打字、组合键与功能键直接转发到 Windows；报告为非字母布局的蓝牙键盘也按键盘处理，不会被当成手柄。
* **鼠标移动、按键、滚轮与侧键**：指针捕获可用时按相对位移转发；捕获被连接遮罩或对话框占用时自动改用相对轴或窗口坐标，不会出现鼠标完全没反应。
* **失焦不卡键**：打开控制中心、弹出对话框、切换后台或断开时，控制端会释放仍按住的键盘按键、鼠标按键与手柄状态；面板收起或对话框关闭后输入焦点回到串流画面。[键鼠说明](docs/usage.md#外接键盘与鼠标)

***

### 🎮 手柄转发与震动回传

* **外接手柄完整映射**：手机或平板通过蓝牙 / USB 接上手柄后，按键、摇杆、扳机与震动都会转发到 Windows，电脑上的游戏会看到 Xbox 360 或 DualShock 4 虚拟手柄。
* 安装向导会检测并按需下载安装 **ViGEmBus 虚拟手柄驱动**。驱动未就绪时，键鼠、触控与声音照常可用。可在主机「设置 → 常规设置」点「安装手柄驱动」补装。
* **断开不留卡键**：连接中断或会话结束时，主机会把虚拟手柄的按键与摇杆状态归零。[手柄说明](docs/usage.md#手柄转发)

***

## 📋 支持平台

| 平台 | 角色 | 状态 |
| :--- | :--- | :---: |
| **Windows 10 / 11 (x64)** | 被控端（Host） | ✅ 已支持 |
| **Android 7.0+ (arm64)** | 手机 / 平板控制端（Client） | ✅ 已支持 |
| **Linux (x64)** | 自建信令 / 中继服务端（可选） | ✅ 已支持 |
| **iPadOS / iOS** | 手机 / 平板控制端（Client） | 🗓️ 规划中 |
| **Windows** | 控制端（Client） | 🗓️ 规划中 |
| **macOS / Linux** | 被控端（Host） | 🗓️ 规划中 |

***

## 🗺️ Roadmap

### ✅ V1.2（当前版本）· 跨网 P2P 直连、自建信令与个人中继

* [x] 局域网配对一次即可跨网连接：默认官方信令协助打洞 P2P 直连，画面与操作端到端加密直传
* [x] 支持自建 Linux x64 信令服务器（双端导入 `client.json` 切换）与独立启停的个人 TURN 中继（直连失败回退 / 始终使用此中继）

### ✅ V1.0 · 局域网高清串流与触控体验

* [x] Windows → Android 局域网高清低延迟串流、自动发现、手动 IPv4 与证书加密配对
* [x] 画质档位 / 自定义码率、60–120 FPS+、NVENC 与 Intel Quick Sync 实时调参、实时延迟与帧率浮窗
* [x] 直接触控、全屏触控板（灵敏度可调）、75% 内置 PC 键盘与自定义快捷按键浮层
* [x] 多显示器切换、全桌面音频路由、一键防窥黑屏、壁纸封面与应用内签名更新

### 🧪 开发中（尚未发布）

* [x] 外设映射：控制端蓝牙 / USB 键盘、鼠标与手柄映射到 Windows，手柄支持震动回传，主机按需安装虚拟手柄驱动

### 🚧 后续规划

* [ ] iPadOS / iOS 控制端、Windows 控制端、macOS / Linux 被控端
* [ ] 文件传输与剪贴板同步
* [ ] 完整 HDR / 10-bit 优化与更多编码器实时调参

***

## 📚 文档与源码

* [使用说明（docs/usage.md）](docs/usage.md) — 配对、跨网连接、手势表、防窥、排查、卸载与[从源码构建](docs/usage.md#从源码构建)
* [跨网与服务端部署（tools/wan-probe/README.md）](tools/wan-probe/README.md) — 自建信令服务器与个人 TURN 中继部署指南
* [主机引擎（engines/host）](engines/host/README.md) — Windows 与 macOS 独立构建基线及主客端互通测试
* [Android 播放器（engines/android-player）](engines/android-player/README.md) — 原生解码、帧同步、音频和输入
* [客户端公共核心（engines/client-core）](engines/client-core/README.md) — Android 和 Windows 控制端共用的协议源码及测试
* [技术架构（docs/architecture.md）](docs/architecture.md) — 双端模块、协议与会话控制说明
* [发布流程（docs/releasing.md）](docs/releasing.md) — 版本管理与签名清单发布流程

***

## 🙏 致谢

FlashLink 的实现离不开以下开源项目与组件：

* **[Sunshine](https://github.com/SunshineStream/Sunshine)**（GPL-3.0）：Windows 桌面采集、硬件编码与串流引擎基座
* **[Moonlight Android](https://github.com/moonlight-stream/moonlight-android)** & **[moonlight-common-c](https://github.com/moonlight-stream/moonlight-common-c)**（GPL-3.0）：Android 原生串流协议、硬件解码与播放管线
* **[libdatachannel](https://github.com/paullouisageneau/libdatachannel)**（MPL-2.0，含 `libjuice` / `usrsctp` / `Mbed TLS`）：跨网 ICE / DTLS 加密直连与中继桥接传输
* **[coturn](https://github.com/coturn/coturn)**（BSD-3-Clause）：可选自建 STUN 地址发现与个人 TURN 中继服务
* **[Virtual Display Driver (MttVDD)](https://github.com/VirtualDrivers/Virtual-Display-Driver)**（MIT）：Windows 虚拟显示驱动，支撑防窥黑屏输出
* **[ViGEmBus](https://github.com/nefarius/ViGEmBus)**（BSD-3-Clause）为 Windows 提供虚拟手柄驱动，由安装向导或主机从官方发布页下载并校验
* **[Flutter](https://github.com/flutter/flutter)**（BSD-3-Clause）：Android 与 Windows 控制面板跨端 UI 框架
* **[Rust](https://www.rust-lang.org/)**（MIT / Apache-2.0）：主机服务编排、发现授权、信令协调、防窥守护、安全更新与客户端核心
* **[IBM Plex](https://github.com/IBM/plex)**（SIL OFL 1.1）：内置 `IBM Plex Sans SC` 与 `IBM Plex Mono` 字体

***

## 🤝 参与贡献

遇到问题可通过 Windows 端「主机 → 导出测试报告…」收集本地诊断后在 [Issues](https://github.com/RicardoMin/FlashLink/issues) 反馈，或直接提交 Pull Request。

***

## 📄 License

FlashLink 采用 [GNU GPL 第 3 版（GPL-3.0-only）](LICENSE)。上述第三方开源组件沿用各自的许可证，完整声明详见 [Windows 第三方声明](crates/host-windows/assets/NOTICE.txt) 与 [Android 第三方声明](apps/android/NOTICE.txt)。
