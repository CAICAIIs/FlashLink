# Windows 与 Android 的 QUIC 自动发现、心跳和视频调度

这是 [#120](https://github.com/RicardoMin/FlashLink/issues/120) 在 [#171](https://github.com/RicardoMin/FlashLink/pull/171) 之上的整合验证。当前建议是按电脑试用。突发负载下控制、音频延迟和限时完整帧比例都有改善，平稳链路的限时完整帧比例持平，持续超载时控制和音频延迟略有增加。继续保留兼容桥。

## 用户怎么选

Windows 打包和 Android 默认构建同时包含原有桥与原生 ICE 适配器，使用同一份固定版本的 libjuice。纯 Cargo 构建仍需显式选择 `native-ice`。Android 可用 `--no-quic-ice` 构建不含该适配器的版本。Windows 可设 `FLASHLINK_QUIC_ICE=0` 停用，已配置的固定端点优先，即使配置有误也不会同时启用自动 ICE。

在已配对电脑的「高级连接设置 → QUIC 传输（实验）」选择「自动发现（无需填写地址）」并保存。默认不替用户打开。自动发现单独存储，旧版 Android 仍只读取固定 UDP 地址。点「停用 QUIC」可恢复原来的跨网连接。LAN、已知地址直连和首次配对入口不变。官方服务只做发现、信令和地址观测，所有 TURN 实验均在本机临时运行。

| 跨网条件 | 在发出首份签名提议之前的选择 |
| --- | --- |
| 自动发现，无个人 TURN | 已配对主机、信令服务、本机组件均支持时尝试 ICE 直连 + QUIC。仅本地直连候选收集失败可复用本次 locate 走兼容桥。 |
| 自动发现，始终使用个人 TURN | 仅在可用时协商个人 TURN + QUIC。兼容桥也必须保持强制中继。中继凭据或分配失败即终止。 |
| 自动发现，个人 TURN 备用 | 后续版本已支持[直连优先和个人中继恢复](wan-relay-recovery.md)。下文的原始数据保留当时的测试配置。 |
| IPv6 字面量 TURN、超过 6 声道或缺少适配器 | 自动发现沿用兼容桥，保留原选路策略并记录原因。 |
| 旧主机、旧协调端或自建服务缺少对应能力 | 无需第二次 locate，沿用已有的签名 SDP 交换。无效能力字段按错误处理。 |
| 手填固定 UDP 地址 | 仍按用户指定地址及强制中继限制处理。只有固定地址的 QUIC Initial 完全无回包才允许用新房间尝试兼容桥，在同一网络和端点冷却两分钟。 |

签名、证书、房间绑定失败、撤销、普通超时与已发出 ICE 提议后的失败均不触发换协议重试。诊断将 `path` 和 `transport` 分开。只有获得授权的会话就绪后才记录 QUIC 已启用。握手失败或仅具备能力均不算成功。

## 控制流与诊断

- 心跳复用已认证 QUIC 房间中的一条会话双向流。Android 10 及以上只在房间与本地端口匹配时，在内层双向 TLS 提供 `flashlink-live/1`。旧主机未协商该 ALPN 时在同一连接发送一次原请求。已选中后不接受降级，也不重放不确定的请求。音频准备和结束、壁纸、桌面命令及配对不复用此流。
- 主机每房间最多一条持久心跳，接受至多 512 字节的完整 `FLASHLINK_STREAM/3` 活跃报告。初始握手和首条请求共用 5 秒预算，后续每拍 6 秒，部分行不续期。每条请求复查启用状态和房间有效性，包括旧版 QUIC 单次请求。关闭房间打断持久读取，Android 丢弃旧房间的迟到应答。
- 控制、音频、视频保持原优先级。将 Quinn 发送缓存从 16 KiB 减到 8 KiB，视频环形队列从 128 增到 512 包以容纳突发。视频本地等待上限由固定 80 ms 改为 50 ms，按 RTT 相对最小 RTT 的增量收紧至最低 20 ms，给 60 fps 留出一帧的调度时间。发送前复查过期时间。每 50 ms 采样，在排队延迟明显增长或已严重积压时收紧视频预算，丢包只影响增长判定阈值。用相邻采样减少单次低流量对预算的影响，单次最多减速 25%。RTT 增量超过 32 ms 且积压未消退时，最多再降速三个稳定采样周期，随后小幅探测恢复，避免随机丢包或 RTT 基线变化长期压低吞吐。未修改编码码率和画质策略。
- 两端 `quic_metrics` 的共同字段是地址族、当前 MTU、DATAGRAM 上限、QUIC RTT、QUIC 丢包和本地控制及音频丢弃数。主机另记各队列观察到的峰值、已发送视频的最大排队时间、满队列、过期、超长和拥塞丢弃。结束后只保留已授权路径的计数快照，不保留连接或候选地址。当前 MTU 与[握手确定的安全视频包长](wan-phase-2c-mtu.md)含义不同。

## Windows 和 Android 11 模拟器

Windows x64 主机探针、Android 11 x86_64 专用模拟器、本地 HTTPS 协调端与私网测试 TURN。各组三轮交替先后顺序，表中是三轮各项指标的中位数。控制探针每轮 100 次 80 字节 UDP 回显。就绪时间包含信令，未测解码首帧。[12 次选路原始记录](wan-adaptive-route.csv)和[6 次心跳原始记录](wan-adaptive-live.csv)在各功能接通时采集，后续整合回归单独执行。

| 路径 | 兼容桥就绪 | QUIC 就绪 | 兼容桥控制 P95 | QUIC 控制 P95 |
| --- | ---: | ---: | ---: | ---: |
| ICE 直连 | 1396 ms | 1281 ms | 9.511 ms | 0.696 ms |
| 强制个人 TURN | 3522 ms | 1537 ms | 9.605 ms | 0.766 ms |

固定 UDP 的 QUIC 会话中，用同一 Android 客户端分别连接旧版和新版主机。每轮 21 拍，第一拍单列，下一拍间隔 1800 ms，剩余间隔加速到 100 ms，统计不含等待。心跳使用的双向流从 21 条减至 1 条，含另外三条业务流共 24 → 4。后续 20 次 P95 从 52.224 降到 2.616 ms。首次请求中位数从 43.742 增至 50.116 ms。两组均验证撤销后无法继续心跳。

## 同负载三方压测

[36 次原始数据](wan-adaptive-bench.csv)由[对照脚本](../tools/wan-probe/bench_adaptive.py)生成。每组 5 秒，三轮种子 120、121、122，每轮轮换兼容桥、基线和改动版的运行顺序。基线为 `9fea7f3`，两版 QUIC 共用相同的测量代码与 BBR。兼容桥为实际 `wan_bridge` 子进程。无扰动时使用配对 QUIC，有扰动时用双向 UDP 代理和独立 QUIC 基准入口，避免改变真实配对的地址固定。种子相同不代表不同协议丢失完全相同的包。

视频 60 fps、每包 1152 字节、约 40.93 Mbps，全部运行均发出 22200 包。平稳每帧 74 包，其他场景每秒第一帧 222 包，其余帧均摊剩余包。同步发送 50 Hz 控制和音频回显。压测结束另等最多 2 秒。视频限时完整帧要求该帧全部包自源端生成起 50 ms 内到齐，分母为 300 帧。无纠错和编解码。回显 RTT 仅统计按时收到的回复，须同时看回包率。

| 场景 | 版本 | 控制 P95 ms | 控制回包 % | 音频 P95 ms | 音频回包 % | 视频到包 % | 限时完整帧 % |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 本机 | 兼容桥 | 10.55 | 100.00 | 10.59 | 100.00 | 100.00 | 100.00 |
| 本机 | 基线 QUIC | 1.63 | 100.00 | 1.67 | 100.00 | 100.00 | 100.00 |
| 本机 | 本次 QUIC | 1.27 | 100.00 | 1.30 | 100.00 | 100.00 | 100.00 |
| 平稳 | 兼容桥 | 5388.85 | 16.40 | 5388.84 | 15.60 | 6.57 | 0.00 |
| 平稳 | 基线 QUIC | 39.86 | 99.60 | 39.80 | 98.80 | 99.51 | 70.67 |
| 平稳 | 本次 QUIC | 36.87 | 99.20 | 36.97 | 98.80 | 99.53 | 70.67 |
| 三倍突发 | 兼容桥 | 5442.98 | 16.00 | 5463.72 | 16.40 | 6.23 | 0.00 |
| 三倍突发 | 基线 QUIC | 51.14 | 99.20 | 51.20 | 99.60 | 96.28 | 60.67 |
| 三倍突发 | 本次 QUIC | 45.34 | 98.80 | 45.14 | 99.20 | 97.37 | 62.33 |
| 持续超载 | 兼容桥 | 6358.98 | 4.00 | 6190.89 | 4.00 | 5.08 | 0.00 |
| 持续超载 | 基线 QUIC | 86.35 | 96.40 | 85.38 | 98.80 | 57.35 | 0.00 |
| 持续超载 | 本次 QUIC | 87.59 | 97.60 | 88.31 | 97.60 | 61.62 | 0.00 |

- 平稳与三倍突发均为单向 12 ± 2 ms、0.5% 随机丢包、50 Mbps。平稳场景的限时完整帧比例持平。突发场景的控制 P95 中位数降低约 11.3%，三轮都更快。相比基线，视频队列满导致的丢包中位数从 728 个降至 0，过期丢弃从 0 增至 484。限时完整帧比例三轮都有提升，但单包到达时间 P95 中位数从 43.31 增至 45.95 ms，控制和音频回包率各少了 0.4 个百分点。
- 持续超载为单向 15 ± 2 ms、1% 丢包、28 Mbps，仍输入约 41 Mbps。两版 QUIC 的限时完整帧中位数都为零。视频到包率增加 4.27 个百分点，控制 P95 增加 1.24 ms，音频 P95 增加 2.93 ms。调度本身无法填补这个带宽缺口。
- 兼容桥在代理注入扰动后大量积压，数秒的延迟只代表少量已回包样本。实际家庭宽带、移动网络、视频纠错与解码可能改变结果。上述数据不支持宣称在所有网络更快，亦不用于估算真实游戏帧率。

## 连续丢包回归

早期版本在一次 Windows 打包 CI 中仅收到 3663 / 4080 个视频包，低于既有 90% 门槛，主机本地过期 376 个。加长测试时也有一次 2% 随机丢包下只收到 64.59% 视频包。原实现把高 RTT 上的每次丢包都视作继续降速的依据，过短的本地期限又会压低下一轮的带宽估计。保留原测试门槛，修正调度并增加稳定高 RTT、重复随机丢包、严重积压与恢复的确定性单测。

[修复后独立的 6 次对照](wan-adaptive-loss.csv)在上述两版 QUIC 上交替执行，种子 191、192、193，每次 20 秒，单向 15 ± 2 ms、28 Mbps、2% 丢包、视频约 20 Mbps、三倍突发。三轮中位数如下。新的三次视频到包率均在 97.66% 以上，仍需更长时间的真机验证。

| 版本 | 控制 P95 | 视频到包 | 50 ms 限时完整帧 |
| --- | ---: | ---: | ---: |
| 基线 QUIC | 47.04 ms | 97.64% | 42.33% |
| 本次 QUIC | 42.67 ms | 97.93% | 47.92% |

## 复测方法

按 [个人 TURN 验证](wan-phase-2c-turn.md)准备本机原生组件、临时 TURN、主机探针、协调端、调试 APK 和专用模拟器。下列命令沿用其中的 `$bin`、`$probe`、`FLASHLINK_ICE_NATIVE_DIR` 及测试 TURN 变量。只使用测试设备，脚本会安装、卸载测试包。旧主机探针在基线工作区构建。

```powershell
git worktree add --detach ../wan-baseline 9fea7f3
$examples = "crates/wan-tunnel/examples"
Copy-Item "$examples/bench.rs" "../wan-baseline/$examples/bench.rs"
Copy-Item "$examples/bench/video.rs" "../wan-baseline/$examples/bench/video.rs"
Push-Location ../wan-baseline
cargo build --locked --release -p flashlink-wan-tunnel --example bench
cargo build --locked --release -p flashlink-host-core --features native-ice --example quic_probe
Pop-Location
cargo build --locked --release -p flashlink-wan-tunnel --example bench
$old = "../wan-baseline/target/release/examples"
python -B tools/wan-probe/bench_adaptive.py "$old/bench.exe" target/release/examples/bench.exe "$bin/wan_bridge.exe" target/wan-comparison.csv
foreach ($seed in 191,192,193) {
    $bins = @("target/release/examples/bench.exe", "$old/bench.exe")
    if ($seed % 2 -eq 0) { [array]::Reverse($bins) }
    foreach ($exe in $bins) {
        & $exe --target wan-tunnel --seconds 20 --packet-bytes 1152 --video-mbps 20 --burst-factor 3 --frame-deadline-ms 50 --seed $seed --one-way-ms 15 --jitter-ms 2 --loss-pct 2 --bandwidth-kbps 28000
    }
}
python -B apps/android/test_quic_tunnel.py @probe --auto-route --compare-ice "$bin/wan_bridge.exe" --rounds 3
python -B apps/android/test_quic_tunnel.py @probe --auto-route --compare-turn $env:FLASHLINK_TEST_TURN_SERVER $env:FLASHLINK_TEST_TURN_IP "$bin/wan_bridge.exe" --rounds 3
python -B apps/android/test_quic_tunnel.py @probe --live-heartbeats "$old/quic_probe.exe" --rounds 3
cargo test --locked -p flashlink-host-core --lib lan:: -- --include-ignored
cargo test --locked -p flashlink-wan-tunnel --example bench
python -B tools/wan-probe/server/test_paired_transport.py $probe[2]
```

## 全量启用前还缺什么

1. 在真机和真实 Sunshine 串流上测宽带、蜂窝、IPv6、不同 NAT 的首帧、卡顿、控制时延、耗电和长时间重连。现有数据来自模拟器、真实隧道和合成负载。
2. 在严格维持已签名路径和强制中继策略的前提下，验证直连退化时显式切换到个人 TURN。补齐混合路径、NAT 双观测和路由器映射的诊断。现阶段混合路径由兼容桥处理。
3. 将计数接入画质控制的独立评估，验证持续超载和带宽恢复，保留旧客户端及自建端兼容性测试，再决定默认策略和旧桥退役时间。
