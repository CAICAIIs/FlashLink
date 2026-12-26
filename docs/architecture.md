# FlashLink 当前架构

FlashLink 在同一 IPv4 局域网内，把已登录、已解锁的 Windows 10/11 x64 桌面串流到 Android arm64 手机或平板。Windows 主机管理基于 Sunshine 定制的 FlashLink 串流引擎和首次授权，Android 应用发现主机并启动内嵌的 Moonlight 播放器。两端保存配对身份，后续连接可以直接进入桌面。

## 运行时与代码入口

```mermaid
flowchart LR
  subgraph Android["Android · FlashLink APK"]
    UI["Flutter 设备页"]
    Core["Rust 连接状态"]
    Native["Java 发现与配对"]
    Player["Moonlight 原生播放器"]
    UI <-->|Dart FFI| Core
    UI <-->|MethodChannel| Native
    Native <-->|JNI 准入与重试| Core
    Native -->|启动 Desktop| Player
    Player -->|建流、首帧与停止事件| Core
  end
  subgraph Windows["Windows · 当前用户会话"]
    Host["Rust 主机窗口与授权"]
    Sun["FlashLinkStream.exe"]
    Host -->|启动、监督、本机管理 API| Sun
  end
  Native <-->|局域网发现与首次授权| Host
  Player -->|已配对的会话心跳、播放策略与媒体音量| Host
  Native <-->|配对握手与 Desktop 查询| Sun
  Sun -->|加密视频与音频| Player
  Player -->|触控映射的鼠标等输入| Sun
```

| 模块 | 当前职责 | 源码入口 |
| --- | --- | --- |
| Windows 主机 | Rust 通过本机回环 NDJSON 桥接 Flutter 控制面板，并保留 Win32 主窗口作为界面缺失时的回退。就绪检查涵盖引擎子进程、GameStream 服务和仅本机可用的 HTTPS 管理接口。Job Object 随主机退出清理本次启动的引擎子进程。 | [主机编排](../crates/host-windows/src/service.rs)、[界面桥接](../crates/host-windows/src/ui_bridge.rs)、[本机管理](../crates/host-core/src/management.rs) |
| Windows 媒体引擎 | Sunshine 采集 Windows 桌面及系统声音，选择可用编码器，发送加密串流并执行回传输入。专用配置只发布名为 `Desktop` 的桌面入口。 | [引擎配置](../crates/host-core/src/profile.rs) |
| Android 界面与状态 | Flutter 展示附近设备、处理刷新和播放设置。Dart 调用 Rust 的 C ABI 校验目标并分配连接编号；同时只允许一个活动的播放器打开请求，重复点击和旧回调按编号处理。 | [Flutter 控制器](../apps/flashlink/lib/connection.dart)、[Rust C ABI](../crates/client/include/flashlink_client.h) |
| Android 原生串流 | Java 适配器通过平台通道接收设备选择，负责发现、初次确认、查找已配对主机及启动桌面。FlashLink 播放器与客户端公共核心完成协议握手、视频解码、声音播放和输入回传。媒体帧直接进入原生管线。 | [Android 宿主](../apps/android/src/main/java/com/limelight/FlashLinkActivity.java)、[会话入口](../apps/android/src/main/java/com/limelight/FlashLinkSessionActivity.java)、[Android 播放器](../engines/android-player/README.md) |

## 从发现到直连

