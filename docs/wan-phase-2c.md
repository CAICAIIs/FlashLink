# Phase 2C-1 · 在 ICE 选定的 UDP 通道上传输 QUIC

本文记录单候选回环实验。后续的 [Phase 2C-2 双端接入与对照测试](wan-phase-2c-paired.md) 使用独立的 `ice-udp` 描述。这里的 `ice-direct` 仍限基准程序。

本次验证一个问题：把 QUIC 接到 ICE 的原套接字后，控制回显和视频送达还能否保留直连测试的优势？测试使用 Windows 本机的真实 libjuice、Quinn、双向 TLS 与模拟串流负载。**仅基准程序可启用这条路径。** 正式应用仍按 [Phase 2B](wan-phase-2b.md) 选路，普通用户无需调整设置。协调端不接受下述实验描述，官方服务没有新增端口或转发职责。

## 双端如何建立通道

1. 客户端用原生 ICE 代理收集候选。实验只允许单个 IPv4 回环 UDP 候选，禁用外部 STUN、TURN、DNS 和增量候选。弱网模拟器在签名前把唯一发布的地址换成当前方向的代理地址。两个进程内端点交换临时配对身份签名的 WAN/2 信封。
2. 主机用本机配对指纹和会话号核验提议，设置已验证的远端描述，再收集本地候选。客户端主导提名，主机应答。双方独立检查签名、有效期、会话号、主机端口和提议摘要。只有 `COMPLETED` 且实际选中地址符合预期才接入 QUIC。
3. [原生适配器](../crates/wan-tunnel/examples/ice_lab/agent.rs) 持有 libjuice 实例，沿用它的 UDP 套接字、收包回调和同意刷新（consent freshness）。[Quinn 双端](../crates/wan-tunnel/src/bridge.rs) 通过 `NominatedIce` 收发，复核绑定地址、双方签名的可达地址和角色。没有在另一端口重拨，也没有套一层 WebRTC DataChannel。
4. 双向证书固定和 BIND/READY 通过后才开放串流。主机回环来源强制为 `127.0.0.2`。没有自动降级。测试结束前复查提名，未受损的本机组还通过会话端口交换 TCP 字节并撤销授权，要求客户端收到 `revoked`。

### 实验描述与边界

提议和应答使用独立的 `ice-direct` 标识。以下首行和 ICE 字段均以 CRLF 结尾，见[严格解析器](../crates/wan-tunnel/src/binding/ice.rs)。应答摘要覆盖提议的完整 data，包括 ICE 凭据。TLS 导出绑定使用独立上下文 `FlashLink-WAN/2 paired-quic-ice binding 1` 加零字节及双方指纹、会话号和两份 data 的 SHA-256。普通 SDP 和 2B 直连描述不能互换。

```text
FlashLink-QUIC/1 offer quic-v2 ice-direct
<client ICE description>

FlashLink-QUIC/1 answer quic-v2 ice-direct <sha256(offer.data)> <host base>
<host ICE description>
```

底层无法报告实际路径 MTU，实验将 QUIC 的 UDP 负载上限固定为 1,200 字节，关闭增大探测。可用媒体载荷取连接实时 DATAGRAM 上限再减 1 字节路由头。本次为 1,161 字节。额外的 1 秒本机测试中，1,161 字节的视频包全部送达，1,162 字节的测试参数在发送前被拒绝。运行中的过大包会被丢弃并计数。真实网络的动态 MTU 回落仍待验证。

## 性能实测

**本机签名 ICE 路径保留了 QUIC 的低延迟优势。** 固定单程 15 ms，旧桥和 ICE + QUIC 的控制回显、视频均全收，控制回显 P95 从 55.40 ms 降到 35.06 ms，降幅约 37%。两种 QUIC 入口的控制回显接近。弱网下旧桥只收回少量控制包，优先比较送达率。[36 条原始记录](wan-phase-2c-performance.csv)

