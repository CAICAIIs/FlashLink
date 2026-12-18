# 已配对主机的签名长轮询

[#120](https://github.com/RicardoMin/FlashLink/issues/120) 的 Phase 2。主机刚完成注册就收到连接请求时，以前客户端可能要等近 9 秒。现在主机可以在两次注册之间等一条签名提议。协调端只处理信令，媒体仍走原有直连或用户配置的个人中继。Android 客户端无须升级。

## Windows 与 Android 实测

同一台 Windows 电脑、同一份 Android 11 x86_64 模拟器调试 APK、同一路径 `ice_direct` 和承载 `quic-v2`。只替换 Windows 主机探针和本机协调端。旧版基线为 [#163](https://github.com/RicardoMin/FlashLink/pull/163) 合并结果 `bb38a53`。每组重新生成测试身份并启动服务，奇数组先旧后新，偶数组反序。[原始记录](wan-offer-wait.csv)包含所有测量值。

主机注册成功后先验证错误证书会被拒绝，再发起计时连接。这个时点通常刚错过一次心跳，旧方案接近最长等待。7 组全部缩短，建连中位数减少 **6,957 ms（84.2%）**。这个比例限定于本场景。

| 指标，7 轮中位数 | 周期轮询 | 加签名长轮询 |
| --- | ---: | ---: |
| 选路开始到本地端口可用 | 8,259 ms | 1,302 ms |
| 验证应答后到可用 | 89 ms | 92 ms |
| ICE 提名 | 69 ms | 65 ms |
| TCP 回显 P95 | 710 µs | 729 µs |
| 控制包回显 P95 | 794 µs | 673 µs |
| 签名提议通过等待交付 | 0/7 | 7/7 |

新版 7 轮范围 1,279–1,759 ms。最慢一轮验签后用了 364 ms，已保留。TCP 和控制包各取每轮 100 次回显的第 95 个有序样本，再取 7 轮中位数。两类数据变化方向不同，只能确认建连等待缩短。客户端第一次读不到应答后仍会间隔 1,150 ms 再读。

### 发起时点的影响

在注册成功后、错误证书检查前额外等待，延迟本身不计入建连。各时点分别测一次旧版和新版，观察心跳边界。这几组不能推算公网用户的平均收益。

| 额外等待 | 旧版建连 | 新版建连 | 新版经长轮询交付 |
| ---: | ---: | ---: | :---: |
| 2 s | 5,953 ms | 1,285 ms | 是 |
| 4 s | 4,770 ms | 1,306 ms | 是 |
| 6 s | 2,460 ms | 1,297 ms | 是 |
| 7.5 s | 10,593 ms | 1,295 ms | 是 |

7.5 秒组旧版用了 10,593 ms，已完整保留。延迟加上启动测试进程、证书检查及 ICE 准备可能跨过下一次注册。这里没有采集两端对齐的时间线，无法单凭一次结果判定原因。

### 兼容性与测量范围

- 旧协调端配新主机 8,255 ms，新协调端配旧主机 8,253 ms。两者均使用原轮询并完成 ICE 直连。新主机与新协调端沿用旧桥时为 1,395 ms。
- 固定端点丢弃所有 QUIC 回包时，客户端在发送后等待 1,505 ms，以新会话号签名请求旧桥，合计 5,243 ms 就绪。主机只记录一次长轮询交付，共两条独立的签名提议。错误证书和不支持的强制实验均被拒绝。
- 试验使用 Release 主机探针、调试协调端、本机 HTTPS、adb 反向映射和本机 STUN。UDP 经模拟器可达的 ICE 候选收发。每个 ICE + QUIC 会话都检查 TCP、视频、音频及控制包回显，核对各类 UDP 收发各 100 包，并撤销授权、检查断开和端口释放。
- 数据来自模拟器，没有采集桌面、播放音频、注入输入或模拟公网丢包。首帧、连续音频、输入手感、移动网络和个人 TURN 仍需单独验收。CSV 的 `offset_s` 是额外延迟，`round=0` 表示兼容性单次检查，空白表示该模式没有测量该项。

## 协议与失效处理

1. 仍向固定证书的 HTTPS 源发送原来的签名注册。支持等待且有空位的协调端在成功注册的 200 或 204 响应上附加 `FlashLink-Offer-Wait: 1`。旧端忽略该头。缺失、重复、未知值都沿用周期轮询。头部只提示可发请求，不授予权限，也不宣告 QUIC。
2. 主机有配对设备时，可向同一个 `POST /v2/exchange` 发送一次 WAN/2 签名的 `wait-offer`。签名者为主机，`client` 和 `session` 为空，`data` 是对应注册的正整数秒时间戳，十进制无前导零，不晚于本请求签名时间。协调端先验签，要求该时间与当前在线登记完全相同。
3. 协调端在同一临界区检查未答复提议并订阅，只唤醒对应主机。等待期间释放目录锁。等待最长 8 秒，超时或换代返回 204。已有或新到的提议使用原 200 响应，交付前再查时效、授权和撤销。重放不能再次订阅或刷新 45 秒在线期限。等待回包在换代时丢失，下一次新注册可提前补发未答复的提议，未投递的请求优先。
4. 主机在换代、授权变化或退出时关闭等待读取，丢弃旧读取的迟到结果。所有提议都经过本地配对名单、签名、时间窗和会话去重检查。等待失败不会改变注册、释放预留的 UDP 端口或启动另一种传输。首配码、强制个人中继、撤销和认证失败直接停止的规则保持不变。
5. 空闲心跳仍为 9 秒。等待收到通过检查的提议后，非固定端点的主机可在约 1 秒后重新注册，减少连续打开应用列表和播放产生的等待。固定端点保留原有的单套接字复查时机。主机记录 `offer_received_by_wait`，协调端首次交付记录 `offer_in_wait_response` 或 `offer_in_poll_response`。

每个启用等待的空闲主机每轮增加一次 HTTPS 请求和一个临时读取线程。等待上限为协调端连接数的一半，默认 128 条中最多 64 条。名额不足时省略响应头，竞争最后一个名额失败返回 429。主机不会立即重试。共享出口仍受每个来源每分钟 600 的请求预算限制，部署前需要验证并发规模。回退到旧版协调端或在反向代理上去掉响应头即可恢复原轮询。

## 复现

按 [Phase 2C-2 构建说明](wan-phase-2c-paired.md) 在本工作区和 `bb38a53` 的独立工作区构建主机及协调端。两组共用带 `--quic-ice` 的同一调试 APK。只使用可清空的专用模拟器，脚本会安装和卸载测试包。替换下面的模拟器编号与旧工作区路径。

```powershell
$probe = @("emulator-5554", "build/ice", "tools/wan-probe/server/target/debug/wan-coordinator.exe", "target/release/examples/quic_probe.exe")
$old = @("../baseline/tools/wan-probe/server/target/debug/wan-coordinator.exe", "../baseline/target/release/examples/quic_probe.exe")
python -B apps/android/test_quic_tunnel.py @probe --compare-wait @old --rounds 7
python -B apps/android/test_quic_tunnel.py @probe --compare-wait @old --wait-offsets 2 4 6 7.5
python -B apps/android/test_quic_tunnel.py @probe --legacy-bridge target/ice-native/Release/wan_bridge.exe
python -B apps/android/test_quic_tunnel.py @probe --fallback-bridge target/ice-native/Release/wan_bridge.exe
cargo test --locked --manifest-path tools/wan-probe/server/Cargo.toml
python -B tools/wan-probe/server/test_paired_transport.py $probe[2] $old[0]
```

HTTPS 脚本最后还可追加其他历史协调端路径。此次测试包含本次改动、Phase 2C-2、Phase 2C-1、v1.3.0 和 v1.2.0，每种运行 4 种客户端与 4 种主机的签名交换，共 80 组。新协调端还检查签名篡改、并发重放、注册与等待间先到的提议、撤销后重新加入。