1. **发现。** Android 在局域网发送带随机值的 UDP 查询。已就绪的 Windows 主机在端口 `47980` 回送该随机值、电脑名、串流基准端口和主机证书的 SHA-256 指纹。两端共用 Rust [发现解析与过滤](../crates/client/src/discovery.rs)，按证书指纹合并设备，使用应答报文的来源 IP 建立连接。串流基准端口默认为 `47989`。[安卓发现](../apps/android/src/main/java/com/limelight/FlashLinkDiscovery.java) · [主机发现与授权队列](../crates/host-core/src/lan.rs)
2. **首次授权。** 局域网首次连接时，Android 连接基准端口减 8 的 TLS 服务，通过 Rust [配对核验](../crates/client/src/pairing.rs)核对服务证书指纹并生成确认码，再发送一次性请求编号、临时 PIN 和设备名称；跨网首次连接时，Android 使用电脑端生成的 8 位一次性配对码经信令服务建立临时配对通道（`--allow-pair 1`），由 Rust `OneTimeCode` 与 `decide_bridge_probe` 统一约束单次兑换、已配对恢复与防降级策略，授权确认并落库后销毁临时通道、按 Rust `registration_retry_delay` 切回已配对跨网连接进入桌面。授权前失败会阻止旧码重试并要求重新输入新码。同时，Moonlight 以同一编号发起配对。Windows 匹配请求编号和来源地址，在两端展示由主机指纹前缀与临时 PIN 组成的确认码。Windows 用户核对并允许后，主机程序向 Sunshine 本机管理接口批准对应请求；拒绝或超时会结束本次授权。[安卓授权通道](../apps/android/src/main/java/com/limelight/FlashLinkConsent.java) · [Windows 授权处理](../crates/host-windows/src/service.rs)
3. **保存身份。** Moonlight 完成握手并核对主机证书后，Android 将主机身份写入其设备库。Sunshine 保存已授权的客户端身份。Windows 单文件安装版将用户证书、配对记录和日志放在安装目录的 `DemoHost` 子目录，默认位置为 `%LOCALAPPDATA%\FlashLink\DemoHost`。[客户端身份处理](../apps/android/src/main/java/com/limelight/FlashLinkSessionActivity.java) · [Windows 配置目录](../crates/host-windows/src/service.rs)
4. **再次连接。** Android 从新的发现应答取得最新地址，用保存的证书验证主机和配对状态，通过已认证连接读取应用列表并由 Rust [桌面选择](../crates/client/src/session.rs)核对 `Desktop` 的实际应用 ID 与占用状态，再启动原生播放器。电脑更换局域网 IP 后仍可按证书识别；主机证书变化或配对已失效时，需要重新确认。

## 播放、重连与隐私

Flutter 呈现手机设备列表及平板的列表／详情双栏。串流打开后由 Android 原生播放器管理覆盖在画面上的鼠标和工具面板。播放器将分时段的接收帧、提交至 Surface 的帧以及丢帧写入诊断计数。[原生播放器](../apps/android/src/main/java/com/limelight/FlashLinkGame.java)

Windows 的[同步连接循环](../crates/client/src/transport.rs)、Android 的 [JNI 适配器](../crates/client/src/android_session.rs) 以及 Apple（iOS / iPadOS / macOS）的 [C11 ABI](../crates/client/src/c_api.rs) 与 [Swift 会话桥](../engines/apple-player/Sources/FlashLinkApplePlayer/ApplePlayerSessionAdapter.swift) 都通过 [`Session::handle`](../crates/client/src/lifecycle.rs) 驱动一次连接，并共用同一套发现解析、证书核验、确认码、一次性跨网配对码、`Desktop` 选择与已知地址优先级策略。平台传入尝试编号、事件与单调时间，执行返回的动作。Rust 保存连接阶段、恢复截止时间和退避次数。网络、凭据、授权交互、播放器和定时器由平台管理，媒体帧留在原生管线。

| 平台上报的事件 | 会话返回的动作 |
| --- | --- |
| 首次连接、手动重试、到达重试时间 | `Prepare` 分配新尝试编号。准备、播放、定时器和清理回调沿用这个编号，过期回调被忽略。 |
| 需要首次确认、目标已核验 | `RequestAuthorization` 允许首次确认。恢复和自动换路期间禁止重新配对。`StartPlayer` 在同一次尝试中只发一次。 |
| 已建流、首帧已呈现 | `AwaitFirstFrame` 等待视频，只有 `CommitRoute` 允许记录成功地址。 |
| 播放中断、播放器已停止、通道已释放 | 依次执行 `StopPlayer` 和 `CloseChannel`。收到 `Released` 后才决定换路、安排重试或结束。清理期间的取消、主动退出或解码失败可以阻止网络重试。 |

界面通过 `Session::snapshot` 一次读取当前尝试的阶段、实际路径与承载、错误类别、恢复截止时间、下次重试时刻、次数及可用操作。设备名称和界面文案由平台按请求补充，快照不包含配对码、凭据或原始错误。通道准入时报告链路，释放时清除；终止后仅保留错误类别，手动重试时清除。Android 读取过期请求或尝试的快照会得到空值。Windows 在显示重试操作前还会检查目标，已消费的配对码不能重用。

Android 沿用 Dart 通过 C ABI 申请的连接编号。播放器退出后，父页面核对尝试编号、关闭对应通道，再向 Rust 确认清理完成。首次准备页面重建或用户重试声音检查时分配新尝试编号。已有播放器时，重建的页面只等待它返回。自动恢复期间若没有播放器且页面离开前台，Android 会取消恢复。进程重启后用户从设备列表重新连接。[生命周期测试](../crates/client/tests/lifecycle.rs)覆盖跨请求回调、换路顺序和超时边界。

