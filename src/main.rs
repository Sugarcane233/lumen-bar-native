// Lumen Bar — pure Rust native vertical slice.
// Win32 popup window (no redirection bitmap) + DirectComposition + Direct2D/DirectWrite overlay,
// with RustyFiles' rf-glass (D3D11 + HLSL optics) drawing the live Liquid Glass behind it.

#![windows_subsystem = "windows"]
#![allow(unsafe_op_in_unsafe_fn)]
mod tray;
mod audio;
mod appbar;
mod config;
mod gfx;
mod island;
mod lyrics;
mod media;
mod popup;
mod system;
mod topbar;
mod trayhost;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Mutex as StdMutex, OnceLock};

const WM_APP_SYNC: u32 = 0x8000 + 1;
/// Height of the reserved band and the full-width edge bar. The floating capsule
/// shares its bottom edge with this band, so the work area matches what we draw.
const BAR_H: i32 = 38;
/// Space reserved from maximized windows. Keep the original roomy 40 px
/// work-area inset while the visible surface stays a slim 38 px.
const BAR_RESERVED_H: i32 = 40;
/// The visible floating capsule: 34 px tall, ending at BAR_Y + BAR_VISIBLE_H == BAR_H.
const BAR_X: i32 = 12;
const BAR_Y: i32 = 4;
const BAR_VISIBLE_H: i32 = 34;
const BAR_RADIUS: f32 = 17.0;
/// Breathing room between the outer capsule and the inset control pills.
const BAR_PILL_INSET: f32 = 4.0;
static CFG: OnceLock<StdMutex<config::Config>> = OnceLock::new();
static BAR: AtomicIsize = AtomicIsize::new(0);
fn cfg_cell() -> &'static StdMutex<config::Config> { CFG.get_or_init(|| StdMutex::new(config::Config::default())) }

fn on_popup_event(ev: popup::PopupEvent) {
    match ev {
        popup::PopupEvent::ConfigChanged(mut c) => {
            let (old_auto, old_reserve) = cfg_cell()
                .lock()
                .map(|g| (g.autostart, g.reserve_space))
                .unwrap_or((false, true));
            // ── side effects that must happen outside the lock ────────────────
            if c.autostart != old_auto {
                let exe = std::env::current_exe()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                match config::set_autostart(c.autostart, &exe) {
                    Ok(()) => log(&format!("autostart -> {}", c.autostart)),
                    Err(e) => {
                        log(&format!("autostart failed: {e}"));
                        c.autostart = old_auto;
                    }
                }
                c.autostart = config::autostart_enabled();
            }
            if c.reserve_space != old_reserve {
                if c.reserve_space {
                    appbar::start(BAR_RESERVED_H);
                } else {
                    appbar::stop();
                }
                log(&format!("appbar reserve -> {}", c.reserve_space));
            }
            let _ = config::save(&c);
            if let Ok(mut g) = cfg_cell().lock() { *g = c; }
            let h = BAR.load(Ordering::SeqCst);
            if h != 0 { unsafe { let _ = PostMessageW(Some(HWND(h as *mut core::ffi::c_void)), WM_APP_SYNC, WPARAM(0), LPARAM(0)); } }
        }
        popup::PopupEvent::VolumeChanged(_, _) => {}
        popup::PopupEvent::Quit => unsafe { PostQuitMessage(0) },
    }
}

use std::cell::{Cell, RefCell};
use std::fs::OpenOptions;
use std::io::Write;

use windows::core::{w, Interface};
use windows::Win32::Foundation::{HMODULE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED, ID2D1Bitmap1, ID2D1DeviceContext,
    ID2D1Factory1, ID2D1Image, D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_ROUNDED_RECT, D2D1_INTERPOLATION_MODE_LINEAR,
};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    IDWriteFactory, IDWriteTextFormat,
};
use windows::Win32::Graphics::Gdi::{CreateRectRgn, CreateRoundRectRgn, SetWindowRgn};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIDevice, IDXGIFactory2, IDXGIOutput, IDXGISurface, IDXGISwapChain1,
    DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, GetSystemMetrics,
    PostQuitMessage, RegisterClassW, SetTimer, SetWindowPos, ShowWindow,
    TranslateMessage, WNDCLASSW, WM_DESTROY, WM_TIMER, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, SW_HIDE, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
    AppendMenuW, CreatePopupMenu, DestroyMenu, TrackPopupMenu, SetForegroundWindow, PostMessageW,
    MF_STRING, MF_SEPARATOR, TPM_RIGHTBUTTON, TPM_RETURNCMD,
    TPM_TOPALIGN, WM_NULL, WM_MOUSEMOVE, WM_LBUTTONUP, WM_RBUTTONUP,
    LoadCursorW, IDC_ARROW,
};

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_NCHITTEST: u32 = 0x0084;
#[repr(C)]
struct TrackMouseEventData { cb_size: u32, dw_flags: u32, hwnd_track: HWND, dw_hover_time: u32 }
#[link(name = "user32")]
unsafe extern "system" { fn TrackMouseEvent(lptrackmouseevent: *mut TrackMouseEventData) -> i32; }

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    /// Window notifications that arrived while a bar handler was still on the stack.
    /// They are replayed by `drain_pending` after the RefCell borrow is released.
    static PENDING: Cell<u32> = const { Cell::new(0) };
}

const PENDING_LEAVE: u32 = 1;
const PENDING_TICK: u32 = 2;
const PENDING_SYNC: u32 = 4;

/// Run `f` on the bar state, then replay housekeeping notifications that were
/// deferred while `f` held the borrow. `ShowWindow` / `SetForegroundWindow` /
/// `TrackPopupMenu` can dispatch window messages reentrantly; borrowing the same
/// RefCell twice used to panic and leave the window painted as "not responding".
fn with_app(f: impl FnOnce(&mut App)) {
    let held = APP.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            if let Some(app) = slot.as_mut() {
                f(app);
                return true;
            }
        }
        false
    });
    if held {
        drain_pending();
    }
}

