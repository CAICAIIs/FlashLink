# Android 默认选路及兼容模式实测

在同时支持 QUIC 和兼容桥的 Windows 主机上，已配对的 Android 客户端没有保存传输偏好时，三轮都选中 ICE 直连上的 QUIC。用户明确选择兼容模式时，三轮都只用原来的桥。每轮只建立一个签名房间。

## 同机对照

| 场景 | 实际路径 | 承载 | 就绪 ms | TCP 回显 P95 ms | 控制回显 P95 ms |
| --- | --- | --- | ---: | ---: | ---: |
| 双协议主机，默认 | ICE 直连 | QUIC | 1289 | 0.887 | 0.789 |
| 双协议主机，显式兼容 | ICE 直连 | 旧桥 | 1394 | 8.948 | 7.586 |
| 备用个人 TURN，默认 | ICE 直连 | QUIC | 1348 | 0.869 | 1.008 |
| 备用个人 TURN，模拟旧主机 | ICE 直连 | 旧桥 | 1508 | 9.129 | 8.811 |
| 强制使用个人 TURN，默认 | 个人 TURN | QUIC | 1569 | 0.846 | 0.788 |
| 强制使用个人 TURN，模拟旧主机 | 个人 TURN | 旧桥 | 3523 | 9.466 | 9.155 |

- [逐轮 CSV](wan-default-avd.csv) 的 `default` 组只改变客户端偏好。默认比显式兼容的控制回显 P95 低 89.6%，就绪时间短 7.5%。`mixed` 和 `forced` 组的旧主机对照用同版主机探针关闭 QUIC 注册。备用中继时，新路径三轮均没有联系 TURN。旧桥各分配一次，最终也走直连。
- Windows x64 Release 探针、Android 11 x86_64 专用模拟器调试 APK，双方均含 Release 隧道库。测试脚本和其 Windows 子进程限 4 个逻辑核，模拟器 2 个虚拟 CPU。协调端、STUN 和临时 TURN 均在本机。每轮使用临时身份和独立进程，双协议对照逐轮交换运行顺序。表中各列独立取三轮中位数，P95 先按每轮 100 次顺序回显计算。
- Android 探针通过真实设置读写验证已保存的手填地址、显式自动和显式兼容。自动组在连接前清除该测试主机的覆盖项，使用应用在未保存设置时的默认值。双方分别断言就绪后的路径与承载。每轮额外检查错误的协调端证书指纹。强制中继还验证不触发客户端专用 STUN 探测、错误的中继凭据或强制能力缺失时拒绝连接。
- 就绪时间从进入跨网选路开始，含签名和建立隧道。探针以 TCP 和三路 UDP 回显代替实际桌面串流。控制回显没有经过真实输入、渲染及屏幕显示。此处没有测试蜂窝网络、解码首帧、长时播放或耗电。

## 静默、恢复与旧端兼容

| 场景 | 签名房间 | 最终路径和承载 | 总耗时中位数 ms |
| --- | ---: | --- | ---: |
| 默认直连完全静默，无 TURN | 2 | 直连旧桥 | 5605 |
| 默认直连完全静默，有备用 TURN | 2 | 个人 TURN 上的 QUIC | 5824 |
| 直连主机中断后恢复 | 2 | 个人 TURN 上的 QUIC | 7625 |
| 注入持续丢帧窗口后恢复 | 2 | 个人 TURN 上的 QUIC | 1639 |

- `silent` 组用临时主机身份签署首个 ICE 应答，确认确实收到检查包后保持静默。另启同一身份的双协议探针，校验只创建一个新房间，确实使用旧桥，日志记录 `ice_no_response`。探针检查冷却已生效，重新保存自动设置后冷却清除。
- `mixed` 组中的 `ice_no_response` 仅在用户有备用中继时走个人 TURN。之后单独在这条路径上注入 2 秒双向全丢包，原可靠流分别在 2058、2709、2132 ms 收到回显，均只分配一次 TURN。此段中断不计入建连时间。
- 主机中断三轮总计 7616、7625、11098 ms。最慢一轮的新房间建立耗时 5056 ms，两个提议中只有一个通过等待接口交付。样本不足以定位原因。未观察到比[上轮断线实验](wan-fast-recovery-avd.md)更快的恢复。丢帧窗口为注入事件，统计不含触发前播放时长。
- `total_ms` 是同一轮 `ready_ms` 加上非空的 `direct_attempt_ms` 或 `handoff_ms`。两者都为空时，`ready_ms` 已覆盖从开始选路到最终就绪的全过程。播放中断时不重复计入首次直连。空白表示该组没有采集此项。
- 另做三项兼容测试。手填 UDP 端点静默时以第二个签名房间接通旧桥，耗时 5258 ms。模拟旧主机时只建一个旧桥房间，耗时 2403 ms。用 Git 标签 `v1.3.0` 的协调服务、双协议新主机及默认 Android 设置，只有一间旧桥房间，耗时 9446 ms，没有使用长轮询。后两组均另测强制 QUIC 并确认被拒绝。三项各测一次，只验证可用性。
- 主对照后补充了保存设置时清除冷却的逻辑。增量重编后执行 `silent` 和 `oldservice`，并复跑一轮 `smoke` 双协议对照。复跑数据独立列出，不并入三轮中位数。

## 复测

按[本地探针构建步骤](wan-relay-recovery-avd.md#复测)准备 `$probe`、`$turn`、`$bin`，选择可清理调试包的专用模拟器。静默样本使用本机私有 IPv4 的 UDP 套接字，不需要 TURN 账号。

```powershell
python -B apps/android/test_quic_tunnel.py @probe --compat-mode --compare-ice "$bin/wan_bridge.exe" --rounds 3
python -B apps/android/test_quic_tunnel.py @probe --compare-mixed @turn --rounds 3
python -B apps/android/test_quic_tunnel.py @probe --auto-route --compare-turn @turn --rounds 3
python -B apps/android/test_quic_tunnel.py @probe --silent-bridge $turn[1] "$bin/wan_bridge.exe" --rounds 3
python -B apps/android/test_quic_tunnel.py @probe --fallback-bridge "$bin/wan_bridge.exe"
python -B apps/android/test_quic_tunnel.py @probe --auto-route --legacy-bridge "$bin/wan_bridge.exe"
# 在独立的 v1.3.0 源码目录中先按相同步骤构建协调端，以下只换协调端二进制。
$old = $probe.Clone()
$old[2] = "<v1.3.0 目录>/tools/wan-probe/server/target/debug/wan-coordinator.exe"
python -B apps/android/test_quic_tunnel.py @old --legacy-service "$bin/wan_bridge.exe"
```
