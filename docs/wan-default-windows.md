# Windows 控制端的跨网传输复测

同一台 Windows x64 机器上，用同一个支持两种传输的主机对照自动与兼容模式。控制端使用 `flashlink-host` 测试构建（未优化），调用[正式的已配对入口](../crates/host-windows/src/client/wan_client/paired.rs)。主机为 Release 版 [quic_probe](../crates/host-core/examples/quic_probe.rs)，使用真实主机会话管理和临时授权列表，以回显服务代替 Sunshine。兼容模式实际运行 Release 版 `wan_bridge.exe`。协调端为本地调试构建。每次试验重新生成主机、客户端和协调端身份，STUN 与临时 TURN 均在本机运行。

## 结果

[34 条逐轮记录](wan-default-windows.csv)包含 11 种场景各 3 轮，第二轮顺序反转，另测一次 v1.3.0 自建协调端。各列独立取中位数。`ready_ms` 从调用已配对连接入口计到可用，包含查找、签名、候选收集、握手和可能的换路。控制、音频、视频均用回环 UDP 顺序回显，每路 100 次，分别发送 80、80、1024 字节。TCP 两个端口也验证内容，表中 TCP 列统计 RTSP 端口上的 100 次 80 字节回显。每轮取第 95 个有序样本。

| 场景 | 实际传输 | 就绪 ms | TCP P95 µs | 视频 P95 µs | 控制 P95 µs | 音频 P95 µs |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 默认直连 | QUIC | 1427 | 630 | 550 | 594 | 569 |
| 兼容模式直连 | 旧桥 | 1195 | 8529 | 8545 | 8523 | 8518 |
| 主机未启用 QUIC | 旧桥 | 1196 | 8508 | 8527 | 8552 | 8500 |
| 已配备用 TURN，直连成功 | QUIC | 1432 | 430 | 464 | 466 | 410 |
| 强制个人 TURN | QUIC | 1285 | 676 | 672 | 668 | 740 |
| 兼容模式强制个人 TURN | 旧桥 | 3193 | 8445 | 8518 | 8429 | 8537 |
| 打洞静默，无备用中继 | 旧桥 | 5237 | 8491 | 8434 | 8519 | 8514 |
| 打洞静默，转个人 TURN | QUIC | 5329 | 629 | 639 | 628 | 627 |

直连时，QUIC 的控制回显 P95 中位数从兼容模式的 8.523 ms 降至 0.594 ms，隧道就绪却慢了 232 ms。强制个人 TURN 时，控制回显从 8.429 ms 降至 0.668 ms，就绪时间也从 3193 ms 降至 1285 ms。

本机测试没有引入公网延迟、复杂 NAT、编解码、播放器或真实输入。各路回显依次执行，没有模拟持续视频负载。就绪时间不包含应用启动、地址探测和首帧。

## 兼容与拒绝

- `legacy` 通过关闭主机探针的 QUIC 能力模拟旧主机。另以真实 v1.3.0 源码构建协调端，让双协议主机注册，`legacy_signal` 记录 9301 ms 后使用旧桥。两组都因查找结果缺少 QUIC 能力而走兼容通道。
- `backup` 正常直连时，计数代理没有收到客户端发给 TURN 的请求。`relay`、`compat_relay` 每轮各有一次成功分配，客户端专用 STUN 监听端口未收到请求。
- `silent` 与 `silent_relay` 首先由同一身份对指向本机静默 UDP 端口的候选签名。确认收到了直连探测后启动正常主机。分别在新房间使用兼容桥或个人 TURN，记录 `ice_no_response`。
- 每条成功的 QUIC 隧道在回显后由主机撤销授权，控制端必须识别撤销，即使回环连接同时报网络错误也不能恢复。
- 错误的协调端证书与指纹、已签名应答与预期主机证书不符，均拒绝连接，未向备用 TURN 发送请求。强制中继且密码错误时，分配失败，没有直连探测。三种错误均禁止启动兼容桥。
- `turn_requests` 为本机计数代理收到的客户端上行报文数，含媒体回显。仅配置 TURN 的试验运行计数代理。`allocations` 为成功的 Allocate 应答数。

## 复测

从仓库根目录执行 PowerShell，确保 `openssl` 在 PATH 中，选择本机可用私网 IPv4 地址，不能使用回环地址。测试入口只运行在带 `native-ice` 的测试二进制中，日常测试跳过。

```powershell
cmake -S tools/wan-probe/native -B target/ice-native -G "Visual Studio 17 2022" -A x64
cmake --build target/ice-native --config Release --target ice_lab test_turn_server wan_bridge --parallel 4
$env:FLASHLINK_ICE_NATIVE_DIR = (Resolve-Path target/ice-native).Path
$bin = "target/ice-native/Release"
cargo build --locked --manifest-path tools/wan-probe/server/Cargo.toml
cargo build --locked --release -p flashlink-host-core --features native-ice --example quic_probe
$client = cargo test --locked -p flashlink-host --bin flashlink-host --features native-ice --no-run --message-format=json |
    ForEach-Object { $_ | ConvertFrom-Json } |
    Where-Object { $_.reason -eq "compiler-artifact" -and $_.executable -and $_.profile.test } |
    Select-Object -ExpandProperty executable
$endpoints = @("target/release/examples/quic_probe.exe", "$bin/wan_bridge.exe", "$bin/test_turn_server.exe", "<本机私有 IPv4>")
python -B tools/wan-probe/test_windows_quic.py $client tools/wan-probe/server/target/debug/wan-coordinator.exe @endpoints --rounds 3
```

额外的兼容试验将第二个路径替换为从 `v1.3.0` 标签独立构建的 `wan-coordinator.exe`，在命令末尾使用 `--rounds 1 --cases legacy_signal`。
