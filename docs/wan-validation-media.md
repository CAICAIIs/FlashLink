# Windows 已配对隧道的并发音视频回放

同一台 Windows x64 电脑上，QUIC 直连带载控制回显 P95 中位数为 **0.928 ms**，兼容桥为 **8.493 ms**。直连隧道就绪时间的中位数分别为 754 和 573 ms，QUIC 慢 181 ms。三轮 QUIC 直连就绪时间在 251 至 777 ms 之间，样本量有限。

| 传输和路径 | 隧道就绪 ms | 整帧回显 P95 ms | Opus 回显 P95 ms | 带载控制回显 P95 ms |
| --- | ---: | ---: | ---: | ---: |
| QUIC 直连 | 754 | 1.456 | 1.032 | 0.928 |
| 兼容桥直连 | 573 | 7.123 | 8.326 | 8.493 |
| QUIC 强制本机 TURN | 297 | 2.360 | 1.633 | 1.571 |
| 兼容桥强制本机 TURN | 2342 | 6.760 | 8.057 | 8.094 |

[逐轮 CSV](wan-validation-media.csv) 共 12 条。每条路径独立建连 3 次，每次回放 5 秒，第二轮反转顺序。各列独立取三轮中位数。每条路径共收到 **11,685 / 11,685** 个视频分片，成功解码 **900 / 900** 帧 H.264、**750 / 750** 个 Opus 包，收到 **1,500 / 1,500** 个控制回包。6 次强制中继试验各有一次成功分配。

## 测量方法

[Windows 探针](../tools/wan-probe/test_windows_quic.py)沿用[临时签名、配对、授权撤销及路径断言](wan-default-windows.md)。主机、控制端、兼容桥及测试 TURN 均为 Release 构建，协调端为调试构建。每次先完成单路顺序回显，再在同一隧道上并发发送三路 UDP。测试主机在回环地址逐包原样发回，经过上下行两次转发。TURN 组还经过本机计数代理。四组使用同一份[预编码负载](../tools/wan-probe/media_probe.py)。

- 视频走 +9。固定种子生成移动图案，libx264 编码为 1280×720、60 fps，目标 6 Mbps，每秒一个关键帧。每轮实际 3,801,604 字节，约 6.083 Mbps。每帧分片连发，单包至多 1024 字节，含 8 字节帧号与片号。
- 音频走 +11。48 kHz 双声道合成噪声经 libopus 编码，每包 20 ms，每轮实际 72,453 字节，约 115.9 kbps。码率均不含分片头和传输开销。控制走 +10，每秒 100 个 80 字节的模拟控制包。
- `frame_p95_us` 从该帧首片实际开始发送到收齐最后一个不同分片。`opus_p95_us` 和 `loaded_control_p95_us` 从各包实际开始发送到首次回包。仅统计收齐的样本，按升序取第 ⌈0.95 × 样本数⌉ 项。`send_late_p95_us` 单独统计三路实际起发相对计划时刻的偏差。CSV 前 20 列沿用原探针，含空载顺序回显。
- 最多等到计划结束后 2 秒。按路由和序号去重、逐字节核对，按源顺序重组，用收到的字节离线解码并检查视频尺寸、音频采样数及损坏标记。视频缺片后跳过依赖帧，等下一关键帧恢复。缺包保留逐轮数据，整批结束时返回失败。

本次使用本机临时协调端、STUN 和 TURN，没有额外施加公网延迟或丢包。后台负载未固定。探针使用自定义分片，无桌面采集、GameStream 纠错、实际输入或播放器渲染。回显耗时不含编解码，不能据此推算首帧、操作到显示的延迟或公网成功率。

## 复测

在 Windows x64 开发者 PowerShell 中按[已配对连接复测](wan-connect-windows.md#复测)构建本版，执行到定义 `$probe` 的一行，将其中占位参数替换为本机私网 IPv4。在同一终端从仓库根目录运行以下命令（实测 Python 3.13.7）。测试使用随机端口及一次性身份和 TURN 口令。

```powershell
python -m pip install --target target/media-py --only-binary=:all: av==19.1.0
$env:PYTHONPATH = (Resolve-Path target/media-py).Path
python -B tools/wan-probe/test_windows_quic.py @probe --rounds 3 --cases direct compat relay compat_relay --media-seconds 5
```

省略 `--media-seconds` 时不加载 PyAV，原有 CSV 格式保持不变。
