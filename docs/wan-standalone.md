# 只用 QUIC 建立已配对的跨网隧道

Windows 主机、Windows 控制端和 Android 控制端可以在没有兼容桥可执行文件的情况下建立跨网隧道。已有配对、局域网直连和强制个人中继的选择顺序保持不变。正式包仍带兼容桥。无桥测试包适合已经配对、需要验证独立部署的设备。

## 连接边界

| 环境 | 实际行为 |
| --- | --- |
| 新协调端和无桥主机 | 主机确认原生 ICE 可用，服务同时提供直连、个人 TURN 和 `paired-quic-only-v1` 后，签名注册 `poll-quic-only`。服务只接受 ICE 直连和个人 TURN 两种 QUIC 描述，撤掉原有的桥接房间。 |
| 已支持 QUIC 的旧协调端 | 使用原有签名操作。无桥主机仍在本地拒绝 SDP。旧服务无法提前告知限制，强选旧桥的客户端可能等到超时。 |
| 仅支持兼容桥的协调端 | 无桥主机用空的签名名单撤销旧注册并显示组件不可用。完整包继续使用兼容桥。 |
| 任意一侧缺少兼容桥 | 不能通过兼容桥建立隧道。测试包需先在局域网配对。没有备用中继时，直连保留完整 ICE 检查时间，避免在 3 秒后无路可换。 |
| 用户已设个人 TURN | 自动模式先打洞，直连成功时不分配中继。完全静默且有备用时，重新查找并签名，只尝试个人 TURN。强制中继从一开始就只使用个人 TURN。 |

查找结果中可选的 `pairedQuicOnlyV1` 必须是布尔值。为真时，`pairedQuicIceV1`、`pairedQuicIceTurnV1`、`clientTurnSupported`、`relaySupported` 都必须为真。新客户端会在发出 SDP 前拒绝不兼容的选择。身份、签名、绑定或中继认证失败时终止。撤销后停止转发。只有隧道就绪后才记录实际承载和路径。协调端负责信令，未增加官方媒体转发服务。

## 独立构建

原生构建开关 `-DFLASHLINK_LEGACY_BRIDGE=OFF` 直接编译固定版本的 libjuice，与默认构建的子模块版本相同。桌面网关映射继续用 libplum。两种构建使用不同目录，Rust 根据 CMake 生成的 `juice-path.txt` 选择实际链接目录。完整包仍构建并校验兼容桥。

在仓库根目录使用已有的 Windows 引擎和 Flutter Release 输出，以及对应平台的常规打包工具。Windows 必须指定独立输出，Android 仅允许启用原生 ICE 的调试包。

```powershell
python crates/host-windows/bundle.py --engine-dir $engineDir --no-legacy-bridge --output target/solo/FlashLink.zip
python apps/android/build.py --abi x86_64 --no-legacy-bridge --output target/android-lab
```

同一工作树、NDK 28.2、相同 Flutter AAR 的 Android x86_64 调试 APK，默认包 33,845,340 字节，无桥包 32,640,189 字节，减少 1,205,151 字节（3.56%）。无桥包不含 `libwan_bridge.so`，WAN 许可目录只保留 libjuice 许可和补丁。Windows 原生构建省去 2,402,816 字节的 `wan_bridge.exe`。该数值是单个文件的大小，本次未生成完整 Windows 安装包。

## 本地回放结果

在同一台 Windows x64 上依次测试无桥 QUIC 和完整包的兼容模式。每种路径独立建连三次，每次同时回放 5 秒 720p60 H.264、Opus 和 100 Hz 控制消息。各列独立取三轮中位数。计时从客户端发起会话到通道就绪，以及从发送到本地回显接收完成。详见[逐轮数据](wan-standalone-media.csv)和[测量脚本](../tools/wan-probe/media_probe.py)。

| 承载和路径 | 就绪 ms | 整帧回显 P95 ms | Opus 回显 P95 ms | 带载控制回显 P95 ms |
| --- | ---: | ---: | ---: | ---: |
| QUIC 直连 | 687 | 1.674 | 1.086 | 0.996 |
| 兼容桥直连 | 559 | 7.237 | 8.115 | 8.211 |
| QUIC 强制本机 TURN | 285 | 2.268 | 1.677 | 1.610 |
| 兼容桥强制本机 TURN | 2318 | 6.849 | 8.039 | 8.084 |

每行都收回 11,685 个视频分片，解码 900 帧视频、750 个 Opus 包，收到 1,500 个控制回包。直连没有 TURN 请求，强制中继每轮各分配一次。QUIC 的带载回显更快，直连就绪中位数慢了 128 ms。两组使用不同的承载，数据无法单独说明删除旧桥文件对 QUIC 速度有影响。一次早期冒烟测试在串行 UDP 视频回显阶段超时，后续复测通过，原因未确认。

## 复测与限制

按 [Windows 原生构建步骤](wan-standalone-turn.md#复测)准备变量和探针。媒体测试使用 PyAV 19.1.0。对照组另行构建[带兼容桥的客户端和桥程序](wan-default-windows.md)，将路径分别赋给 `$dualClient` 和 `$bridge`。

```powershell
$turn = $env:FLASHLINK_TEST_TURN_SERVER
$ip = $env:FLASHLINK_TEST_TURN_IP
python -B tools/wan-probe/test_windows_quic.py $client $server $probe - $turn $ip --quic-only --rounds 1
python -B tools/wan-probe/test_windows_quic.py $client $server $probe - $turn $ip --quic-only --cases direct relay --rounds 3 --media-seconds 5
python -B tools/wan-probe/test_windows_quic.py $dualClient $server $probe $bridge $turn $ip --cases compat compat_relay --rounds 3 --media-seconds 5
```

用 `3a99251` 的协调端复测无桥直连和个人 TURN。换成 v1.3.0 的协调端并使用 `--cases legacy_signal`，验证无桥主机撤回旧名单、完整包正常使用兼容桥。三版 HTTPS 协调端还分别执行了[签名兼容矩阵](../tools/wan-probe/server/test_paired_transport.py)。

Android x86_64 模拟器使用[本地测试脚本](../apps/android/test_quic_tunnel.py)验证直连、心跳、强制个人 TURN、错误凭据、静默换路、断流恢复、持续丢帧及撤销。带桥客户端连接仅支持 QUIC 的主机时，兼容模式在发送 SDP 前停止，自动模式成功。IPv6 仅覆盖[回环代理入口和 IPv4 中继分配](wan-standalone-turn.md)。本机回显和模拟器无法反映真实蜂窝网络、异地打洞率或屏幕首帧时间。

## 正式包移除兼容桥前的工作

1. 为首次跨网配对提供独立的 QUIC 临时授权，只开放配对所需路由。验证配对码过期、抢占、撤销和完成后的新会话认证。当前一次性码仍使用独立的兼容桥房间。
2. Android 7.1 高质量音频在 2,048,000 bit/s、5 ms 一包时，编码载荷约 1,280 字节，已超过当前实测的 QUIC 单包预算。需要协商安全的分包和重组方式，并验证丢包和乱序下的延迟。无桥包不会静默降低声道数。
3. 在公网真机上验证直连启动、无备用时的打洞成功率、个人 TURN 恢复到首帧的时间，再决定旧主机和自建协调端的最低支持版本。
