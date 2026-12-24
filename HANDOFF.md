# Lumen Bar Native — HANDOFF（Phase 1 垂直切片，2026-12-20 07:00）

## 一句话
纯 Rust 原生顶栏骨架已跑通：Win32 窗口（`WS_EX_NOREDIRECTIONBITMAP`）→ D3D11 + DirectComposition → Direct2D/DirectWrite 绘制文字 → **vendored `rf-glass`（RustyFiles MIT）** 在同一 HWND 后面画真正的 GPU 液态玻璃。已以 release 安装并常驻运行。

## 路径 / 运行
- 源码：`C:\Users\jiaka\Documents\deepseek-harness\default-workspace\lumen-bar-native`
  - `src/main.rs` — DComp + D2D/DWrite 顶栏；`vendor/rf-glass/` — 原样 vendored 的 RustyFiles `crates/rf-glass`（21 个源文件 + build.rs + LICENSE，Cargo.toml 为独立化改写：显式依赖 windows 0.62 / windows-core / windows-collections 0.3 / log / crossbeam-channel）
  - `.exe`：`%LOCALAPPDATA%\Programs\LumenBar\LumenBarNative.exe`（release；旧 Tauri 版 `LumenBar.exe` 同目录保留但已停止）
  - 日志：`%TEMP%\lumen-bar-native.log`
- 构建：`$env:PATH="$env:USERPROFILE\.cargo\bin;$env:PATH"; cd lumen-bar-native; cargo build --release`。必须从 LocalAppData 运行（workspace 路径下启动异常是历史坑）。

## 已实测（2026-12-20 07:00）
- 真机：玻璃生效（attach true → Running），全宽 40px，贴屏幕顶，圆角玻璃片，透出下方壁纸/窗口并被 rf-glass 折射+霜化；`backdrop_luma` 自动切深浅字（壁纸亮时深墨字，下方深色窗口时白字），截图 `docs/top-3.png`（浅色）、`docs/top-release.png`（深色）。
- 内容：左侧=当前焦点程序名（无图标），右侧圆角胶囊=日期「12月20日 周日」+ 时间「HH:MM」，每 400ms tick 仅在有变化时重画。
- release 内存：WS **78.4 MB**，Private 78.2 MB；CPU 5 秒内 0.125 s（≈单核 2.5%，下方是动态壁纸/应用在动）。单进程，无 WebView 子进程。略低于 80 MB 目标线、高于 50 MB 理想线。
- 抓屏：当前 rf-glass 走 WGC 会话模式（窗口仍出现在系统截图中）；不满足时自动回退 DXGI duplication + WDA 排除。

## 尚未迁移（Phase 2/3）
- 托盘图标枚举/绘制/左键激活/右键菜单/更多面板与固定；系统状态胶囊与矢量图标；控制中心（音量/静音/设备切换/亮度/网络/电池）；日历；设置窗口；AppBar 预留；单实例；自启；配置读写。
- 旧 Tauri 版（`lumen-bar-rs`）里的 `tray.rs / audio.rs / winutil.rs / config.rs / appbar.rs` 与 Tauri 无关，可直接搬入本 crate。
- 性能未调优（预期可降内存：去 debug 日志、缩 swapchain 缓冲/纹理、避免 400ms 轮询）。

## 07:06 外观按 Gemini 参考调校
- f_glass::set_look(LookParams { frost: 55.0, tint: 50.0, refraction: 55.0, saturation: 26.0 })：霜化≈11px、饱和度≈1.5×、rim 弯折略收；rf-glass 的 Look 默认 dispersion=0.0（无彩色棱镜边），rim 为中性白高光。release 重新部署（pid 21964，WS 79.7 MB / Private 78.8 MB，5s CPU 0.25s）。截图 docs/top-tuned.png。
- Gemini 配置里的 GDI BitBlt→JPEG data URL、img 偏移对齐、CSS mask-composite Fresnel、禁嵌套 backdrop-filter 属于 WebView/Tauri 做法；原生版由 rf-glass（WGC/DXGI 抓屏 + HLSL 光学）直接覆盖同样目标，不套用 CSS 部分。

## 07:09 Phase 2a — 托盘图标 + 状态胶囊（仅绘制，尚无交互）
- 新增 src/tray.rs：Toolhelp32 枚举运行进程 exe ↔ HKCU\Control Panel\NotifyIconSettings 的 IconSnapshot PNG（png crate 解码为 RGBA），按固定顺序 weixin, lumen, rustyfiles, deepseek harness 取 4 个；每 2.5s 重扫，签名变化才重建位图。
- main.rs：PNG→BGRA 预乘 → D2D CreateBitmap（18px 显示，26px 间距）；状态胶囊 = Segoe Fluent Icons 字形 Wi‑Fi \uE701、音量 \uE767 + D2D 手绘电池(外框/填充/正极)+GetSystemPowerStatus 百分比文字；时钟胶囊不变。截图 docs/top-phase2.png。
- release 部署实测：pid 31396，WS 78.9 MB / Private 79.7 MB，5s CPU 0.25s，日志 	ray icons loaded: 4、ttach -> true。
- 仍缺：命中测试/悬停/点击/右键菜单/更多面板/控制中心/日历/设置/AppBar/配置/单实例/自启。托盘图标为静态绘制，轮询来源仍为注册表快照。

## 07:12 Phase 2b — 托盘的交互骨架（部分完成）
- src/tray.rs：新增进程 PID 匹配 + EnumWindows 找可见有标题顶层窗 + ShowWindow/SetForegroundWindow 激活；pinned_entries(&pinned) 改为按持久化列表排序过滤；DEFAULT_PINNED。
- main.rs：WM_MOUSEMOVE 命中测试 + hover 圆角高亮（TrackMouseEvent/TME_LEAVE 清 hover）；WM_LBUTTONUP 左键激活/无窗口时 Command::spawn；WM_RBUTTONUP 弹 Win32 原生菜单（CreatePopupMenu+TrackPopupMenu(TPM_RETURNCMD) 于点击坐标、栏下沿）：有图标时「打开 / 激活」「从顶栏移除」，否则/均带「重新扫描托盘图标」「退出 Lumen Bar」；固定列表持久化到 %APPDATA%\LumenBar\native-pinned.txt（tmp+rename）。
- 实测：release pid 30356，WS 79.4 MB；日志 state=Running、luma=Some(0.0836)→dark=true。PostMessage 点击 Lumen → click lumen: activated window；点击微信 → 前台切换 pp="微信"，两者激活成功。
- 未实测：右键菜单实际弹出与选择、移除后重启保持、重新扫描恢复默认（代码已编译通过）。
- 仍然缺：更多托盘面板与挑选未固定图标、控制中心（音量/静音/设备切换/亮度/网络/电池详情）、日历、设置窗口、AppBar 预留、自启动、单实例、release 最终安装验收。

