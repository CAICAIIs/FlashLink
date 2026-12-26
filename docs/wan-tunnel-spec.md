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
| ALPN | 已配对会话优先 `flashlink-wan/2-bound-2`，兼容 `flashlink-wan/2-bound-1`。独立基准使用 `flashlink-wan/2` |
| 认证方式 | 双向 X.509 证书认证（mTLS），按叶证书 DER 的 32 字节 SHA-256 摘要常量时间比对 |
| 拥塞控制 | 默认 BBR，初始窗口 64 KiB。支持 Cubic / NewReno 用于对照基准 |
| Path MTU | 已配对直连默认从 1200 开始向上探测，独立基准从 1350 开始。最低 1200，ICE 固定 1200 |
| 保活与空闲超时 | 基准默认 4 s / 15 s，已配对串流 1 s / 5 s，有备用个人 TURN 的自动直连客户端 750 ms / 3250 ms |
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
- 接入 Sunshine 的已配对 QUIC 实验要求主机 TCP、UDP 回环来源均为 `127.0.0.2`，以便引擎拒绝来自该通道的配对请求。绑定失败时停止实验。独立隧道测试允许在缺少该别名的环境下统一选用 `127.0.0.1`。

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

## 6. 已配对会话的传输协商（v1.3.0 · Phase 2A）

Windows 主机通过 `host-core` 处理已配对的 Android 和 Windows 串流请求。v1.3.0 和兼容模式使用 `bridge-v1`（`wan_bridge` 的 WebRTC DataChannel）。QUIC 采用独立的签名描述，不在旧 SDP 中宣告 `quic-v2`。

### 6.1 签名与选择

沿用 `/v2/exchange`、严格的 `Envelope` 和 `FlashLink-WAN/2` 签名。仅在 `offer` 和 `answer` 的 SDP 中各插入一行，置于首个 `m=application` 之前，以免旧桥把媒体级未知属性回显到应答。两行分别由客户端和主机签名。

```text
a=x-flashlink-transport:1 offer bridge-v1
a=x-flashlink-transport:1 answer bridge-v1 selected=bridge-v1 offer-sha256=<64 位小写十六进制>
```

- `1` 是协商格式版本。操作后跟本端能力列表，逗号分隔，最多 8 个不重复的 `[a-z0-9-]{1,32}` 标识。字段间为单个 ASCII 空格。允许附带未知能力，必须有共同可用的承载。
- 原签名绑定操作、主机与客户端证书指纹、随机会话号、时间及完整 `data` 的 SHA-256。主机验证授权、签名、90 秒时间窗及候选后才启动桥。应答还绑定原始 offer 的 UTF-8 字节摘要，含行尾、候选和个人 TURN 标记。双方都保留 32 KiB 上限。
- Android 用已配对主机证书验签并核对本次会话，再检查能力、选择和摘要，通过后才向桥提交应答。重复、位置错误、版本未知、无交集或非法选择均终止协商。签名、证书、身份校验失败或授权撤销时不尝试其他承载或路径。重新授权需要新的配对确认，旧会话保持失效。
- 首次配对和用配对码恢复授权仍使用原 `pair-*` 流程，禁止携带传输协商属性。临时桥的 HTTP 配对端口不会开放给已配对串流。

### 6.2 滚动升级

| Android | 主机 | 已验签的交换 | 新端诊断 |
| --- | --- | --- | --- |
| 新 | 新 | 能力与显式选择 | `fallback=none` |
| 新 | 旧 | 扩展请求，旧主机返回普通 SDP | `fallback=legacy_peer` |
| 旧 | 新 | 普通请求，主机保持原应答 | `fallback=legacy_peer` |
| 旧 | 旧 | 保持原格式 | 保持原诊断 |

表中各组合均可使用 v1.2.0 自建协调端或新版协调端。新版在 `/v2/capabilities` 列出 `paired-transport-v1`，只表示能校验此属性。端点无需探测服务版本。协调端原样转交已签名的 SDP，不替对端选承载，不转发媒体。只有完整、通过认证的旧格式才允许兼容。对端同时列出 QUIC 和旧桥时，本端仍选旧桥并记录 `fallback=quic_unavailable`。

### 6.3 如何核对实际链路

