# FlashLink 原生引擎接入与验证

[迁移任务 #134](https://github.com/RicardoMin/FlashLink/issues/134) 涵盖主机、客户端公共核心和 Android 播放器。三处都是仓内可编辑源码。修改引擎后重新构建对应产品，发布包和旧版本安装目录不能作为开发输入。独立依赖仍使用各自的版本锁与许可。

## 从哪里改

| 组件 | 产品构建入口 | 接入与回归 |
| --- | --- | --- |
| [客户端公共核心](client-core/README.md) · [#135](https://github.com/RicardoMin/FlashLink/pull/135) | [Android NDK](client-core/Android.mk)、[Windows 播放器](../tools/win-player/CMakeLists.txt) 和 [Apple 播放器](apple-player/README.md) | 共用建流、控制回执、收包、纠错与重排。改公共头文件后重编各端 |
| [Android 播放器](android-player/README.md) · [#153](https://github.com/RicardoMin/FlashLink/pull/153) | [APK 构建入口](../apps/android/build.py) | Java、JNI、硬解、音频与输入在同一应用模块。包名、签名与用户配置留在产品层 |
| [主机引擎](host/README.md) · [#155](https://github.com/RicardoMin/FlashLink/pull/155) | [Windows](../crates/host-windows/build-engine.sh) · [#158](https://github.com/RicardoMin/FlashLink/pull/158) 和 [macOS](../crates/host-macos/build-engine.sh) · [#161](https://github.com/RicardoMin/FlashLink/pull/161) | 共用媒体代码，平台特有的显示、采集、编码与服务各自验证。会话和设备授权仍由 Rust 管理 |
| [Windows 运行包](../crates/host-windows/runtime_assets.py) · [#165](https://github.com/RicardoMin/FlashLink/pull/165) | [整包构建](../crates/host-windows/bundle.py) | 单文件、便携版与服务共享受控输入。保留旧路径和升级兼容入口。机器级服务可用时无需读取本地安装包，单文件版在需要安装时能恢复损坏的 MSI |

[Apple 播放器 #151](https://github.com/RicardoMin/FlashLink/pull/151) 也接入了公共核心。Apple 构建在 macOS 上运行相同的队列和音频测试，iOS 设备与模拟器验证编译。平台能力继续由 [#147](https://github.com/RicardoMin/FlashLink/issues/147) 跟踪。

主机目录内保留特定版本的协议头、RTSP 组件和纠错库，范围见[主机来源记录](host/UPSTREAM.md)。主机和客户端使用的纠错库接口有差异，互通测试通过交换校验分片验证。更新上游时，按三个目录的 `UPSTREAM.md` 核对固定版本、版权与本地差异，将引入和行为变化分开提交。

## 开发验证

在仓库根目录，按[公共核心说明](client-core/README.md)准备 Linux 编译器、CMake 与 OpenSSL 开发包，执行以下命令。前一组覆盖控制回执、加密 RTSP 和音频、首帧超时、断线及视频队列，后一组覆盖主客端协议和管理接口。

```sh
cmake -S engines/client-core/tests -B target/client-core-tests -DCMAKE_BUILD_TYPE=Release
cmake --build target/client-core-tests --parallel 4
ctest --test-dir target/client-core-tests --output-on-failure
cmake -S engines/host/tests/flashlink -B target/host-wire -DCMAKE_BUILD_TYPE=Release
cmake --build target/host-wire --parallel 4
ctest --test-dir target/host-wire --output-on-failure
```

[开发检查](../.github/workflows/development.yml) 还会在 32 MiB JVM 堆上模拟长驻解码线程，验证 JNI 数组扩容、分配失败恢复和会话清理。修改源码后重复原命令，核对产物确实更新，随后确认无改动时可复用编译结果。打包和平台能力分别由 [Android APK](../.github/workflows/android-apk.yml)、[Windows 整包](../.github/workflows/windows-host.yml) 和 [Windows / macOS 原生构建](../.github/workflows/host-engine.yml) 验证。

### 视频包队列复测

运行 `target/client-core-tests/test-video_queue --bench`。每种顺序回放 20,000 个块，每块 128 个包、每包 1,024 字节数据和 16 字节 RTP 头。复用预分配的包，调用真实的接收队列，检查输出顺序与载荷标记。独立的功能测试覆盖实际 Reed–Solomon 修复、16 位序号回绕、跨块拼接、重复包、丢帧和无效块边界。

在同一台 Core Ultra 9 275HX 上用 WSL Ubuntu、GCC 15.2、Release 构建。基线取 `4f5ad79`，只复制新版的 `tests/test_video_queue.c` 与 `tests/CMakeLists.txt` 供基线编译。两版固定到同一逻辑 CPU，每轮交换先后顺序。下表是 9 轮每块平均 CPU 耗时的中位数，单位为微秒。

| 到达顺序 | 迁入后基线 | 本次优化 |
| --- | ---: | ---: |
| 顺序 | 1.4130 | 1.1450 |
| 仅交换第 5、6 个包 | 8.5189 | 1.4548 |
| 按步长 17 置换 | 13.0965 | 1.7621 |
| 完全倒序 | 17.6008 | 1.4771 |

顺序块直接拼接链表。恢复的数据片通过整批检查后才入队，发现无效片时继续等待这个块的原始数据。第一次出现缺口时才建立分片索引，后续查重、定位和重排都无需反复扫描整条链表。每个视频队列预留 1,024 个指针，64 位进程占 8 KiB。以上用例隔离了队列处理成本，没有计入网络等待、纠错计算、硬件解码或显示时间。

## 发行前实机验证

用同一套设备、驱动、编码器、分辨率和网络配置对照上一发行版，记录首帧、渲染帧率、控制回执、音频欠载与资源占用。覆盖已配对连接、首次配对、撤销、输入、实时调参、断线重连及升级后保留数据。Windows 另测服务安装、修复和卸载，macOS 另测权限与采集，Android 另测同签名覆盖安装和硬解恢复。测试入口见[使用文档](../docs/usage.md)。实际画质与交互跟踪 [#98](https://github.com/RicardoMin/FlashLink/issues/98)，跨网链路跟踪 [#120](https://github.com/RicardoMin/FlashLink/issues/120)。
