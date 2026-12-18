# FlashLink Android 播放器

本目录保存 Android 播放器源码。仓库根目录的 [构建入口](../../apps/android/build.py) 把产品层和播放器放在同一个 Gradle 应用模块里编译。播放器基于 Moonlight Android v12.1，来源和第三方依赖见 [UPSTREAM.md](UPSTREAM.md)。

## 开发入口

| 需要修改的行为 | 对应代码 |
| --- | --- |
| Flutter 界面和设备操作 | [apps/flashlink](../../apps/flashlink)、[Android 产品接入](../../apps/android/src/main/java/com/limelight) |
| 会话与设备状态 | [Rust 客户端](../../crates/client)、[Android 会话入口](../../apps/android/src/main/java/com/limelight/FlashLinkSessionActivity.java) |
| 播放器生命周期、手势与画质 | [Game.java](app/src/main/java/com/limelight/Game.java)、[FlashLinkGame.java](../../apps/android/src/main/java/com/limelight/FlashLinkGame.java) |
| 硬解、帧调度和音频输出 | [MediaCodecDecoderRenderer](app/src/main/java/com/limelight/binding/video/MediaCodecDecoderRenderer.java)、[AndroidAudioRenderer](app/src/main/java/com/limelight/binding/audio/AndroidAudioRenderer.java) |
| JNI 与媒体协议 | [MoonBridge.java](app/src/main/java/com/limelight/nvstream/jni/MoonBridge.java)、[JNI 绑定](app/src/main/jni/moonlight-core)、[公共 C 核心](../client-core) |

`FlashLinkGame` 继承 `Game`，后者也会读取产品层的画质与输入设置。Gradle 使用两个代码和资源目录保留这些关系。保持 Java 包名和 JNI 入口稳定。新平台可以链接同一份公共 C 核心，独立提供解码、渲染和输入回调。设备身份、授权和网络选路的跨平台逻辑由 Rust 层演进，音视频帧留在原生管线。

均衡帧同步使用 [双槽队列](app/src/main/java/com/limelight/binding/video/OutputFrameQueue.java)。解码线程把缓冲区索引和当时的画面尺寸一起入队。队满时丢弃最旧的帧，显示线程按刷新时机取帧。两个线程均在锁外释放 MediaCodec 缓冲区。解码器重置时丢弃已失效的索引。其他帧同步模式保留现有策略。

## 构建和验证

按[构建说明](../../docs/usage.md#android-控制端)准备开发环境，在仓库根目录执行。

```sh
python3 test/check_engine_patches.py android
python3 -m unittest discover -s apps/android -p test_build.py
python3 apps/android/build.py --output build/android-test
python3 apps/android/build.py --abi x86_64 --output build/android-test
```

只检查播放器依赖和准备资源可加 `--prepare-only`。生成的配置、许可、动态库、Gradle 和 NDK 输出位于指定目录的 `player/<ABI>/<debug 或 release>/` 下。Flutter AAR 使用 Flutter 模块的标准构建目录，在同一工作树中顺序构建两个 ABI。常规修改 Java、资源、JNI 或公共核心后，重复原命令即可增量编译。正式包沿用[外部签名流程](../../docs/usage.md#android-控制端)。

PR 检查覆盖 JVM、打包输入、品牌资源、设备凭据备份规则和原生构建。真机回归用已配对设备验证首次出画、自动码率、实时分辨率切换、声音、触控、手柄和断线重连。均衡模式另测高帧率串流、低刷新率屏幕与解码器恢复。正式升级验收需同签名覆盖安装并检查授权保留及撤销。

## 同步上游

对照 [来源记录](UPSTREAM.md) 的固定提交，分别审阅 Android 播放器与公共核心的改动。把需要的修复直接提交到本目录，保留版权说明。更新 Opus 或 OpenSSL 时，同时检查两个 ABI 的静态库、头文件、许可和 [SHA-256 清单](prebuilt.json)。在干净工作树中验证构建，确保不依赖本地修改过的第三方检出目录。