Android 最近连接诊断和主机 `wan-diagnostics.log` 在桥就绪后，按最终 ICE 候选对记录 `bridge_ready path=ice_direct transport=bridge-v1 fallback=none` 或 `path=personal_turn`。强制个人 TURN 跳过所有已知地址，缺少中继支持或实际选中直连时终止。普通模式的 TURN 配置和候选本身不能证明用了中继。

Android 另记 `path_fallback=known_unavailable` 或 `public_stream_unreachable`，说明为何从已知地址改走 ICE。局域网和已知公网地址通过认证后直接记录 `path=lan` 或 `path=known_public`，均为 `transport=native`。诊断字段只取固定枚举，不记录 SDP、地址、证书、摘要或凭据。

在仓库根目录运行本机 HTTPS 兼容测试。需要 Python 和 OpenSSL，可在末尾追加 v1.2.0 协调端可执行文件的路径。脚本使用临时 RSA 身份，检查四种端点组合、签名篡改和撤销后重授权。

```powershell
cargo build --locked --manifest-path tools/wan-probe/server/Cargo.toml
python tools/wan-probe/server/test_paired_transport.py tools/wan-probe/server/target/debug/wan-coordinator.exe
```

## 7. QUIC 直连、个人中继实验与后续工作

[Phase 2B 已配对直连实验](wan-phase-2b.md)沿用 WAN/2 信封，通过三方能力检查后才允许实验描述。Windows 和 Android 可为已配对设备显式配置同一 UDP 端点，使用双向证书固定和会话绑定。官方服务只处理信令和 STUN 发现，QUIC 数据直接在两端之间传输。见[传输对照数据](wan-phase-2b-performance.md)。

手填 UDP 端点时，旧主机或旧服务缺少能力可在提议前沿用第 6 节的 SDP 流程。已发送固定端点的签名 QUIC 提议后，仅在应答已验证、实际发出 Initial 且目标持续 1.5 秒无任何回包时允许另建一次独立的签名 SDP 会话。复核配对和设置，使用新的随机会话号，沿用原时间预算。任何身份、授权、签名、绑定或协议错误均不能降级。已就绪的会话不允许原地更换承载。

[Phase 2C-2](wan-phase-2c-paired.md) 为已配对的 Windows 和 Android 增加单独启用的 ICE 直连实验。`paired-quic-ice-v1` 与固定 UDP 端点能力独立。仅在本地启用、协调端支持、主机已签名注册时发送 `ice-udp` 提议。使用 ICE 提名后的原套接字承载 QUIC，完成双向认证和 BIND/READY 后记录 `path=ice_direct transport=quic-v2`。强制对照测试不自动换路。

[已配对主机的签名长轮询](wan-offer-wait.md)在常规注册之间等待新的提议。该能力只影响信令交付时机，独立于网络路径、传输协商和首次配对。支持该能力的主机和协调端可配合现有 Android 客户端使用。

[Phase 2C-3](wan-phase-2c-turn.md) 单独协商 `paired-quic-ice-turn-v1`。强制个人中继时，客户端只向自己的 TURN/UDP 服务申请分配，主机只获得签名分配地址。完成提名和双向认证后记录 `path=personal_turn transport=quic-v2`。调试实验默认关闭。见[同一中继上的逐轮对照](wan-phase-2c-turn.csv)。

[Phase 2C-4](wan-phase-2c-mtu.md) 将主机的下行 DATAGRAM 预算绑定到 READY。Android 仅在本次 QUIC 播放会话中采用该上限，固定直连探测出的临时增量不计入视频包长。

<a id="paired-auto"></a>

### 已配对跨网连接的默认策略

Windows 与 Android 的正式打包配置包含原生 ICE 和兼容桥。会话层先检查可用的已知地址，强制中继除外。需要跨网隧道时，控制端复用进程内的 [QuicTunnel](../crates/client/src/quic_tunnel.rs)。Android 通过 JNI 接入，Windows 通过 [Transport 适配器](../crates/host-windows/src/client/wan_client/paired.rs)接入。路径和承载分开记录，只有通道就绪后才报告真实结果。