[C 核心](../engines/client-core/src/Connection.c)派发异步断流通知时保存监听器编号和控制链路中断标记。[Android 播放器](../engines/android-player/app/src/main/java/com/limelight/nvstream/jni/MoonBridge.java)只把通知交给匹配的监听器。这样旧连接的错误不会误投给新播放器，也能区分返回相同错误码的 ENet 断开和本地内存分配失败。

首次授权成功即保存身份。Android 收到 MediaCodec 首帧呈现通知后，按实际渲染时间判断是否超时。确认成功后才记录路径并解除恢复超时。更新已有配对的地址时，在同一写事务内核对设备、证书和尝试编号。首帧前遇到传输故障且有可用的个人中继时，可单独尝试一次中继。主动退出、本地解码错误、身份不符和授权撤销都不会自动换路。

画面出现后发生网络中断，直接地址的恢复窗口为 15 秒，桥接为 65 秒。Android 用 `elapsedRealtime` 计入播放器退出和后台等待的时间。连续播放满 15 秒后再次断网，才开启新窗口。常规退避为 750 毫秒、1.5 秒、3 秒，之后每次 4 秒。Android 在直连失效或持续丢帧后可立即切换到可用的个人中继。恢复期间若 `locate` 返回 404，客户端最多再查 8 次，不延长截止时间。每次都重新读取配对、身份、信令和路由配置，与原会话核对后签名发起查询。首次连接的 404、明确拒绝、证书或签名失败立即终止。[Android 重连](../apps/android/src/main/java/com/limelight/FlashLinkReconnect.java) · [签名查询](../apps/android/src/main/java/com/limelight/FlashLinkWanRoute.java) · [JNI 场景测试](../apps/android/src/test/java/com/limelight/FlashLinkSessionTest.java)

Windows、Android 与 Apple 控制端使用[同一套已知地址优先级](../crates/client/src/session.rs)。先试当前链路（含热点），再试最近成功的非旧私网地址、手动指定地址和其他公网地址。离开原局域网后，未手动指定的私网及链路本地 IPv4 仍保留在末尾，供 VPN 等路由使用。同组优先最近成功显示首帧的地址，历史记录不会把已删除的地址重新加入。Windows 当前选择或刚发现的局域网地址优先于缓存。Windows 针对已配对电脑的发现请求收到匹配回复后立即开始验证。两端仍需核验主机证书、设备标识和配对状态。视频接收线程从开始轮询起给首个完整关键帧 10 秒，零散分片不会重新计时。[视频接收](../engines/client-core/src/VideoStream.c)

Windows 主进程提供系统托盘、逐设备撤销和报告导出。EXE 和便携 ZIP 都嵌入了 MttVDD 驱动、签名目录和默认配置。安装向导预先部署防窥组件，便携版和需要补装的主机可在开启防窥时请求管理员授权。防窥默认关闭，主机只在用户开启、已授权安卓会话仍在线且虚拟显示输出可用时切换显示。[内置显示组件](../crates/host-windows/src/privacy_driver.rs) · [主机会话](../crates/host-windows/src/service.rs)

Windows 安装包自带 FlashLink Stream Runtime。用户首次批准安装后，主机会随启动请求系统服务在当前已解锁的本机控制台会话运行 DXGI 串流引擎。主机退出、会话锁定或登出时，服务结束引擎。系统引擎使用受保护的配置及配对记录，只有本机管理员能批准新增设备。主机通过本机 TLS 管理接口处理声音、显示器和防窥所需的会话状态。

