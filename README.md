# Cat Cursor v0.5.0 (Rust / Windows)

极轻量纯原生 Rust 实现的 Windows 桌面小猫光标伴侣，**1:1 复刻 [cat-cursor-xi.vercel.app](https://cat-cursor-xi.vercel.app/)** 的 3D 椭球 SDF 光滑轮廓渲染、全部 16 套生物力学动画、物理追随控制器与多通道交互音效：单文件 **~1.0 MB** `.exe`、零外部 DLL 依赖、60~120Hz 高刷亚像素渲染（单帧渲染 **~1.7 ms**）、透明置顶且完全鼠标穿透。

![Cat Cursor 黑猫与橘猫 3D SDF 渲染、全 16 套动作与骨架多帧预览](docs/preview_sheet.png)

## 直接下载体验（Windows 64 位）

- 👉 **推荐打包下载：[下载源码+程序压缩包 `main.zip`](https://github.com/misakayyds/cat-cursor/archive/refs/heads/main.zip)**（解压后进入 `dist/` 双击 `cat-cursor.exe` 即可）
- 👉 **直链下载：[`dist/cat-cursor.exe`](dist/cat-cursor.exe)**
- 首次运行未签名 `.exe` 若弹出 Windows SmartScreen 提示，点击「更多信息 → 仍要运行」即可。

## v0.5.0 修复与新特性

- **修复全屏隐藏不生效问题（[`src/presence.rs`](src/presence.rs) / [`src/platform/windows.rs`](src/platform/windows.rs)）**：
  - 彻底解决 `v0.4.0` 仅检测传统独占 D3D 全屏导致现代无边框全屏游戏（DX12/Vulkan/FPS/3D 游戏）、默认中心锁定鼠标的游戏，以及 Chrome/Edge/PotPlayer/VLC/MPV 等全屏视频无法触发的问题。
  - 综合 DWM 可见窗口边界与显示器工作区/样式判断、独占 D3D 状态、`GetCursorInfo` 指针隐藏（含全透明自定义 `HCURSOR` 识别）、`ClipCursor` 窄框/窗口锁定及 `WM_INPUT` 原始有符号位移与逐帧中心回拉检测；同时精准规避“键入时隐藏指针”、屏幕边缘顶推、加载单帧闪烁、普通最大化窗口（含任务栏自动隐藏与多显示器无任务栏副屏）及桌面摇晃误触发。
- **全屏随机路线跑出屏幕 & 指针恢复跑回指针（[`src/controller.rs`](src/controller.rs)）**：
  - 进入全屏视频、全屏游戏或指针被锁定/隐藏的中心鼠标游戏时，小猫立即恢复系统指针，并沿随机生成的三次贝塞尔曲线（大弧线绕跑 / S 形蛇皮跑 / 朝向转折斜刺）疾跑出屏幕外物理边缘，完全离开屏幕后自动隐藏窗口并降低后台占用；若小猫原本在打盹还会先轻跳惊醒再跑出。
  - 当游戏内呼出菜单/按 Alt 解锁指针、全屏视频晃动鼠标恢复指针，或退出全屏/切回桌面时，小猫会从屏外边缘重新奔跑入屏并动态追踪实时指针跑回指针身旁；中途状态反转可无缝掉头无瞬移。
  - 支持多显示器外边缘检测，避免在副屏中间凭空消失。

## v0.4.0 重点升级（1:1 复刻原版引擎）

- **3D 椭球协方差投影 + 2D 胶囊 SDF + Marching Squares 渲染引擎（[`src/render.rs`](src/render.rs)）**：
  - 彻底替代旧版圆球与线段拼接：将躯干、四肢、12 节长尾、头骨及雕塑感猫耳以 3D 椭球解析投影（22° 仰角），在 48 方向支撑函数上求解精确 2D 胶囊 SDF，经多项式 smooth-min 融合、高斯平滑与耳尖锐化保护后，通过 Marching Squares 与二次贝塞尔拟合输出无缝有机轮廓。
  - **贴纸描边与真实 3D 深度边缘高光（Rim Light）**：精确复刻原版 `#F6F6F3` 柔和贴纸白边、多层次地面投影软阴影，以及基于解析 3D 深度差计算的 `#414141` / `#B4520F` 前后遮挡轮廓边缘光。
  - **3D 头骨曲面贴花**：眼睛（含眨眼、开心弯眼、眩晕 2.15 圈螺旋眼、视线追踪与橙猫瞳孔）、张嘴+舌头+双尖牙，以及直接贴合额头曲面的 8 辐条加载动画（Loading Spinner）。
  - **支持双毛色（黑猫 & 橘猫）**：托盘菜单一键切换 `黑猫 (Black cat)` 与 `橘猫 (Orange striped cat)`（含 3D 曲面投影虎斑条纹、额头“M”字纹、四肢环纹与尾尖深色斑纹，以及匹配不同音高的喵叫）。
- **1:1 全 16 套 PCHIP 关键帧与物理动作库（[`src/clips.rs`](src/clips.rs) / [`src/rig.rs`](src/rig.rs)）**：
  - 完整复刻 `Idle`、`Walk`、`Run`、`Sit`、`Loading`、`LieDown`、`Sleep`、`Wake`（含深度伸懒腰与甩头）、`PawLeft`、`PawRight`、`PawBoth`、`Purr360`（360° 踩步蹭蹭转圈 + 呼噜波纹 + 爱心）、`SpinFall`（3 圈眩晕急转 + 踉跄侧翻踢腿 + 5 颗 3D 环绕星）、`Stretch`、`Meow`（手绘抖动漫画气泡 `MEOW!` / `MEOW`）与 `Roll`。
  - 全 16 套动作 3D 骨骼关键点与原版实测最大误差 `< 0.0005`。
- **原版物理追随与脚步锁定控制器（[`src/controller.rs`](src/controller.rs)）**：
  - 2.5D 透视地面空间子步进牵引追随、远距冲刺（Dash）、鼠标逼近时自然退让与侧移、防翻转滞回转向。
  - 步幅锁定步频与步态相位匹配、原地转身自动碎步落脚 IK、五次 Hermite（C2 速度连续）状态过渡混合、二阶加速度与转向惯性跟随、连续点击衔接与拍爪定点瞄准。
  - 双阈值摇晃识别（轻缓来回摇晃触发 `Purr360`，快速剧烈摇晃触发 `SpinFall`）、滚轮连续无抽搐前滚翻、全局左键拖拽自动进入 `Stretch` 抱拽姿势、系统音量增大/减小分别触发大声 `MEOW!` 与轻声 `MEOW`。
  - 支持多显示器虚拟桌面负坐标区域。
- **Win32 `waveOut` 多通道混音音效引擎（[`src/sound.rs`](src/sound.rs)）**：
  - 零外部依赖多声道实时混音，支持拍爪 `pat`/`pats`、多音色共振峰喵叫 `meow1~4` / `mew1~2`、拖拽 `rub`/`drop`、摔倒 `fall`，以及平滑淡入淡出的 `purr`、`roll`、`sleep` 循环音效。

## 使用方法

1. 双击运行 `cat-cursor.exe`（无命令行黑框，自动常驻右下角系统托盘）。
2. 左键或右键点击托盘黑猫图标，可切换黑猫/橘猫毛色、指针配合模式、缩放大小、波纹/音效/`Show Bones` 3D 骨架、演示全部动作或开机自启。
3. 全局快捷键 **`Ctrl + Alt + P`** 一键暂停 / 恢复（暂停或退出时自动还原系统指针）。
4. 配置文件自动保存在 `%APPDATA%\cat-cursor\config.ini`。

## 自行编译与测试

```bash
# 运行包含 1:1 原版骨骼/轨迹对齐与渲染耗时检测在内的完整测试套件
cargo test --release

# Windows 原生编译（MSVC 或 MinGW-w64）
cargo build --release

# 渲染黑猫 + 橘猫多动作预览图
cargo run --release -- --preview docs/preview_sheet.png
```
