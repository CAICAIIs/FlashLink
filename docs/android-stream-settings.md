# Android 播放设置逐项核查

对应 [#106](https://github.com/RicardoMin/FlashLink/issues/106)。按 [Android 播放器源码](../engines/android-player/app/src/main/java/com/limelight/Game.java)、[FlashLink 播放器](../apps/android/src/main/java/com/limelight/FlashLinkGame.java)、[Windows 主机配置](../crates/host-core/src/profile.rs)和[主机控制通道](../engines/host/src/stream.cpp) 核查读写路径。以下是源码结论，硬件兼容性仍需真机验证。

## 播放设置首页

「画面设置」与串流中的控制中心共用 `FlashLinkQualityDialog`。流畅、高清、超清分别对应 10、20、40 Mbps，和自定义码率共用一个键。连接时 `Game` 从 `PreferenceConfiguration` 读取参数交给 `StreamConfiguration`，Sunshine 在 `rtsp.cpp` 解析。会话内即时调整另需编码器和解码器支持。

| 设置键 | 实际作用与条件 |
| --- | --- |
| `list_resolution`、`flashlink_resolution_tier` | 分别保存视频像素和档位。播放设置与悬浮球共用目标参数。「自动」显示实际适配的尺寸，固定尺寸为 1280×720、1920×1080、2560×1440、3840×2160。防窥期间需明确选择「同步虚拟屏」并应用才会临时改变虚拟桌面。 |
| `list_fps` | 请求目标帧率。实际渲染帧率受采集、解码、屏幕及帧同步策略影响。 |
| `seekbar_bitrate_kbps` | 保存总目标码率，范围 0.5–150 Mbps。Sunshine 扣除纠错、音频和协议开销后分配视频码率。 |
| `flashlink_auto_bitrate` | 默认关闭。开启后以用户选择的总码率为上限，在支持实时调参的会话内临时降档和回升。 |
| `flashlink_audio_route` | `FlashLinkAudio` 选择两端、仅本机或仅电脑。播放器控制本机静音，主机通过音频控制通道或兼容模式处理。 |
| `flashlink_audio_after` | `FlashLinkPrivacyLease` 发送断开后同步音量或静音的选择。需 Windows 音频控制通道，兼容模式不生效。 |
| `flashlink_touchscreen_trackpad` | `Game.setTouchscreenTrackpad` 切换直接触控和触控板。控制中心写回同一键。 |
| `flashlink_trackpad_sensitivity_tenths` | `FlashLinkTrackpadSlider` 和 `FlashLinkTrackpadMotion` 共用 0.3×–6.0× 的指针速度，影响触控板移动和拖动。 |

## 自动码率与验证

[会话控制器](../apps/android/src/main/java/com/limelight/FlashLinkAdaptiveBitrate.java) 只处理首帧后的新视频窗口。直连和经过桥的会话共用同一逻辑。固定模式记录建议值，自动模式在主机确认支持后才发送。画面设置打开或其他编码变更尚未完成时，暂停自动调整。重连会重新探测能力、建立 RTT 基线。

自动设置和首次查询核实都超时后，暂停调节。在进入未知态约 5 秒、15 秒时，借前台空闲的会话采样最多再读两次当前值，错过的查询会合并。不会重发设置请求。打开画面设置会接管核实，手动编辑、切换显示或退出会取消旧补查。旧主机明确拒绝实时调节时不补查。

连续两个约一秒的窗口出现明显帧损失，或活跃画面下 RTT 持续高于本次会话基线，建议降至主机确认值的 60%，最低 0.5 Mbps。解码过慢时需要额外网络证据。成功调节后至少间隔四秒，主机拒绝后退避三十秒。静止画面、低渲染帧率或单次弱网通知本身不会触发降档。

连续八个健康窗口可小步上调。另允许八窗内仅有一个帧号缺口，要求至少 200 个预期帧，末两窗完整，每窗均活跃、解码正常且有独立的新鲜低延迟样本。此类试探后 15 秒内再次下调，则暂停此类试探 30 秒。无损回升、快速降档、路径基线学习仍走原规则。这些阈值待真机校准。

[JVM 回归](../apps/android/src/test/java/com/limelight/FlashLinkAdaptiveBitrateTest.java) 以 60 fps、30 ms RTT、50 ms 模拟回执回放。先每秒缺 10 帧持续 12 秒，使目标从 40 降至 8.64 Mbps。接下来每 7 秒缺 1 帧，旧策略 180 秒仍未上调，新策略第 9 秒开始试探，第 135 秒回到上限。无损组保持 128 秒，每 4 秒缺 1 帧组仍不试探。时间按发送请求所在秒窗计。该回放只验证控制器，不代表真机可用带宽或可读性。

**诊断口径**　「复制最近串流诊断」按设备保存最近播放的 64 条事件，自动恢复跨尝试保留，手动重试重新开始。只在播放器结束尝试时写入。时间从首个播放器启动算起，`player_first_frame_ms` 从当前播放器启动算起，`recovery_first_frame_ms` 从判定中断算起。视频窗最大间隔包含静态桌面，音频欠载增量无法直接推算断音时长。

在测试机执行 `python test/test_flashlink.py --mode field --android`，报告的 `android.playback` 分尝试列出实际路径、传输、码率和 RTT 采样。只读取对应应用和标签，旧日志和缺失字段按可用程度展示，日志时间可能受系统校时影响。复测应同时记录实际路径、运动片段、外部音频回采和点击到屏幕反馈。

用同一台 Windows 主机、同一部 Android 手机和同一段持续运动的画面，固定路径，设置 40 Mbps，交替测试关闭和开启自动调节。链路按 **40 → 10 → 40 Mbps** 限速，分别记录降档和恢复用时、画面冻结总时长、音频欠载增量、控制超时率与 P95 延迟、点击到画面反馈时间。另测短时丢包和抖动。关闭浮窗复测，降档时手动改码率并断线重连，检查用户设置及桌面尺寸。

在 `adb logcat -v epoch -s FlashLinkSession:D` 中对齐 `STREAM_PATH`、`STREAM_RTT`、`VIDEO`、`STREAM_BITRATE` 和 `AUTO_BITRATE_RESULT`。`video_rx_kbps` 只计交给解码器的视频数据，控制器中的码率是音视频总预算。`audio_underruns` 是本机 AudioTrack 累计欠载次数，-1 表示不可用。主机实际发送量和队龄需另行采集。冻结、断音时长和点击反馈需配合录制或外部测量。

## 外设与手柄

实体手柄由 `ControllerHandler` 处理。Windows 端由 Sunshine 的 `platform/windows/input.cpp` 通过 ViGEmBus 转发手柄输入及振动反馈。体感与原生手柄触摸板还需支持这些功能的虚拟手柄（如 DS4）和游戏。鼠标、键盘输入不依赖 ViGEmBus。

| 设置键 | 实际作用与条件 |
| --- | --- |
| `checkbox_mouse_nav_buttons` | `Game` 把鼠标后退、前进侧键转发为 X1、X2。 |
| `checkbox_absolute_mouse_mode` | `Game`、`RelativeTouchContext` 和 `FlashLinkStreamTouch` 将相对位移转换为位置上报，适合桌面。受 Android 指针捕获和设备支持限制。 |
| `seekbar_deadzone` | 过滤实体摇杆中心附近的微小偏移，减少漂移。 |
| `checkbox_multi_controller` | 控制手柄编号和连接掩码。关闭时多个手柄共用玩家一。 |
| `checkbox_flip_face_buttons` | 对 Android 按键事件交换 A/B、X/Y，不改 FlashLink 虚拟按键布局。 |
| `checkbox_mouse_emulation` | 允许长按实体手柄的开始键切换鼠标模拟。 |
| `analog_scrolling` | 选择鼠标模拟时用于滚动的摇杆或关闭摇杆滚动。 |
| `checkbox_gamepad_touchpad_as_mouse` | 将手柄触摸板滑动交给鼠标处理。关闭时优先发送手柄触摸事件。 |
| `checkbox_gamepad_motion_sensors` | 读取手柄加速度计或陀螺仪。Android 13 及以上支持，Android 12（API 31）仅尝试 Sony 和 Nintendo，API 32 跳过。 |
| `checkbox_gamepad_motion_fallback` | 玩家一的系统手柄没有可用体感数据源时，可改用手机的加速度计或陀螺仪。 |
| `checkbox_usb_driver` | 有 USB 主机能力时，`Game` 可绑定 `UsbDriverService`，接管兼容的 Xbox One、Xbox 360 手柄或接收器。 |
| `checkbox_usb_bind_all` | 开启内置 USB 驱动后，`shouldClaimDevice` 也尝试接管系统已识别的兼容设备，仍需 USB 授权。 |
| `checkbox_vibrate_fallback` | `handleRumble` 找到玩家一的实体手柄但无法驱动其振动时，改用手机振动。 |
| `seekbar_vibrate_fallback_strength` | 仅调节上述替代振动的强度，需要手机支持振幅控制。 |
| `checkbox_vibrate_osc` | `handleRumble` 收到玩家一的游戏振动、虚拟手柄活跃且无匹配实体手柄时让手机振动。虚拟按键的本地触感由控制中心单独管理。 |

## 高级设置

| 设置键 | 实际作用与条件 |
| --- | --- |
| `video_format` | `MediaCodecDecoderRenderer` 选择可用解码器，RTSP 协商编码。HEVC、AV1 优先选用且可回退，选 H.264 时仅声明该格式。 |
| `checkbox_enable_hdr` | `Game` 检查 HDR10 屏幕及 10 位解码。需主机支持对应编码并已启用 HDR 显示，H.264 不支持该路径。 |
| `checkbox_full_range` | `getPreferredColorRange` 通过 `encoderCscMode` 请求完整色阶，Sunshine 的 `video_colorspace.cpp` 读取范围标志。 |
| `checkbox_stretch_video` | `Game` 允许画面铺满屏幕，宽高比不同时可能变形。 |
| `frame_pacing` | `Game` 和 `MediaCodecDecoderRenderer` 调节限帧、丢帧与呈现时机，平衡延迟和流畅度。 |
| `checkbox_reduce_refresh_rate` | 仅在均衡策略下改变 `Game.mayReduceRefreshRate` 的判断，允许请求较低的屏幕刷新率，最终由系统决定。 |
| `checkbox_unlock_fps` | `FlashLinkQualityDialog` 放宽按屏幕刷新率过滤的帧率选项，屏幕物理刷新率不变。 |
| `list_audio_config` | RTSP 协商立体声、5.1 或 7.1 声道，主机回环采集和 `AndroidAudioRenderer` 按声道数处理。环绕声需兼容的输出设备。 |
| `checkbox_enable_audiofx` | `AndroidAudioRenderer` 开放系统音效会话并跳过低延迟播放模式，可能增加声音延迟。 |
| `checkbox_enable_pip` | `Game.updatePipAutoEnter` 在离开已连接的播放器时请求进入画中画，需系统支持并授权。 |
| `flashlink_stream_status` | 和控制中心共用 `FlashLinkStreamStatus`，显示往返延迟、实际渲染帧率和弱网提示。 |

## 移除与升级兼容

| 原设置键或操作 | 处理依据 |
| --- | --- |
| `checkbox_enable_sops` | 不请求优化游戏。FlashLink 仅启动 Desktop，Windows 主机设置 `dd_configuration_option=disabled`，Sunshine 跳过按 SOPS 切换显示模式。 |
| `list_languages` | 忽略旧的 Moonlight 局部语言偏好，避免只改动原生页面。 |
| `checkbox_small_icon_mode` | 只改变旧设备和应用列表，FlashLink 主页由 Flutter 绘制。 |
| `checkbox_enable_perf_overlay` | 停用旧浮窗，保留用户已有的 `flashlink_stream_status` 选择。渲染帧率独立采样。 |
| `checkbox_enable_post_stream_toast` | 停用 `Game` 结束时的旧延迟统计提示。 |
| `checkbox_disable_warnings` | 忽略旧的警告屏蔽选项。弱网状态由 `FlashLinkGame.connectionStatusUpdate` 接管，保留必要的兼容提示。 |
| `checkbox_host_audio` | 不再单独展示。没有新路由值时，`FlashLinkAudio.route` 仍读取旧值，兼容原先的电脑播放选择。 |
| `checkbox_touchscreen_trackpad` | FlashLink 之前已改用 `flashlink_touchscreen_trackpad`，继续沿用这一选择，默认直接触控。 |
| `checkbox_show_onscreen_controls` | 不加载 Moonlight 屏幕控件。尚无新配置且旧开关开启时，`FlashLinkGamepadStore` 一次性迁入完整手柄预设，已有布局优先。 |
| `checkbox_only_show_L3R3` | 停用旧布局限制，避免影响虚拟手柄振动。按键显隐由「控制中心 → 虚拟操控」管理。 |
| `seekbar_osc_opacity` | 旧透明度只用于 Moonlight 叠层。新布局独立保存透明度。 |
| `ConfirmDeleteOscPreference`（无键） | 移除旧重置操作。新布局通过 `FlashLinkGamepadStore.resetLayout` 重置。 |
