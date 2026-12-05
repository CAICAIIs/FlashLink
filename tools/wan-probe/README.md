# FlashLink 跨网连接与中继部署

阶段一用 Windows 发送端和独立的 Android 测试 App 验证 ICE 直连。探针在可靠通道双向测量控制消息 RTT，同时在无序、零重传通道发送定速的模拟媒体。两个通道都使用 DTLS 加密。Windows 和 Android 共用同一份原生程序，已有 FlashLink 发行包可以独立使用。

Rust 协调服务交换 offer 和 answer。阶段一探针使用带令牌的实验邀请，并检查实际选中的直连路径。已配对客户端使用局域网配对证书，可以通过 STUN 探测直连，也可以通过 TURN/UDP 建立中继。

## 自建个人中继

已有 TURN/UDP 服务的用户，在 Android 的设备详情点「高级连接设置 → 自建 TURN 中转」，填地址、用户名和密码即可。手机仍用 FlashLink 协调服务找到已配对电脑。

在有公网 IPv4 的 Linux 服务器安装 coturn 和 Python 3 后，从本仓库运行下面两条命令。把 `10.0.0.5` 换成服务器网卡的 IPv4，把 `203.0.113.5` 换成公网 IPv4。公网地址直接配在网卡上时，两处填同一个地址。

```sh
sh tools/wan-probe/server/configure-turn.sh --personal 10.0.0.5 203.0.113.5 "$HOME/flashlink-personal-turn"
turnserver -c "$HOME/flashlink-personal-turn/coturn.conf"
```

在主机防火墙和云安全组开放 UDP 3478 及 UDP 49160–49259。将目录中的 `client.txt` 所列三项填入手机即可。这个文件含账号密码，请留在自己的服务器上。确认连通后用系统服务托管上面的启动命令，以便重启后恢复。个人中继沿用项目的证书配对，已配对电脑也不需要安装额外程序。

## 已配对设备的跨网连接

Windows 使用实际运行的引擎端口和当前已授权设备的证书指纹向 `POST /v2/exchange` 登记。Android 首先探测已保存的主机地址。需要 ICE 时，它用自己的配对私钥签名查询主机端口，随后发起 offer。双方校验对端签名、主机与客户端指纹、会话 ID 和时间，再将 SDP 交给本地传输组件。撤销授权会使正在使用该授权的桥接会话关闭。

服务在内存中短期保存在线信息、授权指纹和签名后的协商消息。直连实验需要入站 TCP 8443 和 UDP 3478。部署中继时还须允许中继端口段。v1 探针和统计接口需要单独的测试令牌。更换 TLS 证书前，请安排更新两个客户端内置的服务配置，并用新证书重新生成 v1 探针邀请。私钥留在部署主机上。[服务配置](../../release/wan-service.json)

两端打包的 `wan_bridge` 仅处理 GameStream 使用的 TCP 和 UDP 通道。Android 端把串流连接交给回环监听器，Windows 端只连接本机的串流引擎和本次会话专用的控制监听器。Windows 与 Android 的系统管理端口没有参与转发。