## 07:55 Phase 2c — 设置、自启动、AppBar 的 release 验收
- 产物：`src/main.rs` 接入原生设置弹窗、更多托盘图标网格、控制中心；`src/config.rs` 读写 `%APPDATA%\LumenBar\config.json`；`src/appbar.rs` 用 `SHAppBarMessage` 预留屏幕顶部 40px，支持运行时注销/重登记；`src/popup.rs` 增加设置页与自启动开关。设置页八个开关均即时生效并写盘。
- 发布：`cargo build --release` 通过（余下仅旧弹窗代码的死代码警告）。安装包 `%LOCALAPPDATA%\Programs\LumenBar\LumenBarNative.exe` 已更新为 release（912896 字节，SHA-256 前 16 位 `ECA939AAB6C57C1F`，与 `target\release\lumen-bar-native.exe` 一致），运行实例 pid 23776。
- 真机验收：点顶栏的 `···` 弹出「隐藏的托盘图标」网格；系统区打开控制中心，再进设置。逐项关闭 Wi‑Fi、音量、电池、日期、更多按钮，右端对应胶囊正确缩短或消失；关闭前台应用名，左侧文本消失；全部恢复默认开启。证据见 `docs\verify-phase2c.png`、`docs\verify-hover-more.png`、`docs\verify-popup.png`、`docs\verify-control.png`、`docs\verify-settings-full.png` 及 `docs\v2c-*.png`。
- AppBar：`SPI_GETWORKAREA` 读到 `(0,40,1920,1080)`；设置里关「预留屏幕空间」后回落到 `top=0`、配置 `reserveSpace=false`；再开立即恢复 `top=40`，日志出现新的 `appbar: register=1` 与 `pos top=0 height=40 width=1920`，无重复或残留。
- 开机自启动：开关打开后 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 写入 `LumenBarNative = "C:\Users\jiaka\AppData\Local\Programs\LumenBar\LumenBarNative.exe"`，关闭后键值删除；最终保持关闭。
- 持久化/退出：关闭日期显示 → 点「退出 Lumen Bar」→ 进程退出且 `top=0` → 重新启动 → 自动恢复 `top=40`，右侧只显示时间（`docs\v2c-restart-date-off.png`），随后恢复日期默认开启。最终配置：七项显示/预留开关全部 `true`，`autostart=false`，弹窗已关闭（最终桌面 `docs\verify-phase2c-final.png`）。
- 仍未回归：托盘右键原生菜单的选择/移除/重扫持久化路径，以及更多网格里点选某个应用启动；控制中心旧有的亮度只读、音频设备切换等行为保持原样。单实例/秒开日历等不在本轮验收范围。

## 08:04 修复：鼠标悬停在顶栏上显示加载转圈
- 现象与首要根因：用户反馈指针停在顶栏上一直是忙碌转圈。旧实例（pid 23776）已退出，`%TEMP%\lumen-bar-native.log` 末尾为 `PANIC panicked at src\main.rs:676:36: RefCell already borrowed`。顶栏 wndproc 在 `on_left`/`on_right` 持有 `APP.with` 的 `RefCell` 可变借用期间调用弹窗的 `ShowWindow`/`TrackPopupMenu` 等，Windows 可重入派发 `WM_MOUSELEAVE`、`WM_TIMER`、`WM_APP_SYNC`，再次 `borrow_mut()` 使 Rust 在 `extern "system"` 边界 panic，窗口停摆并显示忙碌光标。
- 第二根因：`main.rs` 与 `popup.rs` 的 `WNDCLASSW.hCursor` 均未设置。`hCursor` 为空时 `DefWindowProc` 保留上一个窗口的光标，因此即使进程正常，从别处带过来的 `WAIT`/`APPSTARTING` 也可能一直挂着。
- 修复：`main.rs` 的顶栏和 `popup.rs` 弹窗都显式设置 `hCursor: LoadCursorW(None, IDC_ARROW)`；顶栏改用 `with_app()` 访问状态，重入的输入/刷新通知只记到 `PENDING` 位集（LEAVE / TICK / SYNC），等外层借用释放后由 `drain_pending()` 按 `clear_hover`、`tick`、`sync_from_config` 补做，不再二次借用。已读 `GetClassLongPtrW(bar, GCLP_HCURSOR)` 返回 `IDC_ARROW`。
- 发布：release 重新编译通过（仅旧弹窗死代码警告），安装包 `%LOCALAPPDATA%\Programs\LumenBar\LumenBarNative.exe` 更新为 913408 字节，SHA-256 前 16 位 `7CF225F1D9A1C98D`，与 `target\release\lumen-bar-native.exe` 一致。最终实例 pid 31492，`Responding=True`，改动后日志实跑 57 行、无 panic，前台切换时连续完成 tick/render/AppBar 同步。
- 验证边界：代码层面重入借用已消除、安装实例稳定存活；显式光标句柄为系统箭头。做自动化鼠标采样时本机有另一路并发输入不断移动指针，`GetCursorInfo` 的视觉光标采样受干扰，最终“真鼠标移上去看到箭头”留给用户侧确认。

## 08:35 Phase 3 收尾 — 动态壁纸实时反射、全屏贴边、透明区穿透
- 形态：安装版 `%LOCALAPPDATA%\Programs\LumenBar\LumenBarNative.exe` 已常驻。普通桌面是浮空胶囊：DComp 承载面保持 `1920×48`，实际玻璃形状为 `(12,4,1896,44)`，半径 22px；前台应用全屏时只切换可见形状/半径和文字原点，原地变为 `(0,0,1920,48)` 的全宽直条，窗口不移动、不重建 DXGI。前台回到普通窗口后自动还原胶囊。`src/main.rs` 的 `set_edge_mode` / `apply_pointer_region` 负责切换，`src/system.rs::foreground_fullscreen` 判全屏，`src/topbar.rs` 接收 `origin_x/origin_y` 并以浅色墨色绘制随玻璃变化的文字。
- 用户追加反馈“后面的壁纸是动的，顶栏后面一动不动卡着”：初版误对顶栏启用 `rf_glass::set_freezable(true)`；该引擎默认 `RUSTYFILES_GLASS_BG_FPS=20`，身后 400ms 后还会冻结。最终全部去掉冻结/延后解冻；`main()` 在任何引擎线程启动前设 `RUSTYFILES_GLASS_BG_FPS=0`，关闭后台 20fps 限速，让顶栏玻璃按显示节奏持续跟随背景。部署后直接采样屏幕 `(700,20)` 的玻璃像素，约 1.6 秒内随壁纸从 `(219,198,170)` 变到 `(211,195,169)` 再回到 `(219,197,168)`，确认不再是静止缓存。代价是 GPU 抓屏常开，单核实测约 0.09 秒 CPU/秒，工作集约 99.6 MB。
- 鼠标穿透：保留 `WM_NCHITTEST` 只把可见区域报告为可命中，并用 `SetWindowRgn` 给窗口加同形区域（浮空为 44px 高的圆角区域，全屏为整屏直条）。最终部署用 `WindowFromPoint` 实测 `(5,5)`、`(5,20)`、`(500,2)`、`(13,5)` 均穿过顶栏命中下面的 `Zed::Window`；可见区 `(500,20)`、`(500,47)` 返回 `LumenBarNative`。
- 真机验收：临时全屏探针前台时日志出现 `layout edge=true shape=(0,0,1920,48)`，白字、直角、铺满全宽；探针退出后恢复 `layout edge=false shape=(12,4,1896,44)`，截图 `docs/verify-phase3-edge.png`、最终桌面 `docs/verify-phase3-floating.png`。最终 release 921600 字节，SHA-256 `77E40447767AE935B5F25780B4A0EA7951173D84370BC187E4A53CCD9B3BC42E`，安装件与 `target\release\lumen-bar-native.exe` 一致；实例 pid 20676、Responding、当前运行段 9 行日志无 panic。代码改动在 `src/main.rs`、`src/system.rs`、`src/topbar.rs`、`Cargo.toml`（补 `windows-numerics` 直接依赖）；未 commit / push。

