# Cat Cursor (Rust / Windows)

极轻量纯原生 Rust 编写的 Windows 桌面小猫光标伴侣：单文件 **~1.05 MB** `.exe`、零外部 DLL 依赖、60~120Hz 高刷亚像素渲染（单帧约 **1.5 ms**）、透明置顶且完全鼠标穿透，内置黑猫 / 橘猫双毛色、16 套生物力学动作、多声道音效与全屏智能退场。

> [!IMPORTANT]
> **致谢与支持原版（Support the Original Creator）**
>
> 本项目的视觉设计、动作创意与交互灵感均源自 [@bitan_builds](https://x.com/bitan_builds) 创作的惊艳作品 **Cat Cursor**（[在线体验 Demo](https://cat-cursor-xi.vercel.app/)）。本仓库仅为非商业、开源学习的 Windows 原生 Rust 复刻实现（仅复现网页公开演示中的黑猫/橘猫交互，音效为独立合成，不包含官方正式版的独占宠物与素材）。
>
> 如果你喜欢这只桌面小猫，**强烈推荐支持原作者的官方正版应用**：
> - 🌟 **官方主页与正版下载**：[https://www.catcursor.space/](https://www.catcursor.space/)（包含更多宠物/皮肤、原版音效与持续官方更新）
> - 🐦 **关注原作者 X (Twitter)**：[@bitan_builds](https://x.com/bitan_builds)
> - 🎮 **官方网页互动 Demo**：[https://cat-cursor-xi.vercel.app/](https://cat-cursor-xi.vercel.app/)

![Cat Cursor 黑猫与橘猫 3D SDF 渲染、全 16 套动作与骨架多帧预览](docs/preview_sheet.png)

## 直接下载体验（Windows 64 位）

- 👉 **推荐：前往 [GitHub Releases 最新版](https://github.com/misakayyds/cat-cursor/releases/latest)**，在 Assets 中直接下载 `cat-cursor.exe`
- 👉 **仓库直链**：[`dist/cat-cursor.exe`](dist/cat-cursor.exe)（或下载 [源码+程序压缩包 `main.zip`](https://github.com/misakayyds/cat-cursor/archive/refs/heads/main.zip) 解压后进入 `dist/` 运行）
- 首次运行未签名 `.exe` 若弹出 Windows SmartScreen 提示，点击「更多信息 → 仍要运行」即可。

## 交互与特性一览

| 触发方式 / 场景 | 小猫表现 |
| --- | --- |
| **移动 / 远距甩动鼠标** | 2.5D 透视地面牵引追随，自动切换散步 / 疾跑 / 远距冲刺，鼠标逼近时自然退让与侧移 |
| **左键 / 右键 / 中键点击** | 左爪 / 右爪 / 双爪齐拍定点瞄准 + 连续点击同帧衔接 + 地面波纹与拍爪音效 |
| **左键按住拖拽** | 自动进入 `Stretch` 抱拽伸展姿势并伴随轻柔拖拽/松手音效 |
| **鼠标滚轮 / 精密触控板** | 连续无抽搐 3D 前滚翻（支持普通滚轮、第三方平滑滚轮与笔记本双指滚动），停滚后顺滑落地 |
| **轻晃 / 猛晃鼠标** | 轻缓来回摇晃触发 `Purr360` 360° 蹭蹭转圈 + 呼噜爱心；快速剧烈摇晃触发 `SpinFall` 晕倒踢腿 + 环绕星星 |
| **调节系统音量** | 音量增大触发大声 `MEOW!` 手绘漫画气泡，音量减小/静音触发轻声 `MEOW` |
| **系统指针忙碌** | 检测到等待/后台忙碌指针时自动坐定并在额头曲面浮现 8 辐条加载圈 |
| **静置不动** | 依次自然过渡：站立 → 端坐 → 趴下 → 熟睡打呼（`Zzz`），轻动鼠标伸懒腰醒来 |
| **全屏游戏 / 全屏视频 / 中心鼠标游戏** | 自动还原系统原指针，小猫沿随机三次贝塞尔曲线跑出屏幕外边缘后隐藏；当视频晃动鼠标、游戏按 `Alt`/`Esc` 呼出菜单或退出全屏恢复指针时，小猫自动从屏外跑回指针身旁 |

## 版本核心技术亮点

### v0.5.0 — 全屏与中心鼠标游戏智能退场 / 返场
- **全场景全屏与指针捕获检测（[`src/presence.rs`](src/presence.rs) / [`src/platform/windows.rs`](src/platform/windows.rs)）**：综合 DWM 可见窗口边界、显示器工作区/边框样式、独占 D3D 状态、`GetCursorInfo` 指针隐藏（含全透明自定义 `HCURSOR` 识别）、`ClipCursor` 锁定与 `WM_INPUT` 原始位移逐帧回拉判定，全面覆盖无边框全屏游戏（DX12/Vulkan/UE/Unity）、中心锁定鼠标游戏与浏览器/播放器全屏视频；精准规避“键入时隐藏指针”、屏幕边缘顶推、单帧加载闪烁、普通最大化窗口及桌面摇晃误触发。
- **随机路线跑出与动态跑回（[`src/controller.rs`](src/controller.rs)）**：支持大弧绕跑、S 形蛇皮跑、朝向转折斜刺等随机三次贝塞尔逃离路线，并针对多显示器探测物理外边缘，避免在副屏中间凭空消失；指针恢复时实时追踪目标平滑跑回，中途状态反转可无缝掉头。

### v0.4.0 — 原生 Rust 3D-SDF 渲染、全 16 套动作与多声道音效
- **3D 椭球协方差投影 + 2D 胶囊 SDF + Marching Squares（[`src/render.rs`](src/render.rs) / [`src/rig.rs`](src/rig.rs)）**：22° 仰角解析投影躯干、四肢、12 节长尾、头骨与雕塑感猫耳，经 smooth-min 融合与二次贝塞尔拟合输出有机轮廓；支持贴纸白边、多层次软阴影、真实 3D 深度边缘高光（Rim Light）、曲面贴花（眼睛/嘴巴/额头加载圈）以及 **黑猫 / 橘猫（3D 曲面虎斑条纹）** 双毛色切换。
- **16 套生物力学动作与物理控制器（[`src/pose.rs`](src/pose.rs) / [`src/clips.rs`](src/clips.rs) / [`src/controller.rs`](src/controller.rs)）**：完整包含 `Idle`、`Walk`、`Run`、`Sit`、`Loading`、`LieDown`、`Sleep`、`Wake`、`PawLeft`、`PawRight`、`PawBoth`、`Purr360`、`SpinFall`、`Stretch`、`Meow`、`Roll`，配合脚步地面锁定 IK、C2 五次 Hermite 过渡与二阶惯性跟随。
- **Win32 `waveOut` 多声道混音（[`src/sound.rs`](src/sound.rs)）**：零外部依赖原创 DSP 实时混音，支持 14 种交互与无缝循环音效、冷却限流及音频设备热插拔自动恢复。
- **桌面级健壮性**：支持每显示器 PerMonitorV2 高 DPI 适配、多显示器负坐标、独立光标小圆点分层窗口（纯小猫模式不裁切）、Explorer 重启自动恢复托盘图标与单实例防重复运行。

## 使用与配置

1. 双击运行 `cat-cursor.exe`（无命令行黑框，自动常驻右下角系统托盘）。
2. 左键或右键点击托盘小猫图标，可设置：
   - **小猫毛色**：黑猫 / 橘猫
   - **鼠标指针配合**：极简小黑点协同（推荐）/ 纯小猫模式（隐藏主箭头）/ 保留系统原箭头
   - **缩放大小**：`0.75x` / `1.0x` / `1.35x` / `1.75x`
   - **开关项**：点击波纹、喵叫与音效、全屏自动跑出隐藏、`Show Bones` 3D 骨架、**开机自启动**
   - **全部动作演示**：一键预览任意动作
3. **开机自启动提示**：建议先将 `cat-cursor.exe` 放到固定目录后再勾选「开机自启动」（写入当前用户注册表 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`，无需管理员权限，取消勾选即移除）。
4. **全局快捷键**：按 **`Ctrl + Alt + P`** 一键暂停 / 恢复（暂停、全屏、打开菜单或退出时自动还原系统默认指针）。
5. **配置文件**：自动保存在 `%APPDATA%\cat-cursor\config.ini`。

## 自行编译与测试

```bash
# 运行全部 31 项单元与 Win32 测试（含 1:1 骨骼/轨迹校验与渲染性能检测）
cargo test --release

# 严格代码检查
cargo clippy --all-targets -- -D warnings

# Windows 原生编译（MSVC 或 MinGW-w64）
cargo build --release

# 生成黑猫 + 橘猫 25 格多动作预览图
cargo run --release -- --preview docs/preview_sheet.png
```

## 开源许可与版权说明

- 本仓库中的 Rust 源代码基于 **MIT License** 开源，仅供个人学习与非商业交流使用。
- 本项目与官方 **Cat Cursor** 及其作者 [@bitan_builds](https://x.com/bitan_builds) 无隶属或商业合作关系；如原作者认为本仓库存在任何不妥之处，请通过 Issue 联系，我们将第一时间配合调整或下架。
- 再次欢迎大家前往 [catcursor.space](https://www.catcursor.space/) 支持原版正版应用！
