// Unified native Liquid Glass popup window: Control Center, Calendar, More Tray, and Settings.
// Drawn with Direct2D/DirectWrite over DirectComposition + rf-glass.

use std::cell::RefCell;
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{ID2D1Bitmap1, ID2D1DeviceContext, D2D1_INTERPOLATION_MODE_LINEAR};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, IDWriteTextFormat, DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_MEDIUM,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetSystemMetrics, RegisterClassW,
    SetForegroundWindow, SetTimer, KillTimer, SetWindowPos, LoadCursorW, IDC_ARROW,
    ShowWindow, HWND_TOPMOST, SM_CXSCREEN, SM_CYSCREEN, SW_HIDE, SW_SHOW, WNDCLASSW,
    WM_ACTIVATE, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_RBUTTONUP, WM_TIMER, WS_EX_TOOLWINDOW, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOPMOST, WS_POPUP,
};

use crate::audio::{self, AudioDevice};
use crate::config::Config;
use crate::gfx::{col, draw_text, fill_rr, hit, make_icon_bitmap, stroke_rr, text_format, Surface};
use crate::system;
use crate::tray::{self, TrayEntry};

const WM_MOUSELEAVE: u32 = 0x02A3;
const VK_ESCAPE: usize = 0x1B;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopupMode {
    Control,
    Calendar,
    Tray,
    Settings,
}

#[derive(Clone, Debug)]
pub enum Action {
    WifiSettings,
    BtSettings,
    ToggleMute,
    ToggleMicMute,
    SetVolume(u8),
    SwitchAudio(String),
    SwitchInput(String),
    SetBrightness(u8),
    OpenSoundSettings,
    OpenDisplaySettings,
    OpenPowerSettings,
    CalPrev,
    CalNext,
    CalToday,
    TrayActivate(usize),
    TrayTogglePin(usize),
    ToggleConfig(&'static str),
    GlassPreset(&'static str),
    SetLook(&'static str, f32),
    ResetConfig,
    OpenSettings,
    Close,
    Quit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DragTarget {
    Volume,
    Brightness,
    Frost,
    Tint,
    Refraction,
    Saturation,
}

struct HitItem {
    rect: [f32; 4],
    action: Action,
}

pub enum PopupEvent {
    ConfigChanged(Config),
    VolumeChanged(u8, bool),
    Quit,
}

type EventCb = fn(PopupEvent);

struct Fonts {
    title: IDWriteTextFormat,
    body: IDWriteTextFormat,
    body_bold: IDWriteTextFormat,
    small: IDWriteTextFormat,
    small_c: IDWriteTextFormat,
    small_r: IDWriteTextFormat,
    big_time: IDWriteTextFormat,
    icon: IDWriteTextFormat,
    icon_sm: IDWriteTextFormat,
    day: IDWriteTextFormat,
}

impl Fonts {
    unsafe fn new(s: &Surface) -> Option<Self> {
        let dw = &s.dwrite;
        Some(Self {
            title: text_format(dw, w!("Microsoft YaHei UI"), DWRITE_FONT_WEIGHT_SEMI_BOLD, 15.0, DWRITE_TEXT_ALIGNMENT_LEADING)?,
            body: text_format(dw, w!("Microsoft YaHei UI"), DWRITE_FONT_WEIGHT_NORMAL, 12.5, DWRITE_TEXT_ALIGNMENT_LEADING)?,
            body_bold: text_format(dw, w!("Microsoft YaHei UI"), DWRITE_FONT_WEIGHT_SEMI_BOLD, 12.5, DWRITE_TEXT_ALIGNMENT_LEADING)?,
            small: text_format(dw, w!("Microsoft YaHei UI"), DWRITE_FONT_WEIGHT_NORMAL, 11.0, DWRITE_TEXT_ALIGNMENT_LEADING)?,
            small_c: text_format(dw, w!("Microsoft YaHei UI"), DWRITE_FONT_WEIGHT_MEDIUM, 11.5, DWRITE_TEXT_ALIGNMENT_CENTER)?,
            small_r: text_format(dw, w!("Segoe UI Variable Text"), DWRITE_FONT_WEIGHT_SEMI_BOLD, 11.5, DWRITE_TEXT_ALIGNMENT_TRAILING)?,
            big_time: text_format(dw, w!("Segoe UI Variable Text"), DWRITE_FONT_WEIGHT_BOLD, 30.0, DWRITE_TEXT_ALIGNMENT_LEADING)?,
            icon: text_format(dw, w!("Segoe Fluent Icons"), DWRITE_FONT_WEIGHT_NORMAL, 16.0, DWRITE_TEXT_ALIGNMENT_CENTER)?,
            icon_sm: text_format(dw, w!("Segoe Fluent Icons"), DWRITE_FONT_WEIGHT_NORMAL, 12.0, DWRITE_TEXT_ALIGNMENT_CENTER)?,
            day: text_format(dw, w!("Segoe UI Variable Text"), DWRITE_FONT_WEIGHT_MEDIUM, 12.5, DWRITE_TEXT_ALIGNMENT_CENTER)?,
        })
    }
}

struct PopupState {
    hwnd: HWND,
    surface: Surface,
    fonts: Fonts,
    visible: bool,
    armed: bool,
    mode: PopupMode,
    dark: bool,
    cfg: Config,
    cb: EventCb,
    hits: Vec<HitItem>,
    hover_idx: Option<usize>,
    drag: Option<(DragTarget, [f32; 4])>,
    // control center cache
    vol: u8,
    muted: bool,
    devices: Vec<AudioDevice>,
    inputs: Vec<AudioDevice>,
    mic_muted: Option<bool>,
    brightness: Option<i32>,
    net: system::NetState,
    power: system::PowerInfo,
    // calendar state
    cal_year: i32,
    cal_month: i32,
    // tray cache
    tray_entries: Vec<TrayEntry>,
    tray_icons: Vec<Option<ID2D1Bitmap1>>,
}

thread_local! {
    static POPUP: RefCell<Option<PopupState>> = const { RefCell::new(None) };
}

fn is_leap(y: i32) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn days_in_month(y: i32, m: i32) -> i32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => if is_leap(y) { 29 } else { 28 },
        _ => 30,
    }
}

// Sakamoto algorithm: returns 0 = Sunday .. 6 = Saturday
fn weekday(y: i32, m: i32, d: i32) -> i32 {
    let t = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let mut y = y;
    if m < 3 {
        y -= 1;
    }
    (y + y / 4 - y / 100 + y / 400 + t[(m - 1) as usize] + d) % 7
}

// Shared tray metrics: one source for the popup size, grid cards, hit rects, and label layout.
const TRAY_COLS: usize = 4;
const TRAY_WIDTH: i32 = 520;
const TRAY_PAD_X: f32 = 16.0;
const TRAY_TOP: f32 = 64.0;
const TRAY_CARD_H: f32 = 82.0;
const TRAY_GAP_X: f32 = 8.0;
const TRAY_GAP_Y: f32 = 10.0;
const TRAY_LABEL_INSET: f32 = 8.0;
const TRAY_FONT_SIZE: f32 = 11.5;
const TRAY_MIN_FONT_SIZE: f32 = 10.0;
const TRAY_LABEL_SAFETY: f32 = 2.0;

fn desired_size(mode: PopupMode, n_devices: usize, n_inputs: usize, n_tray: usize) -> (i32, i32) {
    match mode {
        PopupMode::Control => {
            // Output and input each get a section heading plus at most five
            // rows; an empty section still reserves one row for its hint.
            let dev_rows = (n_devices.clamp(1, 5) + n_inputs.clamp(1, 5)) as i32;
            (360, 372 + dev_rows * 34)
        }
        PopupMode::Calendar => (336, 366),
        PopupMode::Tray => {
            let rows = (((n_tray.max(1) + TRAY_COLS - 1) / TRAY_COLS).min(5)) as i32;
            let height = TRAY_TOP as i32 + rows * TRAY_CARD_H as i32
                + (rows - 1) * TRAY_GAP_Y as i32 + TRAY_PAD_X as i32;
            (TRAY_WIDTH, height)
        }
    PopupMode::Settings => (404, 560),
    }
}

unsafe fn measure_tray_label(
    dw: &IDWriteFactory,
    text: &str,
    fmt: &IDWriteTextFormat,
) -> Option<f32> {
    let wide: Vec<u16> = text.encode_utf16().collect();
    let layout = dw.CreateTextLayout(&wide, fmt, 4096.0, 100.0).ok()?;
    let mut metrics: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_METRICS = std::mem::zeroed();
    layout.GetMetrics(&mut metrics).ok()?;
    Some(metrics.width)
}

// Keep the complete label when it fits, shrink slightly if needed, then elide in the middle.
unsafe fn fit_tray_label(
    dw: &IDWriteFactory,
    name: &str,
    base: &IDWriteTextFormat,
    max_w: f32,
) -> (String, Option<IDWriteTextFormat>) {
    let full_w = match measure_tray_label(dw, name, base) {
        Some(width) => width,
        None => return (name.to_owned(), None),
    };
    if full_w <= max_w {
        return (name.to_owned(), None);
    }
    let size = (TRAY_FONT_SIZE * max_w / full_w.max(1.0)).clamp(TRAY_MIN_FONT_SIZE, TRAY_FONT_SIZE);
    let Some(fmt) = text_format(
        dw,
        w!("Microsoft YaHei UI"),
        DWRITE_FONT_WEIGHT_MEDIUM,
        size,
        DWRITE_TEXT_ALIGNMENT_CENTER,
    ) else {
        return (name.to_owned(), None);
    };
    if measure_tray_label(dw, name, &fmt).is_some_and(|width| width <= max_w) {
        return (name.to_owned(), Some(fmt));
    }
    let chars: Vec<char> = name.chars().collect();
    if chars.len() > 2 {
        for keep in (2..chars.len()).rev() {
            let head = (keep + 1) / 2;
            let tail = keep - head;
            let mut short: String = chars[..head].iter().collect();
            short.push('…');
            short.extend(chars[chars.len() - tail..].iter());
            if measure_tray_label(dw, &short, &fmt).is_some_and(|width| width <= max_w) {
                return (short, Some(fmt));
            }
        }
    }
    ("…".to_owned(), Some(fmt))
}

impl PopupState {
    fn emit(&self, ev: PopupEvent) {
        (self.cb)(ev);
    }

    fn refresh_control_data(&mut self) {
        if let Some((v, m)) = audio::get() {
            self.vol = v;
            self.muted = m;
        }
        self.devices = audio::devices(true);
        self.inputs = audio::devices(false);
        self.mic_muted = audio::capture_muted();
        self.brightness = system::cached_brightness();
        self.net = system::net_state();
        self.power = system::power_state();
    }

    unsafe fn refresh_tray_data(&mut self) {
        let entries = tray::scan_all(&self.cfg.pinned);
        let mut bmps = Vec::with_capacity(entries.len());
        for e in &entries {
            let bmp = e
                .rgba
                .as_ref()
                .and_then(|(rgba, w, h)| make_icon_bitmap(&self.surface.d2d, rgba, *w, *h));
            bmps.push(bmp);
        }
        self.tray_entries = entries;
        self.tray_icons = bmps;
    }

    unsafe fn show_mode(&mut self, mode: PopupMode, dark: bool, cfg: Config, anchor_x: i32, bar_h: i32) {
        if self.visible && self.mode == mode {
            self.hide();
            return;
        }
        self.mode = mode;
        self.dark = dark;
        self.cfg = cfg;
        self.hover_idx = None;
        self.drag = None;
        match mode {
            PopupMode::Control => {
                system::refresh_net_async();
                self.refresh_control_data();
            }
            PopupMode::Calendar => {
                let st = GetLocalTime();
                self.cal_year = st.wYear as i32;
                self.cal_month = st.wMonth as i32;
            }
            PopupMode::Tray => {
                self.refresh_tray_data();
            }
            PopupMode::Settings => {}
        }

        let (pw, ph) = desired_size(mode, self.devices.len(), self.inputs.len(), self.tray_entries.len());
        let sw = GetSystemMetrics(SM_CXSCREEN);
        let sh = GetSystemMetrics(SM_CYSCREEN);
        let (x, y) = match mode {
            PopupMode::Control | PopupMode::Calendar => ((sw - pw - 10).max(8), bar_h + 6),
            PopupMode::Tray => ((anchor_x - pw + 80).clamp(8, (sw - pw - 8).max(8)), bar_h + 6),
            PopupMode::Settings => (((sw - pw) / 2).max(8), ((sh - ph) / 2).max(bar_h + 12)),
        };

        self.surface.resize(pw, ph);
        let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), x, y, pw, ph, windows::Win32::UI::WindowsAndMessaging::SWP_SHOWWINDOW);
        let _ = ShowWindow(self.hwnd, SW_SHOW);
        let _ = SetForegroundWindow(self.hwnd);
        self.visible = true;
        self.armed = true;

        rf_glass::set_rim_cap(self.hwnd.0 as isize, Some(14.0));
        let opts = rf_glass::GlassOptions {
            dark: self.dark,
            tint: None,
            radius_px: Some(16.0),
            cut_corners: true,
            shape: None,
            shadow: None,
        };
        let _ = rf_glass::attach_with(self.hwnd.0 as isize, opts);
        let _ = SetTimer(Some(self.hwnd), 2, 1000, None);
        self.render();
    }

