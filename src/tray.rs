// Tray icon discovery & activation: per-user NotifyIconSettings (Win11 PNG IconSnapshot)
// intersected with running executables. Supports both pinned and full "more tray" listing.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::process::Command;
use windows::core::{BOOL, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowThreadProcessId,
    IsIconic, IsWindowVisible, SetForegroundWindow, ShowWindow, GWL_EXSTYLE, SW_RESTORE, SW_SHOW,
    WS_EX_TOOLWINDOW,
};
use winreg::enums::*;
use winreg::RegKey;

#[derive(Clone, Debug)]
pub struct TrayEntry {
    pub key: String,
    pub name: String,
    pub exe: String,
    pub tooltip: String,
    pub pinned: bool,
    /// Decoded RGBA8 snapshot, if the registry carried a valid PNG.
    pub rgba: Option<(Vec<u8>, u32, u32)>,
}

struct WinCand {
    hwnd: isize,
    visible: bool,
    iconic: bool,
}

struct EnumCtx<'a> {
    pids: &'a [u32],
    out: Vec<WinCand>,
}

unsafe extern "system" fn enum_app_windows(h: HWND, l: LPARAM) -> BOOL {
    let ctx = &mut *(l.0 as *mut EnumCtx<'_>);
    let mut pid = 0u32;
    let _ = GetWindowThreadProcessId(h, Some(&mut pid));
    if ctx.pids.contains(&pid) && GetWindowTextLengthW(h) > 0 {
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        if (ex & WS_EX_TOOLWINDOW.0) == 0 {
            let mut r = RECT::default();
            let _ = GetWindowRect(h, &mut r);
            let w = r.right - r.left;
            let ht = r.bottom - r.top;
            let iconic = IsIconic(h).as_bool();
            if iconic || (w > 100 && ht > 60) {
                ctx.out.push(WinCand {
                    hwnd: h.0 as isize,
                    visible: IsWindowVisible(h).as_bool(),
                    iconic,
                });
            }
        }
    }
    BOOL(1)
}

fn pids_for_exe(exe: &str) -> Vec<u32> {
    let mut out = Vec::new();
    let target_name = Path::new(exe).file_name().and_then(|s| s.to_str()).unwrap_or("");
    let mut by_name = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut pe = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut ok = Process32FirstW(snap, &mut pe).is_ok();
        while ok {
            let pid = pe.th32ProcessID;
            if pid != 0 {
                if let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                    let mut buf = [0u16; 1024];
                    let mut len = buf.len() as u32;
                    if QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok() {
                        let path = String::from_utf16_lossy(&buf[..len as usize]);
                        if path.eq_ignore_ascii_case(exe) {
                            out.push(pid);
                        } else if !target_name.is_empty()
                            && Path::new(&path)
                                .file_name()
                                .and_then(|s| s.to_str())
                                .is_some_and(|n| n.eq_ignore_ascii_case(target_name))
                        {
                            by_name.push(pid);
                        }
                    }
                    let _ = CloseHandle(p);
                }
            }
            ok = Process32NextW(snap, &mut pe).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    if out.is_empty() { by_name } else { out }
}

/// Bring the app's main window to the foreground; if none exists, relaunch the executable.
pub fn activate_or_launch(exe: &str) -> &'static str {
    let pids = pids_for_exe(exe);
    if !pids.is_empty() {
        let mut ctx = EnumCtx { pids: &pids, out: Vec::new() };
        unsafe {
            let _ = EnumWindows(Some(enum_app_windows), LPARAM((&mut ctx as *mut EnumCtx<'_>) as isize));
        }
        ctx.out.sort_by_key(|c| if c.visible { 0 } else { 1 });
        if let Some(c) = ctx.out.first() {
            unsafe {
                let hwnd = HWND(c.hwnd as *mut core::ffi::c_void);
                if c.iconic {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                } else if !c.visible {
                    let _ = ShowWindow(hwnd, SW_SHOW);
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
                let _ = SetForegroundWindow(hwnd);
            }
            return "activated";
        }
    }
    let mut cmd = Command::new(exe);
    if let Some(dir) = Path::new(exe).parent() {
        cmd.current_dir(dir);
    }
    if cmd.spawn().is_ok() { "launched" } else { "failed" }
}

#[derive(Clone)]
struct Raw {
    exe: String,
    tooltip: String,
    png: Option<Vec<u8>>,
}

fn expand_known(path: &str) -> String {
    const MAP: &[(&str, &str)] = &[
        ("{6D809377-6AF0-444B-8957-A3773F02200E}", r"C:\Program Files"),
        ("{F38BF404-1D43-42F2-9305-67DE0B28FC23}", r"C:\Windows"),
        ("{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}", r"C:\Windows\System32"),
        ("{7C5A40EF-A0FB-4BFC-874A-C0F2E0B9FA8E}", r"C:\Program Files (x86)"),
    ];
    for (guid, base) in MAP {
        if let Some(rest) = path.strip_prefix(guid) {
            return format!("{}\\{}", base, rest.trim_start_matches('\\'));
        }
    }
    path.to_string()
}

fn stem_of(path: &str) -> String {
    Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(path)
        .trim()
        .to_lowercase()
}

fn friendly(key: &str) -> String {
    crate::system::friendly_app_name(key, "")
}

fn running_exes() -> HashSet<String> {
    let mut set = HashSet::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return set };
        let mut pe = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut ok = Process32FirstW(snap, &mut pe).is_ok();
        while ok {
            let pid = pe.th32ProcessID;
            if pid != 0 {
                if let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                    let mut buf = [0u16; 1024];
                    let mut len = buf.len() as u32;
                    if QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok() {
                        set.insert(String::from_utf16_lossy(&buf[..len as usize]).to_lowercase());
                    }
                    let _ = CloseHandle(p);
                }
            }
            ok = Process32NextW(snap, &mut pe).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    set
}

fn read_registry() -> Vec<Raw> {
    let mut out = Vec::new();
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let Ok(root) = hkcu.open_subkey_with_flags(r"Control Panel\NotifyIconSettings", KEY_READ) else {
        return out;
    };
    for name in root.enum_keys().flatten() {
        let Ok(sub) = root.open_subkey_with_flags(&name, KEY_READ) else { continue };
        let Ok(raw_exe) = sub.get_value::<String, _>("ExecutablePath") else { continue };
        let exe = expand_known(&raw_exe);
        if exe.is_empty() {
            continue;
        }
        let tooltip = sub.get_value::<String, _>("InitialTooltip").unwrap_or_default();
        let png = sub
            .get_raw_value("IconSnapshot")
            .ok()
            .map(|v| v.bytes)
            .filter(|b| b.starts_with(&[0x89, b'P', b'N', b'G']));
        out.push(Raw { exe, tooltip, png });
    }
    out
}

fn decode_png(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let data = &buf[..info.buffer_size()];
    let rgba: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => data.to_vec(),
        png::ColorType::Rgb => data.chunks_exact(3).flat_map(|c| [c[0], c[1], c[2], 255]).collect(),
        png::ColorType::GrayscaleAlpha => data.chunks_exact(2).flat_map(|c| [c[0], c[0], c[0], c[1]]).collect(),
        png::ColorType::Grayscale => data.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        _ => return None,
    };
    Some((rgba, info.width, info.height))
}

/// All running tray entries: pinned entries first (in user order), then unpinned alphabetically.
pub fn scan_all(pinned: &[String]) -> Vec<TrayEntry> {
    let running = running_exes();
    let mut best: HashMap<String, Raw> = HashMap::new();
    for raw in read_registry() {
        if !running.contains(&raw.exe.to_lowercase()) {
            continue;
        }
        let key = stem_of(&raw.exe);
        if key.is_empty() || key == "lumenbarnative" || key == "lumen-bar-native" {
            continue;
        }
        best.entry(key)
            .and_modify(|cur| {
                if (cur.tooltip.is_empty() && !raw.tooltip.is_empty()) || (cur.png.is_none() && raw.png.is_some()) {
                    *cur = raw.clone();
                }
            })
            .or_insert(raw);
    }
    let mut out: Vec<TrayEntry> = best
        .into_iter()
        .map(|(key, raw)| {
            let tooltip = raw
                .tooltip
                .trim_matches(|c: char| c.is_whitespace() || c == '\u{202a}' || c == '\u{202c}')
                .to_string();
            let is_pinned = pinned.iter().any(|p| p.eq_ignore_ascii_case(&key));
            TrayEntry {
                name: friendly(&key),
                tooltip: tooltip.lines().next().unwrap_or("").chars().take(60).collect(),
                rgba: raw.png.as_deref().and_then(decode_png),
                exe: raw.exe,
                key,
                pinned: is_pinned,
            }
        })
        .collect();
    out.sort_by_key(|e| {
        let pos = pinned.iter().position(|p| p.eq_ignore_ascii_case(&e.key));
        (pos.unwrap_or(usize::MAX), e.name.to_lowercase())
    });
    out
}
