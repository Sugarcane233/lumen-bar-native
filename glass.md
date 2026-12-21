# Lumen Bar 的液态玻璃：一份可移植的实现笔记

这条顶栏的玻璃不是“半透明背景 + `BackdropBlur`”。它每一帧读取显示器上真实的内容——壁纸、浏览器、视频、别的窗口——在 GPU 上做边缘折射、模糊、调色和高光，然后把结果画在自己的透明窗口里。所以拖动下面的窗口，顶栏里的颜色和轮廓会跟着动；全宽时主动染上的应用色，只是盖在这层物理玻璃上的一层很淡的色膜。

这份笔记按本仓库当前代码写，目标不是把每个私有函数抄一遍，而是让另一个 Windows 原生应用能照着做出同样的东西。想直接接入，先看[最小接入](#5-在另一个应用里接入)；想调观感，看[光学模型](#4-玻璃像素在算什么)。

## 1. 先理解分工

一个窗口上有两张独立的 DirectComposition target：

```text
 桌面 / 壁纸 / 后面的所有窗口（DWM 合成后的真实画面）
                    │
                    │  Windows.Graphics.Capture；不可用时回退 DXGI Desktop Duplication
                    ▼
        ┌───────────────────────────────┐
        │ rf-glass：后台引擎线程         │
        │ 裁取区域 → 冻结成模糊金字塔     │
        │ → PSGlass：折射、调色、边缘高光  │
        └───────────────┬───────────────┘
                        │ 预乘 alpha 的 BGRA swapchain
                        ▼
             DComp target，topmost = false（在下面）
 ─────────────────── 同一个 HWND ───────────────────
             DComp target，topmost = true（在上面）
                        ▲
                        │ 预乘 alpha 的 BGRA swapchain
        ┌───────────────┴───────────────┐
        │ 应用自己的 D3D11 + Direct2D     │
        │ 透明/半透明色、边框、文字、图标   │
        └───────────────────────────────┘
```

- **下层 `rf-glass`** 只负责玻璃像素：折射过来的背景、渐变、边缘弯折带和可选的高光、阴影。它不画你的按钮或文字。
- **上层 Direct2D/DirectWrite** 是正常的前景合成层。它可以完全透明，也可以铺一层半透明色。顶栏里的牛奶白、烟灰色、细描边和文字都在这里。
- **窗口本身必须让这两层透出来**。`src/main.rs:1067-1093` 创建的是带 `WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE` 的 `WS_POPUP`；不设置 `WS_EX_LAYERED`，也不用 `SetLayeredWindowAttributes`。无重定向位图让这个 HWND 交给 DirectComposition，而不是先被 GDI 画成不透明的一块。

仓库里对应关系：

| 位置 | 职责 |
|---|---|
| [`vendor/rf-glass/src/lib.rs`](vendor/rf-glass/src/lib.rs) | 对外 API、进程内所有玻璃窗的注册表、线程安全的命令发送 |
| [`vendor/rf-glass/src/engine.rs`](vendor/rf-glass/src/engine.rs) | 引擎线程：窗口生命周期、抓屏节奏、何时复用背景、何时重新绘制 |
| [`vendor/rf-glass/src/capture.rs`](vendor/rf-glass/src/capture.rs)、[`wgc.rs`](vendor/rf-glass/src/wgc.rs) | 抓屏和回退路径、自己的窗口排除、显示器变化处理 |
| [`vendor/rf-glass/src/gpu.rs`](vendor/rf-glass/src/gpu.rs) | D3D11 管线、纹理金字塔、常量缓冲；`Look::regular` 把四个滑块翻译成光学参数 |
| [`vendor/rf-glass/src/glass.hlsl`](vendor/rf-glass/src/glass.hlsl) | `PSCrop`、`PSDown`、`PSGlass` 等着色器 |
| [`src/gfx.rs`](src/gfx.rs) | 宿主的前景表面：D3D11 + DXGI composition swapchain + DComp + Direct2D |
| [`src/main.rs`](src/main.rs) | 顶栏的创建、`rf-glass` 的挂载、几何/昼夜/染色同步 |
| [`src/topbar.rs`](src/topbar.rs) | 前景的玻璃膜、细边、文字、图标实际绘制 |
| [`src/island.rs`](src/island.rs) | 音乐岛的胶囊 ↔ 展开卡：弹簧、合并几何更新、D2D 与玻璃同步 |
| [`src/config.rs`](src/config.rs)、[`src/popup.rs`](src/popup.rs) | 用户能调的四个参数和预设 |

本仓库 vendoring 的是 RustyFiles 的 `rf-glass` 1.3.1（MIT，见 [`vendor/rf-glass/LICENSE`](vendor/rf-glass/LICENSE)）。Lumen 在它上面加了一个小的 `GlassOptions::tint: Option<[f32; 4]>`，用于按应用或按封面染一层很深的同色相，其余仍是引擎原有能力。

## 2. 一帧玻璃的完整生命周期

1. **抓屏并裁区域。** 引擎从显示器镜像里取真实桌面。它只把玻璃形状附近的一块送进后续管线：形状本身加上周围一圈余量，因为边缘要向内采样“更远一点”的背景。坐标和尺寸以设备像素为准。
2. **建立模糊金字塔。** `PSDown` 把裁出的区域逐级减半，最多九级（第 0 级是原图）。降采样是抗锯齿的，随后按所需模糊半径选择层并用三线性过滤取回；不需要往下走到最低清单一层就能得到连续变化的模糊程度。
3. **一个 pass 算完整块玻璃。** `PSGlass` 对形状内每个像素算：圆角距离、法线和弯曲带深度 → 折射采样位置 → 清晰/模糊背景的混合 → 饱和度、明暗、对比、色膜 → 边缘高光与内阴影 → alpha。它输出预乘 alpha 的 BGRA，画到引擎自己的 composition swapchain 上。
4. **DWM 合成。** 引擎的 target 在下，应用 `gfx.rs` 的 target 在上。上层透明的地方直接看到下层；上层画了半透明膜的地方是在物理玻璃之上再叠色。最后才是桌面输出。

不是每帧都从第 1 步重来：

- 只动**形状**（位置、宽高，及伴随的圆角半径）时，`set_options` 走便宜路径：只更新常量缓冲重画 `PSGlass`，继续用缓存背景与模糊层。岛的展开、顶栏从浮空胶囊变成全宽，都吃这条路径。
- 改 `dark`、`tint`、`cut_corners` 或单独改圆角，需要重新准备背景。DPR 改变属于后一类。
- `set_look` 是**进程级**设置，改一次所有挂载窗口的红绘；设置面板拖动滑块可以逐步调用，但它不是形状动画那条零成本路径。

引擎自己也有省电节奏：窗口被盖住、不在前面或不可见时会降速、暂停或标记重画。Lumen 希望动态壁纸上的玻璃一直跟屏刷新，所以在启动引擎线程前设置 `RUSTYFILES_GLASS_BG_FPS=0`（`src/main.rs:1034-1039`）。调试时设 `RUSTYFILES_GLASS_STATS=1`，引擎每五秒会报告抓到的帧、呈现的帧、跳过数以及准备/玻璃 pass 的平均耗时（见 `vendor/rf-glass/src/lib.rs:60-61`）。

## 3. 背景怎么抓，以及“看不见自己”有多重要

玻璃窗口必须从自己的背景里排除，否则会抓到上一帧的自己，形成递归镜屋，画面会拖影、发糊、闪。

- 走 Windows.Graphics.Capture 会话时，引擎把自己的窗口放进该捕获会话的排除名单。这只影响它自己的抓图，不会把窗口从系统截图、录屏软件里藏起来。
- 新系统不支持所需的捕获能力时，crate 会回退到 DXGI Desktop Duplication 配合逐窗口显示亲和性（`WDA_EXCLUDEFROMCAPTURE`）。这条回退路径有代价：挂着玻璃的窗口在系统级截屏和屏幕共享里可能会消失。移植到别的应用时先确认实际走的是哪条路径，并让引擎正常 `detach`，引擎才会清理亲和性。
- 玻璃显示的是 DWM 合成后的画面，所以它背后若有播放中的视频，反射也会跟着动；它不读取你自己的 Direct2D 内容作为“背景”。
- 引擎会处理旋转、DPI、显示器和 HDR 来源；Lumen 真机验证环境是 Windows 11、100% 缩放的 1920×1080。第一次运行不要假设初始化必定成功，读 `state(hwnd)`。

## 4. 玻璃像素在算什么

这一节是“想调得像它”时最有用的部分。源码数值在 `vendor/rf-glass/src/gpu.rs:172-200` 的 `Look::regular` 和 `glass.hlsl`；这里用 CSS 像素叙述，设备像素先乘每 CSS 像素的设备数 `s`。

### 4.1 圆角与弯折带

形状是有符号圆角矩形，内部为负距离，轮廓处为零；边缘的 alpha 用约一个设备像素宽的覆盖渐变抗锯齿。**弯折带宽度 `B`** 不是整块玻璃的高度，只是沿轮廓向内的那条“边缘透镜”：

```text
B = max(4, min(max_bezel, 短边长度 × bezel))      // CSS px
```

默认 `bezel = 0.421`、`max_bezel = 44`。短边不足 160 CSS px 的小形状，`Look::sized` 还会把 bezel 比例压到不超过短边的三分之一，避免一个小胶囊整条都被弯边占了。另有一个每窗口的硬上限 `set_rim_cap(hwnd, Some(px))`，应在首次 attach 前设置，小面板可以用它收出头尾的细边。Lumen 的弹出面板就在挂载前调了 `set_rim_cap(hwnd as isize, Some(14.0))`（`src/popup.rs:345`）。顶栏和音乐岛没有额外 cap，使用“短边三分之一”的自动限制。

**弯折深度 `T`**：

```text
T = B × depth
```

`depth` 由折射滑块映射，默认值点是 1.6，满档 2.4。边缘处给背景一个向内朝中心的位移：深度比例 `t` 从轮廓的 0 走到弯折带内沿的 1。

```text
q(t) = t × (4 - t × (6 - t × (4 - t))) = 1 - (1 - t)^4
高度轮廓 = q(t)^(1/4)
```

这条“圆肩”在轮廓处斜率最大、向内平顺收平。斜率给出局部入射角，再以折射率约 1.5 做 Snell 偏折，位移大小约为 `T × tan(i - r)`，方向沿该点圆角矩形的内法线。透明窗口自己切圆角时，真实轮廓用的是玻璃半径 `r`；内部法线用半径 `max(r, B)` 的代理圆角算，避免小半径下法线发尖，在边缘出现第二道生硬的折射轮廓。`dispersion > 0` 会让 R/G/B 用不同折射率采样，产生彩色棱线；Lumen 的 `Look::regular` 把 dispersion 留为 0，看到的是干净的中性玻璃和白色珠光高光。

### 4.2 清晰背景与霜化背景

- 裁出的背景经 `PSDown` 变成九级以内的金字塔。`Look::regular` 中 frost 滑块的**默认点**是 10.351 CSS px（对应参数 52），0 时为 0、100 时是 20；所需层数约为 `log2(max(1, 1.2 × 模糊半径))`，层间三线性插值。模糊同时承担两层作用：把背景变成可读性好的柔和色块，以及减小更强的折射采样可能带出的高频噪点。
- 霜化不是整块均匀铺开。边缘弯折区在轮廓处只保留约 12% 的霜化程度，往内部很快恢复到完整模糊；所以同一个像素先决定“从哪个位置取背景”，再决定取回的内容有多糊。
- 清晰的一侧走各向异性的 `SampleGrad`；当采样足迹的长边小于约 1.5 像素时，用 Catmull-Rom 双三次采样与它平滑过渡，避免锐利的界面文字在斜向位移后出现锯齿或像素块。清晰与模糊两条路径按层数比例混合，不产生“半格”跳变。

### 4.3 颜色

所有调色在**编码后的 sRGB 值**上做，不是先把背景转线性光再算。这偏离“物理正确”的渲染习惯，却是观感刻意的一部分：玻璃应当轻、明亮，尤其在浅色背景上；将背景降饱和换成线性亮度处理容易变灰、发闷。移植时别顺手把它改成线性空间，否则原来的参数就不再是同一个视觉效果。

顺序大致是：

1. **饱和度**：围绕亮度拉开/压回色彩。参数 0/默认/100 对应内部约 1.0/2.252/3.0 倍。
2. **背景压暗/对比**：深色主题背景亮度的 `lum` 默认 0.80，浅色保持 1.0；对比深色 1.0、浅色 0.90（约在 `0.5` 附近收放）。
3. **色膜**：`color = lerp(color, tint.rgb, tint.a)`。深色默认色是 `rgb(20,20,24)`，浅色是白；alpha 才是膜厚。这里的 `tint` 是物理玻璃自带的调色档，跟上面额外传入的应用色不是同一个东西。

四个公开滑块不是直接数值，而是围绕出厂默认点 `(52, 50, 67, 62)` 的分段线性映射（`LookParams::DEFAULT`）：

| 滑块 | 0 时内部值 | 滑块到默认点时的值 | 100 时内部值 |
|---|---:|---:|---:|
| `frost` | 0 | 10.351 px（点 52） | 20 px |
| `tint`（深色） | α 0，lum 1.0 | α 0.10，lum 0.80（点 50） | α 0.20，lum 0.60 |
| `tint`（浅色） | α 0 | α 0.70 | α 0.92 |
| `refraction` | depth 0 | depth 1.6（点 67；`bezel` 和 `max_bezel` 不随滑块变） | depth 2.4 |
| `saturation` | 因子 1.0 | 因子 2.252（点 62） | 因子 3.0 |

Lumen 自己的 `Config` 缺省更清透也更“厚边”：`(frost, tint, refraction, saturation) = (24, 34, 88, 68)`（`src/config.rs:41-44`）。所以看见 `LookParams::DEFAULT` 的 52/50/67/62 时不要误以为顶栏用的是它。以 Lumen 缺省为例，实际玻璃是：模糊约 4.78 px；深色 tint alpha 约 0.068、背景亮度系数约 0.864；浅色 tint alpha 约 0.476；depth 约 2.109；饱和度因子约 2.370。设置里的三档预设是清透 `(14,22,92,58)`、标准 `(24,34,88,68)`、霜化 `(78,58,48,42)`（`src/popup.rs`）。

### 4.4 高光：白色镜缘，不是发光边框

边缘高光在同一个 `PSGlass` 里算，不增加 pass。它只活在弯折带附近，用轮廓向内的距离 `D` 决定衰减：

- 主光方向默认 `-135°`，在 y 轴向下的屏幕坐标里指向左上方。圆角矩形的外法线与光方向点乘，正对光的一侧得到集中的正面高光；背对光的一侧还有强度约为前者 55% 的反向散射。
- 第一层是窄高斯线，宽度 `max(rim_width, 1/s)` CSS px（默认宽度 0.3 CSS px，至少保证一个设备像素），由正面/背面受光决定明暗，保证斜角仍有细细的反光。
- 第二层是更宽的柔光晕，宽度约 `0.55 × B`，强度较低（正面约 0.22，背面还打个折扣），让强光一侧从细线向外柔和铺开。
- 轮廓内侧还有一点极弱的暗线阴影（`shade = 0.03`），给透明边缘一点“厚度感”；它同样被 `aa` 限制在形状内。

最终白色珠光以 alpha 形式叠到调色后的玻璃颜色上，`rim = 0.25` 是整体强度控制。Lumen 关掉色散，所以这圈高光是中性的银白，不会一边青一边红。它也不是 Neon 外发光：外面没有溢出的白边；若上层 Direct2D 又画了一圈 0.8 px 的白色 hairline，应把 shader 的 rim 当作很轻的底光，两边都开大就会显脏、像塑料壳。

### 4.5 透明输出

`PSGlass` 写预乘 alpha：形状外基本为 0（只有启用了 `Shadow` 才在形状外的透明余量里加柔和黑影，Lumen 没启用 `Shadow`）；形状边缘 alpha 由抗锯齿覆盖、墙角折射/高光和 opacity 合成。正因如此，上层 D2D 面板才能“透明处透出下层玻璃，涂色处只轻轻盖一层”。前景 swapchain 一旦对整窗清成不透明色，下层怎样折、怎样亮都看不见了。

## 5. 在另一个应用里接入

### 5.1 依赖和前提

- 目标是 Windows 原生桌面应用，最好已经是 D3D11/DirectComposition。如果你的内容目前完全由 GDI 或某个自绘画布绘制到一个不透明 HWND，先得给它做一张透明、预乘 alpha 的 D3D 合成表面；只加这个 crate 并不会替你把普通窗口变透明。
- 根 [`Cargo.toml`](Cargo.toml) 是 edition 2024，直接依赖 `windows = 0.62` 对应的 Win32/Direct3D/Direct2D/DirectWrite/Dwm/Gdi/Imaging 等 feature；release 用 `opt-level = "s"`、LTO、单 codegen unit、strip。复制 `vendor/rf-glass/`，在依赖里用路径引用即可；它的 `Cargo.toml` 自己带 `windows`/WinRT 相关依赖，不需要宿主也启用抓屏 feature。
- `rf-glass` 的每个进程共享一个引擎线程、一份 `LookParams`。先 `attach` 的第一个窗口会启动线程；可以有多个玻璃窗，Lumen 同时有顶栏、音乐岛和弹出面板。

### 5.2 最小调用顺序

下面是接入骨架；可直接对照 [`src/main.rs:1067-1117`](src/main.rs) 的创建挂载段和 [`src/island.rs:466-522`](src/island.rs) 的显示/隐藏段。

```rust
use rf_glass::{GlassOptions, GlassState, LookParams};

// 1. 你负责创建 HWND 和背后的 D3D11/DComp swapchain。
//    HWND：WS_POPUP，ex 含 WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW
//          | WS_EX_TOPMOST | WS_EX_NOACTIVATE；不要 WS_EX_LAYERED。
let hwnd = create_popup_without_redirection_bitmap();
let mut overlay = MyD2DOverlay::new(hwnd, /*w*/ 1920, /*h*/ 38); // 你实现的 src/gfx.rs 那部分

// 2. 先显示窗口，再让玻璃挂上来。次序在真机上是重要的经验。
unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
unsafe { SetWindowPos(hwnd, HWND_TOPMOST, /*…*/) };

// 3.（可选）在 attach 前给某个小窗口收窄弯折带。
rf_glass::set_rim_cap(hwnd.0 as isize, None); // 或 Some(14.0)

// 4. 全局光学参数：在任何线程设都行，attach 前后都可以。
rf_glass::set_look(LookParams {
    frost: 24.0, tint: 34.0, refraction: 88.0, saturation: 68.0,
});

// 5. 挂载。shape、radius_px 全是设备像素，相对 HWND 客户区左上角。
//    示例：1920×38 的透明整屏条，中间浮一枚 1896×34 的胶囊。
let accepted = rf_glass::attach_with(
    hwnd.0 as isize,
    GlassOptions {
        dark: true,
        tint: None,                       // 本地扩展；None = 用主题玻璃自带的色调
        radius_px: Some(17.0),
        cut_corners: true,                // 自己剪出圆角，角外透明
        shape: Some([12.0, 4.0, 1896.0, 34.0]),
        shadow: None,
    },
);
assert!(accepted || matches!(rf_glass::state(hwnd.0 as isize), GlassState::Failed(_)));
```

`attach_with` 的返回值只表示“请求被接受 / 已经挂载”或“请求阶段就失败”，第一张玻璃帧是异步出的。`GlassState::Starting → Running` 后算真正成功，`Failed(reason)` 表示引擎已放弃并清理；不要永远停在“以为成功了”。窗口隐藏后再次显示可以用 `rf_glass::shown(hwnd)` 主动要一帧。

之后你的 UI 线程只需做这些小事：

```rust
// 几何变化：使用同一个新形状和圆角，一次调用。不要分别先改宽再改圆角。
rf_glass::set_options(hwnd.0 as isize, new_options);

// 只换明暗主题或应用 tint：复用同一个入口。
// new_options 的 shape / radius / cut_corners 与旧值保持相同。
rf_glass::set_options(hwnd.0 as isize, themed_options);

// 背景明暗：引擎从它本来就要读的能量里顺手算出，不额外开 pass。
if let Some(luma) = rf_glass::backdrop_luma(hwnd.0 as isize) {
    let use_dark_theme = luma < 0.45; // Lumen 的阈值，可自己调
}

// 鼠标第一次进入这个 HWND 时通知一次；被盖住或冻结的窗口需要它恢复全速。
rf_glass::pointer_over(hwnd.0 as isize);

// 滑块拖动：进程内所有玻璃一起更新。
rf_glass::set_look(rf_glass::LookParams { frost: 30.0, ..rf_glass::look() });

// 销毁或长期不再使用时释放，引擎才会撤销捕获排除并清掉窗口条目。
rf_glass::detach(hwnd.0 as isize);
```

前景层的每帧绘制仍是普通 Direct2D：`BeginDraw` → `Clear(alpha=0)` → 画半透明膜、文字图标 → `EndDraw` → `Present`。Lumen 的 `gfx.rs` 这样封装，音乐岛为了跟 180 Hz 屏幕同步，用 DwmFlush 时钟线程和 `Present(0, …)`；普通顶栏直接用 `Present(1, …)` 阻塞到合适时刻。和 `rf-glass` 的交接不是等它的 Present 完成，而是双方消费同一份桌面状态，在同一个 UI 帧更新几何。

### 5.3 其他公开开关（不是每条都需要）

- `set_effects(hwnd, GlassEffects)` 同样走便宜路径，按边调 rim 强度或加一个裁剪矩形，适合边框渐隐一类的微动效；本应用 Lumen 目前没调用它。
- `set_lens(hwnd, slot, Option<LensSpec>, animate)` 可在玻璃上再放最多 8 枚滑块式“透镜”（列表选中项的玻璃片），`LensSpec` 指定矩形、裁剪框、圆角和保持身份用的 `key`；Lumen 没用到。
- `set_freeze_when_behind`、`set_freezable`：被盖住时冻结预算；dock、菜单、面板这类永远不是“前台”的窗口要保持可冻。Lumen 目前也没开启这套，而是自行控制窗口显示与 FPS。
- `attach(hwnd, dark)` 就是 `GlassOptions::window(dark)` 的捷径：整窗玻璃，交给系统圆角，不传 shape。Lumen 的顶栏是反例：它要自由形状、自己的圆角和自己的边缘高光，所以全部用 `attach_with`。

## 6. Lumen 实际怎么使用它

### 顶栏：一张常驻背景，胶囊和直条只改形状

主顶栏的 HWND 是**整段顶带**的透明表面：宽等于显示器宽度，高 38 设备像素；浮空时玻璃形状只是 `(12, 4, W-24, 34)`、半径 17 的胶囊，窗口其余部分透明。应用最大化后，形状改为整条 `(0, 0, W, 38)`、半径 0；它没有重建 surface，也没有把胶囊拖到左边。`rf_glass::set_options` 识别到只有形状和半径变，直接从已有背景重画，因此窗口最大化/还原时玻璃折射不会黑闪或重抓一帧。

之后:

- `dark` 由引擎反馈的背景平均亮度决定；有明确的自定义 tint 时固定为深色。
- 前景 Direct2D 画在物理玻璃上：浅色日子叠约 36% 的白色内膜、极细的珠光描边、深墨蓝字；深色日子只叠约 7.5% 的冷白膜、较淡的白边、亮珠光字。它还会画胶囊等内部控件的半透明底。别把这些颜色当玻璃本身；换壁纸时变化最大的是下层，膜和字只是轻罩在上面。
- 夜里看到的薄薄轮廓是两份贡献：下层 shader 的白色 rim，加上层 D2D 的 0.8 px `sheen` 描边。所以 `glass.hlsl` 的 rim 故意做得克制。

### 应用自适应着色：给整块玻璃传显式 RGBA

`GlassOptions.tint` 是 Lumen 对 crate 的本地扩充。设置后，它在正常 graded + tint 后再叠一层显式颜色，alpha 由调用者给。计算位置见 `engine.rs` 的 `set_options`/绘制准备段；`tint` 被纳入 `only_the_shape_differs` 比较，所以染色的改变不是形状动画那条便宜路径。

Lumen 的用法不是直接把封面平均色当 RGBA 丢上去，而是 `src/system.rs` 的 `rgb_to_tint`：

1. 从封面/窗口图标主色或内置品牌色拿到 sRGB `[r,g,b]`。
2. 解码到线性光，算亮度，若高于约 `0.035` 就整组等比压到亮度 `0.035`（保留色相和比例）。
3. 编码回 sRGB，alpha 设为 `0.82`。

也就是“同一色相、很深的染液”，不是盖一块鲜亮色板。纯色膜叠在白底上容易被提亮成粉彩色，会令本来要衬托的珠光字发灰；压暗后深色主题在任何壁纸上仍是一块有品牌倾向的对比底。`dark = true` 同时固定。按前台窗口切换时缓存折算结果，只调 `set_options`，不重建引擎。全屏应用隐藏时清掉 tint；最大化无标题桌面宿主不算应用、保持浮空和原色。

### 音乐岛：让玻璃形状做弹簧动画，画面和背景仍不打架

音乐岛是另一个独立 topmost HWND，客户区 480×216，玻璃只占居中的一块，周围透明给展开留空间。收起时玻璃是 124 或 184 宽、29 高、半径 14.5 的小胶囊；展开到 424×188、半径 30。一个带轻微过冲（最高约 1.07）的 spring 描 t 从 0 到 1，宽/高/圆角/位置都由 t 同帧算出；鼠标离开还有 130 ms 宽限，防止边缘抖动。展开期间每帧调用 `set_options` 更新这组几何，但 `dark`、`tint`、`cut_corners` 等其它参数不变，于是 rf-glass 只更新常量缓冲并重画，D2D 前景在同一次节拍里淡入展开内容、收起内容淡出。这就是为什么玻璃在成长时下面的封面和壁纸没有跟着被反复模糊/重抓，既省 GPU 又不抽帧。

细节上，island 还在窗口上设了圆角 region 做命中/裁剪，而真正的玻璃圆角轮廓以 shader 矢量抗锯齿为准；窗口自身没有可见的不透明背景。展开后封面主色会改玻璃的 `tint`，那一刻需要重做调色结果，但动画期间其余帧仍然复用。

## 7. 调参时先看这里

- **想更清透、更跟手**：降 `frost` 让背景更清晰，或加 `refraction` 让边缘弯折带更厚；透明度主要看 `tint`（Lumen 缺省 34 已很薄）。`saturation` 高容易把桌面壁纸的颜色放大成过饱和色块，低则回到背景原色。
- **边缘像粗白框**：那是 rim 可见区随 B 变大。给小的异形窗 `set_rim_cap`，或提高短边/阈值意识；检查上层是不是又画了过亮 hairline。单纯降 `rim` 内部数值不是对外 API，最直接是减少 B 和别叠两道白边。
- **胶囊是实心奶白块、看不见折射**：上层 Clear 成了不透明，或全宽铺了高 alpha 填充把下层盖没了；也可能走回退抓屏且 `state` 失败。先确认引擎状态，再查 alpha。
- **玻璃里反复看到自己/条纹台阶**：捕获排除没生效、走错后端，或你又在窗口内部绘制了第二张复制背景。保持窗口透明、让引擎抓屏并排除自己。
- **某块屏、混合显卡或多显示器环境里空白**：读 `GlassState::Failed(reason)` 和日志。引擎可能需要时间重新初始化，也可能在这个显示组合上建不起来；宿主必须有稳妥的回退（不透明或纯色背景）。
- **动画时卡顿**：确认几何更新是一帧一次 `set_options`，别先 `set_options(新宽旧圆角)` 再补一次圆角；两者分开发会要求重新准备整层。别在动画里反复改 `tint`/`dark`/`set_look`。Lumen 音乐岛用独立 DwmFlush 节拍加非阻塞 Present，使 180 Hz 屏幕上的玻璃动画约 170–180 fps。
- **CPU/GPU 一直满速**：默认后台节流已经不错，但逐显示帧跟随也要主动付成本；Lumen 只有主顶栏进程明确设 `RUSTYFILES_GLASS_BG_FPS=0`。笔记本上若舍不得这预算，不要设，或自己按窗口可见性暂停玻璃绘制。
- `backdrop_luma` 只在一次成功玻璃绘制后才有值，早期是 `None`；别拿默认 0 当“黑色背景”。显式自定义 tint 是深度染色，算亮度前别把它误当系统明亮主题。

## 8. 读源码的入口

按“想弄清什么”跳：

- 对外调用、参数含义、线程模型：[`vendor/rf-glass/src/lib.rs`](vendor/rf-glass/src/lib.rs)。重点 `LookParams`、`GlassOptions`、`attach_with`、`set_options`、`set_look`、`set_rim_cap`、`backdrop_luma`、`state`。
- 四个滑块如何变成数字：[`vendor/rf-glass/src/gpu.rs`](vendor/rf-glass/src/gpu.rs) 的 `Look::regular`（约 169–200 行）；常量缓冲 `Cb` 紧随其后。
- 实际公式：`glass.hlsl` 的圆角距离/法线、Snell 位移、层间采样、调色、rim 与阴影。查 `ShapeDist`、`HeightProfile`、`RimShift`、`TapSmooth`、`ApplyGradeTint` 等名字。
- 什么时候重建、什么时候只重画：[`vendor/rf-glass/src/engine.rs`](vendor/rf-glass/src/engine.rs) 的 `set_options`、`only_the_shape_differs`、`only_the_shape_and_radius_differ` 及呈现循环。
- 如何把这一层叠在自己的窗口上：[`src/gfx.rs`](src/gfx.rs) 全文很短，和 [`src/main.rs`](src/main.rs) 的 `create`/`tick`；动态形状：[`src/island.rs`](src/island.rs) 的 `apply_geometry`、`tick`、`render`。
- 顶栏颜色的实际 alpha 和排版：[`src/topbar.rs`](src/topbar.rs)。

## 9. 上游与许可证

`rf-glass` 是 RustyFiles 开源的玻璃引擎，本仓库保留了它的 [`LICENSE`](vendor/rf-glass/LICENSE)（MIT）。本文的解释和数值来自这个 vendored 副本；Lumen 的改动集中在 `GlassOptions::tint`、宿主接线、顶栏/音乐岛的绘制与节奏，以及上述滑块缺省值。若把代码搬去自己的项目，保留 MIT 许可与版权声明即可。
