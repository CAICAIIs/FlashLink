# 用 FlashLink 从安卓连接 Windows

在 Windows 电脑上运行主机应用，在安卓手机或平板上打开 FlashLink，就能从「我的设备」选择桌面。首次配对需要两端处于同一局域网。已配对的设备在两端都安装支持跨网直连的版本后，也可以从外网连接。

## 准备两端应用

| 设备 | 系统要求 | 应用文件 |
| --- | --- | --- |
| 被控电脑 | Windows 10/11 x64，已登录且桌面解锁 | [Windows 单文件 EXE](../install/FlashLink-Windows-x64.exe?raw=true) 或 [便携 ZIP](../install/FlashLink-Windows-x64.zip?raw=true) |
| 手机或平板 | Android 7.0 及以上，arm64 | [Android 正式签名 APK](../install/FlashLink-Android-arm64.apk?raw=true) |

将 EXE 和 APK 分别复制到对应设备。Windows 单文件 EXE 和便携 ZIP 均内含基于 Sunshine 二次开发的 **FlashLink 串流引擎**（`FlashLinkStream.exe`）和防窥显示驱动，安卓应用内含 Moonlight。若使用便携 ZIP，请先完整解压，再双击其中的 `FlashLink.exe`。从 Git 克隆项目的开发者可以按下方步骤生成安装包。

电脑上已有 Sunshine 时，可以让它继续运行。FlashLink 使用自己的配对记录和显示恢复目录，启动时会选择可用端口。手机和平板在 FlashLink 的「我的设备」中选择电脑即可。

## 检查更新

从 0.4.0 起，安卓在「设置 → 检查更新」显示当前版本，Windows 在主窗口或托盘菜单里可选择「检查更新」。启动应用时也会在后台检查，每天最多自动查询一次。发现新版时可以查看本平台的更新说明并选择下载或稍后。查询需要能访问 GitHub，局域网串流可以离线使用。

Windows 检查更新和下载安装包时会使用当前用户的系统代理设置。在学校或公司网络需要代理才能访问 GitHub 时，可在 Windows「设置 → 网络和 Internet → 代理」中配置。

安卓下载完成后会打开系统安装器，请确认覆盖更新。如果系统询问安装来源，可在设置中允许 FlashLink，再返回继续。Windows 按当前使用的单文件或便携版下载，主机空闲后退出并重启。两端都会校验发布清单的签名和安装包的 SHA-256。早于 0.4.0 的用户需要先手动覆盖安装一次。[版本发布与签名](releasing.md)

便携版在线更新需要对解压目录有写入权限。若目录只读，请从发布页下载新版 ZIP，完整解压到自己的可写目录，在托盘退出旧主机后打开新版。同一 Windows 用户的默认配对数据可以继续使用。

## 首次连接

1. 在电脑上双击 EXE，等窗口显示「已就绪，等待手机或平板连接」，保持主机程序运行。
2. 在安卓上安装并打开 APK，连接与电脑同一局域网的 Wi-Fi。电脑也可以用网线连接路由器。看到电脑名称后，点在线设备卡，或从详情点「进入桌面」。
3. 电脑会弹出连接请求。确认发起请求的是自己的安卓设备，并核对两端显示的**完整确认码**。一致时点 Windows 上的「允许连接」，安卓就会进入桌面。

同一局域网内搜索不到电脑时，点「可控设备」旁的加号，输入电脑的局域网 IPv4 地址。已配对的电脑也可以从「此前发现」进入设备详情，点「尝试上次地址」。主机地址变动时以新地址为准。手动连接沿用相同的证书核验和首次授权流程。

### 从外网连接已配对的电脑

两端都使用包含这项功能的开发版本、Windows 主机保持在线时，在 Android「我的设备」里点击此前配对的电脑即可。客户端先尝试保存的地址，再通过协调服务获取主机当前端口并协商直连。已发布的 v1.0.0 安装包只支持局域网。