## 08:50 全屏应用自适应着色 — 跟随前台软件实时换色
- 需求演变：用户要求前台全屏时顶栏背景跟随该软件主色；全屏/非全屏自动切换，并适配不同壁纸和页面。保留原有浮空胶囊（不染色、按亮度切深浅文字）与全屏整宽直条形态。
- `src/system.rs`：`brand_rgb(stem)` 内置 Chrome、Edge、Firefox、VS Code、Cursor、Windows Terminal、PowerShell、微信、QQ、钉钉、飞书、Discord、Slack、Teams、Telegram、WhatsApp、Spotify、Steam、哔哩哔哩、Docker、GitHub Desktop、Obsidian、Office 系列、Acrobat、Photoshop、VLC、网易云音乐、QQ 音乐、酷狗、抖音、英雄联盟客户端、Minecraft 等应用的主色。`rgb_to_tint` 在线性光中把亮色缩到目标亮度 `0.035` 后转回 sRGB，输出 RGBA（alpha `0.82`），保留色相并让白色文字在浅色页面上仍清楚。未知 exe：`icon_dominant_rgb` 先 `WM_GETICON` 取运行时图标（失败则取 exe 图标）转 32px 位图，求高饱和像素色相桶的平均 RGB；无彩色图标再回退 DWM 强调色、最后 `#2B7FFF`。结果按 exe 路径缓存在 `APP_TINTS`。`foreground_tint()` 返回当前前台的着色值，全屏判定仍由 `foreground_fullscreen` 负责。
- `vendor/rf-glass`：`GlassOptions` 新增 `tint: Option<[f32; 4]>`（`None` 保持原深/浅玻璃；`Some` 在 `Look` 上覆盖 tint），引擎按选项变更通知重绘；旧版原生着色、饱和/霜化、动态背景和形状剪裁不变。`src/main.rs` 的 `set_edge_mode`/`set_glass_tint` 同步更新顶栏跟随色与引擎选项：全屏 `want_edge=true` 时取 `foreground_tint()` 并强制亮色文字，普通窗口清除 tint 并恢复亮度自适应；两个全屏应用直接切换只更新 tint，不重做布局/抓屏。透明像素区的鼠标穿透与 AppBar 预留逻辑未改。
- 真机验收：隔离 Chrome 打开深色页面时日志 `layout edge=true shape=(0,0,1920,48) tint=Some([0.084579065, 0.20144002, 0.39504546, 0.82])`，`render -> dark=true ... app="Google Chrome"`；截图为铺满全宽、文字白、图标白的深蓝玻璃直条（`docs/tint-chrome-dark.png`）。同一 Chrome 加载纯白页面，玻璃变成较浅的蓝色，白字与白图标清楚，页面白底正常可读（`docs/tint-chrome-white.png`）。退出全屏恢复 `layout edge=false shape=(12,4,1896,44) tint=None` 的悬浮胶囊。
- 未知软件回退：临时 WinForms 探针（进程 `lumen-fixture`，未写入项目）用运行时生成的橙色图标 `#FF7A20`、白底整屏窗口；日志取到 `tint=Some([0.34744662, 0.14897607, 0.018659703, 0.82])`、`app="Lumen Fixture"`，截图 `docs/tint-icon-fallback.png` 显示琥珀橙棕色顶栏且白字清楚，证明走了图标取色而不是系统强调色兜底。随后同一会话把焦点从该探针切到白色 Chrome 再切回：日志分别出现 `tint app="Lumen Fixture" -> Some([0.084579065,...])` 与 `tint app="Google Chrome" -> Some([0.34744662,...])` 并立即 render，确认双全屏应用之间直接换色。所有测试 Chrome/探针进程已关闭，安装版回到浮空形态（`layout edge=false ... tint=None`）、`Responding=True`。
- 发布：`cargo build --release` 通过（无新增警告）；`target\release\lumen-bar-native.exe` 与 `%LOCALAPPDATA%\Programs\LumenBar\LumenBarNative.exe` 均为 929792 字节，SHA-256 `D3D18BA219F878D5B489058B178F062B505CD4B9AED057CC569D01A2279135CF`；安装实例 pid 25080。更新前安装件备份 `%LOCALAPPDATA%\Programs\LumenBar\LumenBarNative.exe.0845-before-tint.bak`（旧版 08:35）。未 commit/push。测试边界：真机着色验证了 Chrome 两页与未知 exe 图标回退；内置色表其余软件及单色图标回退未逐个实测。截图保存在 `docs\tint-*.png`。

## 08:57 修复：最大化窗口也进入满宽着色（Zen 真机验收）
- 主人反馈：Zen Browser 最大化时顶栏仍浮着、没染成应用色。原因：08:35 的布局切换只把覆盖整块显示器的窗口当全屏；Windows 最大化窗口只占工作区（顶部从 y=40 开始），所以虽然 08:50 已支持任意应用色，Zen 最大化仍走浮空分支。
- 修复：`src/system.rs` 新增显示器工作区/窗口占用探测（`GetMonitorInfoW` 和窗口矩形对照），同时保留整屏全屏判定；`src/main.rs` 的实时 tick 在窗口切换、最小化/恢复、移动或改变尺寸时重新计算布局，`set_edge_mode` 据此切到 `(0,0,1920,48)` 满宽直条并启用 `foreground_tint()`，退出最大化后回到 `(12,4,1896,44)` 浮空胶囊、清 tint 并恢复壁纸亮度自适应。`vendor/rf-glass` 无需再改。
- 真机验收：安装版启动后把 Zen 窗口还原再最大化，日志在 Zen 最大化时出现 `pointer region edge=true ok=1 (0,0,1920,48)`、`layout edge=true shape=(0,0,1920,48) tint=Some([0.18170947, 0.20829858, 0.24552332, 0.82])`、`tick app="Zen" ... dark=true tint=Some(...) edge=true state=Running`。截图 `docs\tint-zen-maximized.png`（1920×1080，222131 字节，SHA-256 `ec47d6b3304a453b9b7b2d87ad64c4340af8673f428141f635e73fe33382bb39`）：Zen 的 GitHub 页面铺满工作区，顶栏占据顶部 48px、直角全宽、灰蓝染色、白字白图标清楚，网页内容紧贴其下。
- 往返验收：`ShowWindowAsync(hwnd, 9)` 恢复普通窗口后日志变为 `layout edge=false shape=(12,4,1896,44) tint=None`、`tick app="Zen" ... dark=false tint=None edge=false state=Running`，截图 `docs\tint-zen-restored.png`（1920×1080，220951 字节，SHA-256 `bc85d83ff467138505e221dd2026fce758dfc0e8828f9e5c008f2a2281973d1e`）可见顶栏回到浮空圆角胶囊且未着色；再次最大化日志重新出现满宽着色。另在实际最大化 RustyFiles 时也曾自动进入满宽琥珀色并随还原清除，说明不依赖应用名或 Zen 特判。
- 发布/状态：`cargo build --release` 通过，保留原有 8 条未使用项警告、无新增警告。release 产物与 `%LOCALAPPDATA%\Programs\LumenBar\LumenBarNative.exe` 均为 929792 字节、SHA-256 `E156258580F6023AF1405B7C58559D3A5118254FE22FE638726E290C11A0A45C`，已替换安装并启动，实例 pid 23508、Responding=True。更新前备份 `%LOCALAPPDATA%\Programs\LumenBar\LumenBarNative.exe.0857-before-maximized-tint.bak`。日志中仅存的 `PANIC` 是 line 267 的 08:04 旧记录，本轮运行段无新 panic。未 commit/push；其他浏览器/游戏及多显示器组合未逐项实测。

## 09:15 修复：点了 RustyFiles 桌面壁纸后顶栏错误变成全宽着色
- 现象：RustyFiles 的桌面壁纸宿主可被 `GetForegroundWindow()` 返回。它是无标题、`WS_EX_TOOLWINDOW` 的 GPUI 窗口，扩展样式 `0x00200080`（含 `WS_EX_NOREDIRECTIONBITMAP`），`src/system.rs::foreground_fullscreen` 此前只排除了经典 Explorer 类名，于是把这个不占屏的桌面壳误判为最大化/全屏窗口；同时 `foreground_name` 据进程名把它叫成 RustyFiles，`foreground_tint` 按程序取色，结果顶栏既丢掉浮空胶囊形态、又错误满宽着色。
- 修复：`src/system.rs` 抽取 `shell_surface_attributes(class, ex_style, untitled)`，除 `Progman`、`WorkerW`、托盘及任务视图外，也识别无标题且同时带 `WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP` 的组合窗口；实时读类名、扩展样式与标题长度，不按进程名硬编码。`foreground_fullscreen` 复用它排除该桌面壳，`foreground_name` 返回「桌面」，`foreground_tint` 返回 `None`。有标题的工具窗口、普通无标题应用窗口及缺少对应扩展样式的窗口不会被一并排除，仍按原规则满宽着色。
- 自动测试：`cargo test --release --bin lumen-bar-native` 2/2 通过。`desktop_hosts_are_shell_surfaces` 覆盖 Explorer 桌面类与实采的 RustyFiles `Zed::Window` `0x00200080`；`real_app_windows_stay_visible_to_the_bar` 覆盖带标题工具窗口及普通应用窗口不被误伤。测试只验证样式判定，真机证据见下。
- 真机往返：用 `Win+D` 展示桌面后读取前台为 `hwnd=328788 class=Progman title=[Program Manager]`；向壁纸实点 `(1500,820)` 后前台变成 `hwnd=263100 class=Zed::Window title=[]`（即本次 bug 条件）。日志出现 `tick app="桌面" luma=Some(0.48577866) dark=false tint=None edge=false state=Running`、`render -> dark=false tint=None app="桌面"`，安装版顶栏回到浮空圆角玻璃并显示「桌面」，不再满宽着色。截图 `docs/tint-desktop-floating.jpg`。再还原 DSH 窗口后日志恢复 `layout edge=true shape=(0,0,1920,48) tint=Some([0.18170947, 0.20829858, 0.24552332, 0.82])` 与 `render -> dark=true ... app="DeepSeek Harness"`，普通最大化应用的原有着色没有回归。
- 发布/状态：`cargo build --release` 通过（仅旧弹窗 dead_code 警告）。`target\release\lumen-bar-native.exe` 与安装件均为 930304 字节，SHA-256 `11530927F75199A662A875578448B49FB14E442B732156449A4C6AC3F6DB98D4`，真机验收时实例 pid 11344。旧版备份 `LumenBarNative.exe.0913-before-desktop-shell.bak`。测试证据为 `docs/tint-desktop-floating.jpg`；仅验证本机 RustyFiles 这一种桌面壳及 DSH 回归，其余第三方桌面壳/多显示器未逐项实测。