| 条件 | 行为 |
| --- | --- |
| 一次性配对码 | 保持临时配对房间的原有路由和签名，不开启 QUIC |
| 兼容模式、构建缺少原生 ICE、Android 超过 6 声道 | 使用旧桥并保留中继策略 |
| 个人 TURN 使用 IPv6 字面量地址 | Windows 和 Android 可通过 IPv6 访问服务，仍需 [IPv4 中继候选](wan-standalone-turn.md) |
| 主机未宣告所需能力，或已固定证书的协调端缺少对应能力 | 复用本次查找，签名协商旧桥。缺字段与格式错误严格区分 |
| 自动直连 | 需要主机 `pairedQuicIceV1` 和服务 `paired-quic-ice-v1`。配置备用 TURN 时还需双方的中继能力，直连成功不分配 TURN |
| 强制个人中继 | 仅使用用户配置的 TURN。QUIC 需要 `pairedQuicIceTurnV1`、`paired-quic-ice-turn-v1` 和个人中继支持。旧桥也必须验证实际中继路径 |
| 签名提议前的本地直连候选收集失败 | 可以使用本次查找改走兼容桥，TURN 分配失败不适用 |
| 签名提议后的直连 ICE 检查完全静默 | 仅原生 `IceNoResponse` 允许再试一次。先释放，再用新随机会话号查找、签名和验证。有备用个人 TURN 时只尝试 QUIC 中继，无中继才尝试旧桥 |
| 身份或绑定错误、无效协商、撤销、取消 | 结束尝试，不换路。普通超时也不能当作完全静默 |

[无桥测试构建](wan-standalone.md)只支持已配对的 QUIC 隧道。主机和协调端共同支持 `paired-quic-only-v1` 时，主机用签名的 `poll-quic-only` 注册，查找结果带 `pairedQuicOnlyV1: true`。客户端或主机缺桥时，表中需要旧桥的操作会停止。没有备用 TURN 时保留完整的 ICE 等待时间，不因完全静默提前改走旧桥。

自动选路不依赖新增官方服务。协调端只做发现、信令和地址观测。Windows 控制端继续使用原有播放器的 1024 字节回环包长，Android 使用 READY 协商的安全包长。旧桥仍负责首次跨网配对及兼容场景。

默认策略的基线见 [Windows 控制端](wan-default-windows.md)和 [Android 模拟器](wan-default-avd.md)。

### 已配对连接的建连和断线恢复

1. **应答交付**。主机收到协调端结果或生成 ICE 应答后立即唤醒工作线程，继续在原线程检查授权并签名。控制端可在已配对的签名 `read` 请求上附带 `FlashLink-Answer-Wait: 1`。协调端按原规则验签和校验房间，只在暂无应答且还有等待名额时订阅一次，最多等 1 秒。等待期间释放房间锁，唤醒后重查时效和授权。客户端断开也不能为同一房间再申请一次等待。该头不改变签名内容、能力或授权。旧协调端可以忽略它。收到空应答后按 150、350、650 ms 退避，之后回到原轮询间隔。配对码的读写保持原行为。
2. **网关映射**。编入 libplum 的桌面主机收到已授权的 QUIC 直连提议后，在 ICE 收集期间为默认接口上实际绑定的 UDP 端口尝试 PCP、NAT-PMP 或 UPnP。仅公网 IPv4 STUN 配置参与此优化，本地测试和个人 TURN 应答不触发它。兼容桥也把映射请求提前到候选收集期。签名前只取一次结果，合法且及时的公网地址作为低优先级候选，迟到的映射取消，已签名应答不追加候选。映射随套接字释放。主机的 `router_mapping` 表示生成应答时的映射状态，`ice_mapping` 表示 STUN 观测，实际路径仍以提名及通道认证为准。
3. **恢复**。只有自动直连且已配备用个人 TURN 的客户端使用 3250 ms QUIC 空闲和 750 ms 保活。Windows 已呈现首帧的 QUIC 直连发生网络中断时，先释放旧房间，再立即尝试备用个人 TURN。后续失败使用原恢复预算和退避。本次播放已转中继就继续走中继，下次手动连接重新读取偏好。无备用时按原策略恢复。撤销、身份校验失败、拒绝授权、协议错误和用户退出均终止。
4. **计时**。分开记录查找、能力发现、候选收集、签名提议和应答、ICE 提名、QUIC 握手与隧道就绪。只有播放器确认呈现后才记录首帧。恢复指标从客户端确认中断时开始，探针另测从切断网络起的总耗时。

