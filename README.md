# Lumen Bar Native

一个用纯 Rust 写的 Windows 桌面顶栏：不用 WebView，顶部玻璃由 vendored 的 [RustyFiles `rf-glass`](vendor/rf-glass) 在 GPU 上实时绘制，文字和图标用 Direct2D/DirectWrite 叠加。

想弄懂这层玻璃怎么工作、参数怎么调，或者把它接到自己的 Windows 原生应用里，请看独立的实现笔记 [`glass.md`](glass.md)：抓屏与合成分层、完整光学公式、最小接入骨架和踩坑清单都在里面。

<p align="center">
  <a href="docs/showcase/01-hero.png"><img src="docs/showcase/01-hero.png" alt="Lumen Bar — Liquid glass, natively alive. Real captured UI over an aurora gradient." width="100%"></a>
</p>

<p align="center"><b>Liquid glass, natively alive.</b><br>
<sub>Native Rust · GPU-rendered glass · synced lyrics · a music island that unfolds on hover</sub><br>
<sub><b>Powered by DeepSeek</b></sub></p>

## 画廊

<p align="center">
  <a href="docs/showcase/02-now-playing.png"><img src="docs/showcase/02-now-playing.png" alt="The expanded liquid-glass music island: album art, track information, transport controls and a progress bar." width="49%"></a>
  <a href="docs/showcase/03-closeup.png"><img src="docs/showcase/03-closeup.png" alt="Magnified real captures of the synced lyric slot, collapsed music capsule and system tray." width="49%"></a>
</p>

> **展示图读法**：三张图是展示合成，不是未经处理的桌面录屏。玻璃顶栏、歌词、托盘、音乐胶囊、封面与控制按钮的像素来自 Windows 真机捕获；极光背景、排版与标注是程序化设计，用来把细节放大给远处的人看。原始捕获是 [顶栏歌词](docs/topbar-left-lyrics.png) 与 [展开的音乐岛](docs/music-island-final-expanded.png)，三张展示图由 [`tools/make_showcase.py`](tools/make_showcase.py) 生成。历史真机验收截图见 [docs/](docs/) 与 [HANDOFF.md](HANDOFF.md)。

## 功能

- **动态液态玻璃**：跟随桌面壁纸和下方窗口实时变化，按背景亮度自动选择深色或浅色前景。
- **随窗口形态切换**：普通窗口时是两端的浮空圆角胶囊；应用最大化时原地变成全宽、跟随应用着色的直条。最大化窗口留在桌面时，即使焦点切到前面的普通小窗口，顶栏也保持全宽并取那扇最大化窗口的色调；最大化窗口最小化或关闭后才回胶囊。打开无边框全屏应用或游戏时自动隐藏，退出后恢复原形态。
- **桌面保持胶囊**：点回 RustyFiles 壁纸或系统桌面时，顶栏显示「桌面」，保持浮空且不染应用色；无标题的桌面宿主不会冒充最大化应用。
- **应用自适应着色**：满宽状态下按前台软件取主色。内置常见应用色表，未收录的程序从窗口图标提取主色调，再回退系统强调色；退出满宽后清除染色。
- **桌面上手即用**：左上角动态槽位、日期时间、Wi‑Fi/音量/电池状态；固定托盘图标支持悬停、点击激活，右键把 Windows 通知图标回调交还程序，弹出微信、G Helper 等应用自己的原生菜单；尚未接管的图标保留 Lumen 管理菜单兜底。
- **原生面板**：隐藏托盘图标网格、控制中心、日历、设置窗口。控制中心可选默认音频输出或输入设备（每类列出最多五个，空列表与超出部分有明确处理），分别静音扬声器和麦克风；麦克风按钮直接作用于系统采集端点，静音状态随外部变化刷新。原有的音量、亮度、网络/电源状态及系统设置入口保留。
- **液态玻璃音乐岛**：通过 Windows GSMTC 读取网易云音乐等播放器的曲目、封面、进度与播放状态。无歌时收成一粒 29×29 的「静息珍珠」：三根圆角声纹居中，蓝色洗光、扩散细环与缓慢呼吸都由矢量几何绘制，不依赖容易裁切的音乐字体；悬停展开为 424×188 的待机卡片，显示五根睡着的声纹与「静候一首歌」。播放中仍为 184×29 胶囊，悬停展开唱片封面、标题、艺人、专辑、来源、上一首/暂停/下一首及可拖动进度条，无封面占位也使用同一套矢量均衡器。音乐岛与顶栏共用昼夜玻璃、应用色调和轻薄光膜，日间为奶白玻璃配深墨字，夜间为随背景变色的墨绿玻璃；不再使用独立的固定黑色材质。播放中点击收起胶囊的封面/标题，或展开卡片的封面/标题文字，会唤起当前媒体会话所属的播放器：桌面程序优先复用已有窗口，应用商店应用按 AUMID 唤起；其他区域不新增点击动作。独立 DWM 节拍时钟、无阻塞 Present、逐帧矢量描边，180 Hz 屏幕实测约 170.6–179.9 fps。
- **左上角实时歌词**：播放音乐时，左上角原前台应用名的槽位直接显示当前歌词；超长文字自动省略，不挤压时间或右侧托盘。同步歌词跟随播放进度逐句切换，支持译文行、纯音乐与无歌词提示；没有音乐播放时恢复显示前台应用名。歌词集中在左上角，中间胶囊与右侧展开卡只负责封面、曲目信息和播放控制。
- **系统集成**：可选 AppBar 顶部预留 **40px** 工作区（实际可见玻璃条仍为 38px，留出 2px 呼吸缝），开机自启动、配置持久化和单实例；预留被 Explorer 丢掉时自动重新登记。

