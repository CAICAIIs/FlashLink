# 自动发现与个人 TURN 的模拟器实测

Windows x64 主机与 Android 11 x86_64 专用模拟器使用临时证书和本机 HTTPS 协调端。主机运行 Release 探针，模拟器运行同一个调试 APK。只使用本机私有 IPv4 上一次性启动的 TURN 测试服务，无需公网端口或官方中转。测试不改部署配置。

## 同一配置下的结果

[三轮原始结果](wan-relay-recovery-avd.csv)共 15 条。已配对客户端启用自动发现，配置个人 TURN，关闭始终中继。直连组逐轮交换先后顺序。旧主机组使用同版 Windows 探针关闭 QUIC 能力，实际走 Release 版 `wan_bridge`。每条链路校验能力查询、TCP 回显和视频、控制、音频三个 UDP 端口。每个会话对 TCP 和控制各测 100 次串行往返，按第 95 个有序样本取 P95。各项耗时和计数分别取三轮中位数，分段中位数相加可能与总耗时中位数略有差别。

| 场景 | 最终路径与传输 | 签名房间 | TURN 分配 | 最后建连 ms | TCP P95 µs | 控制 P95 µs |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 直连 | ICE 直连 · QUIC | 1 | 0 | 1343 | 519 | 657 |
| 旧主机 | ICE 直连 · 旧桥 | 1 | 1 | 1506 | 9378 | 9378 |
| 打洞静默 | 个人 TURN · QUIC | 2 | 1 | 1518 | 1100 | 1033 |
| 主机进程中断 | 个人 TURN · QUIC | 2 | 1 | 1523 | 1031 | 945 |
| 注入连续丢帧 | 个人 TURN · QUIC | 2 | 1 | 1594 | 1048 | 928 |

三次 QUIC 直连均未向 TURN 发送数据。旧桥最后也选中直连，收集候选时每次先申请了一次中继分配。与旧桥相比，QUIC 直连的就绪时间缩短 163 ms，控制回显 P95 降低 93.0%。这是同机回显对照，样本量小，不能外推公网画面流畅度。

初次打洞静默时，首段耗时 4260 ms，从开始到中继就绪合计 5778 ms。主机进程中断后，探针等待通道失效并释放旧房间用了 19073 ms，恢复到中继就绪合计 20599 ms。失效检测仍占主要时间。

## 故障注入与计时

- `ice_no_response` 第一个主机使用已配对证书，在真实协调端签名应答，公布一个可收到 ICE 检查但不回包的 UDP 端口。脚本检查确实收到 Binding 请求。正式探针使用同一身份接收新提议。首段耗时包含查询、候选收集、信令与静默判定。
- `direct_lost` 首次直连完成三路回显后，脚本终止这个临时 Windows 探针，避免正常关闭通知。Android 每 50 ms 检查一次通道，确认失效后使用播放器的恢复接口重新建连。测到的是探针等待底层失效的时间，真实播放器可能更早报告断流。
- `direct_degraded` 首次直连完成回显后，向生产判定逻辑连续注入 8 个一秒窗口。每个窗口模拟 60 帧中丢 12 帧、收到 48 帧、渲染 47 帧，前 7 次均不切换。第 8 次触发后按同一恢复流程重建连接。未实际等待 8 秒，未运行视频解码器，判定和释放用时不足 1 ms 时记为 0。
- 两个本机 STUN 服务返回相同或不同的模拟映射。返回的回环地址不进入实际签名候选。`mapping` 表示测试输入，旧桥只作为对照。直连组与恢复前的客户端、主机均检查诊断，静默组验证新房间保留上一条映射观察。映射变化本身不触发切换。
- 每次先使用错误协调端指纹，确认客户端拒绝且未接触 TURN。恢复组检查两个不同的签名房间、实际路径、传输与原因，自动发现设置保持不变。每条 QUIC 用例在最后一个房间撤销配对，检查播放终止、禁止恢复、释放端口。旧桥组不测撤销耗时。

CSV 的 `offers` 是已签名房间数，`offers_by_wait` 记录通过等待接口收到的提议数。`requests` 统计从模拟器发往临时 TURN 的全部 UDP 数据包，包含媒体和控制。`allocations` 统计成功的 Allocate 应答。计数代理只在混合模式测试中运行。空列表示不适用。

`ready_ms` 为最后一次开始建连到就绪，`after_answer_ms` 从验证应答开始。初次静默时 `total_ms` 加上首段 `direct_attempt_ms`。播放中断或质量下降时，首个房间单独记录为 `initial_ready_ms`，`total_ms` 为等待判定和释放首个房间的 `handoff_ms` 加上 `ready_ms`。这些边界不包含播放器重建、首个可解码帧或用户操作。

## 复测

按[个人 TURN 实验](wan-phase-2c-turn.md)准备原生依赖、SDK、本机专用私有 IPv4 和可重置的模拟器。以下命令从仓库根目录运行，脚本会安装和卸载测试包，参数中的设备号须指向专用模拟器。

```powershell
cmake -S tools/wan-probe/native -B target/ice-native -G "Visual Studio 17 2022" -A x64
cmake --build target/ice-native --config Release --target ice_lab test_turn_server wan_bridge --parallel 4
$env:FLASHLINK_ICE_NATIVE_DIR = (Resolve-Path target/ice-native).Path
$bin = "target/ice-native/Release"
cargo build --locked -p flashlink-host-core --release --features native-ice --example quic_probe
cargo build --locked --manifest-path tools/wan-probe/server/Cargo.toml
python -B apps/android/build.py --abi x86_64 --output build/ice
$probe = @("emulator-5554", "build/ice", "tools/wan-probe/server/target/debug/wan-coordinator.exe", "target/release/examples/quic_probe.exe")
$turn = @("$bin/test_turn_server.exe", "<本机私有 IPv4>", "$bin/wan_bridge.exe")
python -B apps/android/test_quic_tunnel.py @probe --compare-mixed @turn --rounds 3
python -B apps/android/test_quic_tunnel.py @probe --auto-route --compare-turn @turn
python -B apps/android/test_quic_tunnel.py @probe --fallback-bridge "$bin/wan_bridge.exe"
```

另用最新增量 APK 复验强制中继和兼容路径。强制模式只使用个人 TURN，确认客户端的专用 STUN 检测端口未收到请求。错误 TURN 密码、协调端指纹不匹配、强制 QUIC 而旧主机无能力均被拒绝。活跃房间中携带过期播放标识的恢复请求被阻止。固定端点 QUIC 首次握手静默时，仍能通过第二个签名房间使用旧桥。

按[心跳实验](wan-adaptive-streaming.md)追加 `--live-heartbeats <旧版探针路径>`，用不带持久心跳协议的 `18ce313` 对照。两组 21 次心跳均通过，撤销后的心跳被拒绝。计入能力查询和两条 TCP 回显流后，旧版与当前主机分别使用 24 和 4 条双向流。

这些数据覆盖同机模拟网络中的签名、传输和恢复接口。真实双 NAT、跨运营商、移动切网、真机解码、首帧及输入到画面的延迟仍需单独实测。