## 09:44 观感调整：统一收细为 38px 带状区
- 主人实际使用后反馈「顶栏好像有点粗」。旧代码外形尺寸分散：带状区高 52、浮空胶囊高 44 且顶部留 4px、满宽直条高 48、圆角 22，视觉和留白都偏厚。本次只做减法，不改版式、字体、图标、配色或功能。
- `src/main.rs`：`BAR_H` 52 → 38，`BAR_VISIBLE_H` 44 → 34，`BAR_RADIUS` 22 → 17，删除独立的 `BAR_EDGE_H`，AppBar 预留/注册、窗口高度、玻璃形状、命中带统一引用 `BAR_H`；新增 `BAR_PILL_INSET = 4.0`，浮空形态顶/底各让出 4px，胶囊底边 `BAR_Y + BAR_VISIBLE_H == BAR_H`，与工作区边界对齐。`src/topbar.rs`：内部控件胶囊上下也改为各让出 `BAR_PILL_INSET`，外描边仍取 `BAR_RADIUS - 0.8`。外描边、内部玻璃、指针区域与最大化着色由同一组尺寸驱动，避免只缩背景、文字/按钮悬浮或点击区溢出。
- 验证：`cargo check --offline` 与 `cargo build --release --offline` 通过，保留原有 8 条未使用/死代码警告，无新增错误。已停止旧实例并由 release 覆盖安装、启动。真机日志：`native gfx ready, surface 1920x38, floating capsule 1896x34 at (12,4)`、`pointer region edge=false ok=1 (12,4,1896,34)`；前台最大化窗口下 `appbar: register=1 height=38`、`appbar: pos top=0 height=38 width=1920`、`pointer region edge=true ok=1 (0,0,1920,38)`、`layout edge=true shape=(0,0,1920,38)`、`rf_glass::attach -> true`，运行段 `state=Running`、无新 panic；Zen 顶部矩形从 y=38 开始。放大检查裁切截图 `docs/slim-edge-0943.png`（1920×110，原桌面截图顶部裁出）：满宽玻璃带确为 38px、直角贴顶，左侧应用名、右侧托盘/电量/日期仍垂直居中且无裁字。浮空形态本轮由启动/指针日志确认尺寸，最终截图是最大化满宽形态。
- 发布/状态：`target\release\lumen-bar-native.exe` 与 `%LOCALAPPDATA%\Programs\LumenBar\LumenBarNative.exe` 均 930304 字节、SHA-256 `634F889CF25E0996D3517940B6A77EE8DB1ABD16F46F793091C540D06AA4472D`；实际运行 pid 16532、Responding=True。日志末条 `PANIC` 仍是 08:04 旧记录，本轮启动后无新增。收细改动已提交并推送到 `origin/main`。

## 18:47 修复：无边框窗口化全屏的游戏自动隐藏顶栏
- 现象：主人玩 Warframe 时选择无边框窗口化全屏，窗口铺满 `(0,0,1920,1080)`，顶栏仍压在游戏画面上。旧 `foreground_fullscreen` 把覆盖显示器/工作区的窗口一律当作需要全宽着色，无法区分无边框游戏与普通最大化应用。
- `src/system.rs`：新增 `foreground_mode() -> ForegroundMode { Normal, Maximized, Fullscreen }`，用窗口矩形、显示器矩形、工作区、`IsZoomed` 与标题栏样式共同分类。覆盖整块显示器且没有标准最大化标题栏（或并非 Windows 最大化）的窗口是无边框全屏；覆盖整块显示器且为带标准标题栏的最大化窗口、或仅占满工作区的普通最大化窗口，都归最大化。保留桌面壳排除；`cargo test --bin lumen-bar-native` 3/3，通过实采 Warframe 样式 `0x94000000`、最大化的 DSH 样式 `0x15C70000`、工作区顶部 offset 38 等样例。
- `src/appbar.rs`：预留线程支持挂起/恢复。进入无边框全屏时先 `ABM_REMOVE` 释放占用的顶部空间，恢复时重新 `ABM_NEW`、设置位置并恢复工作区；重复调用幂等，普通最大化应用不触碰 AppBar。
- `src/main.rs`：主循环区分最大化与全屏。无边框全屏时关闭弹窗、清悬停状态、`ShowWindow(SW_HIDE)`，暂停 AppBar（仅在启用预留空间时），不抓屏也不重绘；退出全屏后 `SW_SHOWNOACTIVATE + HWND_TOPMOST` 原样恢复，明确不抢游戏/应用焦点，随后照常重新着色。最大化应用仍保留 38px 全宽直条与应用色；普通窗口恢复浮空胶囊。
- 真机验收：启动 Warframe（`Warframe.x64`，窗口样式 `0x94000000`，非最大化）后日志 `bar hidden for fullscreen app="Warframe.x64"`、`appbar: suspended for fullscreen app`，探针确认 `barVisible=False` 且工作区回到 `(0,0,1920,1080)`；截图 `docs/fullscreen-game-hidden-1844.png` 实拍到无边框游戏画面，顶栏题眉与图标均不出现。切回普通最大化的 DeepSeek Harness 后日志 `appbar: resumed register=1`、`bar shown after fullscreen app`、`layout edge=true shape=(0,0,1920,38) tint=...`，探针确认 `barVisible=True` 且焦点未变；截图 `docs/maximized-app-tinted-1844.png` 确认最大化仍显示贴着顶部的着色玻璃条。
- 发布/状态：release 编译通过（仅旧弹窗死代码/未使用项警告），`target\release\lumen-bar-native.exe` 与安装件均为 932352 字节、SHA-256 `9F08962235417DEEB4CB42093244FB818694FE682CE2E4D51400E40BA4A5BE72`，已覆盖安装并启动，实例 pid 28740。旧安装件备份为 `LumenBarNative.1842-before-fullscreen-hide.bak`。主人实际游玩确认可以后要求 push，本轮改动已提交并推送到 `origin/main`。测试边界：真机覆盖 Warframe 无边框全屏、普通最大化窗口和 Lumen Launchpad 全屏覆盖层；Exclusive 全屏及多显示器组合未逐项实测。切回窗口属于热路径恢复；若进程直接在无边框全屏中冷启动，首次计时也会走隐藏/挂起分支，但没有单独以隐藏状态启动做过真机验证。

## 2026-12-21 00:13 — 音乐岛帧率、抗锯齿与 Z-order 修复（已安装运行）