| 场景 | 实现 | 控制 P95（ms） | 控制回显 / 900 | 音频回显率 | 视频到达率 | 视频有效吞吐（Mbps） |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 本机 | 旧桥 | 9.18 | 900 | 100% | 100% | 25.27 |
| | ICE + QUIC | 1.29 | 900 | 100% | 100% | 25.27 |
| | QUIC 直连 | 1.24 | 900 | 100% | 100% | 25.27 |
| 固定时延 | 旧桥 | 55.40 | 900 | 100% | 100% | 25.20 |
| | ICE + QUIC | 35.06 | 900 | 100% | 100% | 25.25 |
| | 无 ICE 的 QUIC | 35.43 | 900 | 100% | 98.34% | 24.74 |
| 抖动丢包 | 旧桥 | 6,930.77 | 57 | 6.44% | 5.41% | 1.04 |
| | ICE + QUIC | 35.81 | 885 | 97.89% | 99.03% | 25.01 |
| | 无 ICE 的 QUIC | 35.89 | 880 | 98.89% | 97.87% | 25.00 |
| 再限速 | 旧桥 | 5,634.15 | 181 | 20.44% | 9.01% | 1.67 |
| | ICE + QUIC | 80.47 | 832 | 93.33% | 32.88% | 8.26 |
| | 无 ICE 的 QUIC | 79.61 | 863 | 96.44% | 33.61% | 8.29 |

限速组的 ICE + QUIC 比无 ICE 的 QUIC 少收到 31 个控制回显，音视频到达率也略低。三轮样本无法确定这部分差异由适配层造成。不同负载和方向会改变模拟器的包序，不能把单组结果外推到所有网络。

### 给受限链路留出带宽

在同样的 10 Mbps 限速、时延、抖动和丢包下，将模拟视频从 25 Mbps 调到 8 Mbps，再运行[九次对照](wan-phase-2c-headroom.csv)。两组均不改应用的画质控制。

| 8 Mbps 目标 | 控制 P95（ms） | 控制回显 / 900 | 音频回显率 | 视频到达率 | 视频有效吞吐（Mbps） |
| --- | ---: | ---: | ---: | ---: | ---: |
| 旧桥 | 5,281.91 | 302 | 34.00% | 28.27% | 1.67 |
| ICE + QUIC | 46.50 | 875 | 97.56% | 99.04% | 7.97 |
| 无 ICE 的 QUIC | 46.78 | 880 | 98.22% | 98.59% | 7.93 |

ICE + QUIC 的有效视频吞吐由 8.26 降至 7.97 Mbps，视频到达率却从 32.88% 提高到 99.04%。补测三轮的主机视频队列均无满队列丢包。遇到持续过载时，建议优先让发送码率适应实际可用带宽，再评估更换传输方式的收益。此处没有测量画面呈现，也没有推导通用的码率比例。

### 压测发现的两处等待

1. 初版适配器在 Quinn 每次询问能否发送时都启动 1 ms 定时器。本机一次满载仅收到 2,245 / 16,920 个视频包，主机队列满丢弃 14,578 包，控制回显 P95 达到 45.48 ms。修复后仅在 libjuice 返回暂不可写时等待。无阻塞连续轮询已加入测试。
2. 初版两端同时主导 ICE 提名。固定时延下三轮 ICE 阶段耗时 568.94、572.83、575.99 ms。改为主机先处理已验签提议，再收集候选，三轮为 71.61、67.57、71.34 ms。另有 QUIC 握手与绑定开销，固定时延组中位数为 70.94 ms，抖动丢包组为 328.13 ms。以上修复前的样本仅用于排查，未计入最终表格。

### 方法和限制

2026-12-18，Windows x64、Rust 1.97.1、Visual Studio 2022，基于 `883adfb` 加本次改动。使用 Release 构建，依次在每种条件下轮换三种实现的执行顺序，各跑三次。复测时不要并行启动其他压测。

