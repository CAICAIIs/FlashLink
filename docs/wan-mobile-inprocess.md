# 移动端与跨平台进程内 QUIC 接入方案（#120）

本文记录 `crates/client` 跨平台进程内配对 QUIC 传输层的设计、与 `#146` / `#147` / `#97` 的接口边界，以及针对现有 `bridge-v1` 主机的兼容性评估与最低主机要求。

## 1. 为什么旧桥（`bridge-v1`）不能直接作为移动端进程内库链接

排查 `tools/wan-probe/native/bridge.cpp`、`tools/wan-probe/native/CMakeLists.txt` 与 `engines/apple-player/cmake/CMakeLists.txt` 后，现有 WebRTC DataChannel 桥接进程无法直接嵌入 iOS / iPadOS 单进程应用，存在 4 类结构性阻碍：

1. **进程隔离假设与文件轮询 IPC**：`bridge.cpp` 以单会话 CLI 进程为前提，通过临时目录轮询 `local.sdp` / `remote.sdp` / `ready` / `route` / `stop` 并向 `stdout` 输出 JSON 事件；iOS 沙盒禁止启动独立子进程。
2. **进程级全局状态**：`observe_ice_checks()` 使用进程级 `static std::array<std::atomic<bool>, 9> reported{}`；退出时调用全局 `rtc::Cleanup().wait_for(1200ms)`；底层 `usrsctp` 亦依赖进程全局初始化与析构，难以在同一进程内按尝试编号干净隔离和反复重建。
3. **静态 Mbed TLS 编译宏与符号冲突**：`engines/apple-player/cmake/CMakeLists.txt` 将 Mbed TLS 3.6.8 静态编入 `libflashlink-client-core-all.a` 且**未启用** `MBEDTLS_SSL_DTLS_SRTP`，而 `tools/wan-probe/native/CMakeLists.txt` 为 `libdatachannel` 启用了 `add_compile_definitions(MBEDTLS_SSL_DTLS_SRTP)`。两者直接静态链接进同一个 Apple 二进制会产生重复符号与 `mbedtls_ssl_context` 布局不一致风险。
4. **维护成本**：若要在 iOS 进程内保留 `bridge-v1`，需重写 `bridge.cpp` 去除文件 IPC 与全局状态，并统一 `engines/apple-player` 与 `libdatachannel` 的 Mbed TLS 构建配置及 `usrsctp` 生命周期。

相比之下，`crates/wan-tunnel` 使用 `quinn` + `rustls` + `ring`，配合纯 C 的 `libjuice`（`ice_lab` + `juice`，不依赖 Mbed TLS），与 `libflashlink-client-core-all.a` 无符号冲突，并支持进程内取消、平台签名回调与确定性端口/TURN 释放。

## 2. 进程内传输核心与 `#146` 边界

本次将原仅限 Android 的 `crates/client/src/quic.rs` 核心抽离为平台无关模块 `crates/client/src/quic_tunnel.rs`，并将 `crates/client/src/quic.rs` 精简为薄 Android JNI 适配层（保留全部既有 JNI 符号与返回语义，不改动既有 Flutter ABI v1 `flashlink_client.h`）：

