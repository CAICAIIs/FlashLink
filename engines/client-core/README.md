# FlashLink 客户端公共核心

Android、Windows 和 [Apple 播放器](../apple-player/README.md)都从本目录编译 `flashlink-client-core`。修改公共协议时直接编辑 `src/`，重新编译两个客户端。Android 的 JNI 和 Windows 的播放器回调共用 [Limelight.h](src/Limelight.h)，回调结构变化后不能混用旧头文件或旧二进制。

| 改动 | 入口 | 注意事项 |
|---|---|---|
| 实时码率、帧率、分辨率和光标控制 | [ControlStream.c](src/ControlStream.c) | 注册的可选回调只处理已启用加密控制通道的扩展回执。回执用请求编号关联 |
| 媒体端口偏移、加密 RTSP 和音频配置 | [RtspConnection.c](src/RtspConnection.c) | 偏移默认为零。Windows 播放器在建连前传入本次桥接偏移 |
| 视频接收与纠错 | [RtpVideoQueue.c](src/RtpVideoQueue.c)、[reedsolomon](reedsolomon/) | 保留接收、重组与解码之间的边界 |
| 首帧与连接中断 | [VideoStream.c](src/VideoStream.c)、[Connection.c](src/Connection.c) | 从视频接收循环开始等待完整关键帧，10 秒内未收到视频包返回 `-100`，有包无完整帧返回 `-101`。终止回调内可用 `LiWasControlStreamLost()` 判断是否为控制链路意外中断 |
| 传输依赖 | [enet](enet/) | 固定版本与公共核心配套，更新前查阅[来源记录](UPSTREAM.md) |

## 本地验证

从仓库根目录运行。Linux 原生测试需要 CMake、C/C++ 编译器和 OpenSSL 开发包，使用本地数据验证控制回执、未注册回调、端口偏移、加密 RTSP、控制通道中断和首帧超时。

```sh
cmake -S engines/client-core/tests -B target/client-core-tests -DCMAKE_BUILD_TYPE=Release
cmake --build target/client-core-tests --parallel 4
ctest --test-dir target/client-core-tests --output-on-failure
```

Windows 播放器使用 Mbed TLS。下面的 PowerShell 命令适用于 Visual Studio x64 生成器。`test_audio` 使用固定密文验证连续音频包的解密、去填充和解码回调，不需要音频设备。最后一步需要 Python 的 `cryptography` 包，它通过本机模拟主机检查加密握手。

```powershell
cmake -S tools/win-player -B target/win-player-build -A x64 -DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded
cmake --build target/win-player-build --config Release --target flashlink-player test_audio test_video_queue --parallel 4
./target/win-player-build/Release/test_audio.exe
./target/win-player-build/Release/test_video_queue.exe
python tools/win-player/test_encrypted_rtsp.py target/win-player-build/Release/flashlink-player.exe
```

Android 按[项目构建说明](../../docs/usage.md#从源码构建)准备开发环境后运行 `python apps/android/build.py --output build/android-test`。构建脚本将公共核心路径交给 [NDK](Android.mk)，静态库链接进 `libmoonlight-core.so`。[Android 播放器](../android-player/README.md)直接编译仓内源码。修改核心后重新执行同一条构建命令即可。

## 同步上游

[UPSTREAM.md](UPSTREAM.md) 记录导入版本及随包来源。用固定提交比较协议实现和配套 ENet 的变化，单独提交需要引入的修改，保留原始版权声明。检查 [Android 许可打包](../../apps/android/build.py) 和 [Windows 许可打包](../../crates/host-windows/bundle.py)，然后运行上面的测试。真实串流还需验证控制端与主机的能力协商、音视频、输入和断线恢复。
