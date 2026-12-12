# FlashLink Host UI

FlashLink 的 Windows 桌面控制面板。Flutter 客户端通过本机回环 NDJSON
协议（协议版本 1）与 `flashlink-host` 通信，并与移动端共用粉蓝设计系统。

## 与主机的连接

主程序通过环境变量提供连接信息，并区分主机窗口和安装向导。

| 变量 | 说明 |
| --- | --- |
| `FLASHLINK_UI_PORT` | 本机回环监听端口 |
| `FLASHLINK_UI_TOKEN` | 48 位十六进制一次性密钥 |
| `FLASHLINK_SETUP` | 值为 `1` 时进入安装、修复或卸载向导 |
| `FLASHLINK_DATA_ROOT` | 已安装主机保存用户数据的根目录 |
| `FLASHLINK_TRAY` | 值为 `1` 时启动后收起到托盘 |

界面在 10 秒内连接 `127.0.0.1:<port>`，首帧发送 `hello`。没有环境变量时
会进入离线预览界面，方便单独调试 UI。

关闭主机窗口时，原生 runner 将窗口隐藏到托盘，并通过
`flashlink/window` 的 `visibilityChanged` 通知 Dart 层。主机发送 `quit`
时界面退出。安装向导有独立窗口，在配置页关闭即可取消，无需管理员授权。

## 开发

```bash
flutter pub get
flutter analyze
flutter test
flutter build windows --release
```

构建产物位于：

```
build/windows/x64/runner/Release/
├── flashlink_host.exe
├── flutter_windows.dll
└── data/            # flutter_assets、app.so、icudtl.dat
```

打包脚本 `crates/host-windows/bundle.py` 将上述目录压缩并嵌入两种下载包共用的 FlashLink.exe。默认读取
`build/windows/x64/runner/Release`，也可以显式指定：

```powershell
python crates/host-windows/bundle.py --engine-dir target/sunshine/engine `
  --sunshine-zip target/sunshine/upstream.zip --sunshine-license target/sunshine/engine/Sunshine-LICENSE `
  --ui-dir apps/flashlink_host/build/windows/x64/runner/Release
```

打包会检查主程序、Flutter 引擎、AOT 代码、资源清单、ICU 数据与 VC++ 运行库。
单文件安装向导在 `%TEMP%\FlashLink-setup-<随机值>\UI` 中运行。安装后的控制面板
按资源摘要解压到所选目录下的 `UI`，后续直接复用。便携 ZIP 仍使用
`%LOCALAPPDATA%\FlashLink\UI`。开发时可通过 `FLASHLINK_HOST_UI_EXE` 指定主机界面程序，
或用 `--sunshine <路径>` 指定引擎并跳过单文件安装向导。