- **建连**：`QuicTunnel` 支持已配对直连 UDP（`connect_direct`）、原生 ICE 直连（`offer_ice` / `offer_ice_observed` + `connect_ice`）与客户端个人 TURN 强制中继（`offer_turn` + `connect_ice`）。本地收集模式固定允许的签名方言，强制中继绝不收集或发送直连候选。
- **取消与释放**：`cancel()` 仅更新 `watch::Sender<bool>`，不阻塞调用线程，可直接挂入 `#146` 的 `Request::pending` 中断回调；`close()` 与 `Drop` 均等待回环监听器和个人 TURN 分配完全释放后再返回（在已有 Tokio 线程上释放时自动切至独立线程，避免嵌套 `block_on` panic）。`QuicSeat` 按代际编号隔离陈旧句柄，防止多尝试争抢回环端口。
- **路径、承载与失败分类**：仅在就绪后报告 `Link { path, carrier: Carrier::QuicV2 }`；`failure_from_tunnel()` 将 `Identity`、`Revoked`、`Binding`、`Protocol` 严格映射为不可重试、不可换路的终止错误，将网络超时与断线映射为区分直连/中继的 `ChannelError`。
- **无密钥外泄**：通过 `Identity::from_platform_client` 接入平台受限签名器（Android Keystore、未来 Apple Keychain / `SecKey`），私钥字节不跨模块边界。后续 `#97` / `#147` 接入 `#146` 会话层时，再按实际 Swift/Dart 绑定形态追加薄封装，避免过早锁死外部 C ABI。

## 3. 旧主机兼容策略与最低主机要求

| 目标模式 | 最低主机要求（`/v2/exchange` `locate` 标志） | 最低协调端能力 | 对旧版 v1.2/v1.3 主机的处理 |
| --- | --- | --- | --- |
| 直连 UDP QUIC | `pairedTransportV2: true`（开启 `FLASHLINK_QUIC_LISTEN`） | `paired-transport-v2` | 桌面/Android 回退 `bridge-v1`；移动端纯进程内提示升级主机 |
| ICE 直连 QUIC | `pairedQuicIceV1: true`（含 `native-ice` 的主干 / v1.4+ 主机） | `paired-quic-ice-v1` | 桌面/Android 回退 `bridge-v1`；移动端纯进程内提示升级主机 |
| 个人 TURN QUIC | `pairedQuicIceTurnV1: true` 且 `clientTurnSupported: true` | `paired-quic-ice-turn-v1` | 主机无 `clientTurnSupported` 时双端均拒绝强制中继；仅有旧桥中继时桌面/Android 回退 `bridge-v1`，移动端提示升级主机 |

**可行方案结论**：

- **推荐路径**：移动端进程内跨网传输以 `crates/client::quic_tunnel` + `crates/wan-tunnel`（`native-ice`）为唯一承载，最低要求被控端升级至支持 `paired-quic-ice-v1`（及个人中继时的 `paired-quic-ice-turn-v1`）的主机版本；桌面与 Android 在过渡期继续保留 `bridge-v1` 回退。
- **若未来确需 iOS 兼容 v1.2/v1.3 旧主机**：需单独立项重构 `bridge.cpp` 消除文件 IPC 与全局状态，并统一 `engines/apple-player` 的 Mbed TLS 编译宏；鉴于主机侧已默认集成 `native-ice` QUIC，暂不引入该维护债务。

## 4. 本地验证与待真机确认项

在 macOS arm64 本地环境下已完成以下零子进程验证：

- `crates/client` 单元测试（失败分类安全不变量、单槽位代际隔离）与全仓 `cargo test --locked --workspace` 通过。
- `crates/client/tests/inprocess_quic.rs` 端到端测试：直连 QUIC + 平台签名回调 + 错主机指纹零签名拒绝 + 实时撤销 + 握手中途取消 + 连续 10 轮同端口复用；原生 ICE 直连、收集后取消释放、直连方言拒绝篡改 TURN 应答；以及本地 `test_turn_server` 个人 TURN 进程内 QUIC 建连、纯 relay 候选校验与释放。

待后续在真机与 Xcode iOS 环境中补充验收：

- 编译 `aarch64-apple-ios` 静态库（`flashlink-client` + `libice_lab.a` / `libjuice.a`）并与 `FlashLinkApplePlayer` 联合链接验证无符号冲突。
- 在真机 iPhone / iPad 上结合 `#146` 会话层与 `SecKeyCreateSignature`（RSA-PSS-SHA256），实测家庭宽带与蜂窝网络下到 Windows 主机的首帧、音频、触控与个人 TURN 切换。