fn clear_hover(a: &mut App) {
    let was = a.hover.take().is_some() || a.hover_more;
    a.hover_more = false;
    if was {
        unsafe { a.render() };
    }
}

fn sync_from_config(a: &mut App) {
    let c = cfg_cell().lock().map(|g| g.clone()).unwrap_or_default();
    a.pinned = c.pinned.clone();
    rf_glass::set_look(c.look());
    a.last_tray = std::time::Instant::now() - std::time::Duration::from_secs(10);
    a.hover = None;
    a.hover_more = false;
    a.tick(true);
}

fn drain_pending() {
    loop {
        let bits = PENDING.with(|p| p.replace(0));
        if bits == 0 {
            break;
        }
        if bits & PENDING_LEAVE != 0 {
            with_app(clear_hover);
        }
        if bits & PENDING_TICK != 0 {
            with_app(|a| a.tick(false));
        }
        if bits & PENDING_SYNC != 0 {
            with_app(sync_from_config);
        }
    }
}

fn log(msg: &str) {
    let path = std::env::temp_dir().join("lumen-bar-native.log");
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        let _ = writeln!(f, "{ms} {msg}");
    }
}

struct App {
    hwnd: HWND,
    _d3d: ID3D11Device,
    _ctx: ID3D11DeviceContext,
    swap: IDXGISwapChain1,
    d2d: ID2D1DeviceContext,
    dwrite: IDWriteFactory,
    _dcomp: IDCompositionDevice,
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
    _target_bmp: ID2D1Bitmap1,
    fmt_name: IDWriteTextFormat,
    fmt_time: IDWriteTextFormat,
    fmt_date: IDWriteTextFormat,
    fmt_icon: IDWriteTextFormat,
    fmt_pct: IDWriteTextFormat,
    icons: Vec<ID2D1Bitmap1>,
    tray_entries: Vec<tray::TrayEntry>,
    pinned: Vec<String>,
    hover: Option<usize>,
    hover_more: bool,
    more_rect: Option<[f32; 4]>,
    sys_rect: Option<[f32; 4]>,
    clock_rect: Option<[f32; 4]>,
    icon_rects: Vec<(f32, f32, f32, f32)>,
    tray_sig: String,
    last_tray: std::time::Instant,
    battery_pct: u32,
    width: i32,
    height: i32,
    origin_x: i32,
    origin_y: i32,
    edge_mode: bool,
    /// Hidden while a borderless/fullscreen game owns the monitor.
    hidden: bool,
    dark: bool,
    /// App-matched glass colour while a full-screen window owns the display.
    tint: Option<[f32; 4]>,
    last_time: String,
    last_date: String,
    last_app: String,
    /// Text currently shown in the top-left slot while a media session is active.
    last_lyric: String,
    lyric_key: String,
    lyric_state: lyrics::LyricState,
    lyric_rev: u64,
}

unsafe fn text_format(
    dwrite: &IDWriteFactory,
    family: windows::core::PCWSTR,
    weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
    size: f32,
    align: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT,
) -> Option<IDWriteTextFormat> {
    let fmt = dwrite
        .CreateTextFormat(
            family,
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!("zh-CN"),
        )
        .ok()?;
    let _ = fmt.SetTextAlignment(align);
    let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
    Some(fmt)
}

