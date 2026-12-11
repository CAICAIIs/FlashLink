# FlashLink 品牌图标规范

对应 issue #64 定稿方案：**粉蓝交错双折角闪电**。

## 设计概念

一粉一蓝两段极简圆角折角（180° 中心对称），分别向下与向上交错探入对方折角内侧，在视觉上自然拼合为一道闪电：

- **两段折角**：呼应局域网两端设备（PC 与平板/手机）跨屏直连；
- **交错勾合**：表达 *Link* 的连接与咬合关系；
- **整体轮廓**：一眼可读为 *Flash* 闪电，在 16px 极小尺寸与单色场景下依然清晰。

## 几何与配色规范

| 项目 | 数值 |
| --- | --- |
| 标准画布 | `1024×1024`，中心 `(512, 512)` |
| 粉色折角路径 | `M 568 166 L 242 594 L 522 594` |
| 蓝色折角路径 | `M 502 430 L 782 430 L 456 858` |
| 端点与转角 | `stroke-linecap="round"`，`stroke-linejoin="round"` |
| 标准线宽 | `92`（主图标 / Adaptive 前景 / 应用内品牌标） |
| 小尺寸光学加粗 | `106`（`16–32px` 图标底板版），`110`（`16–32px` 透明托盘版，缩放 `1.08`） |
| 底板（极淡粉蓝微光） | `#FFF9FC → #F6FAFF`（左上到右下），圆角 `246`，描边 `rgba(130, 145, 190, 0.14)` |
| 粉色折角渐变 | `#FAACC9 → #E0669A` |
| 蓝色折角渐变 | `#90C2F9 → #4A8BE0` |

## 主源文件清单

- `flashlink-tile.svg` — 主图标（极淡粉蓝微光圆角底板 + 粉蓝折角）
- `flashlink-tile-small.svg` — 小尺寸光学加粗主图标（用于 `16 / 20 / 24 / 32px` `.ico` 帧）
- `flashlink-glyph-color.svg` — 透明底彩色粉蓝字形
- `flashlink-glyph-tray.svg` — Windows 系统托盘彩色粉蓝字形（透明底、小尺寸加粗）
- `flashlink-glyph-mono.svg` — 单色 `currentColor` 字形（用于串流悬浮球、Android 13+ 主题单色图标等）
- `flashlink-adaptive-foreground.svg` — Android Adaptive Icon 前景层（缩放 `70%` 落入安全区）
- `flashlink-adaptive-background.svg` — Android Adaptive Icon 满铺背景层

## 各端落地规则

- **Android 桌面图标**：`apps/android/src/main/res/` 下直接维护 `@mipmap/fl_launcher` 矢量 Adaptive Icon（`fl_launcher_foreground.xml` / `fl_launcher_background.xml` / `fl_launcher_monochrome.xml`）及 `mipmap-mdpi` 至 `xxxhdpi` 的 `fl_launcher.png` 光栅回退图。
- **Android TV banner**：`apps/android/src/main/res/drawable-xhdpi/fl_banner.png`（`320×180`，极淡粉蓝微光底板 + 彩色粉蓝字形 + IBM Plex Sans SC SemiBold 字标），供补丁后 Manifest 的 `android:banner` 使用。
- **Windows EXE 与控制面板**：`crates/host-windows/assets/app_icon.ico` 与 `apps/flashlink_host/windows/runner/resources/app_icon.ico` 均包含 `16 / 20 / 24 / 32 / 48 / 64 / 128 / 256px` 多分辨率帧（`<= 32px` 使用小尺寸光学加粗版）。
- **Windows 系统托盘**：`crates/host-windows/assets/tray_icon.ico` 使用透明底彩色粉蓝字形（含 `16 / 20 / 24 / 32 / 48px` 多 DPI 帧），由 `crates/host-windows/build.rs` 嵌入资源 ID `2` 并在 `desktop_menu.rs` 按系统托盘 DPI 精准加载。
- **应用内展示**：
  - Android 串流悬浮球（`fl_bolt.xml`）：单色 H1 字形，随用户选择的主题色着色；
  - Android 连接与重连过渡页（`FlashLinkConnectionScreen.mark`）：极淡粉蓝微光底板 + 彩色粉蓝字形（`fl_brand_mark.xml`）；
  - Flutter Android 客户端与 Windows 控制面板（`FlBrandMark`）：极淡粉蓝微光底板 + 彩色粉蓝矢量自绘。

## 重新生成二进制图标资源

Windows 环境下可运行：

```powershell
powershell -ExecutionPolicy Bypass -File design/icon/generate_icons.ps1
```
