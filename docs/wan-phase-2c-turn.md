# Phase 2C-3 · 个人 TURN 上的 QUIC 实验

已配对的 Android 客户端可在调试版中强制经自己的 IPv4 TURN/UDP 服务连接 Windows 主机。两端均需启用实验版原生 ICE。首次配对、用户原有的中继设置、默认传输和旧版兼容流程保持原样。官方服务只处理信令与 STUN 发现，不承载媒体。没有配置或部署新的公共中转服务。

## 同一中继下的对照

[28 条原始会话记录](wan-phase-2c-turn.csv)来自同一台 Windows x64 电脑和 Android 11 x86_64 模拟器。每轮比较同一 APK 和主机环境下的 Release 旧桥与 Rust QUIC。两条路径都强制使用客户端的个人中继，复用同一套临时 TURN 服务程序与本机私有接口，每次连接生成独立凭据和测试身份。信令通过 adb 反向映射到本机 HTTPS 协调端。每组交替调整先后顺序。

| 指标，最终批次 7 轮中位数 | 旧桥 `bridge-v1` | `quic-v2` |
| --- | ---: | ---: |
| 发起选路到本地端口就绪 | 3,613 ms | 1,587 ms |
| 验证应答后到就绪 | 2,280 ms | 336 ms |
| TCP 短消息回显 P95 | 24,982 µs | 1,989 µs |
| 控制包回显 P95 | 18,283 µs | 1,629 µs |

7 组建连都更快，中位数相差 **2,026 ms（56.1%）**。QUIC 组撤销到识别的中位数 115 ms，最慢 978 ms。撤销后释放本地端口的中位数 62 ms。TCP 和控制回显各取 100 次的第 95 个有序样本，再对 7 轮取中位数。同时检查模拟视频、音频和控制各 100 个 UDP 包的双向内容与计数。

### 两批数据为什么不同

- `before` 保留原先的候选等待策略。旧桥和 QUIC 建连中位数分别为 3,429 和 3,384 ms，差距很小。QUIC 在 ICE 提名上用了 2,156 ms。
- 在本机插入一个优先级更高但不会应答的候选，独立运行原生探针。5 组旧策略的提名时间为 2,054、2,057、2,054、2,055、2,059 ms。改动后为 225、217、213、217、222 ms。全部检查包都来自中继端口。
- `after` 仅对强制个人中继且选中真实分配、反向检查也已通过的 QUIC 客户端缩短等待。更高优先级候选仍在等待时，从选中起最多留三个 50 ms 调度间隔。仍需完成提名确认、持续同意检查和双向证书认证。模拟器 QUIC 提名中位数降至 325 ms。
- 旧桥也有显著波动，第一批控制 P95 为 8,551 µs，第二批为 18,283 µs。Windows 调度、计时器和并行构建均可能影响结果。只在同批比较，不能把跨批回显变化归因于提名策略。测试没有模拟公网拥塞、采集桌面或播放音视频，不能外推实际帧率、首帧、输入到屏幕的延迟或公网改善比例。

CSV 中 `offers` 是通过验签的独立会话数，`offers_by_wait` 是通过签名长轮询交付的次数。每条记录都为 1。各轮均验证错误证书被拒。负向用例 `badturn` 检查错误凭据，`unsupported` 检查旧主机不支持强制 QUIC 中继。空白列表示对应模式没有采集。

## 协议和失败处理

1. 协调端声明 `paired-quic-ice-turn-v1`。已启用原生 ICE 的主机仅在同时支持既有 ICE 和个人 TURN 时签名注册 `poll-turn-quic-relay`，保留直连和旧桥能力。客户端还需从授权查询看到 `pairedQuicIceTurnV1`。实验条件缺失时停止，旧服务不接收新操作。常规个人中继继续走旧桥。
2. 强制模式只在客户端分配。新通道用 JNI 在进程内传递用户凭据。客户端不发 STUN 发现或直连检查，签名提议仅含单个 IPv4 中继候选、独立的 ICE 会话凭据和结束标志。相关地址置零。TURN 用户名和密码不出现在信令、进程参数或诊断中。旧桥仍使用原有的应用私有临时配置。
3. 新标头为 `FlashLink-QUIC/1 offer quic-v2 ice-turn-udp` 和 `FlashLink-QUIC/1 answer quic-v2 ice-turn-udp <提议摘要> <端口基数>`。沿用 WAN/2 证书、签名、时间窗和会话绑定。主机可通过自己的 STUN 服务发现映射供客户端建立 TURN 权限，针对客户端仅允许向签名分配地址发包。应答只包含主机候选，至少有一个 IPv4 地址。和原 `ice-udp` 互不混用。
4. 客户端的本地提名地址与主机的对端地址都必须等于签名中继地址。底层同时固定提名对端和接收路径。完成 QUIC 双向证书固定、会话绑定与就绪确认后，双方才记录 `path=personal_turn transport=quic-v2`，主机才计入已中继会话。认证失败、授权撤销和租约失效都不会转直连。
5. 按服务器批准的租期调度半期续租，本实验最长按 120 秒管理。丢包时最多补发两次，只有成功确认才重算到期时间。撤销和正常销毁时尝试发送零寿命 Refresh。断网或进程崩溃依靠服务端租期回收。