impl App {
    unsafe fn new(hwnd: HWND, width: i32, height: i32) -> Option<App> {
        let mut dev: Option<ID3D11Device> = None;
        let mut ctx3: Option<ID3D11DeviceContext> = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut dev),
            None,
            Some(&mut ctx3),
        )
        .ok()?;
        let dev = dev?;
        let ctx3 = ctx3?;
        let dxgi_dev: IDXGIDevice = dev.cast().ok()?;
        let factory: IDXGIFactory2 = CreateDXGIFactory1().ok()?;
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: width as u32,
            Height: height as u32,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            Flags: 0,
        };
        let swap = factory.CreateSwapChainForComposition(&dev, &desc, None::<&IDXGIOutput>).ok()?;

        let dcomp: IDCompositionDevice = DCompositionCreateDevice(&dxgi_dev).ok()?;
        let target = dcomp.CreateTargetForHwnd(hwnd, true).ok()?;
        let visual = dcomp.CreateVisual().ok()?;
        visual.SetContent(&swap).ok()?;
        target.SetRoot(&visual).ok()?;
        dcomp.Commit().ok()?;

        let d2d_factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).ok()?;
        let d2d_dev = d2d_factory.CreateDevice(&dxgi_dev).ok()?;
        let d2d = d2d_dev.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE).ok()?;
        let surface: IDXGISurface = swap.GetBuffer(0).ok()?;
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..Default::default()
        };
        let target_bmp = d2d.CreateBitmapFromDxgiSurface(&surface, Some(&props)).ok()?;
        let target_img: ID2D1Image = target_bmp.cast().ok()?;
        d2d.SetTarget(Some(&target_img));
        let _ = d2d.SetDpi(96.0, 96.0);

        let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()?;
        let fmt_name = text_format(
            &dwrite,
            w!("Segoe UI Variable Text"),
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            13.0,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        )?;
        let fmt_time = text_format(
            &dwrite,
            w!("Segoe UI Variable Text"),
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            13.5,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
        )?;
        let fmt_date = text_format(
            &dwrite,
            w!("Microsoft YaHei UI"),
            DWRITE_FONT_WEIGHT_MEDIUM,
            12.5,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        )?;

        let fmt_icon = text_format(&dwrite, w!("Segoe Fluent Icons"), DWRITE_FONT_WEIGHT_NORMAL, 14.0, DWRITE_TEXT_ALIGNMENT_CENTER)?;
        let fmt_pct = text_format(&dwrite, w!("Segoe UI Variable Text"), DWRITE_FONT_WEIGHT_SEMI_BOLD, 11.5, DWRITE_TEXT_ALIGNMENT_LEADING)?;

        let app = App {
            hwnd,
            _d3d: dev,
            _ctx: ctx3,
            swap,
            d2d,
            dwrite,
            _dcomp: dcomp,
            _target: target,
            _visual: visual,
            _target_bmp: target_bmp,
            fmt_name,
            fmt_time,
            fmt_date,
            fmt_icon,
            fmt_pct,
            icons: Vec::new(),
            tray_entries: Vec::new(),
            pinned: config::DEFAULT_PINNED.iter().map(|s| s.to_string()).collect(),
            hover: None,
            hover_more: false,
            more_rect: None,
            sys_rect: None,
            clock_rect: None,
            icon_rects: Vec::new(),
            tray_sig: String::new(),
            last_tray: std::time::Instant::now() - std::time::Duration::from_secs(10),
            battery_pct: 100,
            width: (width - BAR_X * 2).max(320),
            height: BAR_VISIBLE_H,
            origin_x: BAR_X,
            origin_y: BAR_Y,
            edge_mode: false,
            hidden: false,
            dark: false,
            tint: None,
            last_time: String::new(),
            last_date: String::new(),
            last_app: String::new(),
            last_lyric: String::new(),
            lyric_key: String::new(),
            lyric_state: lyrics::LyricState::Missing,
            lyric_rev: 0,
        };
        app.apply_pointer_region();
        Some(app)
    }

    #[allow(dead_code)]
    unsafe fn render_legacy(&mut self) {
        let w = self.width as f32;
        let h = self.height as f32;
        let d2d = &self.d2d;
        let _ = d2d.BeginDraw();
        let clear = D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
        let _ = d2d.Clear(Some(&clear));

        let dark = self.dark;
        let cfg = cfg_cell().lock().map(|g| g.clone()).unwrap_or_default();

        let pill_color = if dark {
            D2D1_COLOR_F { r: 0.04, g: 0.08, b: 0.15, a: 0.30 }
        } else {
            D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.42 }
        };
        let rim_color = if dark {
            D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.22 }
        } else {
            D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.70 }
        };
        let ink = if dark {
            D2D1_COLOR_F { r: 0.957, g: 0.973, b: 1.0, a: 1.0 }
        } else {
            D2D1_COLOR_F { r: 0.039, g: 0.129, b: 0.251, a: 1.0 }
        };
        let ink_soft = if dark {
            D2D1_COLOR_F { r: 0.90, g: 0.94, b: 1.0, a: 0.76 }
        } else {
            D2D1_COLOR_F { r: 0.039, g: 0.129, b: 0.251, a: 0.66 }
        };

        // Faint glass pill behind a group of items (pre-multiplied colours come straight from D2D).
        let draw_pill = |d2d: &ID2D1DeviceContext, l: f32, r: f32| {
            if r - l < 8.0 {
                return;
            }
            let rect = D2D_RECT_F { left: l, top: 5.5, right: r, bottom: 34.5 };
            if let Ok(b) = d2d.CreateSolidColorBrush(&pill_color, None) {
                let rr = D2D1_ROUNDED_RECT { rect, radiusX: 14.5, radiusY: 14.5 };
                d2d.FillRoundedRectangle(&rr, &b);
            }
            if let Ok(b) = d2d.CreateSolidColorBrush(&rim_color, None) {
                let rr = D2D1_ROUNDED_RECT { rect, radiusX: 14.5, radiusY: 14.5 };
                d2d.DrawRoundedRectangle(&rr, &b, 1.0, None);
            }
        };

        // ── clock capsule ──────────────────────────────────────────────────────
        if cfg.show_date {
            draw_pill(d2d, w - 212.0, w - 10.0);
        } else {
            draw_pill(d2d, w - 82.0, w - 10.0);
        }

        // ── system status capsule (Wi-Fi · volume · battery), width follows visible items ──
        let sys_r = w - 220.0;
        let pad = 9.0f32;
        let gap = 6.0f32;
        let n_items = (cfg.show_wifi as i32) + (cfg.show_volume as i32) + (cfg.show_battery as i32);
        let content_w = if cfg.show_wifi { 20.0 } else { 0.0 }
            + if cfg.show_volume { 20.0 } else { 0.0 }
            + if cfg.show_battery { 68.0 } else { 0.0 };
        let pill_w = if n_items > 0 { content_w + gap * (n_items as f32 - 1.0) + pad * 2.0 } else { 0.0 };
        let sys_l = sys_r - pill_w;
        if pill_w > 0.0 {
            draw_pill(d2d, sys_l, sys_r);
        }
        let mut cx = sys_l + pad;
        if let Ok(brush) = d2d.CreateSolidColorBrush(&ink, None) {
            if cfg.show_wifi {
                let icon: Vec<u16> = "\u{E701}".encode_utf16().collect();
                let r = D2D_RECT_F { left: cx, top: 0.0, right: cx + 20.0, bottom: h };
                d2d.DrawText(&icon, &self.fmt_icon, &r, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                cx += 20.0 + gap;
            }
            if cfg.show_volume {
                let icon: Vec<u16> = "\u{E767}".encode_utf16().collect();
                let r = D2D_RECT_F { left: cx, top: 0.0, right: cx + 20.0, bottom: h };
                d2d.DrawText(&icon, &self.fmt_icon, &r, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                cx += 20.0 + gap;
            }
            if cfg.show_battery {
                let bx = cx;
                let by = 14.5f32;
                let body = D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: bx, top: by, right: bx + 21.0, bottom: by + 11.0 }, radiusX: 3.2, radiusY: 3.2 };
                let mut body_ink = ink;
                body_ink.a *= if dark { 0.62 } else { 0.55 };
                if let Ok(b) = d2d.CreateSolidColorBrush(&body_ink, None) {
                    d2d.DrawRoundedRectangle(&body, &b, 1.25, None);
                }
                let pct = self.battery_pct.min(100);
                if pct > 0 {
                    let fill = D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: bx + 2.0, top: by + 2.0, right: bx + 2.0 + 17.0 * pct as f32 / 100.0, bottom: by + 9.0 }, radiusX: 1.6, radiusY: 1.6 };
                    d2d.FillRoundedRectangle(&fill, &brush);
                }
                let nub = D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: bx + 22.2, top: by + 3.4, right: bx + 24.0, bottom: by + 7.6 }, radiusX: 0.8, radiusY: 0.8 };
                d2d.FillRoundedRectangle(&nub, &brush);
                let text: Vec<u16> = format!("{pct}%").encode_utf16().collect();
                let pr = D2D_RECT_F { left: bx + 27.0, top: 0.0, right: bx + 65.0, bottom: h };
                d2d.DrawText(&text, &self.fmt_pct, &pr, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                cx += 68.0 + gap;
            }
        }
        let _ = cx;

        // ── pinned tray icons ──────────────────────────────────────────────────
        let count = self.icons.len() as f32;
        let start = sys_l - 17.0 - 26.0 * (count - 1.0).max(0.0);
        self.icon_rects.clear();
        let mut icx = start;
        for i in 0..self.icons.len() {
            let slot = (icx - 13.5, 4.0, icx + 13.5, 36.0);
            self.icon_rects.push(slot);
            if self.hover == Some(i) {
                let hov = if dark {
                    D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.20 }
                } else {
                    D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.46 }
                };
                if let Ok(b) = d2d.CreateSolidColorBrush(&hov, None) {
                    let rr = D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: slot.0, top: slot.1, right: slot.2, bottom: slot.3 }, radiusX: 10.0, radiusY: 10.0 };
                    d2d.FillRoundedRectangle(&rr, &b);
                }
            }
            let dest = D2D_RECT_F { left: icx - 9.0, top: 11.0, right: icx + 9.0, bottom: 29.0 };
            let _ = d2d.DrawBitmap(&self.icons[i], Some(&dest), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
            icx += 26.0;
        }

        // ── "more tray icons" chevron button ───────────────────────────────────
        self.more_rect = None;
        if cfg.show_more {
            let mcx = start - 28.0;
            let slot = [mcx - 13.5, 4.0, mcx + 13.5, 36.0];
            if self.hover_more {
                let hov = if dark {
                    D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.20 }
                } else {
                    D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.46 }
                };
                if let Ok(b) = d2d.CreateSolidColorBrush(&hov, None) {
                    let rr = D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: slot[0], top: slot[1], right: slot[2], bottom: slot[3] }, radiusX: 10.0, radiusY: 10.0 };
                    d2d.FillRoundedRectangle(&rr, &b);
                }
            }
            if let Ok(b) = d2d.CreateSolidColorBrush(&ink_soft, None) {
                let more: Vec<u16> = "\u{E712}".encode_utf16().collect();
                let mr = D2D_RECT_F { left: slot[0], top: 0.0, right: slot[2], bottom: h };
                d2d.DrawText(&more, &self.fmt_icon, &mr, &b, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            }
            self.more_rect = Some(slot);
        }

        // ── foreground app name + clock ────────────────────────────────────────
        if let Ok(brush) = d2d.CreateSolidColorBrush(&ink, None) {
            if cfg.show_front_app {
                let app_wide: Vec<u16> = self.last_app.encode_utf16().collect();
                let app_rect = D2D_RECT_F { left: 16.0, top: 0.0, right: 700.0, bottom: h };
                d2d.DrawText(&app_wide, &self.fmt_name, &app_rect, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            }
            let time_wide: Vec<u16> = self.last_time.encode_utf16().collect();
            let time_rect = D2D_RECT_F { left: w - 70.0, top: 0.0, right: w - 21.0, bottom: h };
            d2d.DrawText(&time_wide, &self.fmt_time, &time_rect, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        }
        if cfg.show_date {
            if let Ok(soft_brush) = d2d.CreateSolidColorBrush(&ink_soft, None) {
                let date_wide: Vec<u16> = self.last_date.encode_utf16().collect();
                let date_rect = D2D_RECT_F { left: w - 176.0, top: 0.0, right: w - 78.0, bottom: h };
                d2d.DrawText(&date_wide, &self.fmt_date, &date_rect, &soft_brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            }
        }
        let _ = d2d.EndDraw(None, None);
        let _ = self.swap.Present(1, DXGI_PRESENT(0)).ok();
    }

    fn hit_icon(&self, x: f32, y: f32) -> Option<usize> {
        self.icon_rects.iter().position(|r| x >= r.0 && x <= r.2 && y >= r.1 && y <= r.3)
    }

    fn on_hover(&mut self, x: f32, y: f32) {
        unsafe {
            rf_glass::pointer_over(self.hwnd.0 as isize);
            let mut tme = TrackMouseEventData { cb_size: std::mem::size_of::<TrackMouseEventData>() as u32, dw_flags: 0x0000_0002, hwnd_track: self.hwnd, dw_hover_time: 0 };
            let _ = TrackMouseEvent(&mut tme);
        }
        let hit = self.hit_icon(x, y);
        let over_more = self
            .more_rect
            .map(|r| x >= r[0] && x <= r[2] && y >= r[1] && y <= r[3])
            .unwrap_or(false);
        if hit != self.hover || over_more != self.hover_more {
            self.hover = hit;
            self.hover_more = over_more;
            unsafe { self.render() };
        }
    }

    fn activate_entry(&mut self, i: usize) {
        if let Some(e) = self.tray_entries.get(i) {
            let exe = e.exe.clone();
            let key = e.key.clone();
            let res = tray::activate_or_launch(&exe);
            log(&format!("click {key}: {res}"));
        }
    }

    fn on_left(&mut self, x: f32, y: f32) {
        if let Some(i) = self.hit_icon(x, y) {
            self.activate_entry(i);
            return;
        }
        let cfg = cfg_cell().lock().map(|g| g.clone()).unwrap_or_default();
        let pill_t = BAR_PILL_INSET;
        let in_band = y >= pill_t && y <= self.height as f32 - BAR_PILL_INSET;
        if !in_band {
            return;
        }
        if let Some(r) = self.more_rect {
            if x >= r[0] && x <= r[2] && y >= r[1] && y <= r[3] {
                self.hover_more = false;
                unsafe { self.render() };
                popup::toggle(popup::PopupMode::Tray, self.dark, cfg, x as i32 + self.origin_x, self.height);
                return;
            }
        }
        let inside = |r: [f32; 4]| x >= r[0] && x <= r[2] && y >= r[1] && y <= r[3];
        let screen_x = x as i32 + self.origin_x;
        if let Some(r) = self.sys_rect {
            if inside(r) {
                popup::toggle(popup::PopupMode::Control, self.dark, cfg, screen_x, self.height);
                return;
            }
        }
        if let Some(r) = self.clock_rect {
            if inside(r) {
                popup::toggle(popup::PopupMode::Calendar, self.dark, cfg, screen_x, self.height);
            }
        }
    }

    fn on_right(&mut self, x: f32, y: f32) {
        let idx = self.hit_icon(x, y);
        let sx = x as i32 + self.origin_x;
        let sy = y as i32 + self.origin_y;
        if let Some(i) = idx {
            if let Some(e) = self.tray_entries.get(i) {
                match trayhost::right_click(&e.exe, &e.name, &e.tooltip, sx, sy) {
                    Ok(msg) => {
                        log(&msg);
                        return;
                    }
                    Err(err) => log(&format!("native tray menu unavailable: {err}")),
                }
            }
        }
        let cmd = unsafe { show_menu(self.hwnd, x as i32 + self.origin_x, self.origin_y + self.height - 2, idx.is_some()) };
        match cmd {
            1 => {
                if let Some(i) = idx {
                    self.activate_entry(i);
                }
            }
            2 => {
                if let Some(i) = idx {
                    if let Some(e) = self.tray_entries.get(i) {
                        let key = e.key.clone();
                        self.pinned.retain(|p| !p.eq_ignore_ascii_case(&key));
                        if let Ok(mut g) = cfg_cell().lock() { g.pinned = self.pinned.clone(); let _ = config::save(&g); }
                        self.last_tray = std::time::Instant::now() - std::time::Duration::from_secs(10);
                        self.hover = None;
                        self.tick(false);
                        log(&format!("unpinned {key}; pinned={:?}", self.pinned));
                    }
                }
            }
            3 => {
                self.pinned = config::DEFAULT_PINNED.iter().map(|s| s.to_string()).collect();
                if let Ok(mut g) = cfg_cell().lock() { g.pinned = self.pinned.clone(); let _ = config::save(&g); }
                self.last_tray = std::time::Instant::now() - std::time::Duration::from_secs(10);
                self.tick(false);
                log("tray rescanned (defaults restored)");
            }
            5 => { let cfg = cfg_cell().lock().map(|g| g.clone()).unwrap_or_default(); popup::toggle(popup::PopupMode::Tray, self.dark, cfg, x as i32 + self.origin_x, self.height); }
            6 => { let cfg = cfg_cell().lock().map(|g| g.clone()).unwrap_or_default(); popup::toggle(popup::PopupMode::Settings, self.dark, cfg, x as i32 + self.origin_x, self.height); }
            7 => {
                let mut cfg = cfg_cell().lock().map(|g| g.clone()).unwrap_or_default();
                cfg.show_island = !cfg.show_island;
                if let Ok(mut g) = cfg_cell().lock() { *g = cfg.clone(); }
                let _ = config::save(&cfg);
                log(&format!("music island enabled={}", cfg.show_island));
                island::update(self.dark, self.tint, cfg);
            }
            4 => unsafe { PostQuitMessage(0) },
            _ => {}
        }
    }

    /// Switch between the floating capsule and the flush edge bar without moving
    /// or resizing the window. The glass engine keeps its texture and swap chain;
    /// only the visible shape/radius changes.
    ///
    /// The composition surface spans the monitor-wide BAR_H band; the visible
    /// shape also becomes the window's Win32 region. That is what lets WindowFromPoint / the
    /// desktop mouse router skip the transparent corners and margins and reach
    /// the wallpaper or window underneath.
    fn apply_pointer_region(&self) {
        let (x, y, w, h) = (self.origin_x, self.origin_y, self.width, self.height);
        let rgn = unsafe {
            if self.edge_mode {
                CreateRectRgn(x, y, x + w + 1, y + h + 1)
            } else {
                // An ellipse as high as the visible bar gives 22px corners.
                CreateRoundRectRgn(x, y, x + w + 1, y + h + 1, h, h)
            }
        };
        let ok = unsafe { SetWindowRgn(self.hwnd, Some(rgn), true) };
        log(&format!("pointer region edge={} ok={ok} ({x},{y},{w},{h})", self.edge_mode));
    }

    fn set_edge_mode(&mut self, edge: bool, tint: Option<[f32; 4]>, dark: bool, tint_source: &str) {
        let sw = unsafe { GetSystemMetrics(windows::Win32::UI::WindowsAndMessaging::SM_CXSCREEN) };
        let (ox, oy, w, h) = if edge {
            (0, 0, sw.max(320), BAR_H)
        } else {
            (BAR_X, BAR_Y, (sw - BAR_X * 2).max(320), BAR_VISIBLE_H)
        };
        self.origin_x = ox;
        self.origin_y = oy;
        self.width = w;
        self.height = h;
        self.edge_mode = edge;
        self.tint = tint;
        self.hover = None;
        self.hover_more = false;
        let opts = rf_glass::GlassOptions {
            dark,
            tint,
            radius_px: Some(if edge { 0.0 } else { BAR_RADIUS }),
            cut_corners: true,
            shape: Some([ox as f32, oy as f32, w as f32, h as f32]),
            shadow: None,
        };
        rf_glass::set_options(self.hwnd.0 as isize, opts);
        self.apply_pointer_region();
        log(&format!("layout edge={edge} shape=({ox},{oy},{w},{h}) tint={tint:?} source={tint_source:?}"));
    }

    /// A different full-screen app took the foreground while the bar stays flush.
    /// Change only the glass colour; its geometry, backdrop and hover state survive.
    fn set_glass_tint(&mut self, tint: Option<[f32; 4]>, dark: bool, tint_source: &str) {
        self.tint = tint;
        let opts = rf_glass::GlassOptions {
            dark,
            tint,
            radius_px: Some(if self.edge_mode { 0.0 } else { BAR_RADIUS }),
            cut_corners: true,
            shape: Some([self.origin_x as f32, self.origin_y as f32, self.width as f32, self.height as f32]),
            shadow: None,
        };
        rf_glass::set_options(self.hwnd.0 as isize, opts);
        log(&format!("tint app={tint_source:?} -> {tint:?}"));
    }

    /// Get out of a fullscreen game's way without activating, moving or
    /// rebuilding the glass surface. The poll timer stays alive in WM_TIMER.
    unsafe fn hide_bar(&mut self, app: &str) {
        self.hover = None;
        self.hover_more = false;
        popup::hide();
        island::hide();
        let ok = ShowWindow(self.hwnd, SW_HIDE);
        self.hidden = true;
        log(&format!("bar hidden for fullscreen app={app:?} show={ok:?}"));
    }

    /// Bring the original floating/edge surface back after the game releases
    /// the foreground, without stealing focus from the window the user chose.
    unsafe fn show_bar(&mut self) {
        let shown = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        let positioned = SetWindowPos(
            self.hwnd,
            Some(windows::Win32::UI::WindowsAndMessaging::HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        );
        // The island is its own topmost window; restoring the bar must not
        // bury it underneath the glass during the rest of this tick.
        island::raise();
        self.hidden = false;
        log(&format!("bar shown after fullscreen app show={shown:?} topmost={positioned:?}"));
    }

    fn tick(&mut self, force: bool) {
        let st = unsafe { GetLocalTime() };
        let time = format!("{:02}:{:02}", st.wHour, st.wMinute);
        let week = ["日", "一", "二", "三", "四", "五", "六"][(st.wDayOfWeek as usize) % 7];
        let date = format!("{}月{}日 周{}", st.wMonth, st.wDay, week);
        let fg = system::foreground_name();
        let fg_mode = system::foreground_mode();
        if fg_mode == system::ForegroundMode::Fullscreen {
            if !self.hidden {
                unsafe { self.hide_bar(&fg) };
                let reserve = cfg_cell().lock().map(|g| g.reserve_space).unwrap_or(true);
                if reserve { appbar::set_suspended(true); }
            }
            return;
        }
        if self.hidden {
            let reserve = cfg_cell().lock().map(|g| g.reserve_space).unwrap_or(true);
            if reserve { appbar::set_suspended(false); }
            unsafe { self.show_bar() };
        }
        // A restored window can sit in front of a maximized app. In that case
        // the maximized app still lies under the bar, so keep the flush shape
        // and take the colour from that backdrop rather than from the focus.
        let (want_edge, tint, tint_from) = if !fg.is_empty() && fg_mode == system::ForegroundMode::Maximized {
            (true, system::foreground_tint(), fg.clone())
        } else if fg_mode == system::ForegroundMode::Normal {
            match system::maximized_backdrop() {
                Some(behind) => (true, behind.color, behind.app),
                None => (false, None, String::new()),
            }
        } else {
            (false, None, String::new())
        };
        let app = if fg.is_empty() { self.last_app.clone() } else { fg };
        let mut layout_changed = false;
        let luma = rf_glass::backdrop_luma(self.hwnd.0 as isize);
        // A custom tint is deliberately deep (see rgb_to_tint), so the bar always uses
        // its pearl ink on it. Outside full screen the light/dark choice follows luma.
        let dark = if tint.is_some() { true } else { luma.map(|l| l < 0.45).unwrap_or(self.dark) };
        let tint_changed = tint != self.tint;
        if want_edge != self.edge_mode {
            self.set_edge_mode(want_edge, tint, dark, &tint_from);
            layout_changed = true;
        } else if tint_changed {
            self.set_glass_tint(tint, dark, &tint_from);
            layout_changed = true;
        }
        let dark_changed = dark != self.dark;
        let island_cfg = cfg_cell().lock().map(|g| g.clone()).unwrap_or_default();
        island::update(dark, tint, island_cfg);
        let snap = media::snapshot();
        let mut lyric_changed = false;
        if snap.active {
            let next_key = lyrics::track_key(snap.title.trim(), snap.artist.trim());
            if next_key != self.lyric_key {
                self.lyric_key = next_key;
                self.lyric_state = if self.lyric_key.is_empty() {
                    lyrics::LyricState::Missing
                } else {
                    lyrics::request(snap.title.trim(), snap.artist.trim(), snap.album.trim(), snap.duration_ms).1
                };
                // Let the next revision check pick up a lookup that completed
                // before this tick's first snapshot of the lyric cache.
                self.lyric_rev = 0;
                lyric_changed = true;
            }
            let rev = lyrics::revision();
            if rev != self.lyric_rev {
                if !self.lyric_key.is_empty() {
                    self.lyric_state = lyrics::status(&self.lyric_key);
                }
                self.lyric_rev = rev;
                lyric_changed = true;
            }
            let line = if self.lyric_key.is_empty() {
                "正在播放音乐".to_owned()
            } else {
                lyrics::slot_text(&self.lyric_state, snap.position_now(), snap.duration_ms)
            };
            if line != self.last_lyric {
                log(&format!("lyric switch pos={}ms raw={}ms age={:?}ms line={:?}", snap.position_now(), snap.position_ms, snap.sampled.map(|t| t.elapsed().as_millis()), line));
                self.last_lyric = line;
                lyric_changed = true;
            }
        } else if !self.last_lyric.is_empty() || !self.lyric_key.is_empty() {
            self.last_lyric.clear();
            self.lyric_key.clear();
            self.lyric_state = lyrics::LyricState::Missing;
            self.lyric_rev = lyrics::revision();
            lyric_changed = true;
        }
        let batt = system::power_state().percent;
        let batt_changed = batt != self.battery_pct;
        if batt_changed { self.battery_pct = batt; }
        let mut tray_changed = false;
        if self.last_tray.elapsed() >= std::time::Duration::from_millis(2500) {
            self.last_tray = std::time::Instant::now();
            let entries = tray::scan_all(&self.pinned).into_iter().filter(|e| e.pinned).collect::<Vec<_>>();
            let sig: String = entries.iter().map(|e| format!("{}:{};", e.key, e.rgba.as_ref().map(|r| r.0.len()).unwrap_or(0))).collect();
            if sig != self.tray_sig {
                self.tray_sig = sig;
                let mut icons = Vec::new();
                for e in &entries {
                    if let Some((rgba, iw, ih)) = &e.rgba {
                        if let Some(b) = unsafe { gfx::make_icon_bitmap(&self.d2d, rgba, *iw, *ih) } {
                            icons.push(b);
                        }
                    }
                }
                let n_loaded = entries.len();
                self.icons = icons;
                self.tray_entries = entries;
                if let Some(h) = self.hover {
                    if h >= self.tray_entries.len() {
                        self.hover = None;
                    }
                }
                tray_changed = true;
                log(&format!("tray icons loaded: {n_loaded}"));
            }
        }
        let state = rf_glass::state(self.hwnd.0 as isize);
        if force || time != self.last_time {
            log(&format!("tick app={app:?} luma={luma:?} dark={dark} tint={tint:?} source={tint_from:?} edge={} state={state:?}", self.edge_mode));
        }
        if force || layout_changed || lyric_changed || time != self.last_time || date != self.last_date || app != self.last_app || dark_changed || batt_changed || tray_changed {
            log(&format!("render cause: force={force} layout={layout_changed} lyric={lyric_changed} time={} date={} app={} dark={dark_changed} batt={batt_changed} tray={tray_changed} lyric_slot={:?}", time != self.last_time, date != self.last_date, app != self.last_app, self.last_lyric));
            self.last_time = time;
            self.last_date = date;
            self.last_app = app;
            if dark_changed {
                if !layout_changed {
                    rf_glass::set_dark(self.hwnd.0 as isize, dark);
                }
                popup::set_dark(dark);
                self.dark = dark;
            }
            log(&format!("render -> dark={dark} tint={tint:?} source={tint_from:?} app={:?}", self.last_app));
            unsafe { self.render() };
            log("render done");
        }
    }
}


unsafe fn show_menu(hwnd: HWND, x: i32, y: i32, pinned_key: bool) -> i32 {
    let Ok(menu) = CreatePopupMenu() else { return 0 };
    if pinned_key {
        let _ = AppendMenuW(menu, MF_STRING, 1, w!("打开 / 激活"));
        let _ = AppendMenuW(menu, MF_STRING, 2, w!("从顶栏移除"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, w!(""));
    }
    let _ = AppendMenuW(menu, MF_STRING, 3, w!("重新扫描托盘图标"));
    let _ = AppendMenuW(menu, MF_STRING, 5, w!("更多托盘图标…"));
    let _ = AppendMenuW(menu, MF_STRING, 6, w!("设置…"));
    let _ = AppendMenuW(menu, MF_STRING, 7, w!("隐藏 / 显示音乐岛"));
    let _ = AppendMenuW(menu, MF_STRING, 4, w!("退出 Lumen Bar"));
    let _ = SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(menu, TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_TOPALIGN, x, y, None, hwnd, None).0;
    let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
    let _ = DestroyMenu(menu);
    cmd
}


unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // A synchronous notification caused by opening a popup or by TrackPopupMenu's
    // modal loop can arrive while an outer handler still owns APP. Never panic on
    // that reentrant borrow: drop input for now and defer housekeeping events.
    if APP.with(|cell| cell.try_borrow().is_err()) {
        match msg {
            WM_MOUSELEAVE => PENDING.with(|p| p.set(p.get() | PENDING_LEAVE)),
            WM_TIMER => PENDING.with(|p| p.set(p.get() | PENDING_TICK)),
            WM_APP_SYNC => PENDING.with(|p| p.set(p.get() | PENDING_SYNC)),
            _ => {}
        }
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    match msg {
        WM_TIMER => {
            with_app(|app| app.tick(false));
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            with_app(|a| a.on_hover(x - a.origin_x as f32, y - a.origin_y as f32));
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            with_app(clear_hover);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            with_app(|a| a.on_left(x - a.origin_x as f32, y - a.origin_y as f32));
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            with_app(|a| a.on_right(x - a.origin_x as f32, y - a.origin_y as f32));
            LRESULT(0)
        }
        WM_NCHITTEST => {
            // The composition window is rectangular and monitor-wide, but only
            // the visible capsule/edge band may catch the pointer. Everything
            // else passes through to the desktop or the fullscreen app below.
            let sx = (lparam.0 & 0xFFFF) as i16 as i32;
            let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut hit = -1isize;
            APP.with(|cell| {
                if let Ok(guard) = cell.try_borrow() {
                    if let Some(a) = guard.as_ref() {
                        if sx >= a.origin_x && sx < a.origin_x + a.width
                            && sy >= a.origin_y && sy < a.origin_y + a.height {
                            hit = 1; // HTCLIENT
                        }
                    }
                }
            });
            LRESULT(hit)
        }
        WM_DESTROY => {
            rf_glass::detach(hwnd.0 as isize);
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_APP_SYNC => {
            with_app(sync_from_config);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn main() {
    // The bar is always on top and must mirror animated wallpapers in real time.
    // rf-glass's default background pacing (20 fps, with optional freezing) is
    // meant for ordinary docked islands; both produce visible stepping/frozen
    // glass here. `0` disables that pacing so the backdrop follows the display.
    // SAFETY: set once at process start before any worker/engine thread exists.
    unsafe { std::env::set_var("RUSTYFILES_GLASS_BG_FPS", "0") };
    if !system::acquire_single_instance() { return; }
    std::panic::set_hook(Box::new(|info| {
        log(&format!("PANIC {info}"));
    }));
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let cfg = config::load();
        if let Ok(mut g) = cfg_cell().lock() { *g = cfg.clone(); }
        let sw = GetSystemMetrics(windows::Win32::UI::WindowsAndMessaging::SM_CXSCREEN);
        // Keep one monitor-wide composition surface at a fixed origin. The visible
        // capsule floats inside it; the fullscreen edge mode simply fills it.
        let win_w = sw.max(320);
        let win_h = BAR_H;
        let logical_w = (win_w - BAR_X * 2).max(320);
        let Ok(hinst) = GetModuleHandleW(None) else { return };
        let cls = w!("LumenBarNative");
        // A class cursor is required: with hCursor = NULL, DefWindowProc leaves the
        // current cursor untouched, so a WAIT/APPSTARTING cursor inherited from a
        // busy window stays spinning while hovering the bar.
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: cls,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            cls,
            w!("Lumen Bar"),
            WS_POPUP,
            0,
            0,
            win_w,
            win_h,
            None,
            None,
            Some(hinst.into()),
            None,
        ) else {
            log("CreateWindowExW failed");
            return;
        };
        BAR.store(hwnd.0 as isize, Ordering::SeqCst);
        let Some(mut app) = App::new(hwnd, win_w, win_h) else {
            log("D3D11/D2D/DComp init failed");
            return;
        };
        app.pinned = cfg.pinned.clone();
        log(&format!("native gfx ready, surface {win_w}x{win_h}, floating capsule {logical_w}x{BAR_VISIBLE_H} at ({BAR_X},{BAR_Y})"));
        APP.with(|cell| *cell.borrow_mut() = Some(app));
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(hwnd, Some(windows::Win32::UI::WindowsAndMessaging::HWND_TOPMOST), 0, 0, win_w, win_h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        match trayhost::start() {
            Ok(()) => log(&format!("native tray router ready, forwarding to {:#x}", trayhost::downstream())),
            Err(err) => log(&format!("native tray router failed: {err}")),
        }
        if let Some(target) = std::env::var_os("LUMEN_TRAY_PROBE") {
            let target = target.to_string_lossy().into_owned();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(2500));
                match trayhost::right_click(&target, &target, "", 1510, 20) {
                    Ok(msg) => log(&format!("probe: {msg}")),
                    Err(err) => log(&format!("probe failed: {err}")),
                }
            });
        }
        APP.with(|cell| {
            if let Some(a) = cell.borrow_mut().as_mut() {
                a.tick(true);
            }
        });
        // Tuned toward the hand-off look: ~11 px frost, restrained 1.5x saturation, gentler rim bend,
        // neutral white Fresnel (rf-glass ships dispersion = 0: no prismatic edges).
        rf_glass::set_look(cfg.look());
        let (init_dark, init_tint, init_edge) = APP.with(|cell| {
            cell.borrow().as_ref().map(|a| (a.dark, a.tint, a.edge_mode)).unwrap_or((false, None, false))
        });
        let glass_opts = rf_glass::GlassOptions {
            dark: init_dark,
            tint: init_tint,
            radius_px: Some(if init_edge { 0.0 } else { BAR_RADIUS }),
            cut_corners: true,
            shape: Some(if init_edge {
                [0.0, 0.0, GetSystemMetrics(windows::Win32::UI::WindowsAndMessaging::SM_CXSCREEN) as f32, BAR_H as f32]
            } else {
                [BAR_X as f32, BAR_Y as f32, logical_w as f32, BAR_VISIBLE_H as f32]
            }),
            shadow: None,
        };
        let attached = rf_glass::attach_with(hwnd.0 as isize, glass_opts);
        log(&format!("rf_glass::attach -> {attached} state={:?}", rf_glass::state(hwnd.0 as isize)));
        let _ = attached;
        popup::init(on_popup_event);
        island::init();
        media::start();
        system::start_workers();
        if cfg.reserve_space { appbar::start(BAR_RESERVED_H); }
    // 100 ms keeps the top-left lyric on the beat while the redraw itself stays
    // change-driven. The heavier tray/clock work in tick is already gated.
    let _ = SetTimer(Some(hwnd), 1, 100, None);
        let mut msg = windows::Win32::UI::WindowsAndMessaging::MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        trayhost::shutdown();
        popup::destroy();
        island::destroy();
        appbar::stop();
        rf_glass::detach(hwnd.0 as isize);
    }
}
