// Lumen Music Island: a hover-expanding Liquid Glass capsule living over the
// centre of the top bar. A transparent DirectComposition window holds the
// animated rf-glass shape and a Direct2D/DirectWrite overlay for album art,
// metadata and transport controls. Media state arrives from the GSMTC bridge.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, ID2D1DeviceContext, D2D1_INTERPOLATION_MODE_LINEAR,
};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{CreateRoundRectRgn, SetWindowRgn};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, IDWriteTextFormat, DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_MEDIUM,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppRGBA, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapPaletteTypeMedianCut, WICDecodeMetadataCacheOnLoad,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetSystemMetrics, LoadCursorW,
    PostMessageW, RegisterClassW, SetWindowPos, ShowWindow, HWND_TOPMOST, IDC_ARROW,
    SM_CXSCREEN, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::config::Config;
use crate::gfx::{col, draw_text, fill_rr, hit, make_icon_bitmap, stroke_rr, text_format, Surface};
use crate::media::{self, Artwork, Command, Snapshot};

const CLASS: windows::core::PCWSTR = w!("LumenBarNativeMusicIsland");
const HOST_W: i32 = 480;
const HOST_H: i32 = 216;
const TOP: f32 = 6.5;
const ACTIVE_W: f32 = 184.0;
const COLLAPSED_H: f32 = 29.0;
// No media session: rest as a small glass pearl rather than a mini player
// pointing at nothing. Its sleeping spectrum is drawn as geometry, not type.
const IDLE_W: f32 = COLLAPSED_H;
const COLLAPSED_R: f32 = 14.5;
const EXPANDED_W: f32 = 424.0;
const EXPANDED_H: f32 = 188.0;
const EXPANDED_R: f32 = 30.0;
const WM_APP_FRAME: u32 = 0x8000 + 1;
const WM_NCHITTEST: u32 = 0x0084;
const WM_MOUSELEAVE: u32 = 0x02A3;

