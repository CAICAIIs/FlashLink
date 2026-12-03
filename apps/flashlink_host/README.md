# FlashLink Host UI

FlashLink 的 Windows 桌面控制面板。Flutter 客户端通过本机回环 NDJSON
协议（协议版本 1）与 `flashlink-host` 通信，并与移动端共用粉蓝设计系统。

## 与主机的连接

主程序启动界面时会注入两个环境变量：

| 变量 | 说明 |
| --- | --- |
| `FLASHLINK_UI_PORT` | 本机回环监听端口 |
| `FLASHLINK_UI_TOKEN` | 48 位十六进制一次性密钥 |

界面在 10 秒内连接 `127.0.0.1:<port>`，首帧发送 `hello`。没有环境变量时
会进入离线预览界面，方便单独调试 UI。

关闭窗口不会退出进程：原生 runner 将窗口隐藏到托盘，并通过
`flashlink/window` 的 `visibilityChanged` 通知 Dart 层；主机发送 `quit`
时界面才真正退出。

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
主机首次启动时在当前用户的 `%LOCALAPPDATA%\FlashLink\UI` 按资源摘要解压控制面板，
后续直接复用。开发时也可通过 `FLASHLINK_HOST_UI_EXE` 指定界面程序。