手机与电脑使用配对时保存的证书确认彼此身份。协调服务交换连接信息，音视频和输入直接在两台设备间传输。两端都要能访问协调服务并建立可用的直连路径。某些运营商或公司网络会限制 UDP，遇到这种情况可以更换一端的网络再试。撤销 Windows 上的设备授权后，再次配对需要回到局域网。[服务端配置与验收](../tools/wan-probe/README.md)

原手机覆盖升级会保留配对。将系统备份恢复到安装新版 FlashLink 的新手机后，请重新配对一次。Windows 的「管理已授权设备」会为两台手机显示不同的设备 ID。撤销其中一台后，另一台仍可连接。如果在旧版上已经完成迁移，两台手机共用一条授权，请仅在新手机的系统设置中清除 FlashLink 应用数据，再打开并配对。这会清除新手机上的 FlashLink 设置。

配对、开流和自动重连时，安卓会沿用你在「设置」中选择的主题色。看到「已连接，正在等待桌面画面…」时，连接已经建立，第一帧桌面画面到达后会自动收起连接页。等待期间可以取消，连接失败后可在同一页查看原因并重试。

在画中画中遇到网络中断时，回到全屏即可继续重连。15 秒从首次检测到中断时开始计算。返回时已经超时，可以在连接页手动重试。

下次打开两端应用，点同一张设备卡即可直连。主窗口关闭后会驻留托盘；点托盘图标可重新打开。要停止服务，选「主机 → 退出主机」。在「管理已授权设备」中选择设备并确认，可立即结束该设备的连接并移除授权。

### 设备封面

首次配对后，「我的设备」会在电脑在线时自动读取 Windows 主屏的壁纸。多台电脑各有自己的封面。电脑离线时仍可看到上次保存的静态图，新发现的电脑使用默认插画。双屏切换和防窥不会把游戏画面、打开的窗口或虚拟屏保存成封面。

对 Wallpaper Engine，FlashLink 可以使用作品附带的预览图，也可以从 Windows 能解码的视频壁纸生成一段静音循环。Lively 壁纸使用其导出的静态画面。手机首页上唯一一台设备或当前打开的设备详情会播放可用的动画。平板双栏布局只在所选电脑的详情里播放。开启系统的减少动态效果设置后，各处都显示静态封面。

## 串流中的操作

闪电悬浮球是控制中心入口。轻点展开，拖到画面中想要的位置后松手即可固定。下次串流会记住位置，横竖屏切换也会保留它在画面中的相对位置。闲置时悬浮球会变为半透明。展开后再点悬浮球、面板外的空白处或安卓返回键，即可收起面板。

安卓默认使用「直接触控」，在视频里的目标上操作，放大后也能点到对应位置。点控制中心首排的「触控模式」可切换到「触控板」，用手指移动电脑上的指针。切换后，面板会收起，画面顶部短暂显示新模式。下次连接会记住选择。

| 手势 | 直接触控 | 触控板 |
| --- | --- | --- |
| 单指轻点 | 抬手即在落点单击左键，可连续轻点推进对白 | 在当前指针位置单击左键 |
| 单指滑动 | 电脑上的应用按触摸位置处理，例如在网页正文上滚动、在音量滑块上拖动 | 相对移动指针 |
| 单指长按 | 在原地按住会触发一次右键，开启系统触感时手机会轻振 | 按住片刻再移动可用左键拖动，抬手释放 |
| 双指轻点 | 无操作 | 在当前指针位置单击右键 |
| 双指同向滑动 | 1× 时上下滑动发送滚轮，放大后平移串流画面 | 同左 |
| 双指张开或捏合 | 放大或缩小串流画面，最多 4× | 同左 |
| 三指轻点 | 显示或关闭内置 PC 虚拟键盘 | 同左 |
| 三指拖动 | 无操作 | 按住鼠标左键相对拖动，例如移动窗口。任一指抬起即松开左键 |

**调整触控板速度**　在触控板模式下点开悬浮球，拖动「触摸板灵敏度」滑块即可调整单指移动指针和三指拖动窗口的速度。默认是 1.0×，可在 0.3× 到 6.0× 之间按 0.1× 调节，松手回到串流画面即可试用。「设置 → 播放设置」也可以调整同一数值，下次连接会沿用。