#[repr(C)]
struct TrackMouseEventData {
    cb_size: u32,
    dw_flags: u32,
    hwnd_track: HWND,
    dw_hover_time: u32,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn TrackMouseEvent(lptrackmouseevent: *mut TrackMouseEventData) -> i32;
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Geo {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Btn {
    Prev,
    Toggle,
    Next,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    None,
    Button(Btn),
    Progress,
    OpenSource,
}

#[derive(Clone, Copy)]
struct HitRect {
    hit: Hit,
    rect: [f32; 4],
}

struct Fonts {
    title: IDWriteTextFormat,
    pill: IDWriteTextFormat,
    artist: IDWriteTextFormat,
    album: IDWriteTextFormat,
    badge: IDWriteTextFormat,
    time: IDWriteTextFormat,
    prev: IDWriteTextFormat,
    play: IDWriteTextFormat,
}

impl Fonts {
    unsafe fn new(s: &Surface) -> Option<Self> {
        let dw = &s.dwrite;
        Some(Self {
            title: text_format(dw, w!("Microsoft YaHei UI"), DWRITE_FONT_WEIGHT_BOLD, 17.0, DWRITE_TEXT_ALIGNMENT_LEADING)?,
            pill: text_format(dw, w!("Microsoft YaHei UI"), DWRITE_FONT_WEIGHT_SEMI_BOLD, 12.5, DWRITE_TEXT_ALIGNMENT_LEADING)?,
            artist: text_format(dw, w!("Microsoft YaHei UI"), DWRITE_FONT_WEIGHT_MEDIUM, 13.0, DWRITE_TEXT_ALIGNMENT_LEADING)?,
            album: text_format(dw, w!("Microsoft YaHei UI"), DWRITE_FONT_WEIGHT_NORMAL, 11.5, DWRITE_TEXT_ALIGNMENT_LEADING)?,
            badge: text_format(dw, w!("Microsoft YaHei UI"), DWRITE_FONT_WEIGHT_MEDIUM, 10.5, DWRITE_TEXT_ALIGNMENT_CENTER)?,
            time: text_format(dw, w!("Segoe UI Variable Text"), DWRITE_FONT_WEIGHT_MEDIUM, 10.5, DWRITE_TEXT_ALIGNMENT_LEADING)?,
            prev: text_format(dw, w!("Segoe Fluent Icons"), DWRITE_FONT_WEIGHT_NORMAL, 15.0, DWRITE_TEXT_ALIGNMENT_CENTER)?,
            play: text_format(dw, w!("Segoe Fluent Icons"), DWRITE_FONT_WEIGHT_NORMAL, 20.0, DWRITE_TEXT_ALIGNMENT_CENTER)?,
        })
    }
}

struct Island {
    hwnd: HWND,
    surface: Surface,
    fonts: Fonts,
    visible: bool,
    snap: Snapshot,
    art_id: u64,
    art_bitmap: Option<ID2D1Bitmap1>,
    art_tone: [f32; 3],
    dark: bool,
    tint: Option<[f32; 4]>,
    base: f32,
    t: f32,
    vel: f32,
    clock: f32,
    breath_step: u32,
    hovered: bool,
    leave_since: Option<Instant>,
    tracking: bool,
    hover_btn: Option<Btn>,
    pressed: Option<Hit>,
    dirty: bool,
    last_tick: Instant,
    geo: Option<Geo>,
    hits: Vec<HitRect>,
    progress_rect: Option<(f32, f32, f32)>,
    origin_x: i32,
    frame_stop: Option<Arc<AtomicBool>>,
    frame_pending: Arc<AtomicBool>,
    frame_join: Option<JoinHandle<()>>,
    perf_on: bool,
    perf_since: Instant,
    perf_frames: u32,
    perf_dt_ms: f32,
    perf_max_ms: f32,
    perf_render_ms: f32,
    rgn_key: Option<(i32, i32, i32, i32, i32)>,
}

thread_local! {
    static ISLAND: RefCell<Option<Island>> = const { RefCell::new(None) };
}

fn rounded(mut c: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F, a: f32) -> windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
    c.a = (c.a * a).clamp(0.0, 1.0);
    c
}

unsafe fn fill_disc(d2d: &ID2D1DeviceContext, cx: f32, cy: f32, r: f32, color: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F) {
    fill_rr(d2d, [cx - r, cy - r, cx + r, cy + r], r, color);
}

unsafe fn stroke_disc(d2d: &ID2D1DeviceContext, cx: f32, cy: f32, r: f32, color: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F, width: f32) {
    stroke_rr(d2d, [cx - r, cy - r, cx + r, cy + r], r, color, width);
}

/// The resting signature: a tiny, slowly breathing equaliser. Every bar is a
/// rounded rectangle laid out around its true centre, so it stays optically
/// centred at any DPI without depending on a music glyph's font bearings.
unsafe fn draw_sleeping_spectrum(d2d: &ID2D1DeviceContext, cx: f32, cy: f32, pearl: bool, accent: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F, opacity: f32, clock: f32) {
    let count = if pearl { 3 } else { 5 };
    let pitch = if pearl { 3.35 } else { 6.2 };
    let bar_w = if pearl { 1.9 } else { 3.2 };
    let speed = std::f32::consts::TAU / 3.8;
    for i in 0..count {
        let off = i as f32 - (count - 1) as f32 * 0.5;
        let envelope = 1.0 - off.abs() / (count as f32 * 0.67);
        let wave = 0.5 + 0.5 * (clock * speed + off * 0.78).sin();
        let h = if pearl {
            2.8 + envelope * (2.0 + wave * 3.6)
        } else {
            5.0 + envelope * (4.5 + wave * 14.0)
        };
        let bx = cx + off * pitch;
        fill_rr(d2d, [bx - bar_w * 0.5, cy - h * 0.5, bx + bar_w * 0.5, cy + h * 0.5], bar_w * 0.5, rounded(accent, opacity * (0.68 + wave * 0.30)));
    }
}

/// Vector cover fallback for live sessions that expose no artwork. Also used
/// by the collapsed playing capsule, so no music symbol is ever font-aligned.
unsafe fn draw_live_equalizer(d2d: &ID2D1DeviceContext, cx: f32, cy: f32, max_h: f32, accent: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F, clock: f32, playing: bool) {
    let shapes = [0.34, 0.64, 1.0, 0.76, 0.46];
    for (i, shape) in shapes.iter().enumerate() {
        let h = if playing {
            let phase = clock * (5.4 + i as f32 * 0.95) + i as f32 * 1.55 + (clock * 1.9 + i as f32).sin() * 0.55;
            max_h * shape * (0.26 + 0.74 * (phase.sin() * 0.5 + 0.5).powf(1.3))
        } else {
            max_h * shape
        };
        let bx = cx + (i as f32 - 2.0) * max_h * 0.31;
        let bw = max_h * 0.17;
        fill_rr(d2d, [bx - bw * 0.5, cy - h * 0.5, bx + bw * 0.5, cy + h * 0.5], bw * 0.5, accent);
    }
}

unsafe fn measure(dw: &IDWriteFactory, text: &str, fmt: &IDWriteTextFormat) -> Option<f32> {
    if text.is_empty() {
        return Some(0.0);
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    let layout = dw.CreateTextLayout(&wide, fmt, 4096.0, 100.0).ok()?;
    let mut metrics: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_METRICS = std::mem::zeroed();
    layout.GetMetrics(&mut metrics).ok()?;
    Some(metrics.width)
}

unsafe fn ellipsize(dw: &IDWriteFactory, text: &str, fmt: &IDWriteTextFormat, max_w: f32) -> String {
    if text.is_empty() {
        return String::new();
    }
    if measure(dw, text, fmt).is_some_and(|w| w <= max_w) {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut s = String::new();
    for c in &chars {
        let mut probe = s.clone();
        probe.push(*c);
        probe.push('…');
        if measure(dw, &probe, fmt).is_some_and(|w| w <= max_w) {
            s.push(*c);
        } else {
            break;
        }
    }
    if s.is_empty() { "…".into() } else { s.push('…'); s }
}

fn fmt_time(ms: i64) -> String {
    let total = (ms.max(0) / 1000) as i64;
    format!("{}:{:02}", total / 60, total % 60)
}

/// Follow the media session back to its owner. Desktop players expose their
/// executable name in `raw_source`; packaged players expose an AUMID. Prefer
/// waking the existing process so its playback state is left untouched.
fn activate_media_source(raw_source: &str) -> &'static str {
    let source = raw_source.trim();
    if source.is_empty() {
        return "no-source";
    }
    let packaged = source.contains('!') && !source.to_ascii_lowercase().ends_with(".exe");
    if packaged {
        return match std::process::Command::new("explorer.exe")
            .arg(format!("shell:AppsFolder\\{source}"))
            .spawn()
        {
            Ok(_) => "launched-packaged",
            Err(_) => "failed",
        };
    }
    match crate::tray::activate_or_launch(source) {
        "failed" => {
            // Shell execution resolves App Paths that CreateProcess does not.
            crate::system::open_uri(source);
            "shell-opened"
        }
        outcome => outcome,
    }
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

const DEFAULT_TONE: [f32; 3] = [0.37, 0.70, 1.0];

/// Pull a bright, saturated tone out of the album sleeve. Saturation-weighted
/// averaging ignores black borders and white print, then normalising the
/// brightest channel keeps the accent luminous on smoked glass.
fn artwork_tone(src: &[u8], w: u32, h: u32) -> Option<[f32; 3]> {
    let stride = (w.min(h) / 28).max(1);
    let (mut sr, mut sg, mut sb, mut sw) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let mut y = stride / 2;
    while y < h {
        let mut x = stride / 2;
        while x < w {
            let o = ((y * w + x) * 4) as usize;
            let (r, g, b) = (src[o] as f32 / 255.0, src[o + 1] as f32 / 255.0, src[o + 2] as f32 / 255.0);
            let hi = r.max(g).max(b);
            let lo = r.min(g).min(b);
            let sat = if hi > 0.001 { (hi - lo) / hi } else { 0.0 };
            let weight = sat * sat * (0.25 + 0.75 * hi);
            sr += r * weight;
            sg += g * weight;
            sb += b * weight;
            sw += weight;
            x += stride;
        }
        y += stride;
    }
    if sw < 0.25 { return None; }
    let (mut r, mut g, mut b) = (sr / sw, sg / sw, sb / sw);
    let hi = r.max(g).max(b);
    if hi < 0.04 { return None; }
    r /= hi; g /= hi; b /= hi;
    // A touch of lift turns harsh primaries into a soft, glass-friendly tint.
    Some([0.10 + 0.86 * r, 0.10 + 0.86 * g, 0.10 + 0.86 * b])
}

/// Decode a GSMTC thumbnail to RGBA with WIC. The returned buffer is later
/// resampled and rounded in software before Direct2D sees it.
unsafe fn decode_artwork(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let factory: IWICImagingFactory =
        CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
    let stream = factory.CreateStream().ok()?;
    stream.InitializeFromMemory(bytes).ok()?;
    let decoder = factory
        .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnLoad)
        .ok()?;
    let frame = decoder.GetFrame(0).ok()?;
    let converter = factory.CreateFormatConverter().ok()?;
    converter
        .Initialize(
            &frame,
            &GUID_WICPixelFormat32bppRGBA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeMedianCut,
        )
        .ok()?;
    let (mut w, mut h) = (0u32, 0u32);
    converter.GetSize(&mut w, &mut h).ok()?;
    if w == 0 || h == 0 || w > 4096 || h > 4096 {
        return None;
    }
    let stride = w.checked_mul(4)?;
    let mut rgba = vec![0u8; (stride as usize).checked_mul(h as usize)?];
    converter.CopyPixels(std::ptr::null(), stride, &mut rgba).ok()?;
    Some((rgba, w, h))
}

/// Centre-crop the cover to a square, bilinearly sample it to 152 px and cut
/// a smooth rounded-square alpha mask. Returns straight RGBA.
fn rounded_thumbnail(src: &[u8], sw: u32, sh: u32, size: u32) -> Option<(Vec<u8>, u32, u32)> {
    let side = sw.min(sh) as f32;
    let left = (sw as f32 - side) * 0.5;
    let top = (sh as f32 - side) * 0.5;
    let radius = size as f32 * 0.235;
    let mut out = vec![0u8; (size * size * 4) as usize];
    let sample = |x: i32, y: i32, c: usize| -> f32 {
        let xi = x.clamp(0, sw as i32 - 1) as usize;
        let yi = y.clamp(0, sh as i32 - 1) as usize;
        src[(yi * sw as usize + xi) * 4 + c] as f32
    };
    for y in 0..size {
        for x in 0..size {
            let fx = left + (x as f32 + 0.5) * side / size as f32 - 0.5;
            let fy = top + (y as f32 + 0.5) * side / size as f32 - 0.5;
            let (x0, y0) = (fx.floor() as i32, fy.floor() as i32);
            let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
            // signed distance to rounded rectangle, pixel centres
            let px = x as f32 + 0.5 - size as f32 * 0.5;
            let py = y as f32 + 0.5 - size as f32 * 0.5;
            let half = size as f32 * 0.5 - radius;
            let qx = px.abs() - half;
            let qy = py.abs() - half;
            let dist = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - radius;
            let coverage = (0.5 - dist).clamp(0.0, 1.0);
            let o = ((y * size + x) * 4) as usize;
            for c in 0..4 {
                let v = sample(x0, y0, c) * (1.0 - tx) * (1.0 - ty)
                    + sample(x0 + 1, y0, c) * tx * (1.0 - ty)
                    + sample(x0, y0 + 1, c) * (1.0 - tx) * ty
                    + sample(x0 + 1, y0 + 1, c) * tx * ty;
                out[o + c] = v.round().clamp(0.0, 255.0) as u8;
            }
            out[o + 3] = (out[o + 3] as f32 * coverage).round() as u8;
        }
    }
    Some((out, size, size))
}

impl Island {
    fn geom(&self) -> Geo {
        // The spring itself is the easing curve. A small allowed overshoot is
        // the soft "liquid" settle after the pill opens.
        let p = self.t.clamp(0.0, 1.07);
        let w = self.base + (EXPANDED_W - self.base) * p;
        let h = COLLAPSED_H + (EXPANDED_H - COLLAPSED_H) * p;
        Geo { x: (HOST_W as f32 - w) * 0.5, y: TOP, w, h, r: COLLAPSED_R + (EXPANDED_R - COLLAPSED_R) * p }
    }

    fn glass_opts(&self, g: Geo) -> rf_glass::GlassOptions {
        rf_glass::GlassOptions {
            // Same material, day/night state and application tint as the bar
            // beneath it, so the island reads as part of the glass, not a hole.
            dark: self.dark,
            tint: self.tint,
            radius_px: Some(g.r),
            cut_corners: true,
            shape: Some([g.x, g.y, g.w, g.h]),
            shadow: None,
        }
    }

    fn themed_tone(&self) -> [f32; 3] {
        let t = self.art_tone;
        if self.dark { t } else { [t[0] * 0.78, t[1] * 0.78, t[2] * 0.78] }
    }

    unsafe fn apply_geometry(&mut self, force: bool) {
        let g = self.geom();
        if !force && self.geo == Some(g) {
            return;
        }
        self.geo = Some(g);
        // The glass shader and Direct2D draw vector outlines with proper edge
        // coverage. Keep the GDI hit region outside those pixels (below).
        let _ = rf_glass::set_options(self.hwnd.0 as isize, self.glass_opts(g));
    }

    fn pill_contains(&self, sx: i32, sy: i32) -> bool {
        self.shape_contains(sx as f32 - self.origin_x as f32, sy as f32)
    }

    fn shape_contains(&self, px: f32, py: f32) -> bool {
        let g = self.geom();
        if px < g.x || px > g.x + g.w || py < g.y || py > g.y + g.h {
            return false;
        }
        let r = g.r.min(g.w * 0.5).min(g.h * 0.5);
        let cx = px.clamp(g.x + r, g.x + g.w - r);
        let cy = py.clamp(g.y + r, g.y + g.h - r);
        let (dx, dy) = (px - cx, py - cy);
        dx * dx + dy * dy <= r * r
    }

    /// A GDI region is binary, so matching the outline pixel-for-pixel makes
    /// the AA border look stair-stepped. Put the OS clip two pixels OUTSIDE
    /// the vector shape instead; glass and Direct2D then draw both edges
    /// untouched while everything beyond remains click-through. During the
    /// spring one static envelope covers the overshoot range: only two region
    /// swaps per transition, never one per frame.
    unsafe fn apply_hit_region(&mut self, envelope: bool) {
        let g = if envelope {
            let p = 1.07;
            let w = IDLE_W + (EXPANDED_W - IDLE_W) * p;
            Geo {
                x: (HOST_W as f32 - w) * 0.5,
                y: TOP,
                w,
                h: COLLAPSED_H + (EXPANDED_H - COLLAPSED_H) * p,
                r: COLLAPSED_R + (EXPANDED_R - COLLAPSED_R) * p,
            }
        } else {
            self.geom()
        };
        let m = 2.0;
        let key = (
            (g.x - m).floor() as i32,
            (g.y - m).floor() as i32,
            (g.x + g.w + m).ceil() as i32 + 1,
            (g.y + g.h + m).ceil() as i32 + 1,
            ((g.r + m) * 2.0).ceil() as i32,
        );
        if self.rgn_key == Some(key) {
            return;
        }
        let rgn = CreateRoundRectRgn(key.0, key.1, key.2, key.3, key.4, key.4);
        if !rgn.0.is_null() {
            let _ = SetWindowRgn(self.hwnd, Some(rgn), true);
            self.rgn_key = Some(key);
        }
    }

    fn start_clock(&mut self) {
        self.stop_clock();
        let stop = Arc::new(AtomicBool::new(false));
        let pending = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let pending_thread = pending.clone();
        let raw = self.hwnd.0 as isize;
        let spawned = std::thread::Builder::new().name("lumen-island-frames".into()).spawn(move || {
            let hwnd = HWND(raw as *mut core::ffi::c_void);
            let mut last = Instant::now();
            while !stop_thread.load(Ordering::Relaxed) {
                let _ = unsafe { DwmFlush() };
                // A broken/disabled DwmFlush can return immediately; never
                // let that turn the composer into a busy loop.
                if last.elapsed() < Duration::from_micros(1500) {
                    std::thread::sleep(Duration::from_millis(4));
                }
                last = Instant::now();
                if stop_thread.load(Ordering::Relaxed) {
                    break;
                }
                // At most one wake-up may sit in the UI queue. If a frame ran
                // long, the next composition simply coalesces into it.
                if !pending_thread.swap(true, Ordering::AcqRel) {
                    let _ = unsafe { PostMessageW(Some(hwnd), WM_APP_FRAME, WPARAM(0), LPARAM(0)) };
                }
            }
        });
        if let Ok(handle) = spawned {
            self.frame_stop = Some(stop);
            self.frame_pending = pending;
            self.frame_join = Some(handle);
        }
    }

    fn stop_clock(&mut self) {
        if let Some(stop) = self.frame_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        if let Some(handle) = self.frame_join.take() {
            let _ = handle.join();
        }
        self.frame_pending.store(false, Ordering::Release);
    }

    unsafe fn show(&mut self) {
        if self.visible {
            return;
        }
        let sw = GetSystemMetrics(SM_CXSCREEN);
        let x = ((sw - HOST_W) / 2).max(0);
        self.base = if self.snap.active { ACTIVE_W } else { IDLE_W };
        self.t = 0.0;
        self.vel = 0.0;
        self.clock = 0.0;
        self.breath_step = u32::MAX;
        self.hovered = false;
        self.leave_since = None;
        self.tracking = false;
        self.hover_btn = None;
        self.pressed = None;
        self.geo = None;
        self.rgn_key = None;
        self.dirty = true;
        let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        // Order matters among topmost windows: show it first, then put it at
        // the head of the band. Otherwise a restored bar covers the island.
        let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), x, 0, HOST_W, HOST_H, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        self.visible = true;
        self.origin_x = x;
        self.last_tick = Instant::now();
        let g = self.geom();
        let _ = rf_glass::attach_with(self.hwnd.0 as isize, self.glass_opts(g));
        self.geo = None;
        self.apply_geometry(true);
        self.apply_hit_region(false);
        self.perf_since = Instant::now();
        self.perf_frames = 0;
        self.perf_dt_ms = 0.0;
        self.perf_max_ms = 0.0;
        self.perf_render_ms = 0.0;
        self.start_clock();
        self.render();
        main_log!("island: shown at x={x}");
    }

    unsafe fn hide(&mut self) {
        if !self.visible {
            return;
        }
        self.visible = false;
        self.hovered = false;
        self.tracking = false;
        self.hover_btn = None;
        self.pressed = None;
        self.t = 0.0;
        self.vel = 0.0;
        self.leave_since = None;
        self.geo = None;
        self.stop_clock();
        rf_glass::detach(self.hwnd.0 as isize);
        let _ = ShowWindow(self.hwnd, SW_HIDE);
    }

    unsafe fn load_art(&mut self, art: Option<&Artwork>) {
        self.art_bitmap = None;
        self.art_tone = DEFAULT_TONE;
        self.art_id = art.map(|a| a.id).unwrap_or(0);
        let Some(a) = art else { return };
        let Some((rgba, w, h)) = decode_artwork(&a.bytes) else {
            main_log!("island: artwork decode failed");
            return;
        };
        if let Some(tone) = artwork_tone(&rgba, w, h) {
            self.art_tone = tone;
        }
        let Some((thumb, tw, th)) = rounded_thumbnail(&rgba, w, h, 152) else { return };
        self.art_bitmap = make_icon_bitmap(&self.surface.d2d, &thumb, tw, th);
        main_log!("island: artwork decoded {}x{} -> bitmap={}", w, h, self.art_bitmap.is_some());
    }

    unsafe fn tick(&mut self) {
        if !self.visible {
            return;
        }
        let now = Instant::now();
        let raw_elapsed = now.duration_since(self.last_tick).as_secs_f32();
        let elapsed = raw_elapsed.clamp(0.001, 0.05);
        let dt = elapsed * 1000.0;
        self.last_tick = now;
        if self.perf_on {
            self.perf_frames += 1;
            let ms = raw_elapsed * 1000.0;
            self.perf_dt_ms += ms;
            self.perf_max_ms = self.perf_max_ms.max(ms);
        }
        self.clock += elapsed;
        let snap = media::snapshot();
        let new_art = snap.art.as_ref().map(|a| a.id).unwrap_or(0);
        if new_art != self.art_id {
            self.load_art(snap.art.as_deref());
            self.dirty = true;
        }
        if snap.title != self.snap.title || snap.artist != self.snap.artist || snap.album != self.snap.album
            || snap.source != self.snap.source || snap.playing != self.snap.playing || snap.active != self.snap.active
            || snap.duration_ms != self.snap.duration_ms || snap.can_toggle != self.snap.can_toggle
            || snap.can_next != self.snap.can_next || snap.can_prev != self.snap.can_prev || snap.can_seek != self.snap.can_seek
            || snap.position_ms != self.snap.position_ms
        {
            self.dirty = true;
        }
        self.snap = snap;
        // Resting pearl: a slow 3.8 s breath needs only 12 fps. Animate only
        // while it is the visible collapsed shape; expanded, hidden, or
        // playing states keep their previous frame pacing.
        let breath_step = if !self.snap.active && self.t < 0.32 {
            (self.clock * 12.0) as u32
        } else {
            u32::MAX
        };
        let breathe = breath_step != self.breath_step;
        self.breath_step = breath_step;
        let target_base = if self.snap.active { ACTIVE_W } else { IDLE_W };
        let mut anim = false;
        if (target_base - self.base).abs() > 0.05 {
            self.base += (target_base - self.base) * (dt / 110.0).min(1.0);
            if (target_base - self.base).abs() <= 0.05 {
                self.base = target_base;
            }
            anim = true;
        }
        // A damped spring gives the island inertia: a quick, fluid opening and
        // a soft jelly-like settle. Leaving waits 130 ms, so brushing past the
        // edge never makes it snap shut.
        let linger = self.leave_since.is_some_and(|at| now.duration_since(at).as_millis() < 130);
        let want_open = self.hovered || (linger && (self.t > 0.004 || self.vel > 0.01));
        let target_t = if want_open { 1.0 } else { 0.0 };
        let (stiffness, damping) = (300.0f32, 23.0f32);
        let steps = (elapsed / 0.004).ceil().max(1.0) as usize;
        let h = elapsed / steps as f32;
        for _ in 0..steps {
            let acc = (target_t - self.t) * stiffness - self.vel * damping;
            self.vel += acc * h;
            self.t += self.vel * h;
        }
        let settled = (target_t - self.t).abs() < 0.0015 && self.vel.abs() < 0.012;
        if settled {
            self.t = target_t;
            self.vel = 0.0;
        } else {
            anim = true;
        }
        let old_geo = self.geo;
        self.apply_geometry(false);
        let envelope = !settled && (want_open || self.t > 0.0005);
        self.apply_hit_region(envelope);
        let geo_changed = self.geo != old_geo;
        if self.dirty || anim || geo_changed || self.snap.playing || breathe {
            self.dirty = false;
            let render_at = Instant::now();
            self.render();
            if self.perf_on {
                self.perf_render_ms += render_at.elapsed().as_secs_f32() * 1000.0;
            }
        }
        if self.perf_on && self.perf_since.elapsed() >= Duration::from_secs(1) {
            let span = self.perf_since.elapsed().as_secs_f32();
            let n = self.perf_frames.max(1) as f32;
            main_log!("island perf: fps={:.1} frame_avg={:.2}ms frame_max={:.2}ms render_avg={:.2}ms frames={}",
                self.perf_frames as f32 / span, self.perf_dt_ms / n, self.perf_max_ms, self.perf_render_ms / n, self.perf_frames);
            self.perf_since = Instant::now();
            self.perf_frames = 0;
            self.perf_dt_ms = 0.0;
            self.perf_max_ms = 0.0;
            self.perf_render_ms = 0.0;
        }
    }

    unsafe fn render(&mut self) {
        if !self.visible {
            return;
        }
        self.hits.clear();
        self.progress_rect = None;
        let d2d: *const ID2D1DeviceContext = std::ptr::addr_of!(self.surface.d2d);
        let d2d: &ID2D1DeviceContext = &*d2d;
        self.surface.begin();
        let g = self.geom();
        // Match the live topbar renderer's translucent white veil and edge:
        // airy milk glass in daylight, a restrained luminous film at night.
        let (fill, border) = if self.dark {
            (col(1.0, 1.0, 1.0, 0.075), col(1.0, 1.0, 1.0, 0.16))
        } else {
            (col(1.0, 1.0, 1.0, 0.36), col(1.0, 1.0, 1.0, 0.62))
        };
        fill_rr(d2d, [g.x, g.y, g.x + g.w, g.y + g.h], g.r, fill);
        stroke_rr(d2d, [g.x + 0.5, g.y + 0.5, g.x + g.w - 0.5, g.y + g.h - 0.5], g.r, border, 1.0);
        // Cross-fade the two layouts with different thresholds so there is
        // never an empty glass frame: the capsule bow fades first, then the
        // now-playing panel blooms upward into the expanded shape.
        let collapsed_alpha = 1.0 - smoothstep(0.06, 0.54, self.t);
        let expanded_alpha = smoothstep(0.42, 0.985, self.t);
        if collapsed_alpha > 0.004 {
            let alpha = collapsed_alpha;
            self.draw_collapsed(d2d, alpha);
        }
        if expanded_alpha > 0.004 {
            let mut gg = g;
            gg.y += (1.0 - expanded_alpha) * 4.5;
            self.draw_expanded(d2d, gg, expanded_alpha);
        }
        self.surface.end_async();
    }

    unsafe fn draw_collapsed(&mut self, d2d: &ID2D1DeviceContext, alpha: f32) {
        let (ink, soft) = if self.dark {
            (col(0.957, 0.976, 1.0, 1.0), col(0.89, 0.94, 1.0, 0.74))
        } else {
            (col(0.055, 0.118, 0.216, 1.0), col(0.105, 0.19, 0.31, 0.66))
        };
        let tone = self.themed_tone();
        let accent = col(tone[0], tone[1], tone[2], 1.0);
        let x = (HOST_W as f32 - self.base) * 0.5;
        let y = TOP;
        let d2d_dw = &self.surface.dwrite;
        if self.snap.active {
            let art = [x + 6.0, y + 4.0, x + 27.0, y + 25.0];
            self.hits.push(HitRect { hit: Hit::OpenSource, rect: art });
            if let Some(bmp) = &self.art_bitmap {
                let dest = D2D_RECT_F { left: art[0], top: art[1], right: art[2], bottom: art[3] };
                d2d.DrawBitmap(bmp, Some(&dest), alpha, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
            } else {
                fill_rr(d2d, art, 8.0, rounded(accent, alpha * 0.24));
                draw_live_equalizer(d2d, (art[0] + art[2]) * 0.5, (art[1] + art[3]) * 0.5, 10.0, rounded(accent, alpha), self.clock, self.snap.playing);
            }
            let title = if self.snap.title.trim().is_empty() { "正在播放".to_owned() } else { self.snap.title.trim().to_owned() };
            let fitted = ellipsize(d2d_dw, &title, &self.fonts.pill, self.base - 64.0);
            draw_text(d2d, &fitted, &self.fonts.pill, [x + 32.0, y + 1.5, x + self.base - 30.0, y + 27.0], rounded(ink, alpha));
            let title_w = measure(d2d_dw, &fitted, &self.fonts.pill).unwrap_or(self.base - 64.0).min(self.base - 62.0);
            self.hits.push(HitRect { hit: Hit::OpenSource, rect: [x + 32.0, y + 1.5, x + 32.0 + title_w, y + 27.0] });
            // Tiny live equaliser on the right, driven by the island's own
            // animation clock (not frame time) for an organic liquid pulse.
            let t = self.clock;
            for i in 0..4 {
                let h = if self.snap.playing {
                    let phase = t * (5.4 + i as f32 * 0.95) + i as f32 * 1.55 + (t * 1.9 + i as f32).sin() * 0.55;
                    3.5 + (phase.sin() * 0.5 + 0.5).powf(1.35) * 12.0
                } else {
                    [4.0, 8.5, 6.0, 3.5][i]
                };
                let bx = x + self.base - 27.0 + i as f32 * 4.0;
                let c = if self.snap.playing { rounded(accent, alpha) } else { rounded(soft, alpha * 0.42) };
                fill_rr(d2d, [bx, y + 14.5 - h * 0.5, bx + 2.8, y + 14.5 + h * 0.5], 1.4, c);
            }
        } else {
            // Collapsed standby: one quiet glass pearl holding a sleeping
            // three-bar spectrum. No brand wordmark, no clipped text and no
            // font glyph to drift off-centre.
            let cx = x + self.base * 0.5;
            let cy = y + COLLAPSED_H * 0.5;
            let breath = 0.5 + 0.5 * (self.clock * std::f32::consts::TAU / 3.8).sin();
            let wash = if self.dark { 0.13 + breath * 0.055 } else { 0.11 + breath * 0.045 };
            fill_disc(d2d, cx, cy, 12.4, rounded(accent, alpha * wash));
            // A thin ripple travels outwards as the pearl breathes in.
            let ring_r = 9.3 + breath * 2.1;
            stroke_disc(d2d, cx, cy, ring_r, rounded(accent, alpha * 0.46 * (1.0 - breath * 0.72)), 0.85);
            draw_sleeping_spectrum(d2d, cx, cy, true, accent, alpha, self.clock);
        }
    }

    unsafe fn draw_expanded(&mut self, d2d: &ID2D1DeviceContext, mut g: Geo, alpha: f32) {
        // Layout is anchored to the final card rectangle. During the morph the
        // glass grows around that rectangle, while the content fades into it.
        g.x = (HOST_W as f32 - EXPANDED_W) * 0.5;
        let oa = alpha.clamp(0.0, 1.0);
        let white = col(1.0, 1.0, 1.0, oa);
        let ink = if self.dark {
            rounded(col(0.957, 0.976, 1.0, 1.0), oa)
        } else {
            rounded(col(0.055, 0.118, 0.216, 1.0), oa)
        };
        let soft = if self.dark {
            rounded(col(0.89, 0.94, 1.0, 0.74), oa)
        } else {
            rounded(col(0.105, 0.19, 0.31, 0.66), oa)
        };
        let faint = if self.dark {
            rounded(col(0.89, 0.94, 1.0, 0.48), oa)
        } else {
            rounded(col(0.105, 0.19, 0.31, 0.48), oa)
        };
        let tone = self.themed_tone();
        let accent = rounded(col(tone[0], tone[1], tone[2], 1.0), oa);
        let accent_bg = rounded(col(tone[0], tone[1], tone[2], 0.16), oa);
        let live = self.snap.active;
        if !live {
            self.draw_standby_card(d2d, g, ink, soft, accent);
            return;
        }
        let title = if self.snap.title.trim().is_empty() { "正在播放".to_owned() } else { self.snap.title.trim().to_owned() };
        let artist = if self.snap.artist.trim().is_empty() { "未知艺人".to_owned() } else { self.snap.artist.trim().to_owned() };
        let dw = &self.surface.dwrite;
        let left = g.x + 22.0;
        let info_x = g.x + 116.0;
        let right = g.x + EXPANDED_W - 22.0;
        let art = [left, g.y + 16.0, left + 76.0, g.y + 92.0];
        // Coloured ambient bloom sampled straight from the sleeve.
        let tone = col(self.art_tone[0], self.art_tone[1], self.art_tone[2], 1.0);
        for (grow, a) in [(15.0f32, 0.045f32), (9.0, 0.06), (3.0, 0.09)] {
            fill_rr(d2d, [art[0] - grow * 0.55, art[1] - grow * 0.35, art[2] + grow * 0.55, art[3] + grow * 0.55], 18.0 + grow * 0.45, rounded(tone, a * oa));
        }
        if let Some(bmp) = &self.art_bitmap {
            let dest = D2D_RECT_F { left: art[0], top: art[1], right: art[2], bottom: art[3] };
            d2d.DrawBitmap(bmp, Some(&dest), oa, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
        } else {
            fill_rr(d2d, art, 18.0, accent_bg);
            stroke_rr(d2d, art, 18.0, rounded(accent, 0.26), 1.0);
            draw_live_equalizer(d2d, (art[0] + art[2]) * 0.5, (art[1] + art[3]) * 0.5, 30.0, rounded(accent, 0.92), self.clock, self.snap.playing);
        }
        self.hits.push(HitRect { hit: Hit::OpenSource, rect: art });
        let title_fit = ellipsize(dw, &title, &self.fonts.title, right - info_x);
        draw_text(d2d, &title_fit, &self.fonts.title, [info_x, g.y + 11.0, right, g.y + 37.0], ink);
        let title_w = measure(dw, &title_fit, &self.fonts.title).unwrap_or(right - info_x).min(right - info_x);
        self.hits.push(HitRect { hit: Hit::OpenSource, rect: [info_x, g.y + 11.0, info_x + title_w, g.y + 37.0] });
        let artist_fit = ellipsize(dw, &artist, &self.fonts.artist, right - info_x);
        draw_text(d2d, &artist_fit, &self.fonts.artist, [info_x, g.y + 36.0, right, g.y + 56.0], soft);
        if !self.snap.album.trim().is_empty() && live {
            let album_fit = ellipsize(dw, self.snap.album.trim(), &self.fonts.album, right - info_x);
            draw_text(d2d, &album_fit, &self.fonts.album, [info_x, g.y + 56.0, right, g.y + 74.0], faint);
        }
        if live {
            let source = if self.snap.source.trim().is_empty() { "媒体会话" } else { self.snap.source.trim() };
            let badge_w = (measure(dw, source, &self.fonts.badge).unwrap_or(40.0) + 18.0).clamp(42.0, 104.0);
            let br = [info_x, g.y + 77.0, info_x + badge_w, g.y + 97.0];
            fill_rr(d2d, br, 10.0, accent_bg);
            draw_text(d2d, source, &self.fonts.badge, [br[0], br[1] - 0.5, br[2], br[3] - 0.5], accent);
        }

        let cx = g.x + EXPANDED_W * 0.5;
        let cy = g.y + 123.0;
        let enabled_prev = live && self.snap.can_prev;
        let enabled_toggle = live && self.snap.can_toggle;
        let enabled_next = live && self.snap.can_next;
        let controls = [
            (Btn::Prev, cx - 56.0, 18.0, "\u{E892}", enabled_prev),
            (Btn::Toggle, cx, 23.0, "\u{E769}", enabled_toggle),
            (Btn::Next, cx + 56.0, 18.0, "\u{E893}", enabled_next),
        ];
        for (idx, (_btn, bx, r, _glyph, enabled)) in controls.iter().enumerate() {
            let (bx, r, enabled) = (*bx, *r, *enabled);
            let active = enabled && (self.hover_btn == Some(*_btn) || self.pressed == Some(Hit::Button(*_btn)));
            if idx == 1 {
                let a = if enabled { if active { 0.80 } else { 0.98 } } else { 0.16 };
                fill_rr(d2d, [bx - r, cy - r, bx + r, cy + r], r, rounded(accent, a));
                if enabled {
                    stroke_rr(d2d, [bx - r + 0.8, cy - r + 0.8, bx + r - 0.8, cy + r - 0.8], r - 0.8, rounded(white, 0.34), 1.0);
                }
            } else {
                let (c, a) = if active { (accent, 0.22) } else if self.dark { (white, 0.075) } else { (ink, 0.07) };
                fill_rr(d2d, [bx - r, cy - r, bx + r, cy + r], r, rounded(c, a));
            }
            let glyph = if idx == 1 { if self.snap.playing { "\u{E769}" } else { "\u{E768}" } } else { *_glyph };
            let icon_fmt = if idx == 1 { &self.fonts.play } else { &self.fonts.prev };
            let icon_color = if idx == 1 {
                if enabled { rounded(white, 0.99) } else { rounded(ink, 0.28) }
            } else { rounded(ink, if enabled { if active { 1.0 } else { 0.86 } } else { 0.26 }) };
            let pad = if idx == 1 { 1.5 } else { 0.0 };
            draw_text(d2d, glyph, icon_fmt, [bx - r, cy - r + pad, bx + r, cy + r + pad], icon_color);
            self.hits.push(HitRect { hit: Hit::Button(*_btn), rect: [bx - r, cy - r, bx + r, cy + r] });
        }

        if live {
            let left_bar = g.x + 24.0;
            let right_bar = g.x + EXPANDED_W - 24.0;
            let bar_w = right_bar - left_bar;
            let py = g.y + 153.0;
            let dur = self.snap.duration_ms.max(0);
            let pos = if dur > 0 { self.snap.position_now().clamp(0, dur) } else { 0 };
            let frac = if dur > 0 { pos as f32 / dur as f32 } else { 0.0 };
            let track = if self.dark { rounded(white, 0.16) } else { rounded(ink, 0.14) };
            fill_rr(d2d, [left_bar, py, right_bar, py + 4.0], 2.0, track);
            if dur > 0 {
                let fx = left_bar + (bar_w * frac).max(4.0);
                fill_rr(d2d, [left_bar, py, fx, py + 4.0], 2.0, accent);
                let kx = left_bar + bar_w * frac;
                fill_rr(d2d, [kx - 5.0, py - 3.0, kx + 5.0, py + 7.0], 5.0, rounded(accent, 0.45));
                fill_rr(d2d, [kx - 3.6, py - 2.3, kx + 3.6, py + 6.3], 3.6, rounded(white, 0.97));
            }
            draw_text(d2d, &fmt_time(pos), &self.fonts.time, [left_bar, g.y + 158.0, left_bar + 70.0, g.y + 177.0], soft);
            let total = if dur > 0 { fmt_time(dur) } else { "--:--".to_owned() };
            let total_w = measure(dw, &total, &self.fonts.time).unwrap_or(32.0);
            draw_text(d2d, &total, &self.fonts.time, [right_bar - total_w, g.y + 158.0, right_bar, g.y + 177.0], faint);
            if dur > 0 {
                self.progress_rect = Some((left_bar, py, bar_w));
                self.hits.push(HitRect { hit: Hit::Progress, rect: [left_bar - 6.0, py - 8.0, right_bar + 6.0, py + 12.0] });
            }
        }
    }

    /// Expanded idle state, deliberately not a skeleton of the live player:
    /// a centred luminous pearl with the same sleeping spectrum, a calm title
    /// and one clear instruction. All elements remain optically symmetric.
    unsafe fn draw_standby_card(
        &self,
        d2d: &ID2D1DeviceContext,
        g: Geo,
        ink: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
        soft: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
        accent: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
    ) {
        let cx = g.x + EXPANDED_W * 0.5;
        let cy = g.y + 68.0;
        let phase = self.clock * std::f32::consts::TAU / 3.8;
        let breath = 0.5 + 0.5 * phase.sin();
        let lift = if self.dark { 1.0 } else { 1.12 };
        // Layered circles make a soft coloured halo without a flat dark slab.
        for (r, a) in [(41.0f32, 0.028f32), (34.0, 0.050), (27.0, 0.075)] {
            fill_disc(d2d, cx, cy, r, rounded(accent, a * lift * (0.72 + 0.52 * breath)));
        }
        // An outward ripple and a fixed outer orbit: slow, quiet, alive.
        let ripple_r = 25.8 + breath * 4.8;
        stroke_disc(d2d, cx, cy, ripple_r, rounded(accent, 0.50 * (1.0 - breath * 0.76)), 1.05);
        stroke_disc(d2d, cx, cy, 33.2, rounded(accent, 0.15), 0.8);
        // The pearl itself and its sleeping five-bar spectrum.
        let wash = if self.dark { 0.19 + breath * 0.06 } else { 0.16 + breath * 0.05 };
        fill_disc(d2d, cx, cy, 22.5, rounded(accent, wash));
        stroke_disc(d2d, cx, cy, 22.5, rounded(accent, 0.44), 1.05);
        draw_sleeping_spectrum(d2d, cx, cy, false, accent, 1.0, self.clock);
        // Both formats are leading-aligned. Measure and centre each line
        // explicitly around the same axis as the pearl (not the card box).
        let dw = &self.surface.dwrite;
        let title = "静候一首歌";
        let title_w = measure(dw, title, &self.fonts.title).unwrap_or(85.0);
        draw_text(d2d, title, &self.fonts.title, [cx - title_w * 0.5 - 1.0, g.y + 108.0, cx + title_w * 0.5 + 1.0, g.y + 135.0], ink);
        let hint = "播放音乐后，这里会亮起封面与控制";
        let hint_w = measure(dw, hint, &self.fonts.artist).unwrap_or(240.0);
        draw_text(d2d, hint, &self.fonts.artist, [cx - hint_w * 0.5 - 1.0, g.y + 135.0, cx + hint_w * 0.5 + 1.0, g.y + 156.0], soft);
    }

    fn hit_at(&self, x: f32, y: f32) -> Hit {
        for h in &self.hits {
            if hit(h.rect, x, y) {
                // Source shortcuts are available even on the resting capsule;
                // transport controls wait until the card has fully settled.
                if self.t < 0.95 && h.hit != Hit::OpenSource {
                    continue;
                }
                return h.hit;
            }
        }
        Hit::None
    }

    unsafe fn on_move(&mut self, x: f32, y: f32) {
        // The window clip is intentionally a couple of pixels wider than the
        // vector outline; do not let that halo count as hovering the pill.
        if !self.shape_contains(x, y) {
            if self.hovered {
                self.hovered = false;
                self.leave_since = Some(Instant::now());
                self.hover_btn = None;
                self.dirty = true;
            }
            return;
        }
        if !self.tracking {
            let mut tme = TrackMouseEventData { cb_size: std::mem::size_of::<TrackMouseEventData>() as u32, dw_flags: 0x00000002, hwnd_track: self.hwnd, dw_hover_time: 0 };
            TrackMouseEvent(&mut tme);
            self.tracking = true;
        }
        let was = self.hovered;
        self.hovered = true;
        self.leave_since = None;
        let hb = match self.hit_at(x, y) { Hit::Button(b) => Some(b), _ => None };
        if hb != self.hover_btn || !was {
            self.hover_btn = hb;
            self.dirty = true;
        }
    }

    unsafe fn on_down(&mut self, x: f32, y: f32) {
        let h = self.hit_at(x, y);
        self.pressed = if h == Hit::None { None } else { Some(h) };
        self.dirty = true;
    }

    unsafe fn on_up(&mut self, x: f32, y: f32) {
        let was = self.pressed.take();
        self.dirty = true;
        let h = self.hit_at(x, y);
        if was != Some(h) || h == Hit::None {
            return;
        }
        match h {
            Hit::Button(Btn::Toggle) if self.snap.can_toggle => media::send(Command::Toggle),
            Hit::Button(Btn::Prev) if self.snap.can_prev => media::send(Command::Previous),
            Hit::Button(Btn::Next) if self.snap.can_next => media::send(Command::Next),
            Hit::OpenSource if self.snap.active => {
                let raw = self.snap.raw_source.trim().to_owned();
                let outcome = activate_media_source(&raw);
                main_log!("island: open source {:?} -> {}", raw, outcome);
            }
            Hit::Progress => {
                if let Some((left, _py, bw)) = self.progress_rect {
                    if self.snap.can_seek && self.snap.duration_ms > 0 && bw > 0.0 {
                        let frac = ((x - left) / bw).clamp(0.0, 1.0);
                        let ms = (frac * self.snap.duration_ms as f32) as i64;
                        main_log!("island: seek click {:.2} -> {} ms", frac, ms);
                        media::send(Command::Seek(ms));
                    }
                }
            }
            _ => {}
        }
    }
}

macro_rules! main_log {
    ($($t:tt)*) => { crate::log(&format!($($t)*)) };
}
use main_log;

unsafe extern "system" fn island_wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if ISLAND.with(|c| c.try_borrow_mut().is_err()) {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    match msg {
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            ISLAND.with(|c| if let Some(i) = c.borrow_mut().as_mut() { i.on_move(x, y); });
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            ISLAND.with(|c| if let Some(i) = c.borrow_mut().as_mut() {
                i.tracking = false;
                i.hovered = false;
                i.leave_since = Some(Instant::now());
                i.hover_btn = None;
                i.dirty = true;
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            ISLAND.with(|c| if let Some(i) = c.borrow_mut().as_mut() { i.on_down(x, y); });
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            ISLAND.with(|c| if let Some(i) = c.borrow_mut().as_mut() { i.on_up(x, y); });
            LRESULT(0)
        }
        WM_APP_FRAME => {
            ISLAND.with(|c| if let Some(i) = c.borrow_mut().as_mut() {
                i.frame_pending.store(false, Ordering::Release);
                i.tick();
            });
            LRESULT(0)
        }
        WM_NCHITTEST => {
            let sx = (lparam.0 & 0xFFFF) as i16 as i32;
            let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let inside = ISLAND.with(|c| c.borrow().as_ref().is_some_and(|i| i.visible && i.pill_contains(sx, sy)));
            LRESULT(if inside { 1 } else { -1 })
        }
        WM_TIMER => {
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn init() {
    unsafe {
        let Ok(hinst) = GetModuleHandleW(None) else { return };
        let wc = WNDCLASSW {
            lpfnWndProc: Some(island_wndproc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            CLASS,
            w!("Lumen Music Island"),
            WS_POPUP,
            0, 0, HOST_W, HOST_H,
            None, None, Some(hinst.into()), None,
        ) else { return };
        let Some(surface) = Surface::new(hwnd, HOST_W, HOST_H) else {
            let _ = DestroyWindow(hwnd);
            return;
        };
        let Some(fonts) = Fonts::new(&surface) else {
            let _ = DestroyWindow(hwnd);
            return;
        };
        ISLAND.with(|c| {
            *c.borrow_mut() = Some(Island {
                hwnd, surface, fonts, visible: false,
                snap: Snapshot::default(), art_id: 0, art_bitmap: None, art_tone: DEFAULT_TONE,
                dark: false, tint: None,
                base: IDLE_W, t: 0.0, vel: 0.0, clock: 0.0, breath_step: u32::MAX, hovered: false, leave_since: None, tracking: false, hover_btn: None, pressed: None,
                dirty: true,
                last_tick: Instant::now(), geo: None, hits: Vec::new(), progress_rect: None,
                origin_x: 0, frame_stop: None, frame_pending: Arc::new(AtomicBool::new(false)), frame_join: None,
                perf_on: std::env::var_os("LUMEN_ISLAND_PERF").is_some(), perf_since: Instant::now(),
                perf_frames: 0, perf_dt_ms: 0.0, perf_max_ms: 0.0, perf_render_ms: 0.0,
                rgn_key: None,
            });
        });
    }
}

pub fn update(dark: bool, tint: Option<[f32; 4]>, cfg: Config) {
    ISLAND.with(|c| {
        let mut guard = c.borrow_mut();
        let Some(i) = guard.as_mut() else { return };
        unsafe {
            if i.dark != dark || i.tint != tint {
                i.dark = dark;
                i.tint = tint;
                i.dirty = true;
                if i.visible {
                    // Theme switch is an infrequent whole-surface update, not
                    // part of the animation path.
                    i.apply_geometry(true);
                }
            }
            if cfg.show_island {
                if !i.visible {
                    i.show();
                }
            } else if i.visible {
                i.hide();
            }
            // The bar can restack itself while switching floating/edge glass;
            // reassert the island's place at the head of the topmost band.
            if i.visible {
                let _ = SetWindowPos(i.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
            }
        }
    });
}

/// Keep the island above the bar after the bar restores itself (for example
/// when leaving a fullscreen game), without taking foreground focus.
pub fn raise() {
    ISLAND.with(|c| {
        if let Some(i) = c.borrow().as_ref() {
            if i.visible {
                unsafe {
                    let _ = SetWindowPos(i.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
                }
            }
        }
    });
}

pub fn hide() {
    ISLAND.with(|c| if let Some(i) = c.borrow_mut().as_mut() { unsafe { i.hide(); } });
}

pub fn destroy() {
    ISLAND.with(|c| {
        if let Some(mut i) = c.borrow_mut().take() {
            unsafe {
                i.hide();
                let _ = DestroyWindow(i.hwnd);
            }
        }
    });
}
