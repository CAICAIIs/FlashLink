# Windows 跨网建连与兼容性对照

同机三轮中位数显示，默认 QUIC 直连就绪从 1432 ms 降至 687 ms，打洞完全静默后改走个人 TURN 从 5338 ms 降至 3410 ms。兼容桥也能受益于更快的签名应答。新版 QUIC 在本机的控制回显更快，启动时间仍有波动。

## 测量范围

[71 条逐轮数据](wan-connect-windows.csv)包含 #181 的合并前分支末端 `fbccbb8`（`before`，15 条）、本版主对照（`after`，33 条）、对齐 #182 后的追加直连复测（`after_repeat`，16 条），以及 7 条旧协调端兼容记录。对照先测基线，再测本版。每组逐轮反转顺序，主对照和追加数据分开统计。

在同一台 Windows x64 电脑上运行正式的[已配对连接入口](../crates/host-windows/src/client/wan_client/paired.rs)，控制端为带 `native-ice` 的 Release 测试程序。主机是 Release 版 `quic_probe`，使用主机会话与授权逻辑和本地回显。协调端为本地调试构建。每轮使用临时身份和本地 STUN，需要中继时使用本机临时 TURN。未使用用户的中继、生产协调端或实体路由器映射。CPU 负载和调度未锁定。

| 场景 | 最终承载 | 基线就绪 ms | 本版就绪 ms | 基线控制 P95 µs | 本版控制 P95 µs |
| --- | --- | ---: | ---: | ---: | ---: |
| 默认直连 | QUIC | 1432 | 687 | 365 | 381 |
| 兼容模式直连 | 旧桥 | 1224 | 572 | 8099 | 8474 |
| 强制个人 TURN | QUIC | 1294 | 336 | 619 | 662 |
| 打洞静默，无备用中继 | 旧桥 | 5246 | 3695 | 8056 | 8507 |
| 打洞静默，转个人 TURN | QUIC | 5338 | 3410 | 623 | 646 |

- `ready_ms` 从进入跨网连接函数计到隧道可用，包含静默后新建房间。启动时间下降约 30%–74%。同一承载的控制回显 P95 在三轮主对照中略有上升。样本量有限，不能据此判断实际播放时的控制延迟。
- 两路 TCP、三路 UDP 均检查回显内容。TCP 在 RTSP 端口取样，视频每包 1024 字节，其余每包 80 字节。每路 100 次串行回显取第 95 个有序样本，表中各列独立取三轮中位数。没有持续视频负载、编解码、输入事件或首帧呈现。
- 追加 8 轮直连对照中，QUIC 就绪中位数 687.5 ms（244–710 ms），兼容桥 410 ms（259–886 ms）。QUIC 有两轮约 250 ms，其余六轮在 685–710 ms。签名应答、ICE 提名及握手中位数分别为 270.5、378、7 ms。进一步缩短连接时间应优先检查前两段。该组控制回显 P95 中位数分别为 339.5 和 8331 µs。
- `locate_ms` 至 `quic_handshake_ms` 记录最终房间的查找、能力请求、候选收集、提议、应答、提名和握手。握手包含认证、BIND/READY 和回环接入。`direct_attempt_ms` 只在打洞静默后记录首次房间已用时间。空白表示未采集或不适用。应用中的 `first_frame_ms` 从请求连接起计，`recovery_tunnel_ms` 和 `recovery_first_frame_ms` 从客户端确认断线起计。只有真实播放器回报呈现才记录首帧。

## 兼容与失败处理

- 新主机关闭 QUIC 能力后经旧桥就绪，中位数 566 ms。切换到实际 v1.3.0 协调端（`v1.3.0`）也使用旧桥，单次 9021 ms。仅替换成 #181 协调端（`previous_coordinator`），QUIC 直连、强制中继、兼容桥分别为 1108、1451、1065 ms，旧端忽略等待提示后仍能完成协商。
- 新版自动直连已配备用 TURN 时，三轮均无 TURN 请求。强制中继分别验证 QUIC 与旧桥，均只分配一次，客户端不访问普通 STUN。静默测试要求签名应答已通过校验，且记录到对端探测包，随后才允许切换到新的签名房间。
- 每个成功的 QUIC 场景在回显后撤销授权。协调端指纹错误、主机证书不符、强制中继密码错误均被拒绝，未切到其他路径或承载。中断后是否保持已选中继另由[会话回归测试](../crates/client/tests/paired.rs)覆盖。实际切断主机再恢复的时间见 [Android 模拟器对照](wan-connect-avd.md)。
- 路由器租约由[模拟网关测试](../tools/wan-probe/native/tests/router_mapping.cpp)覆盖，包含迟到结果、错误接口、端口不匹配、多会话与清理。以上本机耗时无法说明家庭路由器的直连成功率。

## 复测

在仓库根目录运行 PowerShell。需要 Rust、Visual Studio 2022 x64、CMake、Python 和 OpenSSL。将最后一个参数替换为本机可绑定的私有 IPv4 地址。在基线及本版工作区分别构建，基线使用相应版本的脚本。

```powershell
$target = "x86_64-pc-windows-msvc"
cmake -S tools/wan-probe/native -B target/ice-native -G "Visual Studio 17 2022" -A x64 -DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded
cmake --build target/ice-native --config Release --target ice_lab wan_bridge test_turn_server test_router_mapping test_ice_relay --parallel 4
$bin = "target/ice-native/Release"
& "$bin/test_router_mapping.exe"
& "$bin/test_ice_relay.exe"
cargo build --locked --manifest-path tools/wan-probe/server/Cargo.toml
$service = "tools/wan-probe/server/target/debug/wan-coordinator.exe"
$env:FLASHLINK_ICE_NATIVE_DIR = (Resolve-Path target/ice-native).Path
$env:RUSTFLAGS = "-Ctarget-feature=+crt-static"
cargo build --locked --release --target $target -p flashlink-host-core --features native-ice --example quic_probe
$client = cargo test --locked --release --target $target -p flashlink-host --bin flashlink-host --features native-ice --no-run --message-format=json |
    ForEach-Object { $_ | ConvertFrom-Json } |
    Where-Object { $_.reason -eq "compiler-artifact" -and $_.profile.test -and $_.executable } |
    Select-Object -ExpandProperty executable
$probe = @($client, $service, "target/$target/release/examples/quic_probe.exe", "$bin/wan_bridge.exe", "$bin/test_turn_server.exe", "<本机私有 IPv4>")
python -B tools/wan-probe/test_windows_quic.py @probe --rounds 3 --cases direct compat relay silent silent_relay
```

本版去掉 `--cases` 及其列表可跑全部 11 种场景。追加对照用 `--rounds 8 --cases direct compat`。旧服务复测只替换 `$probe[1]`，用 `--rounds 1 --cases legacy_signal`（v1.3.0）或 `--rounds 1 --cases direct relay compat badpin badcert badturn`（#181）。
