# 已配对的 QUIC 会话实验 · Phase 2B

2B-1 验证平台签名与隧道绑定。2B-2 让已配对端点通过兼容的协调端交换签名描述。正式应用仍使用原生直连或 `bridge-v1`。Windows 主机的现有桥接进程不注册实验能力，Android 播放入口不调用实验协商。JNI 串接和真机媒体在 2B-3 验收。

**官方服务边界**　官方提供 HTTPS 信令与 STUN 发现。协调端按名册短期保存并转交签名消息，仅读取描述进行格式和一致性校验。它不会向描述中的地址发送探测包，不分配中继端口，不转发 QUIC、画面、音频或控制输入。个人 TURN 由用户自行提供，强制个人中继跳过本次直连实验。无需变更官方服务器的端口、防火墙或 STUN 配置。

## 建议的跨平台边界

下图表示目标职责。每个平台按能力实现相应角色，桌面可以兼任两种角色。现有入口见[当前架构](architecture.md)。

```mermaid
flowchart TB
  UI["Flutter 或原生界面 · 命令与状态事件"]
  subgraph Session["Rust 会话层"]
    H["Host Core · 名册、授权、引擎生命周期"]
    C["Client Core · 连接尝试、重连、播放器生命周期"]
  end
  UI --> H
  UI --> C
  H --> S["身份、配对与签名信令"]
  C --> S
  S <-->|签名消息| Broker["官方或自建协调端"]
  S --> K["平台密钥、持久化与权限"]
  H --> T["传输接口 · 建立、取消、统计、释放"]
  C --> T
  S -.->|已验证的会话描述| T
  T -.->|受限签名请求| K
  T --> N["原生直连"]
  T --> B["WebRTC 桥"]
  T --> Q["QUIC 隧道 · 实验"]
  N --> P["路径适配 · 已知端点、ICE、个人 TURN"]
  B --> P
  Q --> P
  H --> Sun["Sunshine"]
  C --> Moon["Moonlight 公共协议核心"]
  Sun <-->|媒体与输入| T
  Moon <-->|媒体与输入| T
  Sun --> A["平台采集、编码与输入注入"]
  Moon --> D["平台解码、渲染、音频与输入"]
```

- **会话层拥有一次尝试。** 主机负责核实名册、撤销与控制端口。客户端负责尝试编号、截止时间、换路与播放器。取消 A 后，A 的迟到事件只能清理 A。界面订阅状态，高频音视频与输入留在引擎和传输之间。
- **承载与路径分别记录。** 同一条直接可达的路径可以跑不同承载。协调端只传信令，个人 TURN 才承担中继流量。强制中继在路径收集前排除直连，本阶段没有可用于该策略的 QUIC 后端。图中 QUIC 仅验证已知 UDP 端点。
- **平台能力按需注入。** 密钥句柄、网络绑定和权限由系统适配器提供。Rust 传输层只取得本次需要的签名能力。会话层统一决定失败后是否重试，后端不能自行换路、改用旧桥或重新配对。

以 Android 为例，[应用适配器](../apps/android/src/main/java/com/limelight/FlashLinkQuicSigner.java)接收签名请求，配对身份由[原生播放器的 PlatformBinding](../engines/android-player/app/src/main/java/com/limelight/binding/PlatformBinding.java)提供。[公共 C 核心](../engines/client-core)处理串流协议。迁移其他平台时保留这条分工，平台只需提供自己的密钥、播放器和系统能力适配器。

## 三方能力检查

1. 只有准备好实验身份和直连 UDP 端点的主机才需要通过已固定证书的 HTTPS 查询 `GET /v2/capabilities`。响应要求 `protocol=2`，`capabilities` 中包含 `paired-transport-v2` 表示服务可以校验新描述。已有正式路径不增加探测。
2. 主机每轮只签一种注册。沿用原名册、时间窗、在线期限、限流和重放记录。只向当前名册中的已配对客户端返回 `locate` 提示。

| 签名注册 | 支持个人 TURN | 可接收实验描述 |
| --- | --- | --- |
| `poll` | 否 | 否 |
| `poll-turn` | 是 | 否 |
| `poll-transport-v2` | 否 | 是 |
| `poll-turn-transport-v2` | 是 | 是 |

3. Android 的 `negotiateQuic` 检查实验开关、签名能力、直连策略与本地可信端点。服务能力与授权定位中的 `pairedTransportV2=true` 同时满足，才可发送新提议。仍须独立验证主机签名、双方身份、本次会话和预先配置的 UDP 目标。协调端提示不能授权设备或指定访问目标。
4. 旧版 v1.2.0 的能力接口返回 404，v1.3.0 缺少新能力。此时或对端未注册时，继续原 SDP 流程。只有能力查询的 404 代表该接口缺失。证书或验签失败、401/403、非法响应和撤销均终止。已提交的实验提议不能改写成 SDP，也不能在同一会话中改换路径。
5. 同一会话下重复提交相同内容保留首次签名消息，冲突内容拒绝。撤回实验能力后待处理和已应答的实验房间都失效，旧进程不能领取它们。恢复注册不复活旧会话。首次配对与恢复授权的 `pair-*` 始终使用普通 SDP。

## 实验协议

