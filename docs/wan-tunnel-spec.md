# FlashLink WAN QUIC 隧道协议规范（`flashlink-wan/2`）

本规范定义 `crates/wan-tunnel`（RFC #120）的传输协议、认证方式、流量调度、遥测字段与渐进集成边界，作为 FlashLink 跨网传输架构演进的单一事实来源。

## 1. 设计目标与安全边界

- **单一加密传输底座**：以 QUIC（RFC 9000）+ QUIC Unreliable Datagrams（RFC 9221）取代 WebRTC DataChannel（`libdatachannel` / `usrsctp` / `MbedTLS`），在 Windows、Android 与 macOS 之间共享同一套 Rust 实现。
- **零信任信令边界不变**：官方协调服务继续只承担已配对设备的在线发现、签名信令交换与地址观测，不接触媒体明文或传输密钥。
- **配对证书强绑定**：复用局域网首次配对建立的 X.509 证书，双方在 TLS 1.3 握手阶段执行**双向叶证书 DER SHA-256 指纹校验**，拒绝未授权或已撤销对端。
- **最小端口暴露面**：仅转发 GameStream 必需的 3 条 TCP 通道与 3 条 UDP 通道，以及会话专用 Sidecar 监听器；系统管理端口与任意端口永不暴露。

## 2. 传输参数与认证

| 项目 | 规范值 |
| --- | --- |
| 传输层 | QUIC v1（RFC 9000）+ Unreliable Datagrams（RFC 9221） |
| 加密协议 | TLS 1.3（`rustls` + `ring`） |
| ALPN | `flashlink-wan/2` |
| 认证方式 | 双向 X.509 证书认证（mTLS），按叶证书 DER 的 32 字节 SHA-256 摘要常量时间比对 |
| 拥塞控制 | 默认 BBR，初始窗口 64 KiB。支持 Cubic / NewReno 用于对照基准 |
| Path MTU | `initial_mtu = 1350`，`min_mtu = 1200`，启用 DPLPMTUD（RFC 8899） |
| 保活与超时 | `keep_alive_interval = 4s`，`max_idle_timeout = 15s` |
| 基准端口合法范围 | `1032..=65514`（确保所有端口偏移落在 `1024..=65535`） |

## 3. 线协议封装

### 3.1 TCP 转发（QUIC 双向 Stream）

每条由客户端发起的本地 TCP 连接对应一条独立的 QUIC 双向流（`max_concurrent_bidi_streams` 上限受 `max_tcp_flows` 保护，默认 24）。客户端打开流后首先写入固定 **2 字节帧头**：

```text
+-------------------+-------------------+---------------------------+
| version (1 byte)  | route_id (1 byte) | raw TCP byte stream ...   |
| = 0x01            | 0 / 1 / 2         |                           |
+-------------------+-------------------+---------------------------+
```

| `route_id` | 通道名 | 客户端本地监听端口 | 主机本地转发目标 | 说明 |
| ---: | --- | --- | --- | --- |
| `0` | `session` | `127.0.0.1:(base - 8)` | `127.0.0.1:sidecar_port` | 会话级防窥/声音/多屏控制 |
| `1` | `https` | `127.0.0.1:(base - 5)` | `127.0.0.1:(base - 5)` | GameStream HTTPS 握手与查询 |
| `2` | `rtsp` | `127.0.0.1:(base + 21)` | `127.0.0.1:(base + 21)` | GameStream RTSP 建流 |

- 主机端在 `5s` 读头超时内未收到合法帧头、收到未知版本号或未知 `route_id`、或当前活动流已达上限时，立即拒绝并关闭该流，同时累计 `tcp_streams_rejected`。
- 双向转发完整保留 TCP 半关闭语义：本地 TCP `EOF` 触发 QUIC `FIN`，QUIC `FIN` 触发本地 TCP `SHUT_WR`。
- 单流收到 reset、stop 或复制出错时，取消反向等待并释放该流的并发名额。其他流继续工作。
- 客户端丢弃句柄时主动关闭连接。任一端断开后，客户端停止监听、回收子流和 UDP 任务。等待 `ClientBridge::wait_closed()` 完成或 `is_closed()` 返回 true 后可复用本地基准端口。需要立即查询 QUIC 断开原因时使用 `connection().close_reason()`。
- 主机侧在双向证书校验通过并完成所有本地转发器初始化后，向客户端开启 1 条单向流发送 1 字节 `[WIRE_VERSION]` 就绪确认，使客户端在 `connect()` 返回前即确认对端已接纳本次会话并可接收首包（撤销或未配对客户端将在建连阶段立即失败）。
- 主机侧发往本地 Sunshine/Sidecar 的回环连接优先绑定 `127.0.0.2:0` 以区分本地来源（在未配置 `127.0.0.2` 别名的 macOS 环境下自动回退 `127.0.0.1:0`）。

### 3.2 UDP 转发（QUIC Unreliable Datagram）

每个 UDP 数据报前置 **1 字节路由标识**，保留完整数据报边界，无序、零重传：

```text
+-------------------+-----------------------------------+
| route_id (1 byte) | raw UDP datagram payload ...      |
| 0 / 1 / 2         |                                   |
+-------------------+-----------------------------------+
```

