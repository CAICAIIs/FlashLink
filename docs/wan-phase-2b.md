# 已配对的 QUIC 会话实验 · Phase 2B-1

本阶段验证两个问题。配对身份能否完成 TLS 1.3 客户端签名？同一对设备并发连接时，隧道能否只接收本次签名会话的业务？

**范围**　Rust 回环与 Android 签名探针可以独立运行。应用尚未把它们通过 JNI 接起来。正式版的原生直连、签名 SDP、首次配对、强制个人中继和 `bridge-v1` 保持原样。不要向现有协调端投递实验描述，也不要在正式能力或实际传输日志中宣告 QUIC。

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

```sh
cargo test --locked -p flashlink-wan-tunnel --test paired
```

该测试生成临时配对证书，使用真实 QUIC 回环和 Rust 委托签名回调。检查同证书错房间、错误端点、非法选择、旧 ALPN、签名失败、取消与撤销，并通过回环收发 TCP 和视频、音频、控制三类 UDP 测试数据。

在干净的 x86_64 Android 模拟器上，从仓库根目录运行以下命令。环境要求见[测试脚本](../apps/android/test_quic_signer.py)。替换为自己的模拟器序列号。脚本检测到已有测试包会停止，执行后卸载本次安装的调试包和测试包。

```sh
python apps/android/build.py --abi x86_64 --output build/wan
python apps/android/test_quic_signer.py emulator-5554 build/wan
```

探针分别使用调试应用的配对身份和临时 AndroidKeyStore 密钥，后者用于验证不可导出密钥与不允许 PSS 的情况。脚本读取 `build/wan/player/x86_64/debug/app` 下的 APK 和编译产物。成功标记为 `quic_identity=passed`。

| 后续阶段 | 进入下一阶段前的证据 |
| --- | --- |
| 2B-2 | 新描述由服务、主机、客户端三方能力共同控制。验证旧版、2A、实验端点与自建服务的兼容、幂等和重放拒绝。 |
| 2B-3 | Windows 进程内接入、Android JNI 和默认关闭的实验入口。真实设备同一尝试有收发统计、实际呈现的首帧、连续音频和输入，再测重连、撤销与正常退出。 |
| 2C | 复用 ICE 提名的数据报路径，验证个人 TURN 的续租、释放、强制中继无直连探测和 MTU 回落。 |