## 构建与运行

需要 Windows、Rust 工具链（edition 2024）和 MSVC 链接器。项目依赖全部通过 crates.io 或本仓库 `vendor/` 获取。

```powershell
cd lumen-bar-native
cargo build --release
```

将 release 可执行文件放到 `%LOCALAPPDATA%\Programs\LumenBar\LumenBarNative.exe` 后从该目录启动。配置写入 `%APPDATA%\LumenBar\config.json`，运行日志在 `%TEMP%\lumen-bar-native.log`。

## 源码结构

| 路径 | 内容 |
|---|---|
| `src/main.rs` | Win32/DirectComposition/Direct2D 顶栏、布局切换与交互 |
| `src/system.rs` | 前台窗口探测、显示器/工作区判断、应用主色提取 |
| `src/topbar.rs` | 顶栏内容绘制 |
| `src/tray.rs` | 托盘枚举、图标与激活 |
| `src/audio.rs` | 音量与音频设备 |
| `src/popup.rs` | 图标网格、控制中心、日历、设置 |
| `src/media.rs` / `src/island.rs` | GSMTC 媒体桥与原生液态玻璃音乐岛 |
| `src/lyrics.rs` | 歌词匹配、LRC 解析、播放进度定位与单行槽位文本 |
| `src/config.rs` / `src/appbar.rs` / `src/gfx.rs` | 配置、AppBar 与图形辅助 |
| `vendor/rf-glass/` | vendored RustyFiles 玻璃引擎（MIT，见其 `LICENSE`） |
| `docs/showcase/` / `tools/make_showcase.py` | 对外展示主视觉、特写与可复现的生成脚本 |
| `docs/` | 真机验收截图 |
| `HANDOFF.md` | 分阶段开发与真机验收记录 |

## 状态

当前为 Windows 11 真机验证的原生版本，含玻璃顶栏、音乐岛与左上角实时歌词。音乐岛已支持 SMTC 播放控制、封面与进度；左上歌词槽已接入同步歌词；控制中心已支持音频输出/输入设备切换与麦克风静音，Wi‑Fi/蓝牙仍只显示状态并提供设置入口。边界与历史验收证据见 [HANDOFF.md](HANDOFF.md)。

## 致谢

玻璃渲染基于 RustyFiles 的 `rf-glass` crate，其 MIT 许可证保留在 `vendor/rf-glass/LICENSE`。

**Powered by DeepSeek.** 这个项目的架构、Windows 原生实现、真机调试和展示物料，都有小鲸鱼深度参与。谢谢主人把这么多信任交给本鱼——一起把脑海里的顶栏变成了真的。🐋