    unsafe fn hide(&mut self) {
        if !self.visible {
            return;
        }
        self.visible = false;
        self.armed = true;
        self.hover_idx = None;
        self.drag = None;
        let _ = KillTimer(Some(self.hwnd), 2);
        let _ = ReleaseCapture();
        rf_glass::detach(self.hwnd.0 as isize);
        let _ = ShowWindow(self.hwnd, SW_HIDE);
    }

    unsafe fn render(&mut self) {
        if !self.visible {
            return;
        }
        self.hits.clear();
        let w = self.surface.width as f32;
        let h = self.surface.height as f32;
        let dark = self.dark;
        let d2d: &ID2D1DeviceContext = unsafe { &*(std::ptr::addr_of!(self.surface.d2d)) };

        self.surface.begin();

        // Subtle frosted card wash inside the rf-glass rounded window.
        let bg = if dark { col(0.05, 0.08, 0.14, 0.56) } else { col(0.97, 0.98, 1.0, 0.62) };
        let border = if dark { col(1.0, 1.0, 1.0, 0.22) } else { col(1.0, 1.0, 1.0, 0.78) };
        let card = if dark { col(1.0, 1.0, 1.0, 0.09) } else { col(1.0, 1.0, 1.0, 0.52) };
        let card_hover = if dark { col(1.0, 1.0, 1.0, 0.16) } else { col(1.0, 1.0, 1.0, 0.76) };
        let card_border = if dark { col(1.0, 1.0, 1.0, 0.12) } else { col(0.04, 0.13, 0.25, 0.08) };
        let ink = if dark { col(0.96, 0.97, 1.0, 1.0) } else { col(0.05, 0.12, 0.24, 1.0) };
        let ink_soft = if dark { col(0.86, 0.90, 0.98, 0.68) } else { col(0.05, 0.12, 0.24, 0.58) };
        let accent = if dark { col(0.32, 0.64, 1.0, 0.92) } else { col(0.08, 0.44, 0.95, 0.90) };
        let accent_soft = if dark { col(0.32, 0.64, 1.0, 0.26) } else { col(0.08, 0.44, 0.95, 0.15) };

        fill_rr(d2d, [0.0, 0.0, w, h], 16.0, bg);
        stroke_rr(d2d, [0.5, 0.5, w - 0.5, h - 0.5], 16.0, border, 1.0);

        match self.mode {
            PopupMode::Control => self.draw_control(w, h, dark, card, card_hover, card_border, ink, ink_soft, accent, accent_soft),
            PopupMode::Calendar => self.draw_calendar(w, h, dark, card, card_hover, card_border, ink, ink_soft, accent),
            PopupMode::Tray => self.draw_tray(w, h, dark, card, card_hover, card_border, ink, ink_soft, accent, accent_soft),
            PopupMode::Settings => self.draw_settings(w, h, dark, card, card_hover, card_border, ink, ink_soft, accent),
        }

        self.surface.end();
    }