- **帧率根因与修复**：初版在 UI 线程用 `SetTimer(16)` 驱动弹簧，并在 `Surface::end()` 里 `IDXGISwapChain1::Present(1, 0)` 等垂直同步，定时器相位与 vblank 错开会吞帧。`src/gfx.rs` 新增 `Surface::end_async()`（`Present(0)`，非阻塞）；`src/island.rs` 改用独立 `lumen-island-frames` 线程，每轮 `DwmFlush()` 对齐合成节拍后 `PostMessageW(WM_APP_FRAME)`，`AtomicBool` 只允许一条待处理唤醒，隐藏时停线程并 join。DWM 异常立即返回时有 4 ms 退避。窗口仍以 16.7 ms 内完成 UI + D2D + rf-glass 为预算；实测 AMD Radeon RX 6700S、1920×1080、`Win32_VideoController.CurrentRefreshRate=180`。
- **圆角锯齿根因与修复**：初版 `CreateRoundRectRgn + SetWindowRgn` 用位图级二值裁剪，把原本矢量抗锯齿的玻璃和 D2D 描边重新切出整数像素阶梯。现在 `apply_hit_region()` 把 GDI 命中区画在矢量轮廓**外扩 2 px**处，让 rf-glass 的 `ShapeDist` coverage 与 Direct2D 圆角边缘完整呈现；弹簧未稳定时用覆盖最大 7% 过冲的静态包络，一次过渡仅约两次 `SetWindowRgn`，不再逐帧更新 GDI region。`WM_NCHITTEST` 与 `on_move` 仍按实际圆角 SDF 判断，透明区返回 `HTTRANSPARENT`；收起态对胶囊内候选点 `(862,20)/(850,8)/(860,32)` 返回 `HTCLIENT=1`，对胶囊外透明区 `(900,100)/(1000,190)/(1285,100)/(868,100)` 返回 `HTTRANSPARENT=-1`。鼠标命中区的像素级 pass-through 未做跨进程实点注入回归，当前只验证了命中判定与 GDI region 外扩逻辑。
- **Z-order 附带修复**：全屏应用隐藏再恢复时 `main.rs::show_bar()` 将主顶栏提升为 `HWND_TOPMOST`，会压在同为 topmost 的音乐岛上。`island::show()` 改为先 `ShowWindow` 再提升到 topmost band 头部；`island::raise()` 供 `show_bar()` 调用。修复后主栏切到微信再回 DeepSeek Harness、全屏隐藏恢复后音乐岛仍可见。
- **真机证据**：`LUMEN_ISLAND_PERF=1` 时每秒日志输出 `island perf: fps=… frame_avg=… frame_max=… render_avg=…`。空闲播放及悬停弹簧期间样本约 **172–180 fps**、平均帧间隔 **5.55–5.81 ms**、Direct2D overlay 绘制 **0.6–1.0 ms**，与 180 Hz 输出相符；偶发系统占用跳帧（max ~30 ms）后立即回稳。最终截图 `docs/music-island-final-expanded.png`：展开卡片圆角平滑、封面/标题/专辑/来源/三键/进度条正常，粉橙主色跟当前封面。另以最近邻 4× 放大检查收起胶囊及展开卡片的 AA 过渡。
- **状态与边界**：release 与安装件均为 **987648 bytes**，SHA-256 `C6097A33F7FC398B1A728D923EA8A426E18D1032E71A05FDB229C0F8BAC92D23`，进程 pid 28460 Responding；`LUMEN_ISLAND_PERF` 只是排障开关，最终进程已清除该环境变量重启。悬停展开截图通过发送 `WM_MOUSEMOVE` 驱动，真实鼠标悬停与按钮操作之前已由主人实际使用确认；本轮未逐项复测全部媒体按钮。顶栏歌词抓取与同步仍未实现，当前只展示专辑元数据、进度和控制。本轮改动未提交、未推送。

## 2026-12-21 00:32 — 音乐岛材质自适应与常驻胶囊收细（已安装运行）

- **反馈与根因**：主人实际使用后截图反馈「怎么改成这么黑了，大小也是显得好突兀啊」。旧 `src/island.rs` 把材质硬编码为 `dark: true`、`tint: Some([0.018, 0.024, 0.042, 0.56])`，D2D 再叠藏青/白色描边；它不跟随主栏昼夜，也不跟随主栏的应用色调。播放态常驻尺寸还是 236×32，比主栏托于 38px 顶栏里的 29px 胶囊更宽更高，悬停会从这一大块突然撑到 424×188。
- **修复**：`Island` 保存主栏传入的 `dark` 与 `tint`，`glass_opts` 直接使用这两个值；`island::update(dark, tint, cfg)` 的两个调用点（托盘菜单与主 tick）同步传入。配色对齐**现役** `src/topbar.rs`：深色用 `surface=(1,1,1,.075)`、`edge=(1,1,1,.16)`，墨色 `.957,.976,1`、soft `.89,.94,1,.74`；浅色用 `surface=(1,1,1,.36)`、`edge=(1,1,1,.62)`，深墨 `.055,.118,.216`、soft `.105,.19,.31,.66`。`main.rs::render_legacy` 里还留着更重的旧调色板，实拍对色时曾误取那一套，后来按现役渲染器修正。`themed_tone()` 在浅色下把封面主色乘 0.78 保文字与白图标对比；展开卡的标题/正文/淡字、次级按钮底、进度轨道全部随明暗取色；日间圆角主按钮与进度用加深后的封面主色。
- **尺寸/排版**：`TOP=6.5`、`COLLAPSED_H=29.0`、`COLLAPSED_R=14.5`、`ACTIVE_W=184.0`；无歌宽度保持 124，播放中高度与主栏右侧胶囊同为 29px。封面从 22 缩到 21×21，标题起点 x+32、右侧留够与 EQ 的间距，EQ 四柱右对齐到 x+base-27；展开仍为 424×188 半径 30、内容与按钮逻辑未改。收起宽度跳变由 112 降到 60，视觉更克制。
- **附带修复 Z-order**：实测主栏在浮空/满宽、昼夜状态来回切换时可能把自己放回 topmost band 头部盖住音乐岛。`island::update` 在可见时重新 `SetWindowPos(HWND_TOPMOST, SWP_NOACTIVATE|SWP_NOMOVE|SWP_NOSIZE)`；主题变化时只做一次整窗 `apply_geometry(true)` 更新 rf-glass options，非逐帧。修复后深/浅日间与夜间四态均能正常显示和悬停。
- **真机验收**：实拍深色为半透墨绿玻璃、白标题与封面主色 EQ；日间切为奶白玻璃、深墨标题与加深化后的封面主色控件，跟右侧系统胶囊同一质感。将真实指针短暂移入 `(960,20)`（测后恢复原坐标）验证：夜间展开卡是墨绿玻璃配白字和封面主色，日间展开卡是暖奶白玻璃配藏青字、蓝灰控件和进度；圆角无阶梯，进度/封面/标题/艺人/专辑/来源/三键完整。最终预览 `docs/music-island-final-expanded.png` 已替换为新版日间展开图。`LUMEN_ISLAND_PERF=1` 样本 **170.6–179.9 fps**、帧间隔均值 **5.56–5.88 ms**、D2D overlay **0.67–0.80 ms**；最终已不带 perf 变量重启。按钮点击本轮未复测，沿用上一轮逻辑；顶栏歌词仍待接入。
- **发布/状态**：release 与安装件均 **988672 bytes**，SHA-256 `48A3A9962118D2D3A8903227C34332CD2BC40DC71DA17FBD0BE485EADDD2754E`，最终运行 pid 18264；临时浅色 fixture 已关闭，真实光标已还原。收尾同步了 README、本交接与记忆；本轮改动仍未 commit/push。

## 2026-12-21 00:48 — 最大化窗口留在身后时保持满宽与染色（已安装运行）

