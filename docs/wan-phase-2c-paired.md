# Phase 2C-2 · Windows 与 Android 已配对会话的 ICE 直连实验

本次把 [回环验证](wan-phase-2c.md)接进现有的主机会话管理器和 Android 进程。用户无需预填对端 UDP 端口。默认构建和默认会话都不开启实验。协调服务只交换 HTTPS 信令，STUN 负责发现地址。两端直接交换加密数据，没有给官方服务器增加转发功能。

## 会话入口

| 情况 | 行为 |
| --- | --- |
| 首次配对、恢复配对 | 原有临时配对流程。新描述只能用于已授权的 `offer` 和 `answer`。 |
| 强制使用个人 TURN | 跳过实验，沿用原桥的中继策略。非强制但已配置个人 TURN 时，强制 ICE 对照测试会明确拒绝，避免绕开现有配置。 |
| 老版主机、客户端或自建协调端 | 默认会话继续使用原协议。已有固定端点的自动策略保持 [Phase 2B](wan-phase-2b.md) 行为。调试版强制 ICE 测试若缺能力就停止，避免把旧桥误计入新通道成绩。 |
| 支持实验的配对双方 | Windows 在启用实验且无固定端点配置时检查协调端能力。Android 在本机配对记录上启用实验，并核对主机注册与服务能力。 |
| 签名、证书、授权、会话绑定或协议错误 | 终止，不触发旧桥重试。ICE 实验也不套用固定端点的无响应回退。撤销会停止转发并释放会话，重新授权不会恢复旧会话。 |

### 从注册到真正可用

1. 协调端通过 `GET /v2/capabilities` 提供 `paired-quic-ice-v1`。主机签名的 `poll-quic-ice` 或 `poll-turn-quic-ice` 允许 `locate` 返回 `pairedQuicIceV1: true`。后者同时保留旧桥使用客户端自备 TURN 的能力。这与固定 UDP 端点的 `pairedTransportV2` 分开注册。注册、候选收集和提名均不计作传输已启用。
2. 客户端收集一次候选，完整签名后上报。主机先检查签名、时效、配对名单和会话重放，再异步收集候选。协调端和双方复用[同一解析器](../crates/wan-signaling/src/ice.rs)，只接受受限的数字地址 UDP host / srflx 候选，最多 16 个。下列首行均由 CRLF 和完整 ICE 描述跟随。应答中的摘要覆盖提议的全部 data。

   ```text
   FlashLink-QUIC/1 offer quic-v2 ice-udp
   FlashLink-QUIC/1 answer quic-v2 ice-udp <sha256(offer.data)> <host base>
   ```

3. [配对绑定](../crates/wan-tunnel/src/binding/network_ice.rs)复核本机实际候选与已签名数据，允许经 ICE 校验的对端反射地址适配 NAT，至少一侧须对应签名候选。原生层固定提名路径，只接收已选中且同意仍有效的来源。路径变化或失去同意时停止，禁止迁移到另一候选。首包可以留在有界队列里等待 Rust 取得提名结果。
4. [原生适配器](../crates/wan-tunnel/src/ice_agent.rs)持有 UDP 套接字并交给 Quinn。双向 TLS 固定配对证书，BIND/READY 通过 TLS exporter 绑定双方指纹、会话号和两份签名载荷摘要。只有认证通过并且实际可用后才记录 `path=ice_direct transport=quic-v2 fallback=none`。相同网络路径上的旧桥记录 `transport=bridge-v1`。诊断不包含 SDP、密码或候选地址。
5. ICE 上 QUIC 的 UDP 负载上限为 1,200 字节。播放器连接本地回环时可能按局域网选择 1,392 字节。仅对本次 ICE 上的 QUIC 使用 1,024 字节分包上限，给加密、RTP 和路由头留空间。高质量 7.1 声道音频包可能超过上限，Android 在发起这种实验前会提示改用立体声或 5.1 声道，不改用户的音频设置。未改分辨率、码率或帧率策略。

## 最后一批 7 组交错测试

**连上后的控制回显明显变快。** 同一条 ICE 直连路径上，控制包往返 P95 的中位数下降 91.9%，TCP 短消息下降 92.1%。总建连中位数只缩短了 113 ms，主机现有的 9 秒信令轮询周期仍然影响等待时间。数据支持继续验证这条路径，尚不足以默认替换旧桥。

| 指标 | 旧桥（ms） | ICE + QUIC（ms） | 新通道耗时更短 |
| --- | ---: | ---: | ---: |
| 发起连接到就绪 | 8360 | 8247 | 7 / 7 |
| 验签后到就绪 | 103 | 83 | 7 / 7 |
| TCP 回显 P50 | 7.542 | 0.554 | 7 / 7 |
| TCP 回显 P95 | 9.256 | 0.729 | 7 / 7 |
| UDP 控制回显 P50 | 7.225 | 0.525 | 7 / 7 |
| UDP 控制回显 P95 | 9.537 | 0.774 | 7 / 7 |

两种通道均通过每类 700 个 UDP 包的内容校验。新通道的 ICE 提名中位数为 64 ms，撤销到客户端识别的中位数为 611 ms，释放端口为 52 ms。各组均验证错误证书固定值被拒绝。另测固定端点无响应，约 1.5 秒后客户端用新会话号签名，旧桥接通。实验模式在旧主机上明确停止。