## 租约和包长边界

本机用临时签名身份穿过真实 TURN 分配、权限和 ChannelBind，连续 125 秒每 5 秒做一次双向最大负载回显。代理主动丢弃首个续租请求，观察到 3 个非零 Refresh 请求（含丢失和补发），跨过最初的 120 秒后仍能收发。撤销后观察到 1 个零寿命 Refresh 和对应成功响应。

另用本机原生代理阻断前两个非零 Refresh，三次发送共用一个事务号，第三次恢复。阻断全部三次续租且保持双向业务时，在约 120.6 秒观察到失败，未改走直连。两项为独立本机实验。旧协调端抽验首次 adb 测试进程未返回结果，进程之间间隔 1 秒重跑通过。旧服务明确拒绝强制 QUIC 中继，客户端 STUN 与 TURN 哨兵均未收到数据，独立的 ICE 直连仍可使用。

当前 ICE 适配器将 QUIC UDP 载荷固定为 1,200 字节。实测 Quinn 的 DATAGRAM 上限为 1,162 字节，扣除 1 字节路由后双向传递 1,161 字节成功。再多 1 字节触发超限丢包计数。TURN ChannelData 最大 UDP 载荷为 1,204 字节，不含 IP、UDP 头和单独的 TURN 控制交易。主机日志 `quic_limits` 输出这条连接的内层限制。Android 串流包长保留 1,024 字节上限。

[Phase 2C-4](wan-phase-2c-mtu.md) 在此基础上接入下行预算并验证 MTU 回落。还需实测公网 coturn、双 NAT、IPv6、路径变化、媒体加密与纠错开销，在真机验证连续音频、首帧、重连、输入与功耗后再决定是否自动选择。

## 复现

在 Windows 上按 [Phase 2C-2](wan-phase-2c-paired.md) 准备原生依赖与调试 APK。指定本机已绑定、专供实验且模拟器能访问的私有 IPv4 地址。测试服务器只在本机临时运行，不需要公网端口或个人账号。仅使用专用模拟器，脚本会安装并卸载测试包。

```powershell
cmake -S tools/wan-probe/native -B target/ice-native -G "Visual Studio 17 2022" -A x64
cmake --build target/ice-native --config Release --target ice_lab test_ice_relay test_turn_server wan_bridge --parallel 4
$env:FLASHLINK_ICE_NATIVE_DIR = (Resolve-Path target/ice-native).Path
$bin = "target/ice-native/Release"
& "$bin/test_ice_relay.exe"
$env:FLASHLINK_TEST_TURN_SERVER = (Resolve-Path "$bin/test_turn_server.exe").Path
$env:FLASHLINK_TEST_TURN_IP = "<本机私有 IPv4>"
$env:FLASHLINK_TEST_TURN_REFRESH = "1"
cargo test --locked --release -p flashlink-wan-tunnel --features native-ice --test ice_binding signed_quic_via_personal_turn -- --ignored --nocapture
cargo build --locked -p flashlink-host-core --release --features native-ice --example quic_probe
cargo build --locked --manifest-path tools/wan-probe/server/Cargo.toml
python -B apps/android/build.py --abi x86_64 --output build/ice --quic-ice
$probe = @("emulator-5554", "build/ice", "tools/wan-probe/server/target/debug/wan-coordinator.exe", "target/release/examples/quic_probe.exe")
python -B apps/android/test_quic_tunnel.py @probe --compare-turn $env:FLASHLINK_TEST_TURN_SERVER $env:FLASHLINK_TEST_TURN_IP "$bin/wan_bridge.exe" --rounds 7
python -B tools/wan-probe/server/test_paired_transport.py $probe[2]
```

手动实验需主机启用 `native-ice` 和 `FLASHLINK_QUIC_ICE=1`，不配置固定 UDP 端点。在 Android 调试版选择个人 TURN 并启用始终中继，将应用私有 `files/wan-test-<已配对主机指纹>.txt` 的内容设为 `quic-ice-turn-v1`。删除该文件即可恢复既有选择。