1. 调用方先确认已配对、允许直连，并独立保存本次随机会话号、双方证书指纹和允许访问的端点。主机预绑定一个具体 UDP 地址，签名和接收复用同一 socket。实验要求该地址在主机本机可绑定，暂不处理 NAT 映射。
2. 用原有 WAN/2 信封签署以下两段 `data`。仅接受精确格式，摘要为小写十六进制。操作分别是 `offer` 和 `answer`。主机的 GameStream 基准端口与客户端播放器的本地基准端口可以不同。

```text
FlashLink-QUIC/1 offer quic-v2 direct
FlashLink-QUIC/1 answer quic-v2 direct <SHA256(offer.data)> <UDP SocketAddr> <host base>
```

3. `PairedSession::verify` 验证两个签名、时间窗、设备、会话号和应答内容。两端启动时还要对照配置与本机证书。调用方必须独立执行名册和防重放检查，不能把收到的指纹直接当成受信配置。建立完成后信令过期不会切断正常串流。
4. 独立 ALPN `flashlink-wan/2-bound-1` 要求双向证书固定，关闭恢复和 0-RTT。平台回调只签 TLS 1.3 客户端 CertificateVerify，使用 RSA-PSS、SHA-256、MGF1-SHA256 和 32 字节盐。原 WAN/2 签名保持不变。
5. 首条双向流先由客户端发送 BIND，主机验证并复查授权后回送 READY。双方各发送 32 字节及 FIN。主机握手期只给这一条流额度，拒绝提前的业务数据报。客户端验证 READY 后才绑定播放器端口。旧基准的一字节就绪信号不能通过此入口。

两端计算相同的 SHA-256 上下文，按下列固定顺序拼接。时间和签名只参与验签，允许相同内容重新签名。两个方向分别使用当前连接的 TLS exporter 和不同标签，不能跨房间或跨连接复用确认值。

```text
context = SHA256("FlashLink-WAN/2 paired-quic binding 1\0" ||
                 host_pin[32] || client_pin[32] || session_ascii[32] ||
                 SHA256(offer.data) || SHA256(answer.data))
BIND  = exporter("EXPORTER-FlashLink-paired-client-v1", context, 32)
READY = exporter("EXPORTER-FlashLink-paired-host-v1",   context, 32)
```

授权源为每次尝试创建独立的 `watch::channel(true)`。任何更新或发送端消失都使本次授权失效，重新授权需新建会话。丢弃建连 future 可取消握手，已运行的桥调用 `cancel()` 后等待 `wait_closed()` 再复用播放器端口。主机用 `failure()` 读取准入或撤销结果，客户端用 `close_reason()` 读取连接结束原因。认证、绑定、撤销和未分类错误均须终止。诊断只记录阶段和错误类别，禁记原始信封、密钥、指纹和确认值。

## 复现与后续验收

从仓库根目录运行本地测试。Python 测试需要 OpenSSL，可在最后追加 v1.2.0 和 v1.3.0 的协调端二进制路径。Windows 上为可执行文件加 `.exe`。

```sh
cargo test --locked -p flashlink-wan-tunnel --test paired
cargo build --locked --manifest-path tools/wan-probe/server/Cargo.toml
cargo test --locked -p flashlink-wan-tunnel --test paired signed_https_then_quic_without_coordinator -- --ignored
python tools/wan-probe/server/test_paired_transport.py tools/wan-probe/server/target/debug/wan-coordinator
```

常规回环测试生成临时配对证书，检查同证书错房间、错误端点、非法选择、旧 ALPN、签名失败、取消与撤销。独立 HTTPS 用例要先构建协调端。它在签名应答读回后停止临时服务，随后才进行 QUIC 握手、收发 TCP 控制与 UDP 模拟视频数据，并检查撤销。这样可以验证已交换的描述足以让两端直连。

Python 脚本对每个服务版本运行旧版、2A 和实验版三种端点的九组签名交换，并监听测试端点检查协调端没有向它发 UDP 包。三版共 27 组，只有新协调端和双实验端组合使用 QUIC 描述。这里验证的是协议组合，不代替真实设备的首帧、音频与输入验收。

在干净的 x86_64 Android 模拟器上，从仓库根目录运行以下命令。环境要求见[测试脚本](../apps/android/test_quic_signer.py)。替换为自己的模拟器序列号。脚本检测到已有测试包会停止，执行后卸载本次安装的调试包和测试包。

```sh
python apps/android/build.py --abi x86_64 --output build/wan
python apps/android/test_quic_signer.py emulator-5554 build/wan
```

探针分别使用调试应用的配对身份和临时 AndroidKeyStore 密钥，后者用于验证不可导出密钥与不允许 PSS 的情况。脚本读取 `build/wan/player/x86_64/debug/app` 下的 APK 和编译产物。成功标记为 `quic_identity=passed`。

| 后续阶段 | 进入下一阶段前的证据 |
| --- | --- |
| 2B-3 | Windows 进程内接入、Android JNI 和默认关闭的实验入口。真实设备同一尝试有收发统计、实际呈现的首帧、连续音频和输入，再测重连、撤销与正常退出。 |
| 2C | 复用 ICE 提名的数据报路径，验证个人 TURN 的续租、释放、强制中继无直连探测和 MTU 回落。 |