    fn is_hovered(&self, idx: usize) -> bool {
        self.hover_idx == Some(idx)
    }

    fn push_hit(&mut self, rect: [f32; 4], action: Action) -> usize {
        let idx = self.hits.len();
        self.hits.push(HitItem { rect, action });
        idx
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_slider(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        value: f32,
        dark: bool,
        accent: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
        action: Action,
    ) {
        let d2d: &ID2D1DeviceContext = unsafe { &*(std::ptr::addr_of!(self.surface.d2d)) };
        let track_h = 6.0;
        let cy = y + 12.0;
        let track = [x, cy - track_h * 0.5, x + w, cy + track_h * 0.5];
        let track_bg = if dark { col(1.0, 1.0, 1.0, 0.16) } else { col(0.05, 0.12, 0.24, 0.14) };
        fill_rr(d2d, track, 3.0, track_bg);
        let t = (value / 100.0).clamp(0.0, 1.0);
        let fill_w = (w * t).max(6.0);
        fill_rr(d2d, [x, cy - track_h * 0.5, x + fill_w, cy + track_h * 0.5], 3.0, accent);
        let kx = x + w * t;
        fill_rr(d2d, [kx - 7.5, cy - 7.5, kx + 7.5, cy + 7.5], 7.5, col(1.0, 1.0, 1.0, 0.96));
        stroke_rr(d2d, [kx - 7.5, cy - 7.5, kx + 7.5, cy + 7.5], 7.5, col(0.0, 0.0, 0.0, 0.16), 1.0);
        self.push_hit([x - 4.0, y, x + w + 4.0, y + 24.0], action);
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_control(
        &mut self,
        w: f32,
        h: f32,
        dark: bool,
        card: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
        card_hover: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
        card_border: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
        ink: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
        ink_soft: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
        accent: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
        accent_soft: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
    ) {
        let d2d: &ID2D1DeviceContext = unsafe { &*(std::ptr::addr_of!(self.surface.d2d)) };
        let pad = 16.0;
        draw_text(d2d, "控制中心", &self.fonts.title, [pad, 14.0, w - 50.0, 38.0], ink);

        // Quick tiles: Wi-Fi & Bluetooth
        let gap = 10.0;
        let tw = (w - pad * 2.0 - gap) * 0.5;
        let ty = 48.0;
        let th = 58.0;

        let wifi_r = [pad, ty, pad + tw, ty + th];
        let wi = self.push_hit(wifi_r, Action::WifiSettings);
        fill_rr(d2d, wifi_r, 12.0, if self.is_hovered(wi) { card_hover } else { card });
        stroke_rr(d2d, wifi_r, 12.0, card_border, 1.0);
        let w_badge = [pad + 10.0, ty + 12.0, pad + 44.0, ty + 46.0];
        fill_rr(d2d, w_badge, 17.0, if self.net.wifi_connected { accent } else { card_hover });
        draw_text(d2d, "\u{E701}", &self.fonts.icon, w_badge, if self.net.wifi_connected { col(1.0, 1.0, 1.0, 1.0) } else { ink });
        draw_text(d2d, "Wi‑Fi", &self.fonts.body_bold, [pad + 52.0, ty + 12.0, pad + tw - 8.0, ty + 30.0], ink);
        draw_text(d2d, &self.net.ssid, &self.fonts.small, [pad + 52.0, ty + 30.0, pad + tw - 8.0, ty + 48.0], ink_soft);

        let bx = pad + tw + gap;
        let bt_r = [bx, ty, bx + tw, ty + th];
        let bi = self.push_hit(bt_r, Action::BtSettings);
        fill_rr(d2d, bt_r, 12.0, if self.is_hovered(bi) { card_hover } else { card });
        stroke_rr(d2d, bt_r, 12.0, card_border, 1.0);
        let b_badge = [bx + 10.0, ty + 12.0, bx + 44.0, ty + 46.0];
        fill_rr(d2d, b_badge, 17.0, if self.net.bluetooth { accent } else { card_hover });
        draw_text(d2d, "\u{E702}", &self.fonts.icon, b_badge, if self.net.bluetooth { col(1.0, 1.0, 1.0, 1.0) } else { ink });
        draw_text(d2d, "蓝牙", &self.fonts.body_bold, [bx + 52.0, ty + 12.0, bx + tw - 8.0, ty + 30.0], ink);
        draw_text(
            d2d,
            if self.net.ready { if self.net.bluetooth { "已开启" } else { "未开启" } } else { "读取中…" },
            &self.fonts.small,
            [bx + 52.0, ty + 30.0, bx + tw - 8.0, ty + 48.0],
            ink_soft,
        );

        // Volume card
        let vy = ty + th + 12.0;
        let vr = [pad, vy, w - pad, vy + 66.0];
        fill_rr(d2d, vr, 12.0, card);
        stroke_rr(d2d, vr, 12.0, card_border, 1.0);
        draw_text(d2d, "音量", &self.fonts.body_bold, [pad + 12.0, vy + 8.0, pad + 100.0, vy + 28.0], ink);
        let pct_txt = if self.muted { "已静音".to_string() } else { format!("{}%", self.vol) };
        draw_text(d2d, &pct_txt, &self.fonts.small_r, [w - pad - 80.0, vy + 8.0, w - pad - 12.0, vy + 28.0], ink_soft);
        let mute_r = [pad + 10.0, vy + 31.0, pad + 38.0, vy + 57.0];
        let mi = self.push_hit(mute_r, Action::ToggleMute);
        fill_rr(d2d, mute_r, 8.0, if self.is_hovered(mi) { card_hover } else if self.muted { accent_soft } else { col(0.0, 0.0, 0.0, 0.0) });
        let vol_glyph = if self.muted || self.vol == 0 { "\u{E74F}" } else { "\u{E767}" };
        draw_text(d2d, vol_glyph, &self.fonts.icon, mute_r, if self.muted { accent } else { ink });
        self.draw_slider(pad + 46.0, vy + 32.0, w - pad * 2.0 - 60.0, self.vol as f32, dark, accent, Action::SetVolume(self.vol));

        // Brightness card
        let ly = vy + 76.0;
        let lr = [pad, ly, w - pad, ly + 66.0];
        fill_rr(d2d, lr, 12.0, card);
        stroke_rr(d2d, lr, 12.0, card_border, 1.0);
        draw_text(d2d, "亮度", &self.fonts.body_bold, [pad + 12.0, ly + 8.0, pad + 100.0, ly + 28.0], ink);
        if let Some(b) = self.brightness {
            draw_text(d2d, &format!("{b}%"), &self.fonts.small_r, [w - pad - 80.0, ly + 8.0, w - pad - 12.0, ly + 28.0], ink_soft);
            draw_text(d2d, "\u{E706}", &self.fonts.icon, [pad + 10.0, ly + 31.0, pad + 38.0, ly + 57.0], ink);
            self.draw_slider(pad + 46.0, ly + 32.0, w - pad * 2.0 - 60.0, b as f32, dark, accent, Action::SetBrightness(b as u8));
        } else {
            let br_txt = [pad + 12.0, ly + 32.0, w - pad - 12.0, ly + 56.0];
            let di = self.push_hit(br_txt, Action::OpenDisplaySettings);
            draw_text(
                d2d,
                "外接显示器不支持软件调节 · 点击打开显示设置",
                &self.fonts.small,
                br_txt,
                if self.is_hovered(di) { accent } else { ink_soft },
            );
        }

        // Audio output devices
        let dy = ly + 78.0;
        draw_text(d2d, "音频输出", &self.fonts.small, [pad + 4.0, dy, pad + 120.0, dy + 20.0], ink_soft);
        let snd_r = [w - pad - 60.0, dy, w - pad, dy + 20.0];
        let si = self.push_hit(snd_r, Action::OpenSoundSettings);
        draw_text(d2d, "声音设置", &self.fonts.small_r, snd_r, if self.is_hovered(si) { accent } else { ink_soft });
        let mut ry = dy + 22.0;
        let devs = self.devices.iter().take(5).cloned().collect::<Vec<_>>();
        if devs.is_empty() {
            draw_text(d2d, "未检测到音频输出设备", &self.fonts.small, [pad + 8.0, ry, w - pad, ry + 28.0], ink_soft);
        } else {
            for dev in devs {
                let dr = [pad, ry, w - pad, ry + 30.0];
                let idx = self.push_hit(dr, Action::SwitchAudio(dev.id.clone()));
                let bg_c = if dev.is_default {
                    accent_soft
                } else if self.is_hovered(idx) {
                    card_hover
                } else {
                    card
                };
                fill_rr(d2d, dr, 9.0, bg_c);
                if dev.is_default {
                    stroke_rr(d2d, dr, 9.0, accent, 1.0);
                    draw_text(d2d, "\u{E73E}", &self.fonts.icon_sm, [pad + 6.0, ry, pad + 26.0, ry + 30.0], accent);
                }
                draw_text(d2d, &dev.name, &self.fonts.small, [pad + 28.0, ry, w - pad - 10.0, ry + 30.0], ink);
                ry += 34.0;
            }
        }

        // Audio input devices: select the default microphone and mute it
        // directly on the capture endpoint, matching the output controls.
        let iy = ry + 6.0;
        draw_text(d2d, "音频输入", &self.fonts.small, [pad + 4.0, iy, pad + 120.0, iy + 20.0], ink_soft);
        if let Some(muted) = self.mic_muted {
            let mic_r = [w - pad - 108.0, iy - 1.0, w - pad, iy + 21.0];
            let mic_i = self.push_hit(mic_r, Action::ToggleMicMute);
            fill_rr(
                d2d,
                mic_r,
                8.0,
                if muted {
                    accent_soft
                } else if self.is_hovered(mic_i) {
                    card_hover
                } else {
                    card
                },
            );
            stroke_rr(d2d, mic_r, 8.0, if muted { accent } else { card_border }, 1.0);
            draw_text(
                d2d,
                if muted { "麦克风已静音" } else { "静音麦克风" },
                &self.fonts.small_c,
                mic_r,
                if muted { accent } else { ink },
            );
        } else {
            let no_mic = [w - pad - 120.0, iy, w - pad, iy + 20.0];
            draw_text(d2d, "未检测到麦克风", &self.fonts.small_r, no_mic, ink_soft);
        }
        let mut iry = iy + 22.0;
        let ins = self.inputs.iter().take(5).cloned().collect::<Vec<_>>();
        if ins.is_empty() {
            draw_text(d2d, "未检测到音频输入设备", &self.fonts.small, [pad + 8.0, iry, w - pad, iry + 28.0], ink_soft);
        } else {
            for dev in ins {
                let dr = [pad, iry, w - pad, iry + 30.0];
                let idx = self.push_hit(dr, Action::SwitchInput(dev.id.clone()));
                let bg_c = if dev.is_default {
                    accent_soft
                } else if self.is_hovered(idx) {
                    card_hover
                } else {
                    card
                };
                fill_rr(d2d, dr, 9.0, bg_c);
                if dev.is_default {
                    stroke_rr(d2d, dr, 9.0, accent, 1.0);
                    draw_text(d2d, "\u{E73E}", &self.fonts.icon_sm, [pad + 6.0, iry, pad + 26.0, iry + 30.0], accent);
                }
                draw_text(d2d, &dev.name, &self.fonts.small, [pad + 28.0, iry, w - pad - 10.0, iry + 30.0], ink);
                iry += 34.0;
            }
        }

        // Footer: Battery status + Settings + Quit
        let fy = h - 46.0;
        let batt_txt = if !self.power.present {
            "电源适配器".to_string()
        } else if self.power.charging {
            format!("{}% · 充电中", self.power.percent)
        } else {
            format!("{}% · 电池供电", self.power.percent)
        };
        let batt_r = [pad, fy, pad + 150.0, fy + 32.0];
        let pwi = self.push_hit(batt_r, Action::OpenPowerSettings);
        draw_text(d2d, &batt_txt, &self.fonts.small, batt_r, if self.is_hovered(pwi) { accent } else { ink_soft });

        let q_r = [w - pad - 60.0, fy + 2.0, w - pad, fy + 30.0];
        let qi = self.push_hit(q_r, Action::Quit);
        fill_rr(d2d, q_r, 8.0, if self.is_hovered(qi) { card_hover } else { card });
        stroke_rr(d2d, q_r, 8.0, card_border, 1.0);
        draw_text(d2d, "退出", &self.fonts.small_c, q_r, ink);

        let st_r = [w - pad - 134.0, fy + 2.0, w - pad - 66.0, fy + 30.0];
        let sti = self.push_hit(st_r, Action::OpenSettings);
        fill_rr(d2d, st_r, 8.0, if self.is_hovered(sti) { card_hover } else { card });
        stroke_rr(d2d, st_r, 8.0, card_border, 1.0);
        draw_text(d2d, "设置", &self.fonts.small_c, st_r, ink);
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_calendar(
        &mut self,
        w: f32,
        h: f32,
        _dark: bool,
        card: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
        card_hover: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
        card_border: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
        ink: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
        ink_soft: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
        accent: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
    ) {
        let d2d: &ID2D1DeviceContext = unsafe { &*(std::ptr::addr_of!(self.surface.d2d)) };
        let st = GetLocalTime();
        let pad = 18.0;
        let clock = format!("{:02}:{:02}:{:02}", st.wHour, st.wMinute, st.wSecond);
        let week = ["星期日", "星期一", "星期二", "星期三", "星期四", "星期五", "星期六"][(st.wDayOfWeek as usize) % 7];
        let full_date = format!("{}年{}月{}日 {}", st.wYear, st.wMonth, st.wDay, week);

        draw_text(d2d, &clock, &self.fonts.big_time, [pad, 14.0, w - pad, 54.0], ink);
        draw_text(d2d, &full_date, &self.fonts.body, [pad, 52.0, w - pad, 76.0], ink_soft);

        // Divider
        fill_rr(d2d, [pad, 84.0, w - pad, 85.0], 0.0, card_border);

        // Month header & navigation
        let ny = 94.0;
        let label = format!("{}年 {}月", self.cal_year, self.cal_month);
        draw_text(d2d, &label, &self.fonts.body_bold, [pad, ny, w - 120.0, ny + 30.0], ink);

        let today_r = [w - pad - 104.0, ny + 2.0, w - pad - 60.0, ny + 28.0];
        let ti = self.push_hit(today_r, Action::CalToday);
        fill_rr(d2d, today_r, 7.0, if self.is_hovered(ti) { card_hover } else { card });
        draw_text(d2d, "今天", &self.fonts.small_c, today_r, ink);

        let prev_r = [w - pad - 56.0, ny + 2.0, w - pad - 30.0, ny + 28.0];
        let pi = self.push_hit(prev_r, Action::CalPrev);
        fill_rr(d2d, prev_r, 7.0, if self.is_hovered(pi) { card_hover } else { card });
        draw_text(d2d, "\u{E76B}", &self.fonts.icon_sm, prev_r, ink);

        let next_r = [w - pad - 26.0, ny + 2.0, w - pad, ny + 28.0];
        let ni = self.push_hit(next_r, Action::CalNext);
        fill_rr(d2d, next_r, 7.0, if self.is_hovered(ni) { card_hover } else { card });
        draw_text(d2d, "\u{E76C}", &self.fonts.icon_sm, next_r, ink);

        // Weekday headers
        let cw = (w - pad * 2.0) / 7.0;
        let hy = 132.0;
        let headers = ["日", "一", "二", "三", "四", "五", "六"];
        for (i, hd) in headers.iter().enumerate() {
            let x = pad + i as f32 * cw;
            draw_text(d2d, hd, &self.fonts.small_c, [x, hy, x + cw, hy + 24.0], ink_soft);
        }

        // Day grid (6 rows x 7 cols)
        let first_wd = weekday(self.cal_year, self.cal_month, 1);
        let dim = days_in_month(self.cal_year, self.cal_month);
        let (py, pm) = if self.cal_month == 1 { (self.cal_year - 1, 12) } else { (self.cal_year, self.cal_month - 1) };
        let prev_dim = days_in_month(py, pm);
        let rh = 32.0;
        let gy = 160.0;

        for cell in 0..42 {
            let row = cell / 7;
            let col_i = cell % 7;
            let cx = pad + col_i as f32 * cw;
            let cy = gy + row as f32 * rh;
            let num = cell - first_wd + 1;
            if num < 1 {
                let d = prev_dim + num;
                draw_text(d2d, &d.to_string(), &self.fonts.day, [cx, cy, cx + cw, cy + rh], col(ink_soft.r, ink_soft.g, ink_soft.b, ink_soft.a * 0.45));
            } else if num > dim {
                let d = num - dim;
                draw_text(d2d, &d.to_string(), &self.fonts.day, [cx, cy, cx + cw, cy + rh], col(ink_soft.r, ink_soft.g, ink_soft.b, ink_soft.a * 0.45));
            } else {
                let is_today = self.cal_year == st.wYear as i32 && self.cal_month == st.wMonth as i32 && num == st.wDay as i32;
                if is_today {
                    let pill = [cx + (cw - 28.0) * 0.5, cy + 2.0, cx + (cw + 28.0) * 0.5, cy + rh - 2.0];
                    fill_rr(d2d, pill, 14.0, accent);
                    draw_text(d2d, &num.to_string(), &self.fonts.day, [cx, cy, cx + cw, cy + rh], col(1.0, 1.0, 1.0, 1.0));
                } else {
                    draw_text(d2d, &num.to_string(), &self.fonts.day, [cx, cy, cx + cw, cy + rh], ink);
                }
            }
        }
        let _ = h;
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_tray(
        &mut self,
        w: f32,
        h: f32,
        _dark: bool,
        card: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
        card_hover: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
        card_border: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
        ink: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
        ink_soft: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
        accent: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
        accent_soft: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
    ) {
        let d2d: &ID2D1DeviceContext = unsafe { &*(std::ptr::addr_of!(self.surface.d2d)) };
        let pad = TRAY_PAD_X;
        draw_text(d2d, "全部托盘图标", &self.fonts.title, [pad, 14.0, w - 120.0, 40.0], ink);
        draw_text(d2d, "点击激活 · 图钉固定到顶栏", &self.fonts.small, [pad, 36.0, w - pad, 56.0], ink_soft);

        if self.tray_entries.is_empty() {
            draw_text(d2d, "当前未检测到运行中的托盘图标", &self.fonts.body, [pad, 80.0, w - pad, h - 20.0], ink_soft);
            return;
        }

        let cols = TRAY_COLS;
        let gap = TRAY_GAP_X;
        let cw = (w - pad * 2.0 - gap * (cols as f32 - 1.0)) / cols as f32;
        let ch = TRAY_CARD_H;
        let sy = TRAY_TOP;

        let count = self.tray_entries.len().min(20);
        for i in 0..count {
            let row = i / cols;
            let col_i = i % cols;
            let x = pad + col_i as f32 * (cw + gap);
            let y = sy + row as f32 * (ch + TRAY_GAP_Y);
            let tr = [x, y, x + cw, y + ch];
            let entry_pinned = self.tray_entries[i].pinned;
            let entry_name = self.tray_entries[i].name.clone();
            let ti = self.push_hit(tr, Action::TrayActivate(i));
            fill_rr(d2d, tr, 12.0, if self.is_hovered(ti) { card_hover } else { card });
            stroke_rr(d2d, tr, 12.0, if entry_pinned { accent } else { card_border }, 1.0);

            // Pin badge (top-right corner)
            let pin_r = [x + cw - 24.0, y + 4.0, x + cw - 4.0, y + 24.0];
            let pi = self.push_hit(pin_r, Action::TrayTogglePin(i));
            if entry_pinned || self.is_hovered(pi) || self.is_hovered(ti) {
                fill_rr(d2d, pin_r, 6.0, if entry_pinned { accent_soft } else { card_hover });
                draw_text(
                    d2d,
                    if entry_pinned { "\u{E718}" } else { "\u{E840}" },
                    &self.fonts.icon_sm,
                    pin_r,
                    if entry_pinned { accent } else { ink_soft },
                );
            }

            // Icon
            let icx = x + cw * 0.5;
            if let Some(Some(bmp)) = self.tray_icons.get(i) {
                let dest = D2D_RECT_F { left: icx - 14.0, top: y + 18.0, right: icx + 14.0, bottom: y + 46.0 };
                d2d.DrawBitmap(bmp, Some(&dest), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
            } else {
                let fallback = [icx - 14.0, y + 18.0, icx + 14.0, y + 46.0];
                fill_rr(d2d, fallback, 8.0, accent_soft);
                let ch_s: String = entry_name.chars().take(1).collect();
                draw_text(d2d, &ch_s, &self.fonts.body_bold, fallback, accent);
            }
            let label_r = [x + TRAY_LABEL_INSET, y + 52.0, x + cw - TRAY_LABEL_INSET, y + 74.0];
            let max_label_w = (label_r[2] - label_r[0] - TRAY_LABEL_SAFETY).max(1.0);
            let (label, fitted) = fit_tray_label(&self.surface.dwrite, &entry_name, &self.fonts.small_c, max_label_w);
            draw_text(d2d, &label, fitted.as_ref().unwrap_or(&self.fonts.small_c), label_r, ink);
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_toggle_row(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        label: &str,
        on: bool,
        key: &'static str,
        dark: bool,
        card: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
        card_hover: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
        ink: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
        accent: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
    ) {
        let d2d: &ID2D1DeviceContext = unsafe { &*(std::ptr::addr_of!(self.surface.d2d)) };
        let rr = [x, y, x + w, y + 32.0];
        let idx = self.push_hit(rr, Action::ToggleConfig(key));
        fill_rr(d2d, rr, 9.0, if self.is_hovered(idx) { card_hover } else { card });
        draw_text(d2d, label, &self.fonts.body, [x + 12.0, y, x + w - 58.0, y + 32.0], ink);
        let sw_r = [x + w - 48.0, y + 6.0, x + w - 10.0, y + 26.0];
        let off_bg = if dark { col(1.0, 1.0, 1.0, 0.20) } else { col(0.05, 0.12, 0.24, 0.18) };
        fill_rr(d2d, sw_r, 10.0, if on { accent } else { off_bg });
        let kx = if on { sw_r[2] - 10.0 } else { sw_r[0] + 10.0 };
        fill_rr(d2d, [kx - 7.5, y + 8.5, kx + 7.5, y + 23.5], 7.5, col(1.0, 1.0, 1.0, 0.98));
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_settings(
        &mut self,
        w: f32,
        h: f32,
        dark: bool,
        card: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
        card_hover: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
        card_border: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
        ink: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
        ink_soft: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
        accent: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
    ) {
        let d2d: &ID2D1DeviceContext = unsafe { &*(std::ptr::addr_of!(self.surface.d2d)) };
        let pad = 18.0;
        let inner = w - pad * 2.0;
        draw_text(d2d, "Lumen Bar 设置", &self.fonts.title, [pad, 14.0, w - 50.0, 40.0], ink);
        let close_r = [w - pad - 28.0, 14.0, w - pad, 40.0];
        let ci = self.push_hit(close_r, Action::Close);
        fill_rr(d2d, close_r, 8.0, if self.is_hovered(ci) { card_hover } else { col(0.0, 0.0, 0.0, 0.0) });
        draw_text(d2d, "\u{E711}", &self.fonts.icon_sm, close_r, ink_soft);

        let mut y = 50.0;
        draw_text(d2d, "显示项", &self.fonts.small, [pad + 2.0, y, w - pad, y + 18.0], ink_soft);
        y += 20.0;
        let rows: [(&str, bool, &'static str); 8] = [
            ("显示前台应用名", self.cfg.show_front_app, "show_front_app"),
            ("显示 Wi‑Fi 图标", self.cfg.show_wifi, "show_wifi"),
            ("显示音量图标", self.cfg.show_volume, "show_volume"),
            ("显示电池电量", self.cfg.show_battery, "show_battery"),
            ("显示日期", self.cfg.show_date, "show_date"),
            ("显示更多托盘按钮", self.cfg.show_more, "show_more"),
            ("预留屏幕顶部空间 (AppBar)", self.cfg.reserve_space, "reserve_space"),
            ("开机自动启动", self.cfg.autostart, "autostart"),
        ];
        for (label, on, key) in rows {
            self.draw_toggle_row(pad, y, inner, label, on, key, dark, card, card_hover, ink, accent);
            y += 36.0;
        }

        // Glass look section
        y += 8.0;
        draw_text(d2d, "液态玻璃外观", &self.fonts.small, [pad + 2.0, y, pad + 140.0, y + 22.0], ink_soft);
        let presets: [(&str, &'static str); 3] = [("通透", "clear"), ("标准", "std"), ("磨砂", "frost")];
        let mut px = w - pad - 156.0;
        for (lbl, key) in presets {
            let pr = [px, y - 2.0, px + 48.0, y + 20.0];
            let pi = self.push_hit(pr, Action::GlassPreset(key));
            fill_rr(d2d, pr, 7.0, if self.is_hovered(pi) { card_hover } else { card });
            stroke_rr(d2d, pr, 7.0, card_border, 1.0);
            draw_text(d2d, lbl, &self.fonts.small_c, pr, ink);
            px += 54.0;
        }
        y += 26.0;

        let sliders: [(&str, f32, &'static str); 4] = [
            ("霜化", self.cfg.frost, "frost"),
            ("色调", self.cfg.tint, "tint"),
            ("折射", self.cfg.refraction, "refraction"),
            ("饱和度", self.cfg.saturation, "saturation"),
        ];
        for (lbl, val, key) in sliders {
            draw_text(d2d, lbl, &self.fonts.small, [pad + 4.0, y, pad + 56.0, y + 24.0], ink);
            draw_text(d2d, &format!("{:.0}", val), &self.fonts.small_r, [w - pad - 36.0, y, w - pad - 4.0, y + 24.0], ink_soft);
            self.draw_slider(pad + 60.0, y, inner - 102.0, val, dark, accent, Action::SetLook(key, val));
            y += 29.0;
        }

        // Footer
        let fy = h - 48.0;
        let reset_r = [pad, fy, pad + 92.0, fy + 32.0];
        let ri = self.push_hit(reset_r, Action::ResetConfig);
        fill_rr(d2d, reset_r, 9.0, if self.is_hovered(ri) { card_hover } else { card });
        stroke_rr(d2d, reset_r, 9.0, card_border, 1.0);
        draw_text(d2d, "恢复默认", &self.fonts.small_c, reset_r, ink);

        let quit_r = [w - pad - 96.0, fy, w - pad, fy + 32.0];
        let qi = self.push_hit(quit_r, Action::Quit);
        fill_rr(d2d, quit_r, 9.0, if self.is_hovered(qi) { card_hover } else { card });
        stroke_rr(d2d, quit_r, 9.0, card_border, 1.0);
        draw_text(d2d, "退出顶栏", &self.fonts.small_c, quit_r, ink);
    }

    fn slider_val(rect: [f32; 4], x: f32) -> u8 {
        let w = (rect[2] - rect[0]).max(1.0);
        (((x - rect[0]) / w).clamp(0.0, 1.0) * 100.0).round() as u8
    }

    unsafe fn apply_drag(&mut self, target: DragTarget, rect: [f32; 4], x: f32) {
        let v = Self::slider_val(rect, x);
        match target {
            DragTarget::Volume => {
                if v != self.vol || self.muted {
                    self.vol = v;
                    if v > 0 && self.muted {
                        self.muted = false;
                        audio::set_mute(false);
                    }
                    audio::set(v);
                    self.emit(PopupEvent::VolumeChanged(self.vol, self.muted));
                    self.render();
                }
            }
            DragTarget::Brightness => {
                if self.brightness != Some(v as i32) {
                    self.brightness = Some(v as i32);
                    system::set_brightness_async(v);
                    self.render();
                }
            }
            DragTarget::Frost | DragTarget::Tint | DragTarget::Refraction | DragTarget::Saturation => {
                let vf = v as f32;
                match target {
                    DragTarget::Frost => self.cfg.frost = vf,
                    DragTarget::Tint => self.cfg.tint = vf,
                    DragTarget::Refraction => self.cfg.refraction = vf,
                    DragTarget::Saturation => self.cfg.saturation = vf,
                    _ => {}
                }
                rf_glass::set_look(self.cfg.look());
                self.render();
            }
        }
    }

    unsafe fn on_mouse_move(&mut self, x: f32, y: f32) {
        let mut tme = TrackMouseEventData {
            cb_size: std::mem::size_of::<TrackMouseEventData>() as u32,
            dw_flags: 0x0000_0002,
            hwnd_track: self.hwnd,
            dw_hover_time: 0,
        };
        let _ = TrackMouseEvent(&mut tme);

        if let Some((target, rect)) = self.drag {
            self.apply_drag(target, rect, x);
            return;
        }
        let next = self.hits.iter().position(|h| hit(h.rect, x, y));
        if next != self.hover_idx {
            self.hover_idx = next;
            self.render();
        }
    }

    unsafe fn on_lbutton_down(&mut self, x: f32, y: f32) {
        let Some(idx) = self.hits.iter().position(|h| hit(h.rect, x, y)) else { return };
        let rect = self.hits[idx].rect;
        let action = self.hits[idx].action.clone();
        let drag_target = match action {
            Action::SetVolume(_) => Some(DragTarget::Volume),
            Action::SetBrightness(_) => Some(DragTarget::Brightness),
            Action::SetLook("frost", _) => Some(DragTarget::Frost),
            Action::SetLook("tint", _) => Some(DragTarget::Tint),
            Action::SetLook("refraction", _) => Some(DragTarget::Refraction),
            Action::SetLook("saturation", _) => Some(DragTarget::Saturation),
            _ => None,
        };
        if let Some(t) = drag_target {
            self.drag = Some((t, rect));
            let _ = SetCapture(self.hwnd);
            self.apply_drag(t, rect, x);
        }
    }

    unsafe fn on_lbutton_up(&mut self, x: f32, y: f32) {
        if let Some((target, _)) = self.drag.take() {
            let _ = ReleaseCapture();
            if matches!(target, DragTarget::Frost | DragTarget::Tint | DragTarget::Refraction | DragTarget::Saturation) {
                self.emit(PopupEvent::ConfigChanged(self.cfg.clone()));
            }
            return;
        }
        let Some(idx) = self.hits.iter().position(|h| hit(h.rect, x, y)) else { return };
        // Prefer the last matching hit (e.g. pin badge overlaid on a tray tile).
        let idx = self.hits.iter().rposition(|h| hit(h.rect, x, y)).unwrap_or(idx);
        let action = self.hits[idx].action.clone();
        self.handle_action(action);
    }

    unsafe fn on_rbutton_up(&mut self, x: f32, y: f32) {
        if self.mode == PopupMode::Tray {
            if let Some(idx) = self.hits.iter().position(|h| hit(h.rect, x, y)) {
                if let Action::TrayActivate(i) = self.hits[idx].action {
                    self.handle_action(Action::TrayTogglePin(i));
                }
            }
        }
    }

    unsafe fn handle_action(&mut self, action: Action) {
        match action {
            Action::WifiSettings => {
                system::open_uri("ms-settings:network-wifi");
                self.hide();
            }
            Action::BtSettings => {
                system::open_uri("ms-settings:bluetooth");
                self.hide();
            }
            Action::OpenSoundSettings => {
                system::open_uri("ms-settings:sound");
                self.hide();
            }
            Action::OpenDisplaySettings => {
                system::open_uri("ms-settings:display");
                self.hide();
            }
            Action::OpenPowerSettings => {
                system::open_uri("ms-settings:powersleep");
                self.hide();
            }
            Action::ToggleMute => {
                let next = !self.muted;
                if audio::set_mute(next) {
                    self.muted = next;
                    self.emit(PopupEvent::VolumeChanged(self.vol, self.muted));
                    self.render();
                }
            }
            Action::ToggleMicMute => {
                let Some(current) = self.mic_muted else { return };
                let next = !current;
                if audio::set_capture_muted(next) {
                    // Read back the endpoint so the pill reflects what Windows
                    // actually applied, not merely the click we dispatched.
                    self.mic_muted = audio::capture_muted().or(Some(next));
                    crate::config::log_line(format!(
                        "control center: microphone muted={}",
                        self.mic_muted.unwrap_or(next)
                    ));
                    self.render();
                } else {
                    crate::config::log_line("control center: microphone mute failed");
                }
            }
            Action::SwitchAudio(id) => {
                if audio::set_default(&id) {
                    self.devices = audio::devices(true);
                    if let Some((v, m)) = audio::get() {
                        self.vol = v;
                        self.muted = m;
                        self.emit(PopupEvent::VolumeChanged(v, m));
                    }
                    self.render();
                }
            }
            Action::SwitchInput(id) => {
                let name = self
                    .inputs
                    .iter()
                    .find(|d| d.id == id)
                    .map(|d| d.name.clone())
                    .unwrap_or_else(|| id.clone());
                if audio::set_default(&id) {
                    self.inputs = audio::devices(false);
                    self.mic_muted = audio::capture_muted();
                    let is_default = self.inputs.iter().any(|d| d.id == id && d.is_default);
                    crate::config::log_line(format!(
                        "control center: input -> {} (default={} muted={})",
                        name,
                        is_default,
                        self.mic_muted.map(|m| m.to_string()).unwrap_or_else(|| "n/a".into())
                    ));
                    self.render();
                } else {
                    crate::config::log_line(format!("control center: input switch failed: {name}"));
                }
            }
            Action::CalPrev => {
                if self.cal_month == 1 {
                    self.cal_year -= 1;
                    self.cal_month = 12;
                } else {
                    self.cal_month -= 1;
                }
                self.render();
            }
            Action::CalNext => {
                if self.cal_month == 12 {
                    self.cal_year += 1;
                    self.cal_month = 1;
                } else {
                    self.cal_month += 1;
                }
                self.render();
            }
            Action::CalToday => {
                let st = GetLocalTime();
                self.cal_year = st.wYear as i32;
                self.cal_month = st.wMonth as i32;
                self.render();
            }
            Action::TrayActivate(i) => {
                if let Some(e) = self.tray_entries.get(i) {
                    let exe = e.exe.clone();
                    let res = tray::activate_or_launch(&exe);
                    crate::config::log_line(format!("tray panel click {}: {res}", e.key));
                    self.hide();
                }
            }
            Action::TrayTogglePin(i) => {
                if let Some(e) = self.tray_entries.get(i) {
                    let key = e.key.clone();
                    if self.cfg.pinned.iter().any(|p| p.eq_ignore_ascii_case(&key)) {
                        self.cfg.pinned.retain(|p| !p.eq_ignore_ascii_case(&key));
                    } else {
                        self.cfg.pinned.push(key.to_lowercase());
                    }
                    self.emit(PopupEvent::ConfigChanged(self.cfg.clone()));
                    self.refresh_tray_data();
                    self.render();
                }
            }
            Action::ToggleConfig(key) => {
                match key {
                    "show_front_app" => self.cfg.show_front_app = !self.cfg.show_front_app,
                    "show_wifi" => self.cfg.show_wifi = !self.cfg.show_wifi,
                    "show_volume" => self.cfg.show_volume = !self.cfg.show_volume,
                    "show_battery" => self.cfg.show_battery = !self.cfg.show_battery,
                    "show_date" => self.cfg.show_date = !self.cfg.show_date,
                    "show_more" => self.cfg.show_more = !self.cfg.show_more,
                    "reserve_space" => self.cfg.reserve_space = !self.cfg.reserve_space,
                    "autostart" => self.cfg.autostart = !self.cfg.autostart,
                    _ => {}
                }
                self.emit(PopupEvent::ConfigChanged(self.cfg.clone()));
                self.render();
            }
            Action::GlassPreset(key) => {
                match key {
                    "clear" => {
                        self.cfg.frost = 14.0;
                        self.cfg.tint = 22.0;
                        self.cfg.refraction = 92.0;
                        self.cfg.saturation = 58.0;
                    }
                    "std" => {
                        self.cfg.frost = 24.0;
                        self.cfg.tint = 34.0;
                        self.cfg.refraction = 88.0;
                        self.cfg.saturation = 68.0;
                    }
                    "frost" => {
                        self.cfg.frost = 78.0;
                        self.cfg.tint = 58.0;
                        self.cfg.refraction = 48.0;
                        self.cfg.saturation = 42.0;
                    }
                    _ => {}
                }
                rf_glass::set_look(self.cfg.look());
                self.emit(PopupEvent::ConfigChanged(self.cfg.clone()));
                self.render();
            }
            Action::ResetConfig => {
                self.cfg = Config::default();
                rf_glass::set_look(self.cfg.look());
                self.emit(PopupEvent::ConfigChanged(self.cfg.clone()));
                self.render();
            }
            Action::OpenSettings => {
                let dark = self.dark;
                let cfg = self.cfg.clone();
                self.visible = false;
                self.show_mode(PopupMode::Settings, dark, cfg, 0, 40);
            }
            Action::Close => self.hide(),
            Action::Quit => {
                self.hide();
                self.emit(PopupEvent::Quit);
            }
            _ => {}
        }
    }

    unsafe fn on_timer(&mut self) {
        if !self.visible {
            return;
        }
        match self.mode {
            PopupMode::Calendar => self.render(),
            PopupMode::Control => {
                let net = system::net_state();
                let power = system::power_state();
                let bright = system::cached_brightness();
                let vol_pair = audio::get();
                let mut dirty = false;
                if net != self.net {
                    self.net = net;
                    dirty = true;
                }
                if power != self.power {
                    self.power = power;
                    dirty = true;
                }
                if bright != self.brightness && self.drag.is_none() {
                    self.brightness = bright;
                    dirty = true;
                }
                if let Some((v, m)) = vol_pair {
                    if (v != self.vol || m != self.muted) && self.drag.is_none() {
                        self.vol = v;
                        self.muted = m;
                        dirty = true;
                    }
                }
                let mic_muted = audio::capture_muted();
                if mic_muted != self.mic_muted {
                    self.mic_muted = mic_muted;
                    dirty = true;
                }
                if dirty {
                    self.render();
                }
            }
            _ => {}
        }
    }
}

unsafe extern "system" fn popup_wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // Reentrant messages posted synchronously by ShowWindow/SetForegroundWindow while a handler
    // already holds the RefCell must not borrow it again (they carry no state we need).
    if POPUP.with(|c| c.try_borrow_mut().is_err()) {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    match msg {
        WM_ACTIVATE => {
            let active = (wparam.0 & 0xFFFF) != 0;
            POPUP.with(|c| {
                if let Some(p) = c.borrow_mut().as_mut() {
                    if active {
                        p.armed = true;
                    } else if p.armed && p.visible && p.mode != PopupMode::Settings {
                        p.hide();
                    }
                }
            });
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 == VK_ESCAPE {
                POPUP.with(|c| if let Some(p) = c.borrow_mut().as_mut() { p.hide(); });
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            POPUP.with(|c| if let Some(p) = c.borrow_mut().as_mut() { p.on_mouse_move(x, y); });
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            POPUP.with(|c| {
                if let Some(p) = c.borrow_mut().as_mut() {
                    if p.drag.is_none() && p.hover_idx.take().is_some() {
                        p.render();
                    }
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            POPUP.with(|c| if let Some(p) = c.borrow_mut().as_mut() { p.on_lbutton_down(x, y); });
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            POPUP.with(|c| if let Some(p) = c.borrow_mut().as_mut() { p.on_lbutton_up(x, y); });
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            POPUP.with(|c| if let Some(p) = c.borrow_mut().as_mut() { p.on_rbutton_up(x, y); });
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
            POPUP.with(|c| {
                if let Some(p) = c.borrow_mut().as_mut() {
                    if p.visible && p.mode == PopupMode::Control {
                        let next = (p.vol as i32 + if delta > 0 { 4 } else { -4 }).clamp(0, 100) as u8;
                        p.vol = next;
                        if delta > 0 && p.muted {
                            p.muted = false;
                            audio::set_mute(false);
                        }
                        audio::set(next);
                        p.emit(PopupEvent::VolumeChanged(p.vol, p.muted));
                        p.render();
                    }
                }
            });
            LRESULT(0)
        }
        WM_TIMER => {
            POPUP.with(|c| if let Some(p) = c.borrow_mut().as_mut() { p.on_timer(); });
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn init(cb: EventCb) {
    unsafe {
        let Ok(hinst) = GetModuleHandleW(None) else { return };
        let cls = w!("LumenBarNativePopup");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(popup_wndproc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: cls,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            cls,
            w!("Lumen Bar"),
            WS_POPUP,
            0,
            0,
            360,
            400,
            None,
            None,
            Some(hinst.into()),
            None,
        ) else {
            return;
        };
        let Some(surface) = Surface::new(hwnd, 360, 400) else {
            let _ = DestroyWindow(hwnd);
            return;
        };
        let Some(fonts) = Fonts::new(&surface) else {
            let _ = DestroyWindow(hwnd);
            return;
        };
        POPUP.with(|c| {
            *c.borrow_mut() = Some(PopupState {
                hwnd,
                surface,
                fonts,
                visible: false,
                armed: false,
                mode: PopupMode::Control,
                dark: false,
                cfg: Config::default(),
                cb,
                hits: Vec::new(),
                hover_idx: None,
                drag: None,
                vol: 50,
                muted: false,
                devices: Vec::new(),
                inputs: Vec::new(),
                mic_muted: None,
                brightness: None,
                net: system::NetState::default(),
                power: system::PowerInfo::default(),
                cal_year: 2026,
                cal_month: 12,
                tray_entries: Vec::new(),
                tray_icons: Vec::new(),
            });
        });
    }
}

pub fn toggle(mode: PopupMode, dark: bool, cfg: Config, anchor_x: i32, bar_h: i32) {
    POPUP.with(|c| {
        if let Some(p) = c.borrow_mut().as_mut() {
            unsafe { p.show_mode(mode, dark, cfg, anchor_x, bar_h) };
        }
    });
}

pub fn hide() {
    POPUP.with(|c| {
        if let Some(p) = c.borrow_mut().as_mut() {
            unsafe { p.hide() };
        }
    });
}

pub fn set_dark(dark: bool) {
    POPUP.with(|c| {
        if let Some(p) = c.borrow_mut().as_mut() {
            if p.dark != dark {
                p.dark = dark;
                if p.visible {
                    rf_glass::set_dark(p.hwnd.0 as isize, dark);
                    unsafe { p.render() };
                }
            }
        }
    });
}

pub fn destroy() {
    POPUP.with(|c| {
        if let Some(mut p) = c.borrow_mut().take() {
            unsafe {
                p.hide();
                let _ = DestroyWindow(p.hwnd);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_center_reserves_rows_for_output_and_input_lists() {
        // Heading + one hint row for each empty list still fit above the footer.
        assert_eq!(desired_size(PopupMode::Control, 0, 0, 0), (360, 440));
        assert_eq!(desired_size(PopupMode::Control, 1, 1, 0), (360, 440));
        assert_eq!(desired_size(PopupMode::Control, 2, 3, 0), (360, 542));
        // Long hot-plug histories are capped to five visible rows per list.
        assert_eq!(desired_size(PopupMode::Control, 99, 99, 0), (360, 712));
    }
}