## 实测方法与范围

Windows x64 Release 主机探针和 Android 11 x86_64 模拟器调试 APK 使用真实配对签名、libjuice、Quinn 和双向 TLS。基线为同机 Release `wan_bridge`，在未注册 QUIC 的主机上走 ICE 直连和 DataChannel。对照两端都未使用个人 TURN。脚本每轮重新生成测试身份、启动主机和本地信令服务，交替安排新旧顺序。每个会话检查主机控制接口，用同一套负载逐包回显，校验序号、长度和内容。没有额外注入网络时延和丢包。

每个会话测 100 次 TCP 短消息、100 次 80 字节 UDP 控制包 RTT，另校验 100 个 1,100 字节模拟视频包和 100 个 80 字节模拟音频包。采用模拟器单调时钟，先在每轮取第 50、95 个有序样本，再对 7 轮取中位数。建连从调用选路到本地端口可用，包含协调端和主机轮询等待。验签后的耗时还包含提名和安全通道建立。测试没有测量输入到屏幕的延迟。

### 如何发现和消除约一秒的等待

[三批 42 条会话记录](wan-phase-2c-paired.csv)保留了调优前后的数据。CSV 的 `_us` 列为微秒，`_ms` 为毫秒，留空表示未采集。每批都使用同一批内的旧桥作为基线。Windows 的调度和计时器状态会影响回显，尤其是[空闲时休眠的旧桥](../tools/wan-probe/native/bridge.cpp)。跨批的绝对延迟变化不能都归于协议改动。

- `initial` 的 7 次新通道实验中，验签后等待中位数为 1,033 ms。
- `queue` 把已提名路径的首包保留到 Rust 开始读取。中位数仍有 1,014 ms。另一次分段计时中，客户端 ICE 提名只用了 3 ms，但验签到就绪用了 1,019 ms。
- `reverse_check` 处理了 NAT 端口变化时的先后顺序。客户端可能在主机完成反向检查前完成提名，主机会丢弃尚未获得同意的首包。现在仅在此实验中，主导提名的一侧等待同一候选对的已认证反向检查，最长 100 ms。检查不通过仍然不能投递。模拟 NAT 端口变化的单发首包测试在修复前超时，修复后连续通过 20 次，旧端口注入的数据仍被拒绝。

## 复现

在仓库根目录使用 Visual Studio 2022 x64、Rust、CMake 和 Android 构建环境。准备干净的 x86_64 模拟器，替换下面的序列号。脚本使用临时证书、本地 HTTPS 和 STUN 服务，只对测试 APK 做安装和卸载。HTTPS 使用 adb 反向端口映射，UDP 走模拟器实际可达的主机候选。不要指定个人手机。

```powershell
cmake -S tools/wan-probe/native -B target/ice-native -G "Visual Studio 17 2022" -A x64
cmake --build target/ice-native --config Release --target ice_lab wan_bridge --parallel 4
$env:FLASHLINK_ICE_NATIVE_DIR = (Resolve-Path target/ice-native).Path
cargo test --locked -p flashlink-wan-tunnel --features native-ice --lib ice_agent::
cargo test --locked -p flashlink-wan-tunnel --features native-ice --test ice_binding
cargo build --locked -p flashlink-host-core --release --features native-ice --example quic_probe
cargo build --locked --manifest-path tools/wan-probe/server/Cargo.toml
python -B apps/android/build.py --abi x86_64 --output build/ice --quic-ice
$probe = @("emulator-5554", "build/ice", "tools/wan-probe/server/target/debug/wan-coordinator.exe", "target/release/examples/quic_probe.exe")
python -B apps/android/test_quic_tunnel.py @probe --compare-ice target/ice-native/Release/wan_bridge.exe --rounds 7
python -B apps/android/test_quic_tunnel.py @probe --fallback-bridge target/ice-native/Release/wan_bridge.exe
python -B tools/wan-probe/server/test_paired_transport.py tools/wan-probe/server/target/debug/wan-coordinator.exe
```

主机应用的实验构建使用 `cargo build --locked -p flashlink-host --features native-ice`。在实际主机工作进程启动前设置 `FLASHLINK_QUIC_ICE=1`，确保没有 `FLASHLINK_QUIC_LISTEN` 或 `quic-listen.txt`。调试 APK 只在应用私有 files 目录的 `wan-test-<已配对主机指纹>.txt` 内容为 `quic-ice-v1` 时强制走这条路径。删除该文件并取消主机环境变量即可退出实验。测试脚本自动完成这部分设置。

## 仍需验证

- 真机与真实串流引擎的首帧、持续音频（含环绕声）、输入到显示延迟、能耗和退出。当前使用 TCP 和 UDP 回显，未采集桌面或注入输入。
- 公网双 NAT、IPv6、网络切换、弱网、多种路径 MTU 和不同媒体加密、纠错开销。保留当前默认选择，待验证可靠性和建连预算后再考虑自动启用。
- 用户自建 TURN 上的 QUIC 分配、权限、续租、释放及强制中继零直连探测。当前新通道只支持 ICE 直连。
