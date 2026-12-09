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
| 拥塞控制 | 默认 BBR（支持配置 Cubic / NewReno 用于对照基准） |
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
| `1` | `control` | `base + 10` | **High**（最高） | 永远优先出队，不受视频低水位丢包门槛限制 |
| `2` | `audio` | `base + 11` | **Medium**（次高） | 优先于视频出队，不受视频低水位丢包门槛限制 |
| `0` | `video` | `base + 9` | **Low**（常规） | 两级门控：独立有界队列（128 包、80ms 队头过期早丢）+ QUIC 内部发送队列低水位（16 KiB，为控制/音频保留 112 KiB 独占余量） |

- 发送调度采用严格偏置优先级（`Control > Audio > Video`）：当链路出现突发抖动或带宽骤降时，视频在低水位主动丢弃旧包以抑制队列延迟膨胀，确保 ENet 控制/输入/RTT 与音频保持低延迟与连续性。
- 超过当前 `conn.max_datagram_size()` 的数据报不中断会话，记入 `dropped_oversize` 并丢弃。
- 接收侧由事件循环直连 `conn.read_datagram().await`，收到即投递本机回环 UDP 套接字（两端回环均配置 2 MiB `SO_RCVBUF` 与 `SO_SNDBUF`），消除固定周期休眠轮询。

## 4. 结构化遥测模型

`TelemetrySnapshot` 仅包含脱敏数值与路径状态（绝不记录 IP、SDP、证书明文或媒体负载），用于双端诊断导出及后续 #98 的动态选路与码率自适应：

- **分路由计数**（`video` / `control` / `audio`）：`sent_packets`、`recv_packets`、`sent_bytes`、`recv_bytes`、`dropped_queue_full`、`dropped_congestion`、`dropped_oversize`；
- **TCP 流计数**：`tcp_streams_opened`、`tcp_streams_active`、`tcp_streams_rejected`、`unknown_datagrams`；
- **QUIC 链路快照**：`rtt_us`、`current_mtu`、`max_datagram_size`、`udp_tx_datagrams`、`udp_rx_datagrams`、`lost_packets`、`congestion_events`。

## 5. 演进与兼容性边界

- **Phase 0 / Phase 1（当前）**：独立 `crates/wan-tunnel` 核心库、本规范与可重复弱网压测基线，不改动现有线上 `wan_bridge` 行为，零破坏性。
- **Phase 2（后续）**：在信令协议中增加传输能力协商（如 `quic-v2`），与现有 ICE/打洞、异步路由器映射、长轮询信令及个人中继集成；过渡期内未升级对端自动回退旧桥接通道。
- **Phase 3（后续）**：将 Sidecar 1.8s 短连接心跳合并为 `session` 持久控制流，并将 `TelemetrySnapshot` 接入 #98 的弱网码率/路径自适应策略。