- **反馈与复现**：主人实拍：Zen 最大化窗口在桌面上，再打开/聚焦一个未最大化的小窗口，顶栏只看焦点便变回浮空圆角。旧安装版 pid 18264 真机正常前景 `Zen` 是 `edge=true`、tint `[0.18170947,0.20829858,0.24552332,0.82]`；把普通窗口 `微信` 设为前景后日志变成 `layout edge=false shape=(12,4,1896,34) tint=None`，稳定复现。
- **根因**：`src/main.rs::tick` 只读 `foreground_mode()` / `foreground_tint()`。`src/system.rs` 的前景分类正确，但“背景里仍有一扇可见最大化窗口”从未参与顶栏形态/色源决策。
- **修复**：`src/system.rs` 抽出 `window_info_for(raw)`、`tint_for_window(hwnd,path,stem)` 与 `window_mode(raw)`，供前景和背景共用。新增 `EdgeTint { app, color }`、`maximized_backdrop_window()`：按 `EnumWindows` 返回的自上而下 Z 序找第一扇合格最大化窗口；跳过本进程、不可见、`IsIconic`、desktop shell、`WS_EX_TOOLWINDOW`、有 `GW_OWNER` 的附属窗、`DWMWA_CLOAKED`（其他虚拟桌面等），且只认主显示器 `MonitorFromPoint(0,0,DEFAULTPRIMARY)==MonitorFromWindow(h,DEFAULTTONEAREST)`。用现成 `window_mode(h)==Maximized` 分类，因此普通最大化窗口才算锚点，不在背景里把无边框全屏强升为着色条。`maximized_backdrop()` 仅在前景是普通实窗时查询；明确点桌面宿主仍返回 `None`，保留原来的浮空胶囊行为。
- **配色/绘制**：`tick` 在前景本身最大化时沿用 `foreground_tint()`；前景为普通小窗时若 `maximized_backdrop()` 找到底窗，则 `want_edge=true`、颜色取那扇最大化窗口（按 exe 路径缓存主色），文字仍显示实际焦点应用名。`set_edge_mode` / `set_glass_tint` / tick / render 日志增加 `source=` 标明染色来源；`island::update(dark,tint)` 同步拿同一个底窗材质色。焦点回到最大化窗时平滑保持该布局，不额外重建 DXGI。
- **真机验收**：新安装版 pid 20416 在同一真实桌面（Zen 最大化、微信与 DeepSeek Harness 为普通窗）重启后 `layout edge=true shape=(0,0,1920,38) ... source="Zen"`；切换到普通微信后没有回圆角，只有 `render -> dark=true tint=Some([...0.82]) source="Zen" app="微信"`。验收时实拍顶栏 `docs/verify-maximized-backdrop-fixed.png`（仅裁顶栏 1920×96，避开正文隐私）：左边显示实际焦点「微信」，整条满宽灰蓝染色直角条，与主栏/音乐岛同时正常。再把 Zen 最小化，日志回到 `tick app="DeepSeek Harness" ... tint=None source="" edge=false state=Running`（浮空）；`ShowWindowAsync(SW_MAXIMIZE)` 恢复 Zen 后又回 `layout edge=true ... source="Zen"`；随后重新聚焦普通微信，`render ... source="Zen" app="微信"` 仍保持满宽。测试完 Zen 已恢复最大化，未关闭任何用户窗口。`cargo test --release --bin lumen-bar-native` 3/3 通过。
- **发布/状态/边界**：release 与安装件均 **990208 bytes**，SHA-256 `9FC3D38A185753A1942D898FA18B20DC85D1F057C000C7ADD5D8C9D6E973BB93`，源与安装件 hash 一致，最终进程 pid 20416 Responding。验证覆盖真实最大化底窗 + 普通窗焦点切换、底窗最小化/恢复；多显示器、两扇重叠最大化窗口和所有桌面壳类型未逐项真机回归（背景锚点明确限制主显示器）。README 已同步，本轮改动仍未 commit/push。

## 2026-12-21 01:25 — 左上角实时歌词槽（已安装运行）

- **落点与界面调整**：主人的原始要求是「左上角的歌词要显示左上角的歌词，不要显示在别的地方」。音乐岛右侧曾做过一段歌词列，最终确认体验不对：右上歌词与顶部居中的播放器割裂，展开卡从 424 加宽到 824/880 也让视觉突兀。现在主栏左上角 39px 槽位直接显示当前歌词，沿用原来的蓝白强调圆点和文字基线；中央仍是原宽度的玻璃胶囊/展开卡，右侧展开卡不再画歌词、不额外加宽。`show_front_app` 关闭时仍显示歌词，无歌时才回退到前台应用名；槽宽按右侧托盘位置动态约束，超长标题交给 DirectWrite 逐字符测宽并加省略号。
- **曲库与解析**：新增 `src/lyrics.rs`。`media::snapshot()` 提供播放器曲名、艺人、总时长及外推当前进度，主循环以曲目身份变化触发 `lyrics::request(...)`，后台线程调用网易云音乐歌词接口按标题、艺人、时长匹配，解析 LRC 时间标签与双语译文；播放位置由 `index_at(pos)` 定位，时间戳重复时取最后一行、开头空白带不显示首句、纯文本按进度比例取行、纯音乐输出 `♪ 纯音乐`、间奏/前奏输出符号提示。暂停时使用冻结后的当前位置，所以歌词不会跳走；切换曲目会取消旧请求结果，停止播放清空歌词并恢复应用名。歌词缓存与界面重绘分开，槽位字符串不变不重画。
- **刷新与耗电**：主定时器从 400ms 收到 100ms，但重绘仍由状态变化门控，正常歌词约每句一次、进度秒仍只在音乐岛活跃时更新；独立歌词 HTTP/解析不在 UI 线程。左上文字仅一两帧/句变化，不影响音乐岛自己的 180Hz 弹簧线程。
- **真机验收**：`cargo test --release` **9/9** 通过（歌词解析、匹配评分、译文、索引边界、槽文本等）；release 无错误，仅原有 7 条未使用警告。安装覆盖后进程 pid **33700** Responding，安装件与构建件同为 **1088000 bytes**，SHA-256 `7F41C58B17D081CCCC8CA5B440B94A784F2D5E6F102976F7E66B1BBB78343C9E`。真实桌面正播放 Olivia Rodrigo《drivers license》时日志确认 `netease picked ... match="drivers license — Olivia Rodrigo"`、`ready ... synced=true lines=49 translated=49`；01:24:19 实拍到左上蓝点后「Just like we always talked about」，9 秒后的下一帧左上变为「Yeah, today I drove through the suburbs」，同时中上岛仍显示封面、曲名与 EQ、右侧托盘与时间未被挤压。裁存仅含顶栏的 1920×38 截图 `docs/topbar-left-lyrics.png`。本轮没有打断正在播放的歌曲，因此暂停/停止切换结合状态分支、单测和代码验收，未把人为暂停/停播列为实机复测证据；长文本省略按 DirectWrite 实测宽度逻辑落地，未对极端超长歌词逐帧做视觉截图。
- **状态**：README、HANDOFF 与记忆已同步；音乐岛、顶栏半透/自适应、最大底窗染色与左上角歌词槽已统一提交（`d5c8085`）并推送到 `origin/main`。

## 2026-12-21 08:13 — 无歌态改成「静息珍珠」（已安装运行）

