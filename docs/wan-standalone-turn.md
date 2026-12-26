# QUIC 通过 IPv6 地址访问个人 TURN

已配对的客户端可以填写 `[2001:db8::1]:3478` 形式的 TURN/UDP 地址。示例中的地址仅用于说明格式。**TURN 服务仍需分配 IPv4 中继地址，主机也需要可用的 IPv4 候选。** 服务只提供 IPv6 中继地址时，本次分配无法用于 QUIC。

客户端[解析本地配置](../crates/wan-tunnel/src/ice_agent.rs)时接受带方括号的 IPv6 全球单播地址、唯一本地地址和回环地址，拒绝未指定、组播、链路本地和 IPv4 映射地址。域名保持原有 IPv4 优先策略，只有 AAAA 记录的域名仍不可用。[签名提议](../crates/wan-signaling/src/ice.rs)仍限一个 IPv4 中继候选，相关地址置零，不携带 TURN 服务配置或登录凭据。强制中继时，客户端不探测普通 STUN，分配失败即停止。

## Windows 本机结果

测试在 Windows x64 上使用独立编译的 libjuice、无兼容桥的主机探针与控制端、临时 HTTPS 协调端和一次性测试身份。客户端把 UDP 报文发往 `[::1]` 上的测试代理，代理原样转发给本机私有 IPv4 地址上的 `test_turn_server`。代理只统计报文，不解析或改写凭据。主机向签名中的 IPv4 分配地址发送数据。

[控制端测试](../tools/wan-probe/test_windows_quic.py)每个场景运行一次。就绪时间从已配对连接入口开始，包含签名交换、ICE 和 QUIC 握手。成功后校验两个 TCP 端口及视频、控制、音频三个 UDP 端口的回显，并要求控制端识别主机撤销授权。

| 场景 | 结果 | 就绪时间 | 成功分配次数 |
| --- | --- | ---: | ---: |
| 强制个人中继 | QUIC 中继，未探测普通 STUN | 145 ms | 1 |
| 个人中继备用 | QUIC 直连，未访问 TURN | 749 ms | 0 |
| 首次直连完全静默 | 在新房间使用 QUIC 中继 | 3262 ms | 1 |
| 强制中继且密码错误 | 5 个上行报文后拒绝，未探测普通 STUN | — | 0 |
| 主机证书不匹配 | 拒绝，未访问 TURN | — | 0 |
| 协调端证书固定校验失败 | 拒绝，未访问 TURN | — | 0 |

[原生隧道测试](../crates/wan-tunnel/tests/ice_binding/turn.rs)分别从 IPv4 和 IPv6 访问测试代理。两组都验证双方提名地址与签名分配一致，QUIC MTU 为 1200 字节，最大应用数据为 1161 字节，TURN ChannelData 最大 UDP 载荷为 1204 字节。撤销后均收到零寿命 Refresh 的成功应答。IPv6 续租测试每 5 秒校验一次双向回显，主动丢弃首个续租请求，观察到 3 次非零 Refresh（含丢失和补发），跨过最初的 120 秒租期后仍能收发。

上述结果覆盖 IPv6 回环代理与真实 IPv4 TURN 分配。代理上游使用 IPv4，服务端看到的客户端映射也为 IPv4。尚未验证公网原生 IPv6 监听的 coturn、纯 IPv6 网络、手机实机、跨运营商 NAT 或实际播放首帧。表中单次耗时只供复测对照。

## 复测

在仓库根目录运行 PowerShell。需要 Visual Studio 2022、CMake、Rust、Python、PATH 中的 OpenSSL、可用的 IPv6 回环，以及本机已绑定的私有 IPv4 地址。请使用专用测试接口，地址不能为 IPv4 回环。以下命令按 Cargo 默认输出目录编写。

```powershell
$target = "x86_64-pc-windows-msvc"
$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = "-C target-feature=+crt-static"
cmake -S tools/wan-probe/native -B target/ice-only -G "Visual Studio 17 2022" -A x64 -DFLASHLINK_LEGACY_BRIDGE=OFF -DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded
cmake --build target/ice-only --config Release --target ice_lab test_turn_server --parallel 4
$env:FLASHLINK_ICE_NATIVE_DIR = (Resolve-Path target/ice-only).Path
$env:FLASHLINK_TEST_TURN_SERVER = (Resolve-Path target/ice-only/Release/test_turn_server.exe).Path
$env:FLASHLINK_TEST_TURN_IP = "<本机私有 IPv4>"
cargo test --locked --target $target -p flashlink-wan-tunnel --features native-ice --lib turn_
cargo test --locked --target $target -p flashlink-wan-tunnel --features native-ice --test ice_binding turn:: -- --include-ignored --nocapture --test-threads=1
$env:FLASHLINK_TEST_TURN_REFRESH = "1"
cargo test --locked --target $target -p flashlink-wan-tunnel --features native-ice --test ice_binding signed_quic_via_personal_turn_ipv6_listener -- --ignored --nocapture
$env:FLASHLINK_TEST_TURN_REFRESH = $null
```

继续在同一窗口构建协调端、回显主机和控制端。主机探针使用正式的会话管理逻辑，`-` 表示不传入兼容桥路径。

```powershell
cargo build --locked --manifest-path tools/wan-probe/server/Cargo.toml --target $target
cargo build --locked --target $target --release -p flashlink-host-core --features native-ice --example quic_probe
$client = cargo test --locked --target $target -p flashlink-host --features no-legacy-bridge --bin flashlink-host --no-run --message-format=json |
    ForEach-Object { $_ | ConvertFrom-Json } |
    Where-Object { $_.reason -eq "compiler-artifact" -and $_.executable -and $_.profile.test } |
    Select-Object -ExpandProperty executable
$server = "tools/wan-probe/server/target/$target/debug/wan-coordinator.exe"
$probe = "target/$target/release/examples/quic_probe.exe"
python -B tools/wan-probe/test_windows_quic.py $client $server $probe - $env:FLASHLINK_TEST_TURN_SERVER $env:FLASHLINK_TEST_TURN_IP --quic-only --ipv6-turn --rounds 1 --cases relay backup silent_relay badturn badcert badpin
```
