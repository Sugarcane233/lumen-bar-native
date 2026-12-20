// System probes & helpers: power/battery, Wi-Fi/Bluetooth background worker, brightness,
// foreground app detection, URI launcher, and single-instance mutex.

use std::os::windows::process::CommandExt;
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HWND};
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, SW_SHOWNORMAL,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const GWL_EXSTYLE: i32 = -20;
const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
const WS_EX_NOREDIRECTIONBITMAP: u32 = 0x0020_0000;

/// Shell and desktop-host windows can be foreground when the wallpaper is clicked,
/// without being an application that occupies the screen. Apart from the classic
/// Explorer classes, custom shells (RustyFiles uses a GPUI `Zed::Window`) leave an
/// untitled, layered tool window covering the desktop. Keep titled tool windows and
/// ordinary untitled application windows outside this classification.
fn shell_surface_attributes(class: &str, ex_style: u32, untitled: bool) -> bool {
    matches!(class, "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "MultitaskingViewFrame")
        || (untitled
            && ex_style & WS_EX_TOOLWINDOW != 0
            && ex_style & WS_EX_NOREDIRECTIONBITMAP != 0)
}

/// Query the live attributes rather than trusting a process name: the same shell
/// executable also owns real, titled application windows.
fn raw_is_shell_surface(h: *mut std::ffi::c_void) -> bool {
    #[link(name = "user32")]
    unsafe extern "system" {
        #[link_name = "GetClassNameW"] fn raw_class(h: *mut std::ffi::c_void, buf: *mut u16, max: i32) -> i32;
        #[link_name = "GetWindowLongW"] fn raw_ex_style(h: *mut std::ffi::c_void, index: i32) -> i32;
    }
    unsafe {
        let mut buf = [0u16; 96];
        let n = raw_class(h, buf.as_mut_ptr(), buf.len() as i32).max(0) as usize;
        let class = String::from_utf16_lossy(&buf[..n.min(buf.len())]);
        let ex_style = raw_ex_style(h, GWL_EXSTYLE) as u32;
        shell_surface_attributes(&class, ex_style, GetWindowTextLengthW(HWND(h)) == 0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PowerInfo {
    pub present: bool,
    pub percent: u32,
    pub charging: bool,
    pub ac: bool,
    pub life_secs: u32,
}

impl Default for PowerInfo {
    fn default() -> Self {
        Self { present: false, percent: 100, charging: false, ac: true, life_secs: u32::MAX }
    }
}

pub fn power_state() -> PowerInfo {
    #[repr(C)]
    struct SystemPowerStatus {
        ac_line_status: u8,
        battery_flag: u8,
        battery_life_percent: u8,
        system_status_flag: u8,
        battery_life_time: u32,
        battery_full_life_time: u32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetSystemPowerStatus(s: *mut SystemPowerStatus) -> i32;
    }
    unsafe {
        let mut s = SystemPowerStatus {
            ac_line_status: 0,
            battery_flag: 0,
            battery_life_percent: 255,
            system_status_flag: 0,
            battery_life_time: u32::MAX,
            battery_full_life_time: u32::MAX,
        };
        if GetSystemPowerStatus(&mut s) != 0 {
            let present = s.battery_flag != 128 && s.battery_flag != 255;
            let ac = s.ac_line_status == 1;
            let charging = (s.battery_flag & 8) != 0 || (present && ac && s.battery_life_percent < 100);
            let percent = if s.battery_life_percent <= 100 { s.battery_life_percent as u32 } else { 100 };
            PowerInfo { present, percent, charging, ac, life_secs: s.battery_life_time }
        } else {
            PowerInfo::default()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetState {
    pub ready: bool,
    pub wifi_connected: bool,
    pub ssid: String,
    pub bluetooth: bool,
}

impl Default for NetState {
    fn default() -> Self {
        Self { ready: false, wifi_connected: false, ssid: "读取中…".into(), bluetooth: false }
    }
}

static NET_CACHE: OnceLock<Mutex<NetState>> = OnceLock::new();
static BRIGHTNESS: OnceLock<Mutex<Option<i32>>> = OnceLock::new();
static BRIGHTNESS_PENDING: OnceLock<Mutex<Option<u8>>> = OnceLock::new();
static BRIGHTNESS_WORKER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn net_cell() -> &'static Mutex<NetState> {
    NET_CACHE.get_or_init(|| Mutex::new(NetState::default()))
}

fn brightness_cell() -> &'static Mutex<Option<i32>> {
    BRIGHTNESS.get_or_init(|| Mutex::new(None))
}

pub fn net_state() -> NetState {
    net_cell().lock().map(|g| g.clone()).unwrap_or_default()
}

pub fn cached_brightness() -> Option<i32> {
    brightness_cell().lock().ok().and_then(|g| *g)
}

fn run_cmd(exe: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(exe)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn run_ps(script: &str) -> Option<String> {
    run_cmd(
        "powershell",
        &["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", script],
    )
}

fn probe_net() -> NetState {
    let netsh = run_cmd("netsh", &["wlan", "show", "interfaces"]).unwrap_or_default();
    let mut ssid = String::new();
    for line in netsh.lines() {
        let t = line.trim();
        if let Some((k, v)) = t.split_once(':') {
            let key = k.trim();
            if key.eq_ignore_ascii_case("SSID") && !key.eq_ignore_ascii_case("BSSID") && ssid.is_empty() {
                ssid = v.trim().to_string();
            }
        }
    }
    let bt = run_ps(
        "if (Get-PnpDevice -Class Bluetooth -PresentOnly -ErrorAction SilentlyContinue | Where-Object { $_.Status -eq 'OK' }) { 'on' } else { 'off' }",
    )
    .map(|s| s.contains("on"))
    .unwrap_or(false);
    NetState {
        ready: true,
        wifi_connected: !ssid.is_empty(),
        ssid: if ssid.is_empty() { "未连接".into() } else { ssid },
        bluetooth: bt,
    }
}

fn probe_brightness() -> Option<i32> {
    run_ps("(Get-CimInstance -Namespace root/WMI -ClassName WmiMonitorBrightness | Select-Object -First 1).CurrentBrightness")
        .and_then(|s| s.trim().parse::<i32>().ok())
        .filter(|&v| (0..=100).contains(&v))
}

pub fn start_workers() {
    std::thread::spawn(|| {
        let b = probe_brightness();
        if let Ok(mut g) = brightness_cell().lock() {
            *g = b;
        }
    });
    std::thread::spawn(|| loop {
        let s = probe_net();
        if let Ok(mut g) = net_cell().lock() {
            *g = s;
        }
        std::thread::sleep(Duration::from_secs(20));
    });
}

pub fn refresh_net_async() {
    std::thread::spawn(|| {
        let s = probe_net();
        if let Ok(mut g) = net_cell().lock() {
            *g = s;
        }
    });
}

pub fn set_brightness_async(level: u8) {
    let lvl = level.min(100);
    if let Ok(mut g) = brightness_cell().lock() {
        *g = Some(lvl as i32);
    }
    let pending = BRIGHTNESS_PENDING.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = pending.lock() {
        *g = Some(lvl);
    }
    if BRIGHTNESS_WORKER
        .compare_exchange(false, true, std::sync::atomic::Ordering::SeqCst, std::sync::atomic::Ordering::SeqCst)
        .is_ok()
    {
        std::thread::spawn(|| {
            loop {
                std::thread::sleep(Duration::from_millis(80));
                let next = BRIGHTNESS_PENDING
                    .get_or_init(|| Mutex::new(None))
                    .lock()
                    .ok()
                    .and_then(|mut g| g.take());
                match next {
                    Some(v) => {
                        let _ = run_ps(&format!(
                            "(Get-CimInstance -Namespace root/WMI -ClassName WmiMonitorBrightnessMethods).WmiSetBrightness(1,{v}) | Out-Null"
                        ));
                    }
                    None => {
                        BRIGHTNESS_WORKER.store(false, std::sync::atomic::Ordering::SeqCst);
                        // Double-check in case a value arrived right before clearing the flag.
                        let again = BRIGHTNESS_PENDING
                            .get_or_init(|| Mutex::new(None))
                            .lock()
                            .ok()
                            .map(|g| g.is_some())
                            .unwrap_or(false);
                        if !again
                            || BRIGHTNESS_WORKER
                                .compare_exchange(false, true, std::sync::atomic::Ordering::SeqCst, std::sync::atomic::Ordering::SeqCst)
                                .is_err()
                        {
                            break;
                        }
                    }
                }
            }
        });
    }
}

pub fn open_uri(uri: &str) {
    let wide: Vec<u16> = uri.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = ShellExecuteW(
            Some(HWND::default()),
            w!("open"),
            PCWSTR(wide.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        );
    }
}

/// Ensures only one instance of Lumen Bar Native runs per user session.
/// Returns `true` if this process is the primary instance.
pub fn acquire_single_instance() -> bool {
    unsafe {
        let h = CreateMutexW(None, true, w!("Local\\LumenBarNativeSingleton"));
        if h.is_err() {
            return true;
        }
        GetLastError() != ERROR_ALREADY_EXISTS
    }
}

pub fn friendly_app_name(stem: &str, title: &str) -> String {
    match stem {
        "explorer" => {
            if title.contains("控制面板") {
                "控制面板".into()
            } else {
                "文件资源管理器".into()
            }
        }
        "msedge" => "Microsoft Edge".into(),
        "chrome" => "Google Chrome".into(),
        "firefox" => "Firefox".into(),
        "zen" => "Zen".into(),
        "code" => "Visual Studio Code".into(),
        "windowsterminal" => "Windows Terminal".into(),
        "powershell" | "pwsh" => "PowerShell".into(),
        "cmd" => "命令提示符".into(),
        "weixin" | "wechat" => "微信".into(),
        "qq" => "QQ".into(),
        "lumen" => "Lumen Launchpad".into(),
        "rustyfiles" => "RustyFiles".into(),
        "deepseek harness" => "DeepSeek Harness".into(),
        "antigravity" => "Antigravity".into(),
        "notepad" => "记事本".into(),
        "wallpaper64" => "Wallpaper Engine".into(),
        "translucenttb" => "TranslucentTB".into(),
        "docker desktop" => "Docker Desktop".into(),
        other => other
            .split([' ', '-', '_'])
            .filter(|s| !s.is_empty())
            .map(|s| {
                let mut c = s.chars();
                match c.next() {
                    Some(f) => format!("{}{}", f.to_uppercase(), c.as_str()),
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

pub fn foreground_name() -> String {
    let Some((h, _path, stem)) = foreground_window_info() else {
        return String::new();
    };
    if raw_is_shell_surface(h.0) {
        return "桌面".to_string();
    }
    if matches!(
        stem.as_str(),
        "" | "lumen-bar-native"
            | "lumenbarnative"
            | "searchhost"
            | "searchapp"
            | "shellexperiencehost"
            | "startmenuexperiencehost"
            | "applicationframehost"
    ) {
        return String::new();
    }
    let mut title = String::new();
    unsafe {
        let tlen = GetWindowTextLengthW(h);
        if tlen > 0 && tlen < 512 {
            let mut tbuf = vec![0u16; (tlen + 2) as usize];
            let n = GetWindowTextW(h, &mut tbuf);
            title = String::from_utf16_lossy(&tbuf[..n.max(0) as usize]);
        }
    }
    friendly_app_name(&stem, &title)
}

fn window_info_for(h: *mut std::ffi::c_void) -> Option<(HWND, String, String)> {
    unsafe {
        if h.is_null() {
            return None;
        }
        let mut pid = 0u32;
        let _ = GetWindowThreadProcessId(HWND(h), Some(&mut pid));
        if pid == 0 || pid == GetCurrentProcessId() {
            return None;
        }
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(p);
        if !ok || len == 0 {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        let stem = std::path::Path::new(&path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();
        Some((HWND(h), path, stem))
    }
}

fn foreground_window_info() -> Option<(HWND, String, String)> {
    unsafe {
        let h = GetForegroundWindow();
        window_info_for(h.0)
    }
}

/// Curated identity colours for applications users are likely to run full screen.
/// These stay stable even when a title bar or launcher replaces the process icon.
fn brand_rgb(stem: &str) -> Option<[f64; 3]> {
    let hex = match stem {
        "explorer" => 0xF7B500,
        "chrome" => 0x4285F4,
        "msedge" | "microsoftedge" => 0x0B84D8,
        "firefox" => 0xFF7139,
        "code" | "code - insiders" | "vscodium" => 0x007ACC,
        "cursor" => 0x4D6BFE,
        "windowsterminal" => 0x2D7FF9,
        "powershell" | "pwsh" => 0x2671BE,
        "notepad" => 0x3B82F6,
        "mspaint" => 0x00A4EF,
        "weixin" | "wechat" => 0x07C160,
        "qq" => 0x12B7F5,
        "wxwork" | "wecom" => 0x2D7FFF,
        "dingtalk" => 0x1677FF,
        "feishu" | "lark" => 0x3370FF,
        "discord" => 0x5865F2,
        "slack" => 0x611F69,
        "teams" | "ms-teams" => 0x6264A7,
        "telegram" => 0x26A5E4,
        "whatsapp" => 0x25D366,
        "spotify" => 0x1DB954,
        "steam" | "steamwebhelper" => 0x66C0F4,
        "bilibili" => 0xFB7299,
        "docker desktop" | "docker" => 0x2496ED,
        "githubdesktop" => 0x6E40C9,
        "obsidian" => 0x7C3AED,
        "winword" => 0x2B579A,
        "excel" => 0x217346,
        "powerpnt" => 0xD24726,
        "outlook" => 0x0078D4,
        "onenote" => 0x7719AA,
        "acrobat" => 0xEC1C24,
        "photoshop" => 0x31A8FF,
        "vlc" => 0xFF8800,
        "cloudmusic" => 0xC20C0C,
        "qqmusic" => 0x31C27C,
        "kugou" => 0x2D6CFF,
        "douyin" => 0xFE2C55,
        "leagueclient" | "leagueclientux" => 0x0BC6E3,
        "minecraft" => 0x62B47A,
        _ => return None,
    };
    Some([((hex >> 16) & 255) as f64 / 255.0, ((hex >> 8) & 255) as f64 / 255.0, (hex & 255) as f64 / 255.0])
}

/// Convert an application's sRGB identity colour into a deep, saturated glass tint.
/// Scaling in linear light preserves the hue while keeping white bar text readable
/// even when the app behind the glass is a white page. The alpha leaves the blurred
/// backdrop and its motion visible underneath.
fn rgb_to_tint(rgb: [f64; 3]) -> [f32; 4] {
    fn linear(c: f64) -> f64 {
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    }
    fn encoded(c: f64) -> f64 {
        if c <= 0.0031308 { 12.92 * c } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
    }
    let mut lin = [linear(rgb[0]), linear(rgb[1]), linear(rgb[2])];
    let lum = 0.2126 * lin[0] + 0.7152 * lin[1] + 0.0722 * lin[2];
    let target = 0.035_f64;
    if lum > target {
        for v in &mut lin { *v *= target / lum; }
    }
    [encoded(lin[0]).clamp(0.0, 1.0) as f32, encoded(lin[1]).clamp(0.0, 1.0) as f32, encoded(lin[2]).clamp(0.0, 1.0) as f32, 0.82]
}

/// Resolve the foreground app's colour once per executable. Unknown apps use the
/// dominant saturated hue of their window/executable icon; monochrome icons fall
/// back to the DWM accent colour and finally to a neutral Windows blue.
fn tint_for_window(hwnd: HWND, path: &str, stem: &str) -> Option<[f32; 4]> {
    let key = path.to_lowercase();
    if let Some(cached) = APP_TINTS.get_or_init(|| Mutex::new(std::collections::HashMap::new())).lock().ok().and_then(|g| g.get(&key).copied()) {
        return cached;
    }
    let rgb = brand_rgb(stem)
        .or_else(|| unsafe { icon_dominant_rgb(hwnd, path) })
        .or_else(system_accent_rgb)
        .unwrap_or([0x2B as f64 / 255.0, 0x7F as f64 / 255.0, 0xFF as f64 / 255.0]);
    let tint = Some(rgb_to_tint(rgb));
    if let Ok(mut g) = APP_TINTS.get_or_init(|| Mutex::new(std::collections::HashMap::new())).lock() {
        g.insert(key, tint);
    }
    tint
}

pub fn foreground_tint() -> Option<[f32; 4]> {
    let (hwnd, path, stem) = foreground_window_info()?;
    if raw_is_shell_surface(hwnd.0) {
        return None;
    }
    tint_for_window(hwnd, &path, &stem)
}

static APP_TINTS: OnceLock<Mutex<std::collections::HashMap<String, Option<[f32; 4]>>>> = OnceLock::new();

fn system_accent_rgb() -> Option<[f64; 3]> {
    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmGetColorizationColor(colorization: *mut u32, opaque_blend: *mut i32) -> i32;
    }
    unsafe {
        let mut argb = 0u32;
        let mut opaque = 0i32;
        if DwmGetColorizationColor(&mut argb, &mut opaque) == 0 {
            Some([((argb >> 16) & 255) as f64 / 255.0, ((argb >> 8) & 255) as f64 / 255.0, (argb & 255) as f64 / 255.0])
        } else {
            None
        }
    }
}

/// Rasterise a 32 px icon and return the average RGB of its dominant saturated hue.
unsafe fn icon_dominant_rgb(hwnd: HWND, path: &str) -> Option<[f64; 3]> {
    #[repr(C)]
    struct ShFileInfo { icon: *mut std::ffi::c_void, i_icon: i32, attrs: u32, name: [u16; 260], kind: [u16; 80] }
    #[repr(C)]
    struct BmiHeader {
        size: u32, width: i32, height: i32, planes: u16, bit_count: u16, compression: u32,
        size_image: u32, x_pels: i32, y_pels: i32, clr_used: u32, clr_important: u32,
    }
    #[repr(C)]
    struct BitmapInfo { header: BmiHeader, colors: [u32; 1] }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn SendMessageTimeoutW(hwnd: *mut std::ffi::c_void, msg: u32, wparam: usize, lparam: isize, flags: u32, timeout: u32, result: *mut usize) -> isize;
        fn GetDC(hwnd: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
        fn ReleaseDC(hwnd: *mut std::ffi::c_void, hdc: *mut std::ffi::c_void) -> i32;
        fn DrawIconEx(hdc: *mut std::ffi::c_void, x: i32, y: i32, icon: *mut std::ffi::c_void, w: i32, h: i32, step: u32, brush: *mut std::ffi::c_void, flags: u32) -> i32;
        fn DestroyIcon(icon: *mut std::ffi::c_void) -> i32;
    }
    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn CreateCompatibleDC(hdc: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
        fn DeleteDC(hdc: *mut std::ffi::c_void) -> i32;
        fn SelectObject(hdc: *mut std::ffi::c_void, obj: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
        fn DeleteObject(obj: *mut std::ffi::c_void) -> i32;
        fn CreateDIBSection(hdc: *mut std::ffi::c_void, info: *const BitmapInfo, usage: u32, bits: *mut *mut std::ffi::c_void, section: *mut std::ffi::c_void, offset: u32) -> *mut std::ffi::c_void;
    }
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHGetFileInfoW(path: *const u16, attrs: u32, info: *mut ShFileInfo, size: u32, flags: u32) -> usize;
    }
    // WM_GETICON first: it also works for apps whose icon is a resource of the window
    // class rather than the executable file. The timeout prevents a hung app from
    // stalling the bar's timer.
    let mut icon = 0usize;
    if SendMessageTimeoutW(hwnd.0, 0x007F, 1, 0, 0x0002, 80, &mut icon) == 0 || icon == 0 {
        icon = 0;
        if SendMessageTimeoutW(hwnd.0, 0x007F, 2, 0, 0x0002, 80, &mut icon) == 0 { icon = 0; }
    }
    let mut owned = false;
    if icon == 0 {
        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        let mut sfi: ShFileInfo = std::mem::zeroed();
        if SHGetFileInfoW(wide.as_ptr(), 0, &mut sfi, std::mem::size_of::<ShFileInfo>() as u32, 0x0000_0100) != 0 && !sfi.icon.is_null() {
            icon = sfi.icon as usize;
            owned = true;
        }
    }
    if icon == 0 { return None; }
    let result = (|| {
        let screen = GetDC(std::ptr::null_mut());
        if screen.is_null() { return None; }
        let mem = CreateCompatibleDC(screen);
        if mem.is_null() { ReleaseDC(std::ptr::null_mut(), screen); return None; }
        let bmi = BitmapInfo {
            header: BmiHeader {
                size: std::mem::size_of::<BmiHeader>() as u32, width: 32, height: -32, planes: 1, bit_count: 32,
                compression: 0, size_image: 0, x_pels: 0, y_pels: 0, clr_used: 0, clr_important: 0,
            },
            colors: [0],
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(mem, &bmi, 0, &mut bits, std::ptr::null_mut(), 0);
        if dib.is_null() || bits.is_null() { DeleteDC(mem); ReleaseDC(std::ptr::null_mut(), screen); return None; }
        let old = SelectObject(mem, dib);
        let drawn = DrawIconEx(mem, 0, 0, icon as *mut std::ffi::c_void, 32, 32, 0, std::ptr::null_mut(), 0x0003);
        SelectObject(mem, old);
        let rgb = if drawn != 0 { dominant_hue(std::slice::from_raw_parts(bits as *const u8, 32 * 32 * 4)) } else { None };
        DeleteObject(dib);
        DeleteDC(mem);
        ReleaseDC(std::ptr::null_mut(), screen);
        rgb
    })();
    if owned { DestroyIcon(icon as *mut std::ffi::c_void); }
    result
}

/// BGRA pixels from DrawIconEx → representative RGB for the largest vivid hue cluster.
fn dominant_hue(bgra: &[u8]) -> Option<[f64; 3]> {
    let mut bins = [[0f64; 4]; 24];
    for p in bgra.chunks_exact(4) {
        let a = p[3] as f64 / 255.0;
        if a < 0.08 { continue; }
        let (r, g, b) = (p[2] as f64 / 255.0, p[1] as f64 / 255.0, p[0] as f64 / 255.0);
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let delta = max - min;
        if max < 0.12 || delta < 0.08 || max <= 0.0 { continue; }
        let sat = delta / max;
        if sat < 0.18 { continue; }
        let hue = if max == r { 60.0 * (((g - b) / delta) % 6.0) } else if max == g { 60.0 * ((b - r) / delta + 2.0) } else { 60.0 * ((r - g) / delta + 4.0) };
        let idx = (((hue + 360.0) % 360.0) / 15.0).floor().min(23.0) as usize;
        let weight = a * sat * sat * (0.35 + 0.65 * max);
        bins[idx][0] += weight;
        bins[idx][1] += weight * r;
        bins[idx][2] += weight * g;
        bins[idx][3] += weight * b;
    }
    let best = bins.iter().max_by(|a, b| a[0].total_cmp(&b[0]))?;
    if best[0] <= 0.05 { return None; }
    Some([best[1] / best[0], best[2] / best[0], best[3] / best[0]])
}

/// How a real foreground window relates to its monitor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForegroundMode {
    Normal,
    /// An ordinary maximized app: the bar stays visible and takes its colour.
    Maximized,
    /// A borderless/fullscreen app owns the display: get the bar out of its way.
    Fullscreen,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Box4 { left: i32, top: i32, right: i32, bottom: i32 }

/// Visible frame bounds come from DWM so invisible resize borders and drop
/// shadows cannot make a merely restored window look full-screen. Style and
/// zoom state separate an ordinary maximized window from a frameless window
/// that fills the display: the former keeps the tinted edge bar, the latter
/// (Warframe and other borderless games, F11/kiosk) makes the bar hide.
fn foreground_mode_for(frame: Box4, monitor: Box4, work: Box4, zoomed: bool, style: u32) -> ForegroundMode {
    let covers = |area: Box4| {
        // One-pixel tolerance for DWM rounding on mixed-DPI monitors.
        frame.left <= area.left + 1 && frame.top <= area.top + 1
            && frame.right >= area.right - 1 && frame.bottom >= area.bottom - 1
    };
    const WS_CAPTION: u32 = 0x00C0_0000;
    let standard_frame = style & WS_CAPTION == WS_CAPTION;
    if covers(monitor) {
        // With the AppBar reservation off, rcWork can equal rcMonitor. A
        // zoomed window with its standard frame is still just maximized.
        if zoomed && standard_frame { ForegroundMode::Maximized } else { ForegroundMode::Fullscreen }
    } else if covers(work) {
        // A captionless, non-zoomed window sized to the reserved work area is
        // also a borderless fullscreen game (it simply honoured the AppBar).
        if !zoomed && !standard_frame { ForegroundMode::Fullscreen } else { ForegroundMode::Maximized }
    } else {
        ForegroundMode::Normal
    }
}

/// Classify one concrete top-level window. Shared by the foreground probe
/// and the visible-maximized-window search below.
unsafe fn window_mode(h: *mut std::ffi::c_void) -> ForegroundMode {
    use std::ffi::c_void;
    #[repr(C)]
    #[allow(dead_code)] // cb_size/flags are ABI fields consulted by GetMonitorInfoW.
    struct MonitorInfo { cb_size: u32, rc_monitor: Box4, rc_work: Box4, flags: u32 }
    #[link(name = "user32")]
    unsafe extern "system" {
        #[link_name = "GetWindowRect"] fn raw_window_rect(h: *mut c_void, r: *mut Box4) -> i32;
        #[link_name = "IsWindowVisible"] fn raw_visible(h: *mut c_void) -> i32;
        #[link_name = "MonitorFromWindow"] fn raw_monitor(h: *mut c_void, flags: u32) -> *mut c_void;
        #[link_name = "GetMonitorInfoW"] fn raw_monitor_info(m: *mut c_void, info: *mut MonitorInfo) -> i32;
        #[link_name = "GetWindowLongW"] fn raw_style(h: *mut c_void, index: i32) -> i32;
        #[link_name = "IsZoomed"] fn raw_zoomed(h: *mut c_void) -> i32;
    }
    #[link(name = "dwmapi")]
    unsafe extern "system" {
        #[link_name = "DwmGetWindowAttribute"] fn raw_dwm_attr(h: *mut c_void, attr: u32, out: *mut c_void, size: u32) -> i32;
    }
    unsafe {
        if h.is_null() || raw_visible(h) == 0 {
            return ForegroundMode::Normal;
        }
        if raw_is_shell_surface(h) {
            return ForegroundMode::Normal;
        }
        let mut r = Box4 { left: 0, top: 0, right: 0, bottom: 0 };
        if raw_window_rect(h, &mut r) == 0 {
            return ForegroundMode::Normal;
        }
        // DWMWA_EXTENDED_FRAME_BOUNDS = 9. A maximized window's visible frame
        // equals rcWork; a fullscreen window's equals rcMonitor. Raw
        // GetWindowRect is only a fallback for windows where DWM refuses.
        let mut visible = r;
        let dwm_ok = raw_dwm_attr(h, 9, &mut visible as *mut Box4 as *mut c_void, std::mem::size_of::<Box4>() as u32) == 0;
        let frame = if dwm_ok { visible } else { r };
        let monitor = raw_monitor(h, 2 /* MONITOR_DEFAULTTONEAREST */);
        if monitor.is_null() {
            return ForegroundMode::Normal;
        }
        let mut info = MonitorInfo { cb_size: std::mem::size_of::<MonitorInfo>() as u32, rc_monitor: r, rc_work: r, flags: 0 };
        if raw_monitor_info(monitor, &mut info) == 0 {
            return ForegroundMode::Normal;
        }
        let style = raw_style(h, -16 /* GWL_STYLE */) as u32;
        let zoomed = raw_zoomed(h) != 0;
        foreground_mode_for(frame, info.rc_monitor, info.rc_work, zoomed, style)
    }
}

pub fn foreground_mode() -> ForegroundMode {
    unsafe {
        let h = GetForegroundWindow();
        window_mode(h.0)
    }
}

/// The colour that the full-width bar should take from a maximized window
/// beneath the focused restored window.
#[derive(Clone, Debug, PartialEq)]
pub struct EdgeTint {
    pub app: String,
    pub color: Option<[f32; 4]>,
}

struct BackdropSearch {
    own_pid: u32,
    found: *mut std::ffi::c_void,
}

/// A visible, restored top-level window must not erase a maximized app behind
/// it. Prefer the topmost maximized app on the primary monitor, in the same
/// Z-order Windows reports to the shell. Skip minimized/cloaked windows, owned
/// dialogs, tool overlays, desktop hosts and our own windows.
unsafe fn maximized_backdrop_window() -> Option<*mut std::ffi::c_void> {
    use std::ffi::c_void;
    #[repr(C)]
    struct Point { x: i32, y: i32 }
    type EnumProc = unsafe extern "system" fn(*mut c_void, isize) -> i32;
    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumWindows(cb: Option<EnumProc>, lparam: isize) -> i32;
        fn GetWindowThreadProcessId(h: *mut c_void, pid: *mut u32) -> u32;
        fn IsWindowVisible(h: *mut c_void) -> i32;
        fn IsIconic(h: *mut c_void) -> i32;
        fn GetWindow(h: *mut c_void, cmd: u32) -> *mut c_void;
        fn GetWindowLongW(h: *mut c_void, index: i32) -> i32;
        fn MonitorFromWindow(h: *mut c_void, flags: u32) -> *mut c_void;
        fn MonitorFromPoint(pt: Point, flags: u32) -> *mut c_void;
    }
    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmGetWindowAttribute(h: *mut c_void, attr: u32, out: *mut c_void, size: u32) -> i32;
    }
    unsafe extern "system" fn visit(h: *mut c_void, lparam: isize) -> i32 {
        if h.is_null() { return 1; }
        let search = &mut *(lparam as *mut BackdropSearch);
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, &mut pid);
        if pid == 0 || pid == search.own_pid { return 1; }
        if IsWindowVisible(h) == 0 || IsIconic(h) != 0 || raw_is_shell_surface(h) { return 1; }
        let ex_style = GetWindowLongW(h, GWL_EXSTYLE) as u32;
        // WS_EX_TOOLWINDOW: overlays/menus, never an anchor for the bar.
        if ex_style & WS_EX_TOOLWINDOW != 0 { return 1; }
        // GW_OWNER: an owned dialog/popup; its owner is the real app window.
        if !GetWindow(h, 4).is_null() { return 1; }
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(h, 14 /* DWMWA_CLOAKED */, &mut cloaked as *mut u32 as *mut c_void, std::mem::size_of::<u32>() as u32) == 0 && cloaked != 0 {
            return 1;
        }
        let primary = MonitorFromPoint(Point { x: 0, y: 0 }, 1 /* MONITOR_DEFAULTTOPRIMARY */);
        let monitor = MonitorFromWindow(h, 2 /* MONITOR_DEFAULTTONEAREST */);
        if primary.is_null() || monitor.is_null() || primary != monitor { return 1; }
        // window_mode does the DWM-frame/style classification. Only an ordinary
        // maximized app anchors the bar; borderless fullscreen is not promoted
        // into a background anchor when another restored window takes focus.
        if window_mode(h) == ForegroundMode::Maximized {
            search.found = h;
            return 0;
        }
        1
    }

    let mut search = BackdropSearch { own_pid: GetCurrentProcessId(), found: std::ptr::null_mut() };
    let _ = EnumWindows(Some(visit), &mut search as *mut BackdropSearch as isize);
    (!search.found.is_null()).then_some(search.found)
}

/// If a restored real window is in front of a visible maximized app on the
/// bar's monitor, that maximized app still owns the bar's full-width style and
/// colour. Explicitly clicking a desktop host still means "floating bar".
pub fn maximized_backdrop() -> Option<EdgeTint> {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() { return None; }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        if pid != GetCurrentProcessId() && raw_is_shell_surface(fg.0) { return None; }
        if foreground_mode() != ForegroundMode::Normal { return None; }
        let hwnd = maximized_backdrop_window()?;
        if let Some((app_hwnd, path, stem)) = window_info_for(hwnd) {
            let len = GetWindowTextLengthW(app_hwnd);
            let title = if len > 0 && len < 512 {
                let mut buf = vec![0u16; (len + 2) as usize];
                let n = GetWindowTextW(app_hwnd, &mut buf);
                String::from_utf16_lossy(&buf[..n.max(0) as usize])
            } else {
                String::new()
            };
            return Some(EdgeTint {
                app: friendly_app_name(&stem, &title),
                color: tint_for_window(app_hwnd, &path, &stem),
            });
        }
        Some(EdgeTint { app: "最大化窗口".into(), color: None })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_hosts_are_shell_surfaces() {
        assert!(shell_surface_attributes("Progman", 0, false));
        assert!(shell_surface_attributes("WorkerW", 0, false));
        assert!(shell_surface_attributes("Shell_TrayWnd", 0, false));
        // Captured from RustyFiles' visible GPUI wallpaper host.
        assert!(shell_surface_attributes("Zed::Window", 0x0020_0080, true));
    }

    #[test]
    fn real_app_windows_stay_visible_to_the_bar() {
        assert!(!shell_surface_attributes("Zed::Window", 0x0024_0100, false));
        assert!(!shell_surface_attributes("Chrome_WidgetWin_1", 0, true));
        // A tool window without the composition-only style is not a desktop host.
        assert!(!shell_surface_attributes("Zed::Window", 0x0000_0080, true));
        // Nor is an untitled window that is still redirected and composition-backed.
        assert!(!shell_surface_attributes("Zed::Window", 0x0020_0000, true));
    }

    #[test]
    fn borderless_game_is_fullscreen_while_maximized_apps_only_tint() {
        let monitor = Box4 { left: 0, top: 0, right: 1920, bottom: 1080 };
        let work = Box4 { left: 0, top: 38, right: 1920, bottom: 1080 };
        // Captured live from Warframe.x64: WS_POPUP | WS_VISIBLE | WS_CLIPSIBLINGS.
        let game_style = 0x9400_0000;
        assert_eq!(foreground_mode_for(monitor, monitor, work, false, game_style), ForegroundMode::Fullscreen);
        // Captured live from a maximized DSH window: WS_OVERLAPPEDWINDOW | WS_MAXIMIZE.
        let app_style = 0x15C7_0000;
        assert_eq!(foreground_mode_for(work, monitor, work, true, app_style), ForegroundMode::Maximized);
        // With no reserved band, rcWork equals rcMonitor; ordinary maximize is still not "fullscreen game".
        assert_eq!(foreground_mode_for(monitor, monitor, monitor, true, app_style), ForegroundMode::Maximized);
        // A smaller restored window is left alone, even if it reaches the bottom edge.
        let restored = Box4 { left: 300, top: 100, right: 1620, bottom: 1080 };
        assert_eq!(foreground_mode_for(restored, monitor, work, false, app_style), ForegroundMode::Normal);
        // A borderless game that was sized to the work area still hides the bar.
        assert_eq!(foreground_mode_for(work, monitor, work, false, game_style), ForegroundMode::Fullscreen);
        // A captionless window that is explicitly zoomed is a custom-chrome maximized app.
        assert_eq!(
            foreground_mode_for(work, monitor, work, true, game_style),
            ForegroundMode::Maximized
        );
    }
}
