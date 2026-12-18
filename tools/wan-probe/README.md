# FlashLink 跨网连接与中继部署

阶段一用 Windows 发送端和独立的 Android 测试 App 验证 ICE 直连。探针在可靠通道双向测量控制消息 RTT，同时在无序、零重传通道发送定速的模拟媒体。两个通道都使用 DTLS 加密。Windows 和 Android 共用同一份原生程序，已有 FlashLink 发行包可以独立使用。

Rust 协调服务交换 offer 和 answer。阶段一探针使用带令牌的实验邀请，并检查实际选中的直连路径。已配对客户端默认通过官方信令和 STUN 发现彼此并尝试 P2P 直连。两端导入相同的自建信令配置后，由用户的 VPS 提供这些服务。只有控制端勾选「启用个人中继」并保存可用的 TURN/UDP 配置后，才会尝试用该服务器转发串流。

## Windows 电脑之间的跨网连接

两台 Windows 电脑可以在不同局域网中配对和连接。请在两端使用支持跨网配对的版本，并选择同一台信令服务器。默认使用官方信令协助双方找到彼此，官方服务不转发画面、音频或操作。能否直连取决于两端的网络条件，例如设备隔离、地址转换和防火墙规则都可能影响 UDP 通信。

1. 被控端打开「本机被控」，开启「允许其他设备连接本机」，点击「生成配对码」。仅将配对码提供给要授权的控制端。
2. 控制端打开「远程桌面」，选择「输入跨网配对码」或「连接新电脑」，在 2 分钟内输入一次性配对码。核对两端的确认码，一致后在被控端允许连接。已配对的电脑可直接点击「进入桌面」。
3. 若提示直连失败，先检查两端网络。需要中继时，在控制端打开「远程桌面 → 个人中继」，填写自己的 TURN/UDP 地址、用户名和密码。只需在控制端配置一次，对本机连接的所有电脑生效。没有服务器时，可参考下文的[自建个人中继](#自建个人中继)。
4. 勾选「启用个人中继」并保存，FlashLink 会优先直连，直连不可用时自动尝试中继。如需仅通过中继连接，可同时开启「始终使用此中继」。此时跨网配对和已配对设备的连接都依赖中继，即使中继不可用也不会改用直连。

首次配对后，控制端会等待被控端登记新授权，最多重试约 30 秒。已配对电脑通过跨网直连建立通道后，如果在首帧前出现网络故障，且已取得可用的个人中继地址，控制端会用已保存的授权再尝试一次中继连接。这个过程不会重复使用配对码或更改中继偏好。取消连接、授权失败、本机解码失败及播放开始后的中断都不会触发这次切换。

部署信令服务时，请同步更新 `tools/wan-probe/server`。配对码有效期仍为 2 分钟。已交付被控端的请求可在过期后继续完成原会话的应答和读取，最长 90 秒。过期后无法用该码发起新请求，取消或重新生成配对码会终止旧配对。

一次性配对码已使用但配对尚未完成时，请在被控端重新生成。若仍失败，展开「连接诊断」并复制信息。已进入 ICE 协商时，可按 `id` 对照被控端的 `%LOCALAPPDATA%\FlashLink\DemoHost\wan-diagnostics.log`。主机没有应答时，先检查被控端是否在线及信令配置是否一致。中继未分配地址时，核对凭据和 UDP 监听端口。已分配地址仍连不上时，检查两端到服务器的 UDP 可达性和中继端口段。

## 自建信令服务器

自建信令让控制端在其他网络中也能找到已配对的电脑。可以只自建信令、只配置个人中继，也可以将两项服务部署在同一台或两台 VPS 上。

1. 在有公网 IP 或域名的 Linux 服务器上，从 [FlashLink Releases](https://github.com/RicardoMin/FlashLink/releases) 下载 `FlashLink-Server-linux-x64.tar.gz`，解压后进入 `install-signal.py` 所在目录。预编译程序适用于 Ubuntu 22.04、Debian 12 及更新的 x86-64 系统。其他架构或较旧系统可在对应 Linux 环境从源码构建。

   ```sh
   cargo build --locked --release --manifest-path tools/wan-probe/server/Cargo.toml
   cd tools/wan-probe/server
   cp target/release/wan-coordinator .
   ```

2. 安装 Python 3 和 OpenSSL。**仅自建信令**时，安装器还需要 `coturn` 程序运行独立的 STUN 地址发现服务。在一台尚未安装 coturn 的新 VPS 上可执行以下命令，避免软件包自动启动默认的 TURN 实例。

   ```sh
   sudo systemctl mask --runtime coturn.service
   sudo apt-get install python3 openssl coturn
   sudo systemctl unmask --runtime coturn.service
   sudo systemctl disable --now coturn.service
   ```

   如果已经安装 coturn，保留正在使用的服务配置。只想复用现有 STUN 服务时，信令 VPS 只需要 Python 3 和 OpenSSL。

3. 选择一种方式运行安装命令。把 `signal.example.org` 换成两台设备都能访问的 VPS 域名或 IP。

   - **使用独立的信令和 STUN 服务**。允许云防火墙和主机防火墙入站 TCP 8443、UDP 3479。也可用 `--https-port`、`--stun-port` 自定义端口。

     ```sh
     sudo python3 install-signal.py signal.example.org
     ```

   - **复用已有个人 TURN 的 STUN 地址发现功能**。同机部署时两个域名可以相同。开放信令 VPS 的 TCP 8443，个人中继本身的端口见下一节。

     ```sh
     sudo python3 install-signal.py signal.example.org --external-stun stun:turn.example.org:3478
     ```

4. 执行 `sudo cat /etc/flashlink-personal-signal/client.json`。通过可信渠道将这段 JSON 导入 Windows 主机的信令设置和 Android 对应电脑的高级连接设置。两端需要使用同一配置才能通过它找到彼此。保存后仍从原来的已配对设备卡发起连接。需要使用个人 TURN 转发画面时，在手机单独配置中继凭据，并勾选「启用个人中继」。

安装器生成与域名或 IP 匹配的三年期 TLS 证书，配置文件包含服务地址、公开证书及其指纹。私钥 `server.key` 留在 VPS。协调器和独立 STUN 服务使用 systemd 动态用户运行并开机自启。相同参数重复安装可更新程序并重启服务，保留原有证书。可在 VPS 上查看 `systemctl status flashlink-personal-signal`，使用独立 STUN 时也可查看 `systemctl status flashlink-personal-stun`。本机验收后，再用移动网络从原设备卡连接，检查云防火墙及实际可达性。

仅需为其他服务管理器生成配置时，可执行 `python3 install-signal.py signal.example.org --prepare ./flashlink-config`。目录包含 `server.pem`、`server.key`、`client.json`，以及独立 STUN 模式下的 `stun.conf`。更换证书或服务地址前，应保留原目录备份，在新目录生成并部署配置，随后在两端重新导入。要恢复官方信令，请在两端各自选择官方服务器。

## 自建个人中继

**已有 TURN 服务**的用户，可直接在手机「设备详情 → 高级连接设置 → 自建 TURN 中继」填入服务器地址、用户名和密码，勾选「启用个人中继」后点「保存」。仅保存未启用的凭据时，连接仍只尝试直连。Windows 端保持运行即可，配对方式不变。直连可用时优先直连，选中中继时由个人服务器承担音视频和操作流量。打开「始终使用此中继」后，即使两端位于同一局域网，这台电脑的连接也会经指定服务器；中继不可用时会提示连接失败。

**只有 Linux 云服务器**的用户，可在有公网 IPv4、使用 systemd 的 Debian 或 Ubuntu 专用服务器上运行下面的安装命令。已有业务使用 coturn 时，请直接使用现有账号。

1. 安装依赖并获取三个部署文件。已有本仓库时，直接进入 `tools/wan-probe/server`，跳过下载。

   ```sh
   sudo apt-get install coturn python3 curl
   mkdir -p "$HOME/flashlink-turn-setup" && cd "$HOME/flashlink-turn-setup"
   base=https://raw.githubusercontent.com/RicardoMin/FlashLink/main/tools/wan-probe/server
   for file in install-personal-turn.sh configure-turn.sh coturn-relay.conf.sample; do
     curl -fsSLo "$file" "$base/$file" || exit 1
   done
   ```

2. 运行一次安装脚本。把 `10.0.0.5` 换成网卡 IPv4，把 `203.0.113.5` 换成公网 IPv4。公网地址直接配在网卡上时，两处填同一地址。可在末尾追加自定义监听端口（默认 3478）。

   ```sh
   sudo sh install-personal-turn.sh 10.0.0.5 203.0.113.5
   ```

   脚本为 coturn 生成个人账号、载入配置并设置开机启动。相同参数可重复执行，保留已有凭据。若检测到自定义 coturn 配置或账号，脚本会退出。

3. 在云防火墙和主机防火墙放行入站 **UDP 3478**（或指定的监听端口）和 **UDP 49160–49259**。使用云 NAT 时，这些端口需要保留原端口映射到本机。
4. 在服务器的私有终端运行 `sudo cat /etc/flashlink-personal-turn/client.txt`。将 `Server`、`Username`、`Password` 填入手机「自建 TURN 中继」，勾选「启用个人中继」并保存。从原来的设备卡连接，再到「高级连接设置」查看上次使用的路径。密码应只保存在自己的服务器和手机中。

若服务启动失败，可查看 `sudo journalctl -u coturn -n 50`。若仍无法连接，请核对两端能否向服务器发送 UDP，以及公网地址和防火墙端口段是否正确。取消「启用个人中继」并保存可暂时停用中继，点「移除中继」可清除凭据。

使用其他发行版或服务管理器时，可以只生成文件，再自行托管启动命令。

```sh
sh configure-turn.sh --personal 10.0.0.5 203.0.113.5 "$HOME/flashlink-personal-turn"
turnserver -c "$HOME/flashlink-personal-turn/coturn.conf"
```

## 已配对设备的跨网连接

Windows 使用实际运行的引擎端口和当前已授权设备的证书指纹向 `POST /v2/exchange` 登记。Android 首先探测已保存的主机地址。需要 ICE 时，它用自己的配对私钥签名查询主机端口，随后发起 offer。双方校验对端签名、主机与客户端指纹、会话 ID 和时间，再将 SDP 交给本地传输组件。撤销授权会使正在使用该授权的桥接会话关闭。

服务在内存中短期保存在线信息、授权指纹和签名后的协商消息。官方协助服务需要入站 TCP 8443 和 UDP 3478。个人中继服务器的端口要求见上节。v1 探针和统计接口需要单独的测试令牌。官方证书随客户端内置配置分发，个人信令使用两端导入的配置。更换测试证书时，请重新生成 v1 探针邀请。私钥留在部署主机上。[官方服务配置](../../release/wan-service.json)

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

Windows 主机和 Android 客户端的 QUIC 自动发现也会读取所选配置中的备用观测地址。两端各自在本次直连的 ICE 套接字上比较映射。诊断中的 `ice_mapping=changed` 只能说明观测到的映射有变化，不能单独判定打洞失败。详见[个人 TURN 切换与本地复测](../../docs/wan-relay-recovery.md)。

每端使用本次 ICE 会话的 UDP 套接字获取映射。两个观察结果不同，双方就能通过原有签名协商交换额外的实测候选；只有一个服务应答时，仍保留这条观察。手机可在失败页复制诊断，按会话编号与 Windows 的 `wan-diagnostics.log` 对照。两个 STUN 看到相同映射也无法证明对端可达，实际路径以 ICE 选中的候选对和首帧为准。

下列回归只使用本机回环地址，覆盖两个映射相同、映射不同以及任一服务无响应，并验证只有第二个映射可达时的双向数据传输。单 STUN 场景模拟一端向不同目的地址发包时使用不同的外部端口，检查对端能否从 ICE 检查中学习实际端口并双向通信。

```sh
python tools/wan-probe/test_stun_candidates.py build/wan/wan_bridge.exe
```

### 验证个人 TURN/UDP

Windows 主机在签名的轮询中通告支持控制端的个人中继。协调服务向已配对控制端返回 `clientTurnSupported`。Windows 控制端取得中继候选后，在 offer 中签名声明 `a=x-flashlink-client-turn:1`，并提供该候选。主机可以连接该地址，个人 TURN 的用户名和密码只需保存在控制端和个人服务器上。

以下 PowerShell 命令使用已配置的 Visual Studio 构建目录，验证 Windows 的 IPv6 出口选择、首次配对及已配对连接。最后一条用本机过滤器阻断直连，只给控制端配置测试 TURN，检查是否实际选中中继并传输双向数据。真实运营商网络和播放器首帧需要另行验证。

```powershell
cmake --build target/wan-bridge --config Release --target wan_bridge test_turn_server test_windows_ipv6
$bin = 'target/wan-bridge/Release'
& "$bin/test_windows_ipv6.exe"
python tools/wan-probe/test_bridge.py "$bin/wan_bridge.exe" --windows-pairing
python tools/wan-probe/test_bridge.py "$bin/wan_bridge.exe" --windows-pairing --turn-fixture "$bin/test_turn_server.exe" --turn-on client --expect-direct
python tools/wan-probe/test_bridge.py "$bin/wan_bridge.exe" --windows-pairing --turn-fixture "$bin/test_turn_server.exe" --turn-on client
python tools/wan-probe/test_bridge.py "$bin/wan_bridge.exe" --windows-pairing --turn-fixture "$bin/test_turn_server.exe" --turn-on client --expect-fallback --reconnects 10 --video-seconds 2
```

已构建 Windows 播放器且 Python 环境有 `cryptography` 时，可在直连或中继测试命令后追加 `--player target/win-player-build/Release/flashlink-player.exe`。测试会启动播放器，通过桥接后的端口与模拟被控端完成加密 RTSP 握手，检查播放器是否接受 `PLAY` 响应。模拟视频包单独统计，不用于验证解码或桌面显示。

在本机运行强制中转回归可验证两端实际选中的候选对及双向媒体、控制数据。验收自建中继时可通过 `--turn-config FILE` 提供权限受限的个人凭据 JSON，字段为 `host`、`port`、`username`、`password`。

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

**从 v1.1.0 的官方 TURN 部署迁移**时，先停止旧的 coturn 中继进程，现有的中继会话会随之结束。将它的服务启动配置改为上面的 `stun-only` 配置再启动，保持原有 UDP 3478 可达。移除协调服务启动命令中的所有 `--turn-*` 参数，再重启协调服务，保留原 HTTPS 端口、证书与私钥。检查服务管理器的开机启动项，确保重启后仍加载 STUN 配置。官方实例可撤销仅用于旧中继的 UDP 49160–49259 防火墙规则；个人服务器仍需自己的中继端口段。

验收时从外网发送 STUN Binding，确认能取回映射地址，再对同一监听端口发送 TURN Allocate，确认拿不到中继地址。对已配对设备同时检查两条路径：默认尝试 P2P，直连不可达时提示失败；在手机配置并启用自己的 TURN 后，可通过个人服务器上的中继候选建立加密通道。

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