- **触发与判断**：主人反馈「音乐在没有媒体播放的时候现在的样式太丑了，而且音乐符号没居中，字显示不全，我觉得直接换个风格吧」。旧无歌态用 Segoe UI Symbol 的 `♫` 硬塞进 29px 高的胶囊，另配固定 78px 宽的品牌文字区域，所以字形上下不对称、`Lumen Music` 尾部被裁掉；这不是居中差几个像素的问题，而是无歌态不应该再靠字体硬撑一个迷你播放器。
- **收起态**：`src/island.rs` 把空闲宽度从 124 改成与高度一致的 29，整条胶囊就是一颗玻璃圆珠。中心三根圆角竖条用几何自绘的「睡着的声纹」，随约 3.8 秒周期的呼吸相位变化；配套蓝色洗光、向外扩散并消隐的细环，收起时没有文字，因此不存在省略、裁切或字体基线问题。`Fonts` 里旧的 `note` 音乐字体已删除。
- **悬停展开**：无歌态改为 424×188 的待机卡片：上方固定 33.2px 外轨、扩散呼吸环与多层柔光的珍珠徽章，中央五根睡着声纹；下方「静候一首歌」与「播放音乐后，这里会亮起封面与控制」。DirectWrite 这两个格式是 leading 对齐，首版实拍发现文字偏左后，已用 `measure` 实测每行宽度并以圆珠的 `cx` 为中轴显式居中。仅无歌态变化，播放态保留既有封面、标题、艺人、专辑、来源、曲目进度和控制布局；无封面占位的播放态统一使用矢量均衡器。
- **动画门控**：空闲只在收起可见且弹簧已稳定时按 12 fps 推进呼吸帧，展开、隐藏与播放态不额外加帧；20 fps 预览实测约占单核 20.8%，考虑纯装饰慢呼吸改成 12 fps 后重新发布，未把降帧后的百分比写成实测值。430ms 间隔抓同一块 40×38 区域两帧，1520 像素中 436 像素变化、最大 RGB 差 97，确认是真实动画而非静帧。
- **验收**：`cargo check` 通过，release 构建成功（仍有 6 条既有未使用警告）。临时的 `LUMEN_ISLAND_PREVIEW_IDLE` 预览钩子只在预览二进制中使用过，最终源码已删除并通过 `grep` 复核无残留。最终安装件 `%LOCALAPPDATA%\Programs\LumenBar\LumenBarNative.exe` 为 **1104384 bytes**，SHA-256 `AA552000EC946F2C3714EE6DEA3B19594F5A926B2D3D0843A4F3F0BF25ED0D88`；无预览环境变量正常启动，进程 PID **15056** Responding。实拍复核：收起为居中的小玻璃珠；悬停文字与徽章完整居中；恢复真实播放后封面/标题/动态声纹与原控制正常（只抓顶栏区域验证，没有暂停或切换用户歌曲）。预览实拍只留临时目录，未当作正式 README 展示图。
- **工作树状态**：本轮只改 `README.md`、`src/island.rs`、`HANDOFF.md` 及记忆；工作树中另有此前未提交的歌词时钟锚点修复（`src/media.rs` 等）与托盘宿主实验（`src/trayhost.rs`），本轮没有把它们混入发布件之外的提交操作，未创建新 commit、未 push。

## 2026-12-21 08:38 — 托盘右键改为程序原生菜单（通用通知图标协议）

- **目标与方式**：主人要求顶部托盘右键弹出各软件自己的菜单，随后明确「不能每个软件都单独设置」。实现不按 exe 配置：`src/trayhost.rs` 注册隐藏的 `Shell_TrayWnd` 路由窗口，在 `WM_COPYDATA` 中记住程序的 `hWnd/uID/hwnd callback/version` 后原样转发给下游；右键用 `SendNotifyMessageW` 重放该程序自己的图标回调，不模拟界面鼠标，也不调用 RustyFiles 或某个软件专用的菜单代码。左键激活、悬停与 Lumen 自绘菜单兜底保持原样。
- **协议修正**：未回报版本的图标，旧实现只发 `WM_RBUTTONDOWN/UP`，不足以触发 v4 程序的菜单。现在 `callback_plan` 对未知版本先发 v0 按下/松开，再补发一帧 v4 打包的 `WM_CONTEXTMENU`：`wParam` 为带符号 16 位坐标锚点，`lParam` 低字为事件、高字为 uID；已知 v0/v3/v4 各自按规范发送，避免 v4 菜单双触发。发送前请求 `AllowSetForegroundWindow(pid)`，让程序自己的菜单正常取得焦点。
- **已在运行的静默图标**：仅转发 `TaskbarCreated` 不会唤醒部分开机后一直在跑的程序。新增通用 `adopt on modify`：当未知图标把自己的 `NIF_MESSAGE` 更新发到路由器时，自动登记并接管；若 `NIM_SETVERSION` 先到则缓存版本请求，等后续更新时配对，仍然没有软件名单。
- **实测**：`cargo test --release` **13 passed / 0 failed**（其中托盘回调/坐标编码 4 项），构建无新增错误。正式安装件 **1107968 bytes**，SHA-256 `27E3249D46034570EBB79C57BD1F212CAC0D4400A3FB45F132051E1D22FDF6B5`，PID **10104** 无测试环境变量正常启动。主人真实右键微信时抓到 `app=weixin pid=… callbacks=[(0,516),(0,517),(anchor,123)] fg=1`，屏幕实际出现微信原生「退出微信」菜单；G Helper 也抓到第三发带锚点的 `WM_CONTEXTMENU`。最终普通重启的日志里 8 个目标已进回调表：G Helper、两个 Explorer 项、**FlClash（启动广播没覆盖，靠后来 MODIFY 自动接管成功）**、AweSun、RustyFiles、OneNote 与微信。
- **已知边界**：DeepSeek Harness、Lumen Launchpad、Steam 是本次启动前已存在的静态图标，不回应 `TaskbarCreated`，截至验收尚未发送可接管的状态更新，因此仍走 Lumen 兜底菜单；没有为它们写特殊分支。重启软件/重新登录后可注册；纯静态且从不更新的已运行图标，公开 Win32 接口不给 Explorer 私有回调字段的查询入口。

## 2026-12-21 08:46 — 顶部预留恢复：AppBar 注册失败自动重试

- **现象与根因**：主人发现「顶层预留的空白没了」。实测桌面工作区 `(0,0)-(1920,1080)`，日志启动只有 `appbar: register=0 height=38` 后就再也没有 `appbar: pos`。`src/appbar.rs` 只在启动时对 `ABM_NEW` 尝试一次，失败便静默结束；强制结束旧实例后 Explorer 仍短暂保留旧 AppBar 注册，新实例立即注册会失败，等约 4 秒再用旧二进制启动则 `register=1`、工作区顶部恢复 38px。全屏恢复路径原先也依赖同一次注册成功。
- **修复**：`State` 记录 `registered`；`register(hwnd)` 统一启动与全屏恢复的注册逻辑，首次失败先对当前句柄 `ABM_REMOVE` 清掉可能被复用的旧绑定，再试一次；仍失败就创建 400ms 的窗口定时器持续重试，成功后销毁定时器并调用 `ABM_SETPOS`。`ABN_POSCHANGED` 仅在已注册时重设位置；暂停全屏时清除 registered 并停表，关闭时注销并停表。`ABM_SETPOS` 返回值也写日志 `applied=true/false`，不再把「尝试过」当「已预留」。
- **验证**：release 构建通过（保留原有 6 条未使用警告），`cargo test --release` **13 passed / 0 failed**。新安装件 **1108992 bytes**，SHA-256 `79BFF629EF868107C6C9E7760FFC28F38A716317559449B3B32B089302361594`；正常启动 PID **34476**，日志 `register=1 height=38 retry_pending=false`、`pos top=0 height=38 width=1920 applied=true`；`SystemParametersInfo(SPI_GETWORKAREA)` 实测 `(0,38)-(1920,1080)`，桌面可用高度 **1042**。故障来自失败后永久放弃；本次多次正常及快速重启均直接注册成功，重试分支为上机前代码审查与编译验证，未把它写成已实际触发过的日志证据。

## 2026-12-21 09:44 — 音乐岛点击封面/标题唤起正在播放的软件（已安装运行）