普通串流期间，Android 使用双向 TLS 发送 `FLASHLINK_STREAM/3` 心跳。已解锁会话切到其他输入桌面时，普通主机会在回复中附上 `RESTRICTED`。系统引擎可以直接捕获安全桌面。兼容旧主机时，Android 按原序号重发 v1 或 v2 心跳。[Windows 桌面状态](https://learn.microsoft.com/windows/win32/api/winuser/nf-winuser-getuserobjectinformationw) · [串流中的权限提示](usage.md#windows-弹出管理员授权时)

Android 通过同一条双向 TLS 控制通道查询和切换防窥。Windows 主机用客户端证书同时核对已启用的配对记录及 Sunshine 当前运行的串流。Sunshine 在 launch/resume 的 TLS 连接上取得客户端证书。多个控制端共享同一个显示守护进程，只有守护进程核实当前仅有 MttVDD 虚拟输出后才回报「已开启」。最后一台设备主动退出时按其选择恢复显示。所有会话失去心跳约 5 秒后进入 15 秒宽限期，超时后守护进程结束串流并等待 Windows 确认锁定，再释放虚拟显示器并恢复实体屏。已授权串流期间的持续显示故障仍使用原布局回退，并向用户报告防窥已退出。[显示拓扑](../crates/host-windows/src/privacy_display.rs) · [隐私守护进程](../crates/host-windows/src/privacy.rs) · [会话控制](../crates/host-windows/src/service_privacy.rs)

安装或更新 FlashLink 托管的 MttVDD 时，安装器按[驱动模式上限](https://github.com/VirtualDrivers/Virtual-Display-Driver/issues/355)计算可用数量。每个不同的尺寸都展开全部全局刷新率，另加每条显式刷新率，重复也计数。两张模式表合计最多 200 条，因此单表最多 100 条。安装器识别并替换旧版批量添加的预设，优先保留实际桌面尺寸及用户配置，剩余额度用于少量虚拟屏选项。自定义配置超限时会报错并保留原文件。

启用驱动前，守护进程记录实体屏拓扑、桌面像素、DPI、图标和窗口。驱动启动后，Windows 可能立即切回上次的虚拟屏，因此守护进程在切换前就保存原布局。首次进入沿用实体主屏尺寸。用户临时切换虚拟分辨率时，按可用工作区投影窗口，按 Explorer 网格间距定位图标。守护进程会在桌面稳定后再次检查，退出或回滚时即使 Windows 已经自行恢复原显示路径，也会用快照校正布局。

## 会话内录制电脑快捷键

Android 通过配对的 TLS 控制通道发送 `FLASHLINK_SHORTCUT/1 start|poll|cancel <token>`。每次录制都生成新的随机标识。Windows 将请求绑定到唯一活动串流的证书、会话和标识。配对中、锁屏、防窥、多设备串流或心跳未就绪时，手机会收到对应的状态。

Windows 先返回 `STARTING`，在前台异步激活录制标签。获取焦点后返回 `WAIT`。如果 Windows 未自动授予焦点，标签显示「允许录制」和「取消」，手机收到 `APPROVAL`。此时即使标签获得焦点，也必须点「允许录制」才开始接收按键。标签使用 Direct2D、DirectWrite 和控制台自带的 IBM Plex Sans SC 字体绘制，只处理标签可见且具有前台焦点时收到的按键消息。

录到第一组后停止录入并保留标签，下一次轮询取回一次性的 `SHORTCUT/1 OK <虚拟键码> <修饰键掩码>`，仅含修饰键时键码为 0。手机显示预览并继续轮询。用户在手机决定是否保存，两种选择都通过 `cancel` 关闭主机的临时标签。录制没有固定时长限制，失焦、会话结束或连续 4 秒未收到轮询时取消。

## 会话内调整串流画质

安卓打开画面设置时，通过已配对的 TLS 控制通道发送只读请求 `FLASHLINK_DESKTOP/1 query`。Windows 核对活动会话后返回 `DESKTOP/1 OK <宽> <高> PRIMARY` 或 `DESKTOP/1 OK <宽> <高> VIRTUAL`。数值来自当前主屏桌面的源模式，独立于控制端面板和编码视频尺寸。切换副屏不会改变 Windows 主屏。收到 `NO`、`DESKTOP/1 UNAVAILABLE` 或查询超时时，客户端仍可手动选择串流尺寸。

防窥期间，查询回包的 `VIRTUAL` 后可附加空格分隔的驱动可用尺寸，如 `2400x1080 2560x1600`，整行最多 512 字节。安卓优先选取驱动和解码器都支持的同宽高比尺寸。用户选择同步虚拟屏并应用后，客户端先等待画质变更全部确认，再发送 `FLASHLINK_DESKTOP/1 virtual <宽> <高>`。Windows 仅在已确认防窥、唯一在线的已配对会话仍有效时转交守护进程。守护进程复核时限和独占的 MttVDD 目标，重新枚举支持的模式，验证并临时应用指定尺寸。只有读回相同尺寸时才返回 `DESKTOP/1 OK <宽> <高> VIRTUAL`。请求不启动防窥，不改实体屏，超时或失败时客户端提示未确认且不自动重试。

首帧显示后，Android 在当前 Sunshine 会话的加密可靠 ENet 控制通道查询码率调节能力。`0x6A40` 请求携带两个小端 32 位整数，分别为非零请求编号与目标总码率（Kbps，零表示查询）。主机按建流方式扣除纠错、音频和协议开销，通过 `0x6A41` 返回请求编号、结果和已确认的总码率。使用 NVENC 时，主机查询实际协商的编码格式是否支持动态码率，并在两帧之间调用 `NvEncReconfigureEncoder`。

帧率使用独立的请求与回执（`0x6A42`、`0x6A43`），查询格式相同，目标值用整数 FPS 表示。主机调整当前会话的编码节奏和 NVENC 的帧率参数，Windows 共享采集按活动会话所需的最快节奏运行。各会话独立限帧，桌面显示模式保持原样。Android 按主机确认的帧率更新播放器的呈现节奏。

分辨率请求与回执使用 `0x6A44` 和 `0x6A45`。尺寸字段的高 16 位是宽度，低 16 位是高度，零表示查询。主机为当前会话准备目标尺寸的缩放器和编码器，在新尺寸的关键帧就绪后切换，并更新指针坐标映射。Android 检查所选解码器的自适应播放能力、已分配的尺寸上限以及目标尺寸与帧率的组合。播放器按解码输出更新画面布局，主机回执与新尺寸的画面均到达后才保存设置。

Windows 的 Intel Quick Sync 会话使用独立的 D3D 设备在后台准备替换编码器。码率、帧率和尺寸请求共用一个待处理位置。新编码器输出与当前帧序号一致的关键帧后，主机才切换编码器并确认参数。准备失败或超时则继续使用原编码器。只有尺寸改变才更新指针映射，只有帧率改变才调整采集节奏。音频、输入和防窥心跳继续使用原会话。

Android 分别探测各项能力，按请求编号匹配回执。打开画面设置时会重试临时失败的查询，切换显示器或防窥状态后重新探测。设置请求超时后会查询实际值。一次应用多项设置时，降帧先于调整尺寸，升帧在尺寸切换后执行，最后调整码率。每步完成后才发下一条请求。当前会话不支持切换时可将设置保存至下次连接。[主机控制通道](../engines/host/src/stream.cpp) · [公共核心控制通道](../engines/client-core/src/ControlStream.c) · [Android 请求处理](../apps/android/src/main/java/com/limelight/FlashLinkLiveSetting.java)

## 串流中的系统指针

Android 在同一条加密控制通道发送 `0x6A46`。请求包含非零编号和操作值，`0` 查询、`1` 显示、`2` 隐藏。Windows 通过 `0x6A47` 返回请求编号、状态和当前显示策略。播放器切到触控板时请求显示指针，切回直接触控时恢复用户保存的偏好。

Windows Desktop Duplication 在静止桌面上也会用缓存的画面重新合成指针。Windows Graphics Capture 使用采集会话自己的指针开关。两个客户端共享同一份桌面采集时优先显示，两者断开后新会话从默认显示开始。[Android 指针控制](../apps/android/src/main/java/com/limelight/FlashLinkCursor.java) · [Windows 采集实现](../engines/host/src/platform/windows/)

## 串流声音与 Windows 主音量

两个安卓入口读写同一组播放位置和断开偏好。播放器启动前会用已配对证书探测主机能力。支持声音控制时，Moonlight 请求 Sunshine 保留 Windows 默认播放设备。安卓单独调整串流 `AudioTrack` 的增益，所以「仅电脑播放」也能读到用户真实的媒体音量。老主机沿用 Moonlight 的播放协商。[安卓设置](../apps/android/src/main/java/com/limelight/FlashLinkAudio.java) · [播放器](../apps/android/src/main/java/com/limelight/FlashLinkGame.java)

两端都支持开流前静音时，选择「仅手机或平板播放」会先向 Windows 发送准备请求。Windows 枚举当前已启用的播放设备，逐个确认静音后才应答，安卓收到确认才启动媒体。若启动取消或准备心跳过期，主机会撤销这次临时静音。串流建立后，安卓通过双向 TLS 心跳更新播放位置、断开策略、媒体音量百分比和静音状态。Windows 按客户端身份、会话编号和包序号接收更新。主动退出附带最终音量。在同一会话内调整画质期间，现有声音心跳持续运行。[安卓会话通道](../apps/android/src/main/java/com/limelight/FlashLinkPrivacyLease.java) · [Windows 消息处理](../crates/host-core/src/audio_wire.rs)

「仅手机或平板播放」覆盖整个串流桌面。即使游戏走默认音箱、播放器单独走 USB 耳机，控制端也能听到两者。Windows 主机对就绪的播放端点施加临时静音，同时保留各端点的音量滑块，并在串流中检查新接入的设备。主机会记录自己施加的静音，以便切换播放位置或重启后恢复。原先由用户静音的设备保留原状态。[声音策略](../crates/host-windows/src/audio.rs) · [设备恢复记录](../crates/host-core/src/audio_recovery.rs)

串流引擎优先使用 Windows 进程回环采集引擎进程树以外的系统播放流。这条路径独立于物理输出，防窥模式使 HDMI 端点下线时可以继续采集。无法打开进程回环时，引擎分别打开可用播放端点的 WASAPI 回环，将音频转换为 48 kHz，按数据包的时间戳对齐并混音。此时各端点的实际采集电平仍取决于其驱动。切回「两端同时播放」或「仅电脑播放」后，引擎恢复原有的端点采集。[Windows 音频](../engines/host/src/platform/windows/audio.cpp) · [微软进程回环说明](https://learn.microsoft.com/en-us/samples/microsoft/windows-classic-samples/applicationloopbackaudio-sample/)

声音心跳超出宽限期时，主机检查 Sunshine 是否仍持有媒体音频端口。媒体仍在线时保留当前路由。会话结束时，「跟随」把控制端最后上报的音量和静音状态应用到 Windows 默认输出，其余设备撤销本次临时静音。「保持电脑静音」使仅手机播放时在用的输出继续静音，并保留各端点音量。[媒体端口检查](../crates/host-windows/src/media_transport.cpp) · [Windows Core Audio](../crates/host-windows/src/audio_endpoint.cpp)

## 外设输入链路（Android 控制端）

蓝牙 / USB 键盘、鼠标和手柄由 FlashLink 原生播放器处理，Android 输入适配层针对三类问题做了调整。[Android 播放器](../engines/android-player/README.md)

**鼠标。** `Game.handleMotionEvent` 原本在指针捕获未生效时直接吞掉所有鼠标事件，包括按键和滚轮。现在未捕获时只记录一次告警并继续处理：坐标模式按设备能力决定并记住，能上报相对轴的设备一律按相对位移转发，鼠标静止时只发按键和滚轮而不会先发一次绝对坐标；不能上报相对轴的设备依次尝试设备坐标范围、笔事件和视图坐标，Activity 级事件（`view == null`）改用窗口坐标映射到视频区域。`AndroidNativePointerCaptureProvider` 只跳过非外部的触屏设备，外部复合外设（例如带触控板的蓝牙键盘）可以正常捕获；`requestPointerCapture()` 被拒绝时记录日志并最多重试 4 次，`isCapturingActive()` 只在视图真正持有捕获时返回真。

**键盘。** `ControllerHandler.isGameControllerDevice()` 原本把 `device == null` 和任何非字母布局的设备判成手柄：前者让按键在上下文缺失时被吞掉，后者会误伤报告为非字母布局的蓝牙键盘。现在无设备时按键盘处理，非字母布局但带打字键（A / Z / 0 / 9 / 空格 / 回车）的设备也交给键盘翻译器。

**手柄与复位。** 新增 `ControllerHandler.releaseAll()`：对已上报给电脑的手柄清零按键、摇杆、扳机和组合键模拟状态，再发送一次归零报文；本来就是中性的手柄不会重复发送。`Game.setInputGrabState(false)`、失焦、暂停、打开控制中心和断开都会调用它，同时 `releaseMouseButtons()` 释放仍按住的鼠标按键。USB 手柄由驱动线程上报完整状态、不经窗口焦点分发，因此新增 `ControllerHandler.setUsbGamepadForwarding()`：失去输入焦点、进入后台或画中画时暂停上报，重新获得焦点后恢复。

**焦点。** 控制中心、悬浮球和面板控件不再设置 `focusable`，物理键盘输入始终回到串流画面；面板收起、对话框关闭、首帧遮罩消失和 `onResume` 时显式调用 `restoreStreamFocus()`，把焦点交回 `StreamView` 并重新申请指针捕获。控制中心是同一窗口内的浮层，打开时不会触发失焦，所以 `open()` 先调用 `releasePhysicalKeys()` 释放已转发的物理按键，再按现有逻辑处理后续按下与松开。录制自定义按键和「输入文字」期间不抢输入框焦点。[播放器](../apps/android/src/main/java/com/limelight/FlashLinkGame.java) · [控制中心](../apps/android/src/main/java/com/limelight/FlashLinkStreamTools.java) · [悬浮球](../apps/android/src/main/java/com/limelight/FlashLinkControlDock.java)

## 手柄转发

控制端手柄输入由 Moonlight 原生通道上报，主机端由 Sunshine 写入虚拟手柄驱动。FlashLink 只负责让引擎在驱动可用时接受手柄，并在驱动缺失时保持普通串流可用。

主机每次启动引擎前调用 `gamepad::detect()` 读取 ViGEmBus 设备节点状态。仅在设备运行时启用 `controller`。`gamepad_driver` 固定为 `vigembus`，`gamepad` 保持引擎默认的 `auto`，由控制端上报的类型决定虚拟手柄类型（PlayStation 风格、带陀螺仪或带触摸板 → DualShock 4，其余 → Xbox 360）。[引擎配置](../crates/host-core/src/profile.rs) · [驱动检测](../crates/host-windows/src/gamepad.rs)

检测是只读的。`gamepad.rs` 用 SetupDi 枚举当前设备，按硬件 ID 是否包含 `vigembus` 匹配（覆盖 `Root\ViGEmBus` 与 `Nefarius\ViGEmBus\Gen1`），再用 `CM_Get_DevNode_Status` 区分「正在运行」「正在启动」「需要重启」和「状态异常」。多台匹配设备同时存在时，正在运行的设备优先。

安装向导沿用可用的 ViGEmBus 设备。需要安装时，已获授权的进程在 `%ProgramData%` 下创建随机目录，创建时即设置所有者为 Administrators，仅 SYSTEM 和 Administrators 有权访问。`host_update::fetch` 将官方 v1.22.0 安装包下载至此，核对大小与 SHA-256 后执行 `/quiet /norestart /log`。向导清理临时目录，汇总退出码 3010 和设备重启提示。

设置页单独补装时，普通用户进程先下载到 `DemoHost/gamepad/` 并校验，再通过 `runas` 启动 `--install-gamepad-driver`。提权进程将文件复制到同样受保护的随机目录，限制最大复制长度并再次校验。安装结束后删除副本，再向用户开放 `install.log` 的读取权限。两种流程均在安装后复查设备状态，最多等待 10 秒。

`service.rs` 用 `GamepadSetup` 状态机在后台线程执行安装，主循环只轮询结果，不会阻塞引擎或正在进行的串流；每次启动引擎时，界面直接采用引擎配置所用的那一次 `gamepad::detect()` 结果，不会沿用上一轮会话的旧结论。引擎就绪等待期间收到的安装请求由 `StartupCommands` 保留，引擎就绪后立即执行——原生窗口发出请求后就禁用按钮，请求不能被静默丢弃。安装成功且没有活动会话、没有待授权请求、防窥未开启、媒体空闲时，主机结束并重启引擎，让 `controller=enabled` 生效；否则提示串流结束后自动重启。`ui_bridge.rs` 在快照里增加 `gamepad { control, message }`，并接受 `install_gamepad_driver` 命令。Flutter 控制面板在「常规设置」渲染手柄卡片，Win32 兜底窗口提供同一按钮。[主机状态机](../crates/host-windows/src/service.rs) · [界面桥接](../crates/host-windows/src/ui_bridge.rs) · [兜底窗口](../crates/host-windows/src/gui.rs) · [控制面板](../apps/flashlink_host/lib/pages/settings_page.dart)

驱动就绪后，引擎为每个控制端手柄分配虚拟设备并注册震动通知，电脑端的震动与 DualShock 4 灯条颜色通过同一条加密控制通道回传。会话停止时引擎把键盘、鼠标和手柄状态一并归零，最后一个会话结束且没有运行应用时销毁虚拟手柄。这部分逻辑位于[主机输入模块](../engines/host/src/input.cpp)。[引擎构建](../crates/host-windows/build-engine.sh)

ViGEmBus 是已归档的第三方项目，仓库不内置其二进制。主机检测到系统开启内存完整性（HVCI）时只在界面提示风险，不阻止安装。

## Windows 安装与维护

单文件 EXE 启动 Flutter 安装向导。用户进程负责校验、解包和 Windows 当前用户集成。安装目录内的 `Application`、`Engines`、`UI`、`Updates` 和 `DemoHost` 分别保存主程序、普通串流引擎、界面、更新缓存和用户资料。升级优先读取当前用户的标准卸载注册项，兼容默认目录中的旧版。运行中的主机按自身路径和 `.flashlink-install.json` 定位安装目录，内置更新也使用该目录。[安装流程](../crates/host-windows/src/setup.rs) · [文件与注册](../crates/host-windows/src/setup/files.rs) · [更新](../crates/host-windows/src/host_update.rs)

安装向导用一次 UAC 授权启动系统组件进程。该进程核对调用方与 Windows 会话，按固定组件名接收请求并逐项回报结果。失败项可单独重试。FlashLink Stream 由 MSI 部署到受保护的系统目录，VDD 服务也使用单独的受保护副本。六条入站规则只允许专用网络的本地子网访问发现、审批和串流端口，分别绑定主程序、普通引擎和系统引擎。[授权与通信](../crates/host-windows/src/setup/machine.rs) · [组件部署](../crates/host-windows/src/setup_components.rs) · [防火墙](../crates/host-windows/assets/firewall.ps1)

安装完成页在后台分别检查物理 Wi-Fi、以太网连接和防火墙规则。只有安装向导接受更改网络类别的请求。用户确认后，独立的 UAC 进程会核对调用者、网卡、地址、网关和连接时间，只对仍然匹配的单个公用网络执行更改并复查。[连接识别](../crates/host-windows/assets/lan-profile.ps1) · [规则核对](../crates/host-windows/assets/check-firewall.ps1)

「本机被控」开启且引擎在线时，控制面板只读检查当前网络、规则和监听端口。附近发现使用 UDP 47980，连接授权使用 TCP B−8，串流引擎检查 TCP B−5、B 和 B+21，其中 B 为实际基准端口。检查会核对监听进程，无法证明路由器允许其他设备访问。[本机检测](../crates/host-windows/src/lan_diagnostics.rs)

卸载和覆盖安装先检查防窥恢复记录，等待守护进程恢复实体屏，然后持有守护锁直到主机退出。未完成的显示恢复会阻止后续操作。卸载按设备实例记录识别 FlashLink 安装的 MttVDD，只尝试移除本次新增且 INF 与内置内容一致的驱动包。Windows 仍在使用的共享包予以保留。ViGEmBus 与用户资料均需用户另行勾选才会删除。[显示恢复](../crates/host-windows/src/privacy.rs) · [虚拟屏设备归属](../crates/host-windows/src/privacy_driver_ownership.rs)

## 构建

[仓内主机引擎](../engines/host/README.md) 提供 Windows 和 macOS 的独立构建入口。两端共享 C++ 会话与媒体实现，平台目录负责采集和输入适配。CI 同时编译主机和客户端的协议实现，检查报文布局、RTSP 解析和纠错互通。此构建用于迁移验证，尚未接入以下发布流程。

Windows 直接从 `engines/host` 编译主机引擎和服务，共享由源码、依赖、工具链、版本与构建选项计算出的构建 ID。引擎嵌入 UTF-8 清单，通过 Windows 宽字符命令行读取路径，文件操作保留 Unicode。主机在普通引擎就绪前持续读取标准输出和标准错误，提前退出时提取本次启动的错误摘要。打包工具校验官方资源包和引擎构建记录，将引擎及归档的 SHA-256 编入 Rust 主程序，再生成单文件 EXE 和便携 ZIP。两种发行格式都内置同一套 Flutter 控制面板。[引擎构建](../crates/host-windows/build-engine.sh) · [产物校验](../crates/host-windows/engine_manifest.py) · [启动日志](../crates/host-windows/src/engine_log.rs) · [Windows 打包](../crates/host-windows/bundle.py) · [迁移验证与性能基线](windows-host-engine-validation.md)

Android 与 Windows 播放器直接编译 [FlashLink 客户端公共核心](../engines/client-core/README.md)。两个平台共用建流、加密控制消息、端口偏移、音视频收包和纠错实现。Android 通过 [NDK 构建](../engines/client-core/Android.mk) 将静态库链接进 JNI，Windows 通过 [CMake](../tools/win-player/CMakeLists.txt) 将其链接进播放器。平台各自负责解码、渲染和输入适配。

[Android 构建脚本](../apps/android/build.py) 直接编译[仓内播放器](../engines/android-player/README.md)。产品 Java 和资源仍在 `apps/android/`，与播放器使用同一个 Gradle 应用模块。JNI 只链接 `engines/client-core/` 中的公共核心。Flutter AAR、Rust 客户端和 WAN 桥随包发布，生成的配置、许可和原生库按 ABI 与构建类型隔离。
