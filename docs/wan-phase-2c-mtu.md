# Phase 2C-4 · 已配对 QUIC 的视频分包

本轮让 Windows 主机把可用于下行视频的 DATAGRAM 上限交给 Android 播放器。固定 UDP 直连、ICE 直连、强制个人 TURN 都走同一套分包计算。保留原有传输开关和选路策略。官方协调服务继续负责信令和 STUN，媒体只走两端直连或用户配置的个人 TURN。

**结论**　每帧需要处理的包数减少了。小样本中，尾包补齐增加了部分帧的字节数，三条路径的延迟变化也不一致。当前数据不足以推断真机首帧、输入延迟或功耗改善。

## 一次握手确定下行预算

- 先按既有 WAN/2 签名和路径策略建立配对会话。主机和客户端只在配对 QUIC 的 TLS 握手中优先列出 `flashlink-wan/2-bound-2`。原协调端无需解析新字段。首次配对、名册、撤销、双向证书固定、禁用 0-RTT、流额度都保持原样。
- 首条双向流的 BIND 不变。主机验证 BIND 并复查授权后，取本端发送方向的 `max_datagram_size()`。客户端的同名值反映上行，不能代替下行。主机将其限制到本会话可长期使用的上限 D。READY 仍走同一条流，随后 FIN，不增加往返。
- D 编码为两字节无符号大端数。下式的 context 是当前直连或 ICE 会话原有的 32 字节绑定摘要。客户端按实际协商的 ALPN 严格校验长度、证明和范围，通过后才开放本地端口。超长、截短、篡改、无可用 DATAGRAM、认证失败或撤销均不能换协议重试。

```text
bound-2  READY = exporter("EXPORTER-FlashLink-paired-host-v1", context || D, 32) || D
bound-1  READY = exporter("EXPORTER-FlashLink-paired-host-v1", context, 32)
```

任一方仅支持旧版时，TLS 选中 `flashlink-wan/2-bound-1`，沿用 32 字节 READY 和原来的 1024 字节播放器设置。独立基准的 `flashlink-wan/2` 仍不进配对入口。[握手实现](../crates/wan-tunnel/src/binding.rs)和[新旧 ALPN 测试](../crates/wan-tunnel/src/auth.rs)覆盖两个混用方向。

## 从 1200 到 1136

RTSP 在开流时确定包长。配对直连默认从 1200 字节的 UDP 载荷开始探测，视频不使用以后可能回落的增量。旧版本仍可能用 1350 字节起步。ICE 适配器没有底层路径 MTU 反馈，继续将 QUIC 载荷限制在 1200。个人 TURN 的 ChannelData 在 QUIC 外再加 4 字节，测试记录的峰值为 1204，未含 IP 和 UDP 头。若外层链路容不下这些数据，缩小视频分片也无法保证 QUIC 握手成功。

| 处理阶段 | 本次默认值，字节 |
| --- | ---: |
| QUIC 回落时的 UDP 载荷 | 1200 |
| 扣短头 1、连接 ID 8、最长包号 4、认证标签 16、Quinn DATAGRAM 帧头上界 9 | 1162 |
| 扣 1 字节路由和 16 字节 RTP 开销，向下对齐 16 得到播放器参数 P | 1136 |
| 开启视频加密时的 SDP packetSize，P − 32 | 1104 |
| 视频数据包或等长纠错包的 UDP 载荷，P + 16 | 1152 |
| 加路由后的 DATAGRAM 数据 | 1153 |

客户端还将 D 限制在本地接收窗口减去 Quinn 的 `Bytes` 对象占用。低于最小可用 D（1041）会终止。Windows x64 的 1100 字节窗口下，主机看到的上限是 1091，客户端本地可接收 1068，最终 P 为 1040。换会话会重新计算。[主机配置](../crates/host-core/src/wan/direct.rs)如有手动 `packetsize` 限制，则保留原 1024 档位，避免提高请求后 Sunshine 单方面截短数据分片。不会改写配置，也不校正低于原档位的自定义限值。

[Android 播放器](../apps/android/src/main/java/com/limelight/FlashLinkGame.java)只给本次有效 QUIC 会话显式设置 REMOTE，记录 `quic_video_packet_size`。原先 AUTO 会将环回识别为远程并固定为 1024。普通连接继续用 AUTO。[Moonlight](../engines/client-core/src/SdpGenerator.c)已在 SDP 扣除加密前缀，[Sunshine](../engines/host/src/stream.cpp)把 16 字节视频头算在分片内。明文和密文的单片净容量分别为 P − 16 和 P − 48。纠错增加包数，单片上限不变。

## 实测

### Windows 与 Android 模拟器