**在 Galgame 里回看历史**　有些游戏只响应鼠标滚轮。在原始大小（1×）下双指一起上下滑动即可翻看记录。已放大时，可点控制中心的「复位视图」恢复 1×。遇到不支持原生触摸输入的主机，直接触控的单指滑动会按住鼠标左键拖动。

**三指拖动时手机截了屏**　部分安卓系统会优先处理三指手势。以 OPPO 手机为例，在系统设置中搜索「三指」或「截屏」，关闭「三指下滑截屏」。如果上滑打开分屏，可搜索「分屏」并关闭「三指上滑进入分屏」。若手机提供按应用设置，可只对 FlashLink 调整。也可以保留系统手势，在触控板里用单指长按后拖动。[ColorOS 截屏设置](https://www.coloros.com/instruction?id=847&version=ColorOS+13) · [ColorOS 分屏设置](https://www.coloros.com/instruction?id=848&version=ColorOS+13)

直接触控默认显示 Windows 系统指针。想隐藏对白上的箭头，点「悬浮球」，关闭「显示鼠标指针」。隐藏后，轻点画面会在指尖出现一圈淡光，单指滑动会留下很快消散的短轨迹。切到触控板时，箭头会重新出现。回到直接触控后沿用你上次的选择。此开关控制串流里合成的系统指针，游戏自己绘制的光标仍属于游戏画面。如果开关提示电脑端暂不支持，请确认两端都已更新。多人共用同一份桌面采集画面时，主机会优先显示指针。

**使用 PC 键盘**　在控制中心点「虚拟键盘」或在串流画面三指轻点。单手按 Ctrl+C 时，可以先点一下 Ctrl，再点 C。连续点两下修饰键可锁定，再点一次即可解锁。也可以按住 Ctrl，用另一根手指点选桌面上的文件。长按方向键时，电脑会一直收到按住状态，直到松手。

使用 TalkBack 时，可以逐键浏览并激活按键。修饰键提供「锁定」和「解除锁定」无障碍操作，激活 Fn 后可听到对应的功能键名。

拖动键盘顶栏可以换位置，点齿轮可以调整大小和透明度。点键盘右上角的「收起」可将它停在屏幕边缘，点边缘的小键盘即可恢复。「快捷键」可以直接发送空格、回车、Esc 和翻页键；在同一页点「添加自定义按键」可以保存自己的按键（预设按键加 Ctrl / Alt / Shift / Win 组合，或直接录制），勾选「固定」后它会以半透明按钮出现在画面上。「在画面上显示自定义按键」可一键显示或隐藏全部；点「调整位置」或长按画面上的按钮进入编辑模式，拖动即可换位置。布局保存在本机，下次连接自动恢复。要用手机输入法输入中文或长文本，请点「输入文字」。

打开控制中心底部的「串流状态」，画面顶部会显示网络往返延迟和安卓端实际渲染帧率，例如 `12ms  ·  60帧`。等待采样时对应位置显示 `—`，连续 2.5 秒没有新帧率样本时显示 `0帧`。弱网或延迟达到 80ms 时，延迟数字会变红，网络恢复后回到正常颜色。此项默认关闭。

正在玩的会话因网络异常中断时，安卓自动尝试连接同一台已授权电脑，最长尝试 15 秒。超时后可回设备列表重试。手动断开会直接退出。Windows 在普通模式下继续显示本地桌面。按 Win+L 会暂停串流和附近发现，本机解锁后主机会自动重新上线，保留原来的配对。

## 声音在哪里播放

连接前可以在安卓「设置 → 播放设置」的音频栏目选择「声音播放位置」。串流中点「悬浮球 → 声音」，选择后点「应用」即可在当前桌面生效。两个入口共用设置，下次连接会沿用。

| 声音播放位置 | 手机或平板 | Windows 默认播放设备 |
| --- | --- | --- |
| 两端同时播放（默认） | 播放串流声音 | 使用电脑自己的音量 |
| 仅手机或平板播放 | 播放电脑上各应用的声音 | 扬声器、耳机和其他已启用的播放设备临时静音 |
| 仅电脑播放 | 串流声音静音 | 使用电脑自己的音量 |

选择「仅手机或平板播放」即可同时听到跟随 Windows 默认输出的游戏和单独指定到 USB 耳机的音乐。电脑上的耳机和音箱都静音，各自的音量滑块保留原值。串流中接入新的播放设备也会被静音。切回「两端同时播放」或「仅电脑播放」时，原先有声的设备恢复播放，原先静音的设备继续静音。

「断开后的电脑声音」单独设置。默认「跟随手机或平板的媒体音量」会按百分比设置 Windows 主音量。例如平板媒体音量是 6/15，退出后电脑音量为 40%；平板媒体已静音或音量为零时，电脑也会静音。选「保持电脑静音」后，退出会关闭电脑外放，保留电脑原有音量刻度。意外断网时，主机会等候重连，超时后按最后收到的设置与媒体音量处理。两端均需升级才能使用完整的声音控制。

手机和平板同时串流时，共用电脑的扬声器设置。两台都选「仅手机或平板播放」时，主机会先确认电脑已经静音，再允许第二台开始串流。若一台需要电脑外放、另一台要求电脑保持静音，安卓会提示播放设置冲突。先连接的设备退出后，仍在串流的设备可以接管声音设置。

## 防窥模式

1. 普通串流可以直接使用。需要防窥时，如果手机提示组件尚未准备，请在 Windows 主机上点「开启防窥模式」并确认管理员授权，安装随包提供的虚拟显示驱动和服务。取消后仍可普通串流。若提示重启，请重启并重新连接。已准备好组件的电脑可以直接从手机开启防窥。
2. 保持 Windows 桌面解锁，用已配对的手机或平板进入桌面，点「悬浮球 → 防窥模式」。也可以在 Windows 主机窗口点「开启防窥模式」。看到「已开启」表示主机已确认只有虚拟屏在输出。虚拟屏沿用原主屏分辨率。关闭开关即可恢复实体屏并继续串流。
3. 手机和平板可以同时配对、同时串流。防窥作用于整台电脑。每台正在串流的已授权设备都能切换，一台设备退出后，其余在线设备可以继续使用防窥。
4. 防窥开启时，「防窥中主动断开时先锁定电脑」默认勾选。最后一台设备主动退出时，主机会先锁定 Windows 再恢复实体屏。取消勾选后主动退出，会直接恢复桌面。所有设备意外掉线时，主机会在检测到断线后留出 15 秒重连，超时后先锁屏再恢复显示。
5. 如果 Windows 意外接通实体屏，切换瞬间本机可能短暂可见。主机会尝试重新关闭已知实体屏；若已授权串流期间反复失败，主机会退出防窥并提示。若恢复一直未完成，可在本机已解锁且串流已停止时选择「主机 → 本机恢复显示…」。拔下的外屏重新接入后，请保持桌面解锁，以便主机恢复原布局。

## 画质设置和连接问题

在安卓「设置 → 播放设置」可调整分辨率、帧率、码率并查看性能统计。首次使用时默认请求60帧，分辨率按屏幕大小选择。2560×1440 及以上的屏幕默认请求 1440p，1920×1080 级屏幕请求 1080p，更小的屏幕请求 720p。可根据小字清晰度、语音连续性和实际渲染帧率调整。

串流中点「悬浮球 → 画面设置」，可分别选择画质、分辨率和帧率。「流畅」「高清」「超清」的目标码率分别为 10、20、40 Mbps。需要精确调整时选「自定义」，可输入 0.5–150 Mbps。已有的自定义数值会保留。

在使用 NVIDIA NVENC 的 Windows 主机上，选好画质、分辨率和帧率，点「应用」即可在当前串流里切换。可以只改一项，也可以一起改。例如从 720p、60帧切到 1080p、30帧，同时选「超清」，播放器会在当前桌面依次应用设置。分辨率调整改变的是传到安卓的视频尺寸。主机确认、播放器显示新尺寸的画面后才保存分辨率。

实时调整取决于当前编码器及安卓解码器的能力。所选组合不可用时，对话框会显示原因，用户可以继续操作当前桌面。部分设置已生效而后续调整失败时，提示会列出实际画质。升级时请先在旧版 Windows 窗口选「主机 → 退出主机」，再运行新版 EXE，并覆盖安装新版安卓 APK。可用持续运动的画面查看性能统计，区分串流目标帧率和屏幕实际显示的帧率。

| 现象 | 操作 |
| --- | --- |
| Windows 显示「主机未就绪」 | 查看窗口里的启动错误，必要时点「查看日志」。确认旧 FlashLink 主机窗口已退出后，点「重新启动」。 |
| Windows 已就绪，安卓上看不到电脑 | 确认两端处于允许设备互访的同一局域网。在可信的家庭网络上，可点 Windows 中的「允许专用网络连接」，确认系统授权后在安卓页点刷新。访客 Wi-Fi 的设备隔离可能阻止发现。 |
| 点击连接后一直等待 | 查看 Windows 的授权弹窗。请求已超时或被拒绝时，回到设备列表重新点连接。若两边确认码不一致，点「拒绝」。 |
| 已连接但画面或声音异常 | 先在电脑本机确认显示、音频输出正常，再从 Windows「查看日志」检查采集、编码器和音频设备。主机日志位于 `%LOCALAPPDATA%\FlashLink\DemoHost\flashlink-sunshine.log`。 |

## 卸载 Windows 主机

1. 关闭防窥，确认实体屏已恢复、所有设备已断开，再从托盘选择「退出主机」。在资源管理器删除下载的单文件 EXE 或从 ZIP 解压的程序文件。单文件版还会复制到 `%LOCALAPPDATA%\FlashLink\Application`。可以删除该目录以及同级的 `UI`、`Engines` 和 `Updates`。保留 `DemoHost` 可以在重装后沿用配对、主机身份与配置。希望彻底清除这些数据时才删除 `DemoHost`。使用过自定义状态目录时也单独核对。
2. 使用过「允许专用网络连接」时，在“高级安全 Windows Defender 防火墙 → 入站规则”中检查 `FlashLink.Nearby.UDP`、`FlashLink.Approval.TCP`、`FlashLink.Stream.TCP`、`FlashLink.Stream.UDP`，确认程序路径指向已移除的主机或引擎后删除对应规则。
3. 安装过防窥组件时，使用 **64 位管理员 PowerShell** 核对并移除 FlashLink 的开机服务。下列命令只匹配本项目的服务名和完整启动路径。若 Windows 提示服务已标记删除，关闭“服务”管理器或重启后再检查。

```powershell
$vdd = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'FlashLink Virtual Display 25.7.23'
$expected = '"{0}\FlashLinkVddHelper.exe" --vdd-service' -f $vdd
$helper = Get-CimInstance Win32_Service -Filter "Name='FlashLinkVddHelper'"
if ($helper) {
    if ($helper.PathName -ne $expected) { throw '服务路径与 FlashLink 不符，请保留并核实来源。' }
    Stop-Service -Name FlashLinkVddHelper -ErrorAction Stop
    sc.exe delete FlashLinkVddHelper
    if ($LASTEXITCODE -ne 0) { throw '删除服务失败，请检查管理员权限。' }
}
```

4. 虚拟显示器使用第三方 MttVDD 驱动。如果原有其他串流工具、安装来源不确定、或其他程序仍在使用该驱动，请保留设备、驱动设置和驱动包。仅在确认该设备由此次 FlashLink 安装且无需再用时，先在上述 PowerShell 中查看驱动使用的配置目录。

```powershell
$vddKey = 'HKLM:\SOFTWARE\MikeTheTech\VirtualDisplayDriver'
Get-ItemPropertyValue -LiteralPath $vddKey -Name VDDPATH -ErrorAction SilentlyContinue
```

   仅当输出与 `$vdd` 完全相同，进入“设备管理器 → 显示适配器”，核对目标设备的“属性 → 详细信息 → 硬件 ID”为 `Root\MttVDD`。只卸载已确认归属的设备，保留系统驱动存储中的共享驱动包。确认没有其他 MttVDD 设备或软件依赖此目录后，可在注册表编辑器中只删除上述位置指向 FlashLink 的 `VDDPATH` 值，再用资源管理器移除 `$vdd` 对应的目录。服务删除后可用 `Get-Service FlashLinkVddHelper -ErrorAction SilentlyContinue` 复核，完成删除时没有结果。

## 在 Mac 测试和导出数据

在仓库根目录运行以下命令。需要 Python 3.8 或更新版本，以及项目使用的 Rust、Flutter SDK 和 JDK。可以通过 `FLUTTER_BIN` 指定 Flutter 可执行文件，通过 `JAVA_HOME` 指定 JDK。报告会记录缺少的工具。

```sh
python3 test/test_flashlink.py --mode dev
```

这个命令运行 Rust、Flutter 和 Android 的重连、触控手势测试，将一份带时间的 JSON 写入 `testdata/`。单元测试无需 Windows、安卓设备或模拟器。

将开过串流的安卓设备通过 USB 接到 Mac，允许 USB 调试，在 Mac 准备好 Android Platform Tools 后，运行以下命令。它读取最近串流的重连事件、接收和提交到 Surface 的帧数、丢帧及解码耗时。静态桌面上的数字受画面变化影响，评估 60/120 FPS 请播放有持续运动的素材。可以通过环境变量 `ADB` 指定可执行文件；多设备时用 `ANDROID_SERIAL` 选择设备。

```sh
python3 test/test_flashlink.py --mode field --android
```

**Windows 用户可直接在「主机 → 导出测试报告…」保存数据**，文件在系统文稿文件夹下的 `FlashLink/testdata/`。从源码运行则可在仓库根目录执行 `.\crates\host-windows\assets\Export-FlashLinkReport.ps1`，默认写入相同位置。该报告包含显卡型号、驱动、系统桌面模式、当前及上次有串流日志的事件计数、分类告警与错误、隐私状态变化。电脑端与安卓端的报告可以一起带回 Mac，工具只写本地文件。

要补记首句声音、触控和每块显示器实际表现，在 Python 命令中添加 `--mode field --observe`；直接回车会保留「未测试」。`dev` 返回 0 代表自动检查通过；`field` 返回 0 代表取得数据或观察，实体屏验收以观察字段为准。返回 1 表示记录到了失败，2 表示此次未采集到所请求的数据或缺少开发工具。[测试入口](../test/test_flashlink.py)

## 从源码构建

提交到 `main` 的 PR 会并行检查 Windows 主机、Flutter 界面和 Android 客户端。需要测试安装包时，在 GitHub 的 **Actions** 中选择 **Package Windows host** 或 **Package Android APK**，点击 **Run workflow** 并选择分支。构建完成后可在该次运行的 **Artifacts** 下载 Windows 单文件和便携包，或 Android arm64 调试包。

下载测试包后，可在 GitHub 打开该文件所在的提交，取得同一提交中的 FlashLink 源码、补丁和构建脚本。重新分发安装包时，请随包保留许可证与版权声明，并在下载处一并提供与该构建匹配的完整对应源码，或指明其可免费下载的位置。修改版应包含实际使用的上游版本、改动和构建脚本。

以下命令均从仓库根目录执行。首次构建需要联网获取上游源码和构建依赖。发布时，请把更新的安装包和对应源码放进同一个 PR。[安装包](../install/) · [Android 第三方组件](../apps/android/NOTICE.txt) · [Windows 第三方组件](../crates/host-windows/assets/NOTICE.txt)

### Windows 被控端

在 Windows x64 准备 Rust 1.89 或更新版本（MSVC 工具链）、Visual Studio C++ 构建工具、Python 3、Windows 版 Node.js 和 MSYS2。在仓库目录打开 MSYS2 UCRT64 终端，安装构建依赖，然后编译支持会话内画质调整的 Sunshine。确保 Windows 版 npm 在 PATH 中。

```bash
pacman -S --needed git curl mingw-w64-ucrt-x86_64-{gcc,cmake,ninja,cppwinrt,curl-winssl,miniupnpc,nlohmann-json,onevpl,openssl,opus,MinHook,pkgconf}
bash crates/host-windows/build-sunshine.sh
```

下载基线版本的 `Sunshine-Windows-AMD64-lite.zip` 到 Downloads。先构建 Flutter 主机界面，再用编译好的引擎与官方资源一起打包。

```powershell
cd apps/flashlink_host
flutter build windows --release
cd ../..
```

构建产物位于 `apps/flashlink_host/build/windows/x64/runner/Release`。打包脚本会将它嵌入两种发行格式的主程序，也可以用 `--ui-dir` 指定其他构建目录；缺少 `flashlink_host.exe`、`data/app.so`、Flutter 资源或 VC++ 运行库 时会直接报错。[Sunshine 发行包](https://github.com/SunshineStream/Sunshine/releases/tag/v2026.914.233613)

```powershell
python crates/host-windows/bundle.py --engine-dir target/sunshine/engine --sunshine-zip "$env:USERPROFILE\Downloads\Sunshine-Windows-AMD64-lite.zip" --sunshine-license target/sunshine/engine/Sunshine-LICENSE --ui-dir apps/flashlink_host/build/windows/x64/runner/Release
```

打包脚本核验 Sunshine 的 SHA-256 后生成单文件 EXE 和便携 ZIP，默认同步到 `install/`，并保留 `dist/` 中的构建副本。两种发行格式首次启动时均自动准备内置控制面板，便携版更新沿用原有安装清单。

### Android 控制端

Android 构建使用 Flutter 3.38.9、JDK 17、Rust、Python 3 和 Git。Android SDK 需包含 Platform 36、Build Tools 35.0.0 和 36.0.0、NDK 28.2.13676358、CMake 3.22.1。设置 `ANDROID_HOME` 和 `JAVA_HOME`，并确保可以调用 `flutter`。

跨网传输组件还需要在 PATH 中提供 CMake 3.24 或更高版本和 Ninja。首次配置会下载固定版本的原生依赖。在 x86_64 模拟器上测试时，安装 Rust 目标 `x86_64-linux-android`，再运行 `python apps/android/build.py --abi x86_64 --output build/android-emulator`。

```sh
rustup target add aarch64-linux-android
python3 apps/android/build.py
```

上述命令生成 `build/android/flashlink-arm64-debug.apk`，供本机开发测试。维护者可在 PowerShell 中执行以下命令来更新 `install/FlashLink-Android-arm64.apk`。

```powershell
$env:FLASHLINK_ANDROID_SIGNING_CONFIG = "$env:LOCALAPPDATA\FlashLink-Signing\key.json"
python apps/android/build.py --release
```

`FLASHLINK_ANDROID_SIGNING_CONFIG` 指向仓库外的 UTF-8 JSON 文件，包含 `storeFile`、`keyAlias`、`storePassword` 和 `keyPassword` 四个字符串。`storeFile` 可使用绝对路径，也可相对于 JSON 文件指定。请将密钥库和配置作为私密文件单独备份。脚本核验发布证书后才更新 `install/`。需要用自己的密钥测试 release 构建时，使用 `--release --output build/android-local`。[Android 构建脚本](../apps/android/build.py)

从 0.3.0 起，正式 Android 包名为 `io.github.ricardomin.flashlink`，证书 SHA-256 为 `AED857ABE3A382A0D61111BC9F69DF5EDCFF7EE1F73027A28D773816C52F6BBF`。旧测试版 `dev.flashlink.demo.debug` 与正式版可同时安装。首次使用正式版时，请重新配对 Windows 主机并设置播放偏好。以后的正式版沿用同一包名和密钥，并递增 `versionCode`，可直接覆盖升级。

在 OPPO 办理侧载应用身份验证时，从登录后的「应用分发 → 应用管理 → 应用验证 → 新增验证」下载平台提供的 APK 空包。在上面配置过签名环境的终端执行 `python apps/android/build.py --sign-verification-apk <空包路径>`。脚本会在空包旁写出 `原文件名-signed.apk` 并核对正式证书。把这个签过的空包上传到同一页面，核对 FlashLink 的包名和证书后提交。[OPPO 开发者身份验证操作指南](https://open.oppomobile.com/documentation/page/info?id=13895)
