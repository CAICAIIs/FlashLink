# Windows 主机引擎迁移验证

关联 [#134](https://github.com/RicardoMin/FlashLink/issues/134) 和 [PR #158](https://github.com/RicardoMin/FlashLink/pull/158)。Windows 引擎与服务来自同一份[仓内源码](../engines/host/README.md)。控制端设备数量影响证书认证成本。媒体采集、编码和外网传输各有独立的性能指标。

## 引擎与服务

[双平台原生构建](https://github.com/RicardoMin/FlashLink/actions/runs/50278532083) 在提交 `16a6b13` 上验证了以下行为。

- Windows 21 项、macOS 20 项原生用例。覆盖多屏切换与回滚、编码器重试、实时调参、多控制端分帧、指针映射和音频时钟。Windows 另测切换音频路由时丢弃旧缓冲区。
- 真实管理服务绑定本机回环地址。临时证书和独立配置覆盖待配对查询、取消、重复证书、停用、重启用和解绑。Windows 上每组 30 次新建 mTLS 连接并读取 `/applist`，1 台和 16 台已配对设备的中位数为 15.64 和 15.68 ms。macOS 对应为 5.85 和 5.48 ms。此项验证完整的本机请求，不连接显示器。
- Windows 去除符号后主程序为 34,608,640 字节，服务为 271,872 字节。v1.3.0 便携包中的主程序为 38,299,136 字节，本轮减少 9.64%。两次构建的工具链可能有差异。

在 Windows 使用 CPython 3.11+，从仓库根目录运行以下命令。先用 [Windows 构建脚本](../crates/host-windows/build-engine.sh) 生成候选程序，基线使用 [v1.3.0](https://github.com/RicardoMin/FlashLink/releases/tag/v1.3.0) 便携包。对照脚本复制两个程序及相邻 DLL，分别使用临时配置，不修改原安装或启动系统服务。

```powershell
Expand-Archive install/FlashLink-Windows-x64.zip target/baseline
python engines/host/tests/flashlink/bench_windows.py --runs 30 --baseline target/baseline/Sunshine/FlashLinkStream.exe --candidate target/sunshine/engine/sunshine.exe
```

两个程序先各预热两轮，后续交替启动顺序。计时包括创建进程、执行命令和退出。工作集为每次进程峰值的中位数，首次启动单列且不清空系统缓存。此处未测桌面采集或首帧。

**同机对照。** 从 [16a6b13 的整包构建](https://github.com/RicardoMin/FlashLink/actions/runs/50278532152) 取出 `FlashLinkStream.exe` 和 `zlib1.dll`，核对归档和程序摘要、源码输入和服务的构建 ID。两版 DLL 摘要相同。在同一台 Windows 电脑各做 3 轮，每版每条命令每轮 30 次，表中为各轮统计值的中位数。

| Windows 本机 | v1.3.0 中位数 / P95 | 本轮中位数 / P95 | 峰值工作集变化 |
| --- | ---: | ---: | ---: |
| `--version` | 61.76 / 68.02 ms | 61.52 / 69.83 ms | 15.58 → 15.31 MiB |
| `--creds` | 64.52 / 73.68 ms | 63.83 / 72.91 ms | 16.72 → 16.43 MiB |

Windows CI 另测各 30 次，版本查询中位数从 28.72 变为 27.93 ms，凭据写入从 33.00 变为 33.06 ms。两台机器的调度和缓存不同，仅在各自机器内比较。启动中位数基本持平。

首轮对照中版本查询 P95 三轮均略高。互换先启动的一方，追加每轮 80 次、共 3 轮对照后，版本查询 P95 的三轮中位数从 84.36 变为 83.96 ms，未复现一致的退化。两组共计 1,320 次计时进程，未计入预热和首次启动。两条命令的峰值工作集都减少约 0.28 MiB，无法据此推算串流时内存占用。

## 证书授权

[认证改动](https://github.com/RicardoMin/FlashLink/commit/9b883a1) 保留原有信任链校验，使用配置载入和配对时已经规范化的证书。在同一把锁内判断记录唯一、已启用并取得设备名，避免反复解析整个列表。

Windows 本机使用 Core Ultra 9 275HX、GCC 13.2、`-O2` 和 OpenSSL 3.6.1，分别提取改动前后的授权回调并链接仓内 `crypto.cpp`。两版共用同一进程，交替执行顺序。每轮先预热 100 次，再各测 200 批，每批 10 次，每轮取 200 个批均值的中位数，下表再取三轮的中位数。

| 配对记录 | 优化前 | 优化后 |
| --- | ---: | ---: |
| 1 台 | 28.12 µs | 3.69 µs |
| 16 台，目标在首位 | 450.09 µs | 3.93 µs |
| 16 台，目标在末位 | 469.42 µs | 10.84 µs |

再将同一回调接入本机 TLS 1.3 和简化 HTTP 响应，每场景每版本 3 轮 × 100 个新连接，共 1,800 次。逐轮计算两版耗时中位数之差，再取三轮中位数。16 台时首位、末位分别缩短 0.46、0.58 ms。单设备增加 0.095 ms，三轮增减方向不一致。两版各轮 P95 均在 25 至 30 ms 范围，长尾没有明确改善。这组模拟没有加载完整的主机 HTTP 服务，不能将回调加速倍数套用到建立串流或画面延迟。

## 10 Mbps 模拟瓶颈

使用 [#157](https://github.com/RicardoMin/FlashLink/pull/157) 合入后的 [WAN 基准](../tools/wan-probe/bench_transports.py) 和 Windows 本机 UDP 代理，QUIC BBR，60 fps 合成视频，每包 1,120 字节。双向各限 10 Mbps、单程 15 ± 2 ms、各 1% 丢包。每档 3 轮，每轮 10 秒，交错顺序。视频到达、过期比例按总发包数汇总。有效吞吐和控制 RTT P95 取各轮统计值的中位数，RTT 只统计收到回显的控制包。

| 目标 / 实际发送 Mbps | 视频包到达率 | 主机过期丢弃 | 有效 Mbps | 控制回显率 | 控制 RTT P95 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 7 / 6.99 | 98.76% | 0 | 6.89 | 98.33% | 45.16 ms |
| 8 / 8.06 | 98.77% | 0 | 7.95 | 98.47% | 46.39 ms |
| 9 / 9.14 | 98.90% | 0 | 9.02 | 98.07% | 48.25 ms |
| 10 / 10.21 | 82.35% | 16.70% | 8.33 | 98.27% | 77.42 ms |
| 12 / 11.83 | 70.80% | 28.37% | 8.28 | 97.93% | 76.75 ms |

每帧发整数个包，导致标称码率与实际负载有差异。五档队列满丢包均为零。10 和 12 Mbps 两档却分别有 5,710 / 34,200、11,233 / 39,600 个视频包超过[默认 80 ms 排队上限](../crates/wan-tunnel/src/config.rs)。另测 30 Mbps 压入同一链路，3 轮 × 4 秒，40,320 个视频包中 28,722 个因队列满丢弃。

后续可把[过期和队列满计数](../crates/wan-tunnel/src/bridge.rs)的窗口增量、控制 RTT 和有效吞吐一起用于判定拥塞，先在支持[会话内码率调整](../engines/host/src/video.cpp)的编码器上验证。上述数值只用于定位问题，未改默认码率或传输策略。

```powershell
cargo build --locked --release -p flashlink-wan-tunnel --example bench
$rates = 7,10,8,12,9,9,12,8,10,7,10,7,12,9,8
foreach ($rate in $rates) {
    & target/release/examples/bench.exe --target wan-tunnel --cc bbr --seconds 10 --video-mbps $rate --packet-bytes 1120 --one-way-ms 15 --jitter-ms 2 --loss-pct 1 --bandwidth-kbps 10000
}
```

这组测试只比较同一传输实现的不同负载。视频包到达率不代表完整可解码帧率。实际 Windows 到 Android、Windows 到 Windows 串流仍需在同一显示器、编码器、分辨率与客户端条件下对照首帧、帧间隔、音画同步、输入到显示延迟和重连表现，另验 UAC 安全桌面与服务升级。
