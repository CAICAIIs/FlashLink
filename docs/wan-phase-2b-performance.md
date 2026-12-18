# Phase 2B-3 传输对照

**Windows 单机合成负载下，QUIC 的控制回显延迟更低。** 无注入时两边视频全部到达，吞吐相同。仅加单程 15 ms 时，两边都收到 1,200 个控制回显，P95 从 55.90 ms 降到 35.27 ms。此时旧桥视频全收，QUIC 主机队列满丢了 7 个视频包。实验未测 Android 真机、输入到显示延迟、画质或功耗。

| 条件 | 实现 | 控制 RTT P50 / P95（ms） | 控制回显数 / 1,200（%） | 音频回显率（%） | 视频到达率（%） | 视频有效吞吐（Mbps） |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 本机直连 | 旧桥 | 7.34 / 10.19 | 1,200（100） | 100 | 100 | 25.27 |
| 本机直连 | 配对 QUIC | 0.58 / 1.58 | 1,200（100） | 100 | 100 | 25.27 |
| 固定时延 | 旧桥 | 42.36 / 55.90 | 1,200（100） | 100 | 100 | 25.21 |
| 固定时延 | QUIC | 33.17 / 35.27 | 1,200（100） | 100 | 99.99 | 25.25 |
| 抖动丢包 | 旧桥 | 3,827.14 / 7,182.51 | 86（7.17） | 7.17 | 6.06 | 1.13 |
| 抖动丢包 | QUIC | 32.96 / 36.25 | 1,175（97.92） | 98.75 | 98.61 | 24.93 |
| 再限速 | 旧桥 | 5,510.98 / 5,867.39 | 226（18.83） | 18.83 | 8.99 | 1.71 |
| 再限速 | QUIC | 37.89 / 85.43 | 1,146（95.50） | 95.83 | 33.27 | 8.30 |

抖动丢包时，旧桥每轮只收到 19–25 个控制回显，P95 只描述这些幸存样本，不能据此推算提速倍数。限速后两种实现的视频到达率都很低。QUIC 每轮因主机队列满丢弃 10,795–11,011 包，在 10 Mbps 链路上仍需降低发送码率。两组弱网结果受逐包乱序、拥塞控制和本机调度共同影响。

## 口径和边界

- 2026-12-18，Windows x64 build 26300，Core Ultra 9 275HX，MSVC 19.44，Rust 1.97.1。基于 `4726821` 加本次改动，均用 Release。每个条件每种实现 4 轮，每轮 6 秒，奇数轮旧桥先跑，偶数轮 QUIC 先跑。固定时延组在其他三组之后补测。[原始 CSV](wan-phase-2b-performance.csv) 按运行顺序保留全部 32 条。
- 每秒 60 帧，每帧突发 47 个 1,120 字节模拟视频包，目标 25 Mbps，实际负载 25.2672 Mbps。视频从主机发到客户端，每组共 67,680 包。客户端另发 50 Hz 控制包（32 字节）和 50 Hz 音频包（160 字节），主机原样回显。回显率覆盖往返两个方向，无法分离上下行损失，也未测真实音频播放。
- 视频通路确认后计时，最多再收 2 秒，按序号去重。控制 RTT 只对收到的回显取分位数。表中 RTT 和有效吞吐取各轮中位数，到达率按四轮总收发数计算。有效吞吐只计视频载荷，用负载时长与最后一包到达时间的较大者作分母。
- 旧桥使用两个未经改写的 [wan_bridge](../tools/wan-probe/native/bridge.cpp) 进程。GameStream 的 UDP +9、+10、+11 共用无序、零重传的 `channels.media`，控制探针走 +10。QUIC 使用同进程的 Rust 双端、默认 BBR 和优先队列。这里对比两套实现的整体表现，包含进程调度差异。两组负载发生器均请求 1 ms Windows 定时精度。
- 本机直连组的 `paired-quic` 使用临时配对证书、双方签名与验签、`start_bound` 和 `connect_bound`。弱网代理会改变签名端点，所以其余三组用 `wan-tunnel` 的双向证书固定入口测相同媒体转发路径，未覆盖配对绑定。没有联系外部协调端、STUN 或 TURN，也未测应用启动、JNI、ICE 提名或跨网握手耗时。
- 固定时延组双向各 15 ms。抖动丢包组另加独立逐包 ±2 ms 均匀抖动与每方向 1% 随机丢包，允许乱序。再限速组每方向另限 10,000 kbps，排队超过 80 ms 尾丢。两边使用[同一 UDP 模拟器](../crates/wan-tunnel/tests/common/impairment.rs)，种子 120。旧桥仅在测试 SDP 副本中保留代理候选。分片、握手和发包顺序不同，实际丢失的包也不同。模拟器没有单独统计内核或内部队列丢包。

## Android 模拟器与 Windows 主机联调

另用 [APK 探针](../apps/android/test_quic_tunnel.py) 验证实际接线。Windows 运行本地临时 HTTPS 协调端和使用 `host-core` 的测试主机。Android 11 x86_64 模拟器运行调试 APK，走平台证书签名、JNI、会话绑定和真实控制接口。测试转发器仅连接两个回环网络。复现见[双端联调命令](wan-phase-2b.md#复现与后续验收)。

| 加入 WAN 来源检查后的三次连续运行 | 结果 |
| --- | --- |
| 错误协调端证书 | 全部拒绝，未改走旧桥 |
| TCP | 会话控制能力返回 2，HTTPS 和 RTSP 端口的测试字节逐一相符，主机记录 3 条流 |
| UDP | 每次每路 100/100 回显，视频载荷合计 110,000 字节/次。主机记录三路各收发 100 包，Android 记录视频、音频各收 100 包和控制收发各 100 包 |
| 主机侧回环来源 | TCP 和 UDP 回显仅接受 `127.0.0.2`，三轮均通过 |
| 主动撤销至客户端观察到 `revoked` | 713、203、1,017 ms |
| 从观察到撤销至关闭并重新绑定本地视频端口 | 53、51、53 ms |

该测试逐包等待回显，验证转发、双端记录、句柄隔离和资源释放。撤销计时包含测试通知、名册轮询和客户端 100 ms 轮询，关闭检查间隔为 50 ms。这里没有播放桌面，不能用这些时间估计每帧开销或真人操作延迟。

## 在仓库根目录复现

只复核表格可直接运行第一条命令。采集新数据需要 Python 3、Rust、CMake 和 Visual Studio 2022 的 C++ 工具链。首次配置会获取仓库锁定的原生依赖，输出 CSV 需使用新文件名。

```powershell
python tools/wan-probe/bench_transports.py docs/wan-phase-2b-performance.csv
cmake -S tools/wan-probe/native -B target/bench-native -G "Visual Studio 17 2022" -A x64
cmake --build target/bench-native --config Release --target wan_bridge --parallel 6
cargo build --locked --release -p flashlink-wan-tunnel --example bench --target-dir target/bench-rust
python tools/wan-probe/bench_transports.py target/results.csv --bench target/bench-rust/release/examples/bench.exe --bridge target/bench-native/Release/wan_bridge.exe
```