[逐会话数据](wan-phase-2c-mtu.csv)来自 Windows x64、Android 11 x86_64 模拟器、同一新 APK 和新旧两个 Windows 探针。每条路径交替先后顺序各跑两轮。旧探针对应 #168。每次 100 个 32 KiB 合成帧，另加 8 字节帧头，按加密布局切片并补齐，不生成纠错包。每片经真实隧道往返并逐字节核对，Windows 与 Android 分别验证计数。三条路径各 4 次均通过。

| 每 100 帧，单方向 | 旧主机 | 新主机 |
| --- | ---: | ---: |
| 播放器 P | 1024 | 1136 |
| 模拟视频包数 | 3400 | 3100 |
| 内层 UDP 载荷合计 | 3,536,000 B | 3,571,200 B |

包数减少 **8.82%**，内层字节增加 **1.00%**。每帧逐片等待回显，CSV 的 `frame_p95_us` 是一帧所有串行回显的耗时 P95。每种路径取两轮 P95 的中位数，固定直连从 41.75 变为 45.67 ms，ICE 从 40.89 变为 24.52 ms，个人 TURN 从 28.44 变为 31.77 ms。并行构建、模拟器调度和串行往返都会影响结果。测试没有启动视频编解码器。

另外用最终探针在固定 UDP 和 ICE 直连各测两次。空配置均选中 1136，临时配置 `packetsize = 1024` 均选中 1024。四次逐包回显和撤销都通过。检测只读取本地配置，文件超过 64 KiB 或读取异常时保留原档位。旧 APK 连接新版固定直连主机也通过。

### 持续发包和弱网

[20 次逐轮数据](wan-phase-2c-burst.csv)使用同一 Windows Release 基准，交替注入两种内层包长，隔离分包粒度的影响。每组 5 次，每次 5 秒、60 帧/秒，目标约 40.93 Mbps。每帧 82 × 1040 或 74 × 1152 字节，接近 64 KiB 加密帧加 8 字节帧头和 20% 纠错的单块布局（68 + 14 或 61 + 13 片）。基准只模拟等长负载，不做实际纠错。弱网代理设置为单向 12 ms、抖动 2 ms、丢包 0.5%、带宽 50 Mbps。代理改变地址，因此使用独立双向证书基准。配对测试保持签名地址检查。

| 指标 | 1040 B | 1152 B |
| --- | ---: | ---: |
| 每次发包数 | 24,600 | 22,200 |
| 配对回环视频总送达率 | 100% | 100% |
| 配对回环控制 RTT P95 的中位数 | 1.63 ms | 1.48 ms |
| 弱网视频总送达率 | 99.18% | 99.16% |
| 弱网控制 RTT P95 的中位数 | 39.81 ms | 38.71 ms |
| 弱网控制包送达 | 1242 / 1250 | 1237 / 1250 |
| 弱网音频包送达 | 1237 / 1250 | 1235 / 1250 |

同等负载下少发 **9.76%** 的视频包，两组均无超长丢包。弱网中两组视频队列满分别丢 431 和 433 包，送达率没有改善。后续优先验证实际帧突发下的排队与过期丢弃，并在真机和公网个人中继上测首帧、连续音频和输入延迟，再评估是否扩大自动选路。

### 单向 MTU 回落

[Windows 和 Linux 本机代理测试](../crates/wan-tunnel/tests/paired.rs)仅丢弃主机到客户端超过 1200 字节的 UDP 包。一次观测到主机 MTU 从 1401 回落到 1200，客户端仍为 1452。可靠流完成重传后，1152 字节视频送达，1168 字节触发一次超长计数，随后 1152 字节再次送达。固定直连、ICE 和个人 TURN 另用配对入口检查真实 Video 路由。此策略在开流前为回落留出空间，播放中不会改写 RTSP。

## 复现

按[个人 TURN 实验](wan-phase-2c-turn.md)构建本地协调端、原生 ICE 夹具、探针和调试 APK，沿用其中的 `$probe`。将旧版 Windows 探针另存到 `$oldProbe`。测试仅使用本机私有地址和临时凭据。

```powershell
python -B apps/android/test_quic_tunnel.py @probe --compare-packets $oldProbe $env:FLASHLINK_TEST_TURN_SERVER $env:FLASHLINK_TEST_TURN_IP --rounds 2
cargo test --locked -p flashlink-wan-tunnel --test paired -- --nocapture
cargo build --locked --release -p flashlink-wan-tunnel --example bench
foreach ($i in 1..5) {
    foreach ($kind in 'paired-quic','wan-tunnel') {
        $sizes = if ($i % 2) {1040,1152} else {1152,1040}
        $net = @()
        if ($kind -eq 'wan-tunnel') {
            $net = @('--one-way-ms','12','--jitter-ms','2','--loss-pct','0.5','--bandwidth-kbps','50000')
        }
        foreach ($size in $sizes) {
            target/release/examples/bench.exe --target $kind --packet-bytes $size --seconds 5 --video-mbps 40.93 @net
        }
    }
}
```