对照数据见 [Windows 建连](wan-connect-windows.md)和 [Android 模拟器建连与恢复](wan-connect-avd.md)。测试使用临时个人 TURN 和回显主机，未测公网直连成功率或实际首帧。官方协调服务不承担媒体转发。

### 控制流与持续弱网

已授权的会话控制流在两个方向都使用高于 HTTPS 和 RTSP 的 QUIC 发送流优先级。该优先级只影响同一发送端尚未发出的流数据。UDP 控制、音频、视频仍由独立的分级队列调度。Android 与主机沿用 `flashlink-live/1` 的内层双向 TLS 连接复用，未协商该能力的旧主机保持单次请求。已协商后不降级、不重放不确定的请求。详见 [Android 心跳实测](wan-quality-avd.md)。

两端记录控制、音频、视频各自的最大发送队列深度、最长本地等待和本地丢弃包数。等待从进入本地发送队列计到 Quinn 接收，已丢弃的包不参与最大值。QUIC 的 `rtt_us` 和 `lost` 反映连接级往返时间与累计丢包。Android 的 `control_rtt_us` 计一次心跳写入到完整应答，另记建立连接开销。Windows 播放页只从当前已就绪的 QUIC 会话提取允许展示的字段，保留一个最新快照。

Windows 自动直连在首帧呈现至少 15 秒后才开始检查持续丢帧。只有已验证的 ICE 直连 QUIC 会话具备未用的个人 TURN 时，才会让播放器采样。Moonlight 必须报告网络差，连续 8 个有效窗口的帧号缺口各占至少 20%。每窗 1 至 2.5 秒，至少收到 5 帧、缺少 2 帧，成功呈现至少 80% 的已收帧，平均提交耗时不超过一帧预算。失焦、异常帧号、解码器要求重取关键帧和本地阻塞都会打断计数。播放器仅报告 `direct_degraded`，由会话层等候旧播放器退出并复核终止原因，再按已有的个人 TURN 恢复流程开新房间。用户退出、撤销及身份错误优先终止。

Android 的[持续丢帧判定](wan-relay-recovery.md#何时切换)与自动码率共用播放器窗口。自动设置在途时保留连续丢帧证据，待请求结束后用新的完整窗口复核。恢复即留在原房间，持续异常才申请用户配置的个人 TURN。QUIC 连接累计丢包不能替代播放器的下行丢帧计数。参见[降码率与恢复实测](wan-validation.md)、[签名隧道音视频回放](wan-validation-media.md)和[模拟器换路记录](wan-validation-avd.md)。

### 兼容桥保留条件

[弱网对照](wan-quality-bench.md)显示在高视频负载下，旧桥可能持续积压。当前仍有以下使用场景。

| 场景 | 退役前需满足的条件 |
| --- | --- |
| 首次跨网配对 | 新路径独立验证一次性配对码、临时授权、撤销和超时 |
| 旧主机、旧客户端和自建协调端 | 明确支持的最低能力，验证新旧混用及升级恢复流程 |
| 未打包原生 ICE、Android 超过 6 声道 | 相应路径和媒体规格具有已验证的等价覆盖 |
| 兼容模式与无备用中继的完全静默回退 | 有可用的兼容策略，并在真实网络验证可达性 |

不将已配置个人 TURN 的用户自动迁移至新服务，也不让官方协调端转发媒体。

### 后续验证

1. 用真实设备对照自动与兼容模式，验证首帧呈现、连续音频、输入、重连、撤销与退出。分别记录建连与播放表现。
2. [Phase 2C-1](wan-phase-2c.md) 在本机用真实 libjuice 提名和收发。下一步验证公网多候选、地址变化，以及自建 coturn 在双 NAT 和移动网络下的互通。复制 ICE 地址无法保证保留 NAT 映射。
3. 在 Sunshine 和 Moonlight 的完整播放链路开启纠错，复验低 MTU、丢包恢复和带宽不足时的自动调节与换路。继续验证共享出口下的长轮询容量。