- 每次 6 秒，模拟每秒 60 帧，每帧突发 47 个 1,120 字节包，有效视频负载为 25.267 Mbps。8 Mbps 补测每帧 15 个包，实际 8.064 Mbps。控制和音频分别每秒 50 个回显探针，每种实现每项共发 900 个。探针会消耗上下行带宽。只统计去重后的有效回显，发送结束后最多等 2 秒。
- 本机组无注入。固定时延组双向各增加 15 ms。抖动丢包组再为每个方向叠加逐包 ±2 ms 抖动和 1% 随机丢包，允许乱序。限速组在此基础上每个方向限制 10 Mbps，队列超过 80 ms 尾丢。三组共用[网络模拟器](../crates/wan-tunnel/tests/common/impairment.rs)，种子 120。分片、包序和握手不同，同种子不能保证逐包受损一致。
- 旧桥运行两份原生 `wan_bridge`。ICE + QUIC 使用本次进程内适配器。两组均以客户端为代理固定目标，弱网测试只向对端公布代理地址。无 ICE 的 QUIC 沿用[上一轮基准](wan-phase-2b-performance.md)作为参照，本机用已配对直连，弱网使用固定双端证书的原始入口，代理固定目标为主机。比较涵盖整个实现，不能把差异单独归因于协议或 ICE。
- 到达率按三轮同数量源包汇总。吞吐和控制 P95 取各轮统计量的中位数。P95 只统计收到的回显，回显很少时不能据此计算加速倍数。`ice_tx_packets` 和 `ice_rx_packets` 是两端适配器交给 libjuice 或交付 Quinn 的包数，包含握手，不含 ICE 自身 STUN 流量，不能直接当丢包率用。
- `ice_setup_ms` 包含本机网络模拟器初始化、候选收集、签名、验签及提名，排除临时身份生成。`quic_setup_ms` 从提名结束算到两端就绪，含本地路由绑定。没有经过线上协调端、手机系统网络、编码器或播放器，不能据此估算首次点击到首帧的时间。

## 复现

Windows x64、Visual Studio 2022 C++ 工具链、CMake、Rust 和 Python 3。在仓库根目录执行，首次配置需要下载已锁定的原生依赖。仅复核已提交的两组数据时只需前两行。

```powershell
python -B tools/wan-probe/bench_transports.py docs/wan-phase-2c-performance.csv --ice
python -B tools/wan-probe/bench_transports.py docs/wan-phase-2c-headroom.csv --ice --headroom
cmake -S tools/wan-probe/native -B target/ice-native -G "Visual Studio 17 2022" -A x64
cmake --build target/ice-native --config Release --target ice_lab wan_bridge --parallel 6
$native = @("--cfg", "flashlink_ice_lab", "-L", "native=target/ice-native/Release", "-L", "native=target/ice-native/_deps/libdatachannel-build/deps/libjuice/Release")
cargo rustc --locked --release -p flashlink-wan-tunnel --example bench -- @native
python -B tools/wan-probe/bench_transports.py target/measurements.csv --ice --bench target/release/examples/bench.exe --bridge target/ice-native/Release/wan_bridge.exe
python -B tools/wan-probe/bench_transports.py target/headroom.csv --ice --headroom --bench target/release/examples/bench.exe --bridge target/ice-native/Release/wan_bridge.exe
```

输出路径须为新文件。脚本校验各端点、轮次、负载、网络参数、代理往返时间下限、实际包计数和载荷预算。以下测试另覆盖签名篡改、候选和角色替换、会话隔离、超限包、撤销、释放及同意超时。原生测试包含约 30 秒的断开等待。

```powershell
python -B -m unittest discover -s tools/wan-probe -p test_bench_transports.py
cargo test --locked -p flashlink-wan-tunnel --test ice_binding
$messages = cargo rustc --locked -p flashlink-wan-tunnel --profile test --example bench --message-format=json -- @native
$test = $messages | ForEach-Object { ConvertFrom-Json $_ } | Where-Object { $_.target.name -eq "bench" -and $_.executable } | Select-Object -Last 1
& $test.executable ice_lab::agent --include-ignored
```

## 在正式客户端启用之前

- 为 ICE 上的 QUIC 单独协商能力，保留旧端、首次配对及强制个人中继行为。协调端继续只交换信令。身份或授权验证失败必须停止。
- 扩展真实多候选、IPv6、双 NAT 和网络切换测试。当前回调不携带逐包来源，尚需核对来源和选中路径变化，ICE 重启时终止旧绑定。
- 在用户自建 TURN 上验证分配、权限、续租、ChannelData 分发和释放，覆盖强制中继不发直连探测。验证中继开销和 MTU 回落后再与媒体分包器对接。
- 在 Windows 主机与 Android 真机上验证首帧、输入到显示、连续音频、流量、功耗和退出。模拟器的包回显无法替代这些指标。