Windows 收到通过配对签名验证的 offer 后，使用 [libplum](https://github.com/paullouisageneau/libplum) 尝试通过 PCP、NAT-PMP 或 UPnP 为本次 ICE 套接字申请临时 UDP 映射。地址可用时会把候选加入签名 answer，由 ICE 验证可达性。请求租期为 120 秒，会话期间续租，关闭时释放。仅支持永久映射的路由器、返回运营商共享地址的路由器以及没有可用网关的设备均可继续走其他 ICE 候选。自动映射只涉及本次 ICE 使用的一个 UDP 端口。

下列命令可验证桥接组件的 TCP 半关闭、并发会话和双向 UDP，并在本机模拟突发视频包。Windows 的映射回归使用模拟网关检查实际 ICE 端口、候选地址与释放流程。播放器的实际编码、解码和运营商 NAT 需要另做端到端验证。

```sh
cmake --build build/wan --target wan_bridge
python tools/wan-probe/test_bridge.py build/wan/wan_bridge.exe --video-seconds 8
cmake --build build/wan --target test_router_mapping
build/wan/test_router_mapping.exe
```

### 验证不同公网目的地的 IPv4 映射

Windows 和 Android 打包脚本都接受 `--wan-config FILE`。如需验证双 STUN，可复制 `release/wan-service.json`，保留现有协调服务和证书配置，添加 `"stunAlternate": "stun:stun2.example.org:3478"`，将示例域名替换为部署者选定的第二个 STUN 服务。使用不同的公网 IPv4 地址，才能观察更换目的 IP 后映射是否改变。两个脚本均应指定单独的 `--output` 位置。仓库默认配置只使用项目原有的 STUN 服务。

每端使用本次 ICE 会话的 UDP 套接字获取映射。两个观察结果不同，双方就能通过原有签名协商交换额外的实测候选；只有一个服务应答时，仍保留这条观察。手机可在失败页复制诊断，按会话编号与 Windows 的 `wan-diagnostics.log` 对照。两个 STUN 看到相同映射也无法证明对端可达，实际路径以 ICE 选中的候选对和首帧为准。

下列回归只使用本机回环地址，覆盖两个映射相同、映射不同以及任一服务无响应，并验证只有第二个映射可达时的双向数据传输。

```sh
python tools/wan-probe/test_stun_candidates.py build/wan/wan_bridge.exe
```

### 为已配对设备部署 TURN/UDP

在协调服务与 coturn 之间安全分发同一份随机密钥。以下命令在受限目录里生成密钥和 coturn 配置。替换本机 IPv4 和公网 IPv4。公网地址直接配置在网卡上时，两者填相同值。服务器位于云 NAT 后时，两者之间需要一对一端口映射。让服务账户读取对应文件。

```sh
umask 077
config="$HOME/.config/flashlink-turn"
mkdir -p "$config"
test -e "$config/turn.secret" || openssl rand -hex 32 > "$config/turn.secret"
sh tools/wan-probe/server/configure-turn.sh 10.0.0.5 203.0.113.5 "$config/turn.secret" "$config/coturn.conf"
turnserver -c "$config/coturn.conf"
```

在协调服务原有启动参数末尾增加 `--turn-host 203.0.113.5 --turn-port 3478 --turn-secret-file /absolute/path/turn.secret`。防火墙和云安全组放行 TCP 8443、UDP 3478 和 UDP 49160–49259。中继模板为每个账户配置 8 个分配、全服 64 个分配，并限制每个分配和全服的带宽。可选的 `--turn-hosts-file FILE` 将官方中继限制为名单中的电脑，每行一个小写配对证书 SHA-256。公网自注册环境还应按可承受的带宽调整总配额。

Windows 签名的 `poll-turn` 通告本机支持中继。服务核对在线主机公布的配对名单后，向支持中继的会话发放有效期 10 到 20 分钟的临时凭据。同一来源 IPv4 地址或 IPv6 /64 前缀同时可为 8 台不同电脑取得官方中继凭据。达到上限后，新的电脑仍可使用直连或手机配置的自建服务。凭据限制新建 TURN 分配的时段，已验证的分配通过 TURN Refresh 续租。旧 Windows 继续登记 `poll`，保留直连协议。新版手机在签名 offer 中通告中继能力，即使手机没有取得中继地址，Windows 也能使用自己的 TURN 分配。ICE 同时检查多条候选路径，优先使用可达直连。当前后端支持 TURN/UDP。

运营者可以根据实际可用出口带宽，用协调服务参数 `--turn-start-kbps 2000` 建议官方中继的起始视频码率。单位为 kbps，有效范围为 500 到 150000，省略该参数时服务不会提供建议。建议随已配对手机的 `locate` 响应返回，即使只有电脑取得中继地址也能生效。客户端在 ICE 选中官方中继后才应用该值，直连和手动自建路径使用原设置。

手机选择自建 TURN 时，协调服务与电脑通过 `clientTurnSupported` 通告支持，手机在签名 offer 中声明 `a=x-flashlink-client-turn:1`。电脑继续尝试直连，并可连接手机的自建中继候选。该会话的电脑只收到签名 offer。自建用户名和密码保存在手机，旧组件组合保留直连。

在本机运行强制中转回归可验证两端实际选中的候选对及双向媒体、控制数据。线上验收可向 `--turn-config FILE` 提供临时凭据 JSON，字段为 `host`、`port`、`username`、`password`。需要对移动端实测强制中转时，可为单独测试协调服务设置 `--turn-relay-only true`。

```sh
cmake --build build/wan --target wan_bridge test_turn_server
python tools/wan-probe/test_bridge.py build/wan/wan_bridge.exe --turn-fixture build/wan/test_turn_server.exe --video-seconds 2
python tools/wan-probe/test_bridge.py build/wan/wan_bridge.exe --turn-fixture build/wan/test_turn_server.exe --reconnects 10 --hold-seconds 130
```

本机 TURN 测试账号和服务器均只允许 4 个分配。第二条测试先用同一账号连续连接、转发、关闭十次，再运行两个双端中转会话，占用全部 4 个分配。桥正常退出时发送经过认证、寿命为零的 TURN Refresh。崩溃或丢包时，模板将分配的剩余寿命限制在 120 秒。活跃会话按服务端授予寿命的一半续租，130 秒用例验证超过首次分配寿命后两端仍能传输。

## 启动协调服务

需要 Rust 工具链、OpenSSL 和 [coturn](https://github.com/coturn/coturn)。以下 Linux 示例在当前目录创建独立的测试凭据。把示例地址换成客户端实际连接的 IP。使用域名时，将证书的 SAN 改为相应的 `DNS:主机名`。服务器需允许两端访问 HTTPS 和 STUN 的监听端口。

```sh
cargo test --locked --manifest-path tools/wan-probe/server/Cargo.toml
cargo build --release --locked --manifest-path tools/wan-probe/server/Cargo.toml
umask 077
mkdir -p build/wan-private
openssl rand -hex 32 > build/wan-private/token
openssl req -x509 -newkey rsa:2048 -nodes -days 30 -subj /CN=FlashLink-probe -addext subjectAltName=IP:192.0.2.1 -keyout build/wan-private/key.pem -out build/wan-private/cert.pem
tools/wan-probe/server/target/release/wan-coordinator --https 0.0.0.0:8443 --cert build/wan-private/cert.pem --key build/wan-private/key.pem --token-file build/wan-private/token
```

在同一台服务器的另一个终端从仓库根目录启动 coturn。配置文件只启用 UDP STUN 地址查询，不分配 TURN 中继地址。可用主机防火墙和云安全组分别允许 TCP 8443 与 UDP 3478。

```sh
turnserver -c "$PWD/tools/wan-probe/server/coturn-stun.conf.sample" --pidfile="$PWD/build/wan-private/coturn.pid" --userdb="$PWD/build/wan-private/coturn.sqlite"
```

将 `cert.pem` 和 `token` 通过可信渠道复制到测试电脑的 `build/wan-private/`。私钥保存在服务器。房间从提交 offer 起五分钟过期，服务最多同时保存 32 间。测试令牌在服务重启并更换令牌文件时轮换。

## 构建测试端

Windows 需要 Git、CMake 3.24+、Ninja 和 Visual Studio C++ 工具。以下命令在仓库根目录的 x64 开发者终端执行。首次配置会下载固定提交的 libdatachannel、Mbed TLS 和对应子模块。

```sh
cmake -S tools/wan-probe/native -B build/wan -G Ninja -DCMAKE_BUILD_TYPE=Release
cmake --build build/wan --target wan_probe
```

Android 使用 JDK 17、Android SDK Platform 36、Build Tools 36.0.0 和 NDK 28.2.13676358。下例同时打包手机与模拟器 ABI，并使用单独的调试签名。

```sh
python tools/wan-probe/android/build.py --sdk <Android-SDK> --abi arm64-v8a --abi x86_64
adb install -r build/android-probe/FlashLink-WAN-Probe.apk
```

## 运行一场测试

1. 在 Windows 上准备邀请。下例目标为 10 Mbps，持续 10 秒。`--prepare-invite` 会校验服务器证书，生成包含服务器证书指纹和测试凭据的私有文件，并打印房间 ID。
2. 将邀请文件传给测试设备。用下列第二个命令启动 Windows 发送端，把 `ROOM` 换成刚才的 ID，并沿用邀请中的码率和时长。
3. 在 Android 测试 App 选择「导入邀请文件」，点击「开始直连测试」。若测试真实蜂窝网络，应在点开始前关闭手机 Wi-Fi。直连建立后，两端打印所选候选类型与测试指标。测试 40 Mbps 时，用新房间、新邀请重复以上步骤。

```sh
python tools/wan-probe/run.py --server https://192.0.2.1:8443 --ca-file build/wan-private/cert.pem --token-file build/wan-private/token --mbps 10 --seconds 10 --prepare-invite build/wan-private/invite-10.json
python tools/wan-probe/run.py --role host --native build/wan/wan_probe.exe --server https://192.0.2.1:8443 --ca-file build/wan-private/cert.pem --token-file build/wan-private/token --room ROOM --mbps 10 --seconds 10
```

使用 ADB 自动化时，下面的命令把邀请写入测试 App 的私有目录、启动 App 并读取结果。协商与测量使用 Android 自身的网络。调试时也可以在第二台电脑运行 `run.py --role client`，使用相同的房间和参数。

```sh
python tools/wan-probe/android/run.py --device emulator-5554 --invite build/wan-private/invite-10.json
```

在同一台电脑验证模拟器时，可以让服务监听 Windows 局域网地址，并给证书设置相应的 IP SAN。若使用模拟器的主机别名 `10.0.2.2`，证书需同时覆盖主机连接地址和此别名；在发给模拟器的邀请中，将 `server` 主机和 `stun` 主机替换为 `10.0.2.2`，保留端口和指纹。测试自定义 STUN 端口时用 `--stun stun:地址:端口`。

## 解读结果

- `goodput_mbps` 按 Android 收到的唯一应用数据包字节数和 Windows 的发送时长计算。每包 1,000 字节。发送端跳过的时隙和已提交后接收端缺失的包分别计数，接收端在结束后保留一秒收尾。
- `rtt` 是应用控制消息往返时长，报告样本数和 P50/P95。`jitter_ms` 估算相邻数据包发送与到达间隔差的平滑值。两端使用各自的单调时钟。游戏编码、解码、显示和触控硬件的耗时需要用实际播放器测量。
- 在开流前后执行以下命令并对计数作差。`https_wire_out_bytes` 包含 Rust 协调进程的 TLS 握手、轮询和 SDP。coturn 独立运行，需另行统计其监听端口上的流量，例如在部署机器上用 `tcpdump -ni <网卡> 'udp port 3478'` 观察。数据通道的媒体字节由两端统计。

```sh
python tools/wan-probe/run.py --stats --server https://192.0.2.1:8443 --ca-file build/wan-private/cert.pem --token-file build/wan-private/token
```

## 阶段一实测

Windows x64 向同一台电脑上的 Android x86_64 模拟器发送数据，每档 10 秒。HTTPS 协调程序运行于 Windows，官方 coturn 4.6.1 运行于 WSL。ICE 在这两次测试都选中了 IPv4 直连，Windows 侧为 host 候选，Android 侧为 peer-reflexive 候选。

| 目标 | 实收 | 实收包数 | 已提交后丢失 | Android 控制 RTT P95 | 到达抖动 | 协调服务 TLS 出口 | coturn UDP 负载出口 |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 10 Mbps | 9.998 Mbps | 12,500 | 0 | 4.63 ms | 0.098 ms | 9,678 B | 128 B |
| 40 Mbps | 39.992 Mbps | 50,000 | 0 | 4.26 ms | 0.064 ms | 9,691 B | 128 B |

两档发送端都没有跳过数据包。每场测试分别在 coturn 端口观察到两次 Binding 请求和两次回复。TLS 数值包含采样期间的统计查询、协商轮询及连接握手。

同一 Windows 主机与模拟器的裸 UDP 参考试验使用相同包长、时长及目标速率，实收分别为 9.998 和 39.987 Mbps，两档均收齐。UDP echo P95 分别为 1.78 和 1.81 ms。裸 UDP echo 与可靠控制通道的消息调度不同。以上记录验证模拟器内的传输能力；真实运营商 NAT 成功率、游戏画面与触控到显示的延迟仍需单独验收。

依赖版本固定在 [CMake 配置](native/CMakeLists.txt)。原生端使用 [libdatachannel](https://github.com/paullouisageneau/libdatachannel)、其 ICE/SCTP 后端和 [Mbed TLS](https://github.com/Mbed-TLS/mbedtls)。各自的许可证及声明随固定的依赖源码提供。