- **触发与范围**：主人提出「在音乐岛上点其他区域打开正在播放的软件」，随后收窄为「点击封面，标题就差不多了，其他地区就不要了」。因此只给封面和标题文字登记 `Hit::OpenSource`，没有把整张展开卡或艺人、专辑、来源徽章、均衡器等区域变成跳转按钮；暂停态点击播放仍走原控制键，待机珍珠不响应来源跳转。
- **实现**：`src/island.rs` 增加 `activate_media_source(raw_source)`。桌面播放器取自 GSMTC 的 `SourceAppUserModelId`（网易云实测为 `cloudmusic.exe`），调用已有 `tray::activate_or_launch` 优先恢复/前置已有窗口、不重启进程也不打断播放，找不到窗口时由 Shell 打开；带 `!` 的非 exe 标识视为 packaged AUMID，用 `explorer.exe shell:AppsFolder\{AUMID}` 唤起。收起态登记 21×21 封面与实测文字宽度的标题；展开态登记 76×76 封面和标题实际测宽后的文字墨迹范围。动画门槛只继续约束播控键和进度条，封面与标题在常驻胶囊及展开过程都能命中，按下和抬起必须在同一目标，避免意外触发。
- **验证**：`cargo test` **13 passed / 0 failed**，release 构建成功（保留原有未使用警告）。安装件 `%LOCALAPPDATA%\Programs\LumenBar\LumenBarNative.exe` **1110528 bytes**，SHA-256 `C413278DF0680F39F401DE9559FF1ACE11C03028FC0A4BB59456F5044303ED25`，正常启动 PID **27516** Responding，媒体读取/封面/曲目切换仍正常。两次实装期间的 `%TEMP%\lumen-bar-native.log` 记录了多条 `island: open source "cloudmusic.exe" -> activated`（09:36:44–48 四条，09:39:58–09:40:00 六条）；真实鼠标点入胶囊时前景窗口实测为网易云 PID 4408。助手自己用系统鼠标事件点中标题也写入了同一日志；合成输入那一次的瞬间前景检查仍是 DSH，说明 `activated` 表示已找到窗口并调用前置，不代表任何权限环境下都保证置前，真实用户点击的结果才作为最终放行依据。
- **边界与状态**：负向范围来自命中表逐项审查（仅 active 封面与标题 push `OpenSource`），没有为每个像素做自动化测试；packaged AUMID 分支只编译通过，未在本机找商店播放器实测。工作树修改 `README.md`、`src/island.rs`、`HANDOFF.md`；按未明确要求提交的约定没有创建 commit 或 push。

## 2026-12-22 09:35 — 控制中心补齐输入设备与麦克风静音（已安装运行）

- **触发**：主人指出旧控制中心只能选择输出设备，输入设备不能改，并希望补充实用功能。保持原有布局和明暗玻璃风格；这轮新增默认输入端点切换与默认麦克风静音，两者都操作 Windows 的实际设备，不是界面装饰。Wi‑Fi/蓝牙仍只展示状态并打开系统设置，没有加入可能瞬间断网或断外设的开关；也没有加入麦克风实时电平表，避免弹窗常驻时额外高频繁忙轮询。
- **实现**：`src/audio.rs` 抽出按数据流选择的 `endpoint_for(render)`，新增 `capture_muted()` / `set_capture_muted()` 读写默认采集端点。`src/popup.rs` 为控制中心单独加载 `audio::devices(false)`，显示最多五个输入设备；当前默认项用强调底色、描边与勾标记，整行点击切默认。麦克风按钮在未静音时显示「静音麦克风」，静音后改为强调态「麦克风已静音」，再点恢复；没有采集端点时不画按钮而显示「未检测到麦克风」。输出和输入各自最多五行，空列表保留一行提示，新的高度公式为 `372 + (clamp(输出数量,1,5) + clamp(输入数量,1,5)) * 34`；弹窗存续期间每秒的既有计时器也回读麦克风静音状态，外部改动能同步到按钮。
- **硬件与界面验收**：`cargo test --release` **14 passed / 0 failed**（新增输出/输入列表空、少量与超长高度边界测试），release 构建成功，保留原有未使用警告。安装件 `%LOCALAPPDATA%\Programs\LumenBar\LumenBarNative.exe` 为 **1115136 bytes**，SHA-256 `A6735E1E1ACBC22FA42019CCBAE70233889666B1D9B014437E907E3A9D8CE802`，正常启动 PID **29180** Responding。硬件直接调用实测本机 3 个输出、2 个输入；默认耳机麦克风切到 Realtek 阵列后系统默认端点读回为阵列，随后切回原耳机麦克风；采集静音从 `false` 写入 `true` 再恢复 `false`，每次都读回。对已安装程序打开真实控制中心（360×542，三行输出、两行输入与底部按钮均完整落位），以只发给 Lumen 自绘窗口的鼠标消息点击麦克风按钮和第二个输入行：`%TEMP%\lumen-bar-native.log` 依次记录 `control center: microphone muted=true`、`microphone muted=false`、`input -> 麦克风阵列 (Realtek(R) Audio) (default=true muted=false)`、`input -> 麦克风 (花再 Halo Space D1) (default=true muted=false)`；系统端点查询确认最终默认输入为原花再耳机麦克风、未静音，输出默认设备与音量均未变。测试后 Esc 关闭弹窗，并删除临时探针、截图和 OCR 脚本。
- **边界与状态**：只实测了当前这组三输出、两输入与一个静音按钮的点击；超出五行的折叠是确定性的 `take(5)` 与高度边界单测，没有接十个实体设备做真机验证。未测热插拔瞬间与外部软件改默认设备的实机竞态，但刷新与外部静音回读代码已接入。README、HANDOFF 与记忆同步；工作树还保留上一条音乐岛点击的未提交修改，本轮没有 commit 或 push。

## 2026-12-24 14:18 — 修复顶部预留再次消失：AppBar 工作区看护（已安装运行）

- **复现**：主人反馈「本来在顶上应该预留的40px怎么又没了」。14:11 首次查询还是 `(0,38)-(1920,1080)`，14:13 复测已掉回 `(0,0)-(1920,1080)`，并持续稳定为 0；当时 Lumen PID 8924 Responding、顶栏进程仍在，前台只是普通未最大化的 DSH 窗口 `(352,196)-(1648,1024)`，不是全屏应用，所以不是正常全屏让位。日志显示旧版 14:12–14:13 多次随 Lumen Launchpad 快速显示／隐藏执行 `bar hidden`、`appbar: suspended`、`register=1`、`pos ... applied=true`，之后桌面工作区仍被清成 0。
- **根因与修复**：旧 `src/appbar.rs` 只相信自己的 `registered` 缓存；快速 suspend/resume 后缓存仍为 true，但 Explorer 实际登记已丢失，之后再收到 `ABN_POSCHANGED` 只会 `ABM_SETPOS`，从不重新登记。新增 500ms 工作区看护定时器：在已登记且未暂停时用 `SystemParametersInfoW(SPI_GETWORKAREA)` 实测顶部；若实测 `top < wanted`，记录 `appbar: reservation missing ... forcing re-register`，先 `ABM_REMOVE`、清缓存，再走 `ABM_NEW`/重试定时器/`ABM_SETPOS`。suspend 处理器改为幂等，重复或迟到的通知只收敛到当前真实状态，不再重复登记健康实例；暂停与退出同时停掉看护计时器。真正全屏游戏让位时 `suspended=true`，看护器不会抢回。
- **预留恢复 40px**：`main.rs` 新增 `BAR_RESERVED_H=40`，AppBar 启动与设置页重新开启预留都使用它；可见玻璃条仍是 `BAR_H=38`，不改变外观，只是工作区恢复原先的 40px 预留（多出的 2px 在玻璃条下方）。删除旧的“预留高度等于显示高度”隐式假设。
- **验收**：`cargo test --release` **15 passed / 0 failed**，新增 `appbar::tests::watchdog_repairs_missing_reservation_but_not_live_or_suspended_bar` 覆盖实测0/38需修复、40健康、暂停/未登记/禁用/查询失败不误修。release 与 `%LOCALAPPDATA%\Programs\LumenBar\LumenBarNative.exe` 同为 **1115648 bytes**，SHA-256 `4B50101F43AC2762EA25D6D12C2F7C415EE1E665CFEDD25710967AB5138C1758`；旧安装件备份为同目录 `LumenBarNative.exe.bak-20261224-before-appbar-watchdog`。新进程 PID **29936** Responding，启动第一次登记后看护器真实抓到 `reservation missing workarea_top=Some(0) expected=40 registered=true; forcing re-register`，随后 `register=1 height=40`、`pos ... applied=true`；14:18:17–14:18:21 连续 8 次查询（每 500ms）工作区均为 `(0,40)-(1920,1080)`、可用高度 **1040**。本轮是真实旧故障现场上先触发一次修复，再确认稳定；未做数小时反复开关 Launcher 的长稳测试，也未改可见栏尺寸。