| `route_id` | 通道名 | 端口偏移 | 调度优先级 | 拥塞保护策略 |
| ---: | --- | ---: | --- | --- |
| `1` | `control` | `base + 10` | **High**（最高） | 独立有界队列，优先于待发送的音频和视频 |
| `2` | `audio` | `base + 11` | **Medium**（次高） | 优先于视频出队，不受视频低水位丢包门槛限制 |
| `0` | `video` | `base + 9` | **Low**（常规） | 独立环形队列，默认 128 包，满时覆盖最旧包，等待超过 80 ms 即过期 |

- 发送调度采用 `Control > Audio > Video`。Quinn 的共享 FIFO 默认限制为 16 KiB，使用 `send_datagram_wait` 等待可写。高优先级包可抢占尚在等待的低优先级发送，已经进入 FIFO 或网络队列的包无法插队。控制和音频各自保留 256 包的应用层队列。
- 视频发送端每约 50 ms 采样 QUIC RTT 相对最小 RTT 的增量。增量超过 20 ms 且继续上升或伴随新增丢包时，在队列未缓解的情况下将视频发送速率上限下调 25%。增量回落到 10 ms 以下或没有新增丢包时逐步探测恢复。该策略只调度视频数据报，编码器设置保持不变。Windows 仅在隧道转发或基准代理活动期间请求 1 ms 计时精度。
- QUIC 丢包检测的包数阈值设为 16，降低帧内突发乱序导致的误判，保留基于时间的检测。单个原始 UDP 包的预算为发送侧 `conn.max_datagram_size()` 减 1 字节路由头。超长数据报计入 `dropped_oversize` 并丢弃，会话继续。
- 接收侧由事件循环直连 `conn.read_datagram().await`，收到即投递本机回环 UDP 套接字（两端回环均配置 2 MiB `SO_RCVBUF` 与 `SO_SNDBUF`），消除固定周期休眠轮询。

## 4. 结构化遥测模型

`TelemetrySnapshot` 仅包含脱敏数值与路径状态（绝不记录 IP、SDP、证书明文或媒体负载），用于双端诊断导出及后续 #98 的动态选路与码率自适应：

- **分路由计数**（`video` / `control` / `audio`）包括 `sent_packets`、`recv_packets`、`sent_bytes`、`recv_bytes`、`dropped_queue_full`、`dropped_expired`、`dropped_congestion`、`dropped_oversize`。分别统计队满、过期、其他发送失败和超长丢弃。发送成功表示 Quinn 已接收，接收计数取自回环投递之前。
- **TCP 流计数**：`tcp_streams_opened`、`tcp_streams_active`、`tcp_streams_rejected`、`unknown_datagrams`；
- **QUIC 链路快照**：`rtt_us`、`current_mtu`、`max_datagram_size`、`udp_tx_datagrams`、`udp_rx_datagrams`、`lost_packets`、`congestion_events`。

## 5. 复现基准

在仓库根目录编译两套 Release 实现，将 `BRIDGE_BIN` 设为同版本 `wan_bridge` 的路径。以下命令用 PowerShell 在相同条件下交替运行两套传输。

```powershell
cargo build --locked --release -p flashlink-wan-tunnel --example bench
foreach ($impl in 'legacy-bridge','wan-tunnel') {
    $common = @('--target', $impl, '--bridge-bin', $env:BRIDGE_BIN, '--seconds', '4')
    .\target\release\examples\bench.exe @common --video-mbps 40
    .\target\release\examples\bench.exe @common --video-mbps 25 --one-way-ms 15 --jitter-ms 2 --loss-pct 1
    .\target\release\examples\bench.exe @common --video-mbps 30 --one-way-ms 15 --jitter-ms 2 --loss-pct 1 --bandwidth-kbps 10000
}
```

启用任一弱网选项后，QUIC 端点和旧桥分别通过同一个双向模拟器实现转发。旧桥基准只在本地交换的 SDP 副本中替换候选地址，每端只保留一个指向代理的 UDP 候选。无弱网参数时保持原始 SDP。模拟器按方向独立限速，按包加入均匀分布的正负抖动，最低单向延迟为零，允许乱序。固定随机种子可复现随机序列，但两种传输的分片、握手和发包时序不同，逐包丢失位置可能不同。

视频源确认启动后才开始计时。接收端按序号去重，持续到收齐或负载结束后 2 秒。结合 `video_sent_packets`、`host_video`、`client_video_received_packets` 和 `video_received_packets` 区分本地丢弃和端到端缺包。控制 RTT 只统计已收到的回显，必须同时看回显到达率，无样本时输出 null。QUIC 路径判丢数可能包含乱序误判，不能直接当作应用丢包数。

## 6. 演进与兼容性边界

- **Phase 0 / Phase 1（当前）**：独立 `crates/wan-tunnel` 核心库、本规范与可重复弱网压测基线，不改动现有线上 `wan_bridge` 行为，零破坏性。
- **Phase 2（后续）**：在信令协议中增加传输能力协商（如 `quic-v2`），与现有 ICE/打洞、异步路由器映射、长轮询信令及个人中继集成；过渡期内未升级对端自动回退旧桥接通道。
- **Phase 3（后续）**：将 Sidecar 1.8s 短连接心跳合并为 `session` 持久控制流，并将 `TelemetrySnapshot` 接入 #98 的弱网码率/路径自适应策略。
