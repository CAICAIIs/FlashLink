# 单核弱网中的探针延迟与 QUIC 调度

[#173](https://github.com/RicardoMin/FlashLink/pull/173) 已观察到把两端和网络模拟器限制在一个逻辑核上时，某些控制、音频回显缺失。该极限条件下，多条 Tokio 工作线程也会让探针自身很晚才开始发送。只看从实际发包时刻起算的 RTT 容易漏掉这段等待时间。

Windows 的固定端点与 ICE 主机在启动 QUIC 运行时时读取本进程的 CPU 亲和性。仅当 `GetProcessAffinityMask` 明确返回单个可用逻辑处理器时，使用 1 个工作线程。继续使用 Tokio 的多线程运行时，以便主调线程退出 `block_on` 后异步任务仍可工作。多核、查询失败、返回空掩码以及其他系统沿用原来的线程数。没有修改进程亲和性、视频调度、丢包策略或验收门槛。

## 测量方法

同一个 Windows x64 Release 版 [bench](../crates/wan-tunnel/examples/bench.rs) 同时运行主机、客户端、双向 UDP 扰动代理和回显服务。每轮 4 秒，60 fps，每帧 34 个 1100 字节包，视频 17.952 Mbps，共 8160 包。单向延迟 15 ± 2 ms，双向分别随机丢包 1%，种子 42。控制和音频各每 20 ms 计划发送一次，每路 200 次。回包额外等待 2 秒，整个进程超过 15 秒记超时。种子相同仍会因调度差异影响实际丢包位置。

- `--workers 4` 复现旧压测工具的固定线程数。`--workers 2` 模拟原主机的线程数。二者均运行整套夹具，不能当作实机主机负载。
- 省略 `--workers` 使用与主机相同的单核判断，压测工具在多核时仍请求 4 个线程。单核六轮，每轮按 4、2、自动依次运行，偶数轮倒序。双核三轮交替比较 4 和自动，两者实际都使用 4 个线程。
- `--probe-diagnostics` 额外记录探针实际开始发送相对计划时间的最大延迟、晚发至少 100 ms 的次数，以及从计划时刻算起 200 ms 内回来的唯一回复数。沿用原始 RTT 的计时口径，从实际开始发送计算，仅统计收到的回复。未指定该选项时保持原有 JSON 格式。
- [原始数据](wan-probe-scheduling.csv)中 `client_tx → host_rx → host_tx → client_rx` 依次表示四段 QUIC 收发计数。`replies` 是客户端应用收到的唯一回显数。`video_expired` 记录主机视频排队过期包数。超时保留行，缺失样本留空。表中各指标独立取完成轮次的中位数。

| 逻辑核 | 工作线程 | 完成 | 最大控制晚发 ms | 控制回包 / 200 | 及时控制 / 200 | 及时音频 / 200 | 控制 RTT P95 ms | 视频到达 / 8160 |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 4 | 6/6 | 238.49 | 195.5 | 183.5 | 174.5 | 36.76 | 8068.5 |
| 1 | 2 | 6/6 | 248.33 | 196 | 173 | 191 | 67.73 | 8020 |
| 1 | 自动（1） | 6/6 | 4.9 | 195 | 195 | 196.5 | 36.36 | 8069 |
| 2 | 4 | 3/3 | 3.47 | 195 | 195 | 195 | 36.21 | 8072 |
| 2 | 自动（4） | 3/3 | 4 | 196 | 196 | 198 | 36 | 8067 |

单核下，固定 2 线程和自动 1 线程的及时控制回包中位数分别为 173 和 195。最终控制回包中位数从 196 变为 195，收益主要体现在按时到达。与旧版 4 线程夹具相比，控制 RTT P95 中位数接近，及时控制回包从 183.5 增至 195。自动组 6 轮中控制探针最大的晚发延迟为 9.159 ms。

固定 4 线程第 5 轮有 42 个音频探针晚发至少 100 ms，最大延迟 2898 ms，客户端隧道仅记录 158 个包发出，最终收到 154 个回显。只看音频 RTT P95 的 36.523 ms 会漏掉这一现象。固定 2 线程第 4 轮控制发送及时，回显 P95 仍达 2391 ms，视频只收到 2921 个包。仅凭分段计数无法把该异常归结为某一个队列。

双核下两组均使用 4 个工作线程，控制 RTT P95 中位数分别为 36.21 和 36.00 ms。三轮对照只用于检查多核路径仍保持原配置和相近表现。

## 复测

以下 PowerShell 示例临时限制测试用 PowerShell 的亲和掩码，子进程继承。选择本机允许的掩码。本次单核使用掩码 256（逻辑核 8），双核使用掩码 1280（逻辑核 8 和 10）。每次调用记录一个样本。

```powershell
cargo build --locked --release -p flashlink-wan-tunnel --example bench
$testProcess = Get-Process -Id $PID
$previousMask = $testProcess.ProcessorAffinity
try {
    $testProcess.ProcessorAffinity = 256
    $options = @("--target", "wan-tunnel", "--seconds", "4", "--burst-factor", "1",
        "--packet-bytes", "1100", "--video-mbps", "17.952", "--one-way-ms", "15",
        "--jitter-ms", "2", "--loss-pct", "1", "--frame-deadline-ms", "50",
        "--seed", "42", "--probe-diagnostics")
    target/release/examples/bench.exe @options --workers 4
    target/release/examples/bench.exe @options --workers 2
    target/release/examples/bench.exe @options
} finally {
    $testProcess.ProcessorAffinity = $previousMask
}
```

实际采集用 Python `subprocess.check_output(command, timeout=15)` 对单轮限时。测试使用本机模拟网络，未经过用户中继、真实编码器、蜂窝网络或手机。没有验证所有导致控制回显丢失的原因，也不能据此估计公网输入到画面延迟。
