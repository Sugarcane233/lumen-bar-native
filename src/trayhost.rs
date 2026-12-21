//! Native notification-area callback router.
//!
//! RustyFiles is our tray host.  Its public `rf-win` crate documents the
//! `Shell_TrayWnd` protocol: shell32 delivers `Shell_NotifyIcon` requests as
//! `WM_COPYDATA` to the first top-level window of that class.  A window can
//! therefore sit in front, remember the owner callback data while relaying
//! every byte to RustyFiles, and then synthesise the owner's own right-click
//! notification.  Programs keep their menus (including focus and dismissal);
//! Lumen only reproduces the callback sequence that the real shell sends.

use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::collections::HashMap;

use std::ffi::c_void;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowThreadProcessId, IsWindow,
    RegisterClassExW, RegisterWindowMessageW, SetWindowPos, ShowWindow, HWND_TOPMOST,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, WNDCLASSEXW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{PCWSTR, PWSTR, w};

const WM_COPYDATA: u32 = 0x004A;
const NOTIFY_SIGNATURE: u32 = 0x3475_3423;
const NIM_ADD: u32 = 0;
const NIM_MODIFY: u32 = 1;
const NIM_DELETE: u32 = 2;
const NIM_SETVERSION: u32 = 4;
const NIF_MESSAGE: u32 = 0x01;
const NIF_TIP: u32 = 0x04;

const WM_RBUTTONDOWN: u32 = 0x0204;
const WM_RBUTTONUP: u32 = 0x0205;
const WM_CONTEXTMENU: u32 = 0x007B;

static HOST: AtomicIsize = AtomicIsize::new(0);
static DOWNSTREAM: AtomicIsize = AtomicIsize::new(0);
static ICONS: OnceLock<Mutex<Vec<HostIcon>>> = OnceLock::new();
static PENDING_VERSIONS: OnceLock<Mutex<HashMap<(u32, u32), u32>>> = OnceLock::new();

#[derive(Clone)]
struct HostIcon {
    hwnd: u32,
    uid: u32,
    pid: u32,
    callback: u32,
    version: u32,
    version_known: bool,
    exe: String,
    tip: String,
}

#[repr(C)]
struct RawCopyData {
    dw_data: usize,
    cb_data: u32,
    lp_data: *const u8,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn SendMessageTimeoutW(
        hwnd: *mut c_void,
        msg: u32,
        wparam: usize,
        lparam: isize,
        flags: u32,
        timeout: u32,
        result: *mut usize,
    ) -> isize;
    fn SendNotifyMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> i32;
    fn AllowSetForegroundWindow(pid: u32) -> i32;
}

fn icons() -> &'static Mutex<Vec<HostIcon>> {
    ICONS.get_or_init(|| Mutex::new(Vec::with_capacity(64)))
}

fn pending_versions() -> &'static Mutex<HashMap<(u32, u32), u32>> {
    PENDING_VERSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe fn word(data: &[u8], at: usize) -> u32 {
    match data.get(at..at + 4) {
        Some(b) => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        None => 0,
    }
}

fn process_path(pid: u32) -> String {
    if pid == 0 {
        return String::new();
    }
    unsafe {
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            p,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(p);
        if ok {
            String::from_utf16_lossy(&buf[..len as usize])
        } else {
            String::new()
        }
    }
}

fn owner_of(hwnd: u32) -> (u32, String) {
    let h = HWND((hwnd as i32 as isize) as *mut core::ffi::c_void);
    let mut pid = 0u32;
    unsafe {
        let _ = GetWindowThreadProcessId(h, Some(&mut pid));
    }
    (pid, process_path(pid))
}

unsafe fn tip_at(data: &[u8]) -> String {
    let start = 0x18usize;
    let Some(raw) = data.get(start..start + 256) else {
        return String::new();
    };
    let mut units = Vec::with_capacity(128);
    for c in raw.chunks_exact(2) {
        let u = u16::from_le_bytes([c[0], c[1]]);
        if u == 0 {
            break;
        }
        units.push(u);
    }
    String::from_utf16_lossy(&units)
}

/// Remember the callback fields of a shell notification.  The byte layout is
/// the 32-bit-handle `NOTIFYICONDATAW` carried by shell32 on 64-bit Windows:
/// eight byte header, hWnd/uID/uFlags/uCallback at +4/+8/+12/+16, version at
/// +0x320.  Fields are read only when their NIF flag is present.
unsafe fn remember(dw_data: usize, ptr: *const u8, len: usize) {
    if dw_data != 1 || ptr.is_null() || len < 0x20 {
        return;
    }
    let payload = core::slice::from_raw_parts(ptr, len);
    if word(payload, 0) != NOTIFY_SIGNATURE {
        return;
    }
    let message = word(payload, 4);
    let Some(data) = payload.get(8..) else { return };
    let hwnd = word(data, 0x004);
    let uid = word(data, 0x008);
    let flags = word(data, 0x00C);
    let callback = word(data, 0x010);
    let Ok(mut list) = icons().lock() else { return };
    let found = list.iter().position(|i| i.hwnd == hwnd && i.uid == uid);
    match message {
        NIM_ADD => {
            let (pid, exe) = owner_of(hwnd);
            let requested = pending_versions()
                .lock()
                .ok()
                .and_then(|mut p| p.remove(&(hwnd, uid)));
            let new = HostIcon {
                hwnd,
                uid,
                pid,
                callback: if flags & NIF_MESSAGE != 0 { callback } else { 0 },
                version: requested.unwrap_or(0),
                version_known: requested.is_some(),
                exe,
                tip: if flags & NIF_TIP != 0 { tip_at(data) } else { String::new() },
            };
            if let Some(i) = found {
                list[i] = new;
            } else {
                list.push(new);
            }
            let info = format!(
                "host tray add exe={} hwnd={:#x} uid={uid} cb={callback:#x} total={}",
                list[found.unwrap_or(list.len() - 1)].exe,
                hwnd,
                list.len()
            );
            drop(list);
            crate::log(&info);
            return;
        }
        NIM_MODIFY => {
            let Some(i) = found else {
                // A program that was already running when the router started
                // never saw our TaskbarCreated broadcast.  Reserve its callback
                // when it next updates the icon, using the same unknown-version
                // click sequence as RustyFiles.  No executable-specific table.
                if flags & NIF_MESSAGE == 0 || callback == 0 || hwnd == 0 {
                    return;
                }
                let (pid, exe) = owner_of(hwnd);
                if pid == 0 || exe.is_empty() {
                    return;
                }
                let requested = pending_versions()
                    .lock()
                    .ok()
                    .and_then(|mut p| p.remove(&(hwnd, uid)));
                list.push(HostIcon {
                    hwnd,
                    uid,
                    pid,
                    callback,
                    version: requested.unwrap_or(0),
                    version_known: requested.is_some(),
                    exe: exe.clone(),
                    tip: if flags & NIF_TIP != 0 { tip_at(data) } else { String::new() },
                });
                let info = format!(
                    "host tray adopt on modify exe={exe} hwnd={hwnd:#x} uid={uid} cb={callback:#x} version_known={} total={}",
                    requested.is_some(),
                    list.len()
                );
                drop(list);
                crate::log(&info);
                return;
            };
            let item = &mut list[i];
            if flags & NIF_MESSAGE != 0 && callback != 0 {
                item.callback = callback;
            }
            if flags & NIF_TIP != 0 {
                item.tip = tip_at(data);
            }
        }
        NIM_DELETE => {
            if let Some(i) = found {
                list.swap_remove(i);
            }
            if let Ok(mut p) = pending_versions().lock() {
                p.remove(&(hwnd, uid));
            }
        }
        NIM_SETVERSION => {
            let v = word(data, 0x320);
            if v != 0 && v != 3 && v != 4 {
                return;
            }
            let Some(i) = found else {
                // NIM_SETVERSION can arrive before a later MODIFY makes the
                // icon adoptable.  Remember it without inventing an entry yet.
                if hwnd != 0 {
                    if let Ok(mut p) = pending_versions().lock() {
                        p.insert((hwnd, uid), v);
                    }
                }
                return;
            };
            list[i].version = v;
            list[i].version_known = true;
            let info = format!(
                "host tray version exe={} uid={uid} v={v} known=true",
                list[i].exe
            );
            drop(list);
            crate::log(&info);
        }
        _ => {}
    }
}

unsafe extern "system" fn host_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_COPYDATA && lparam.0 != 0 {
        let cds = &*(lparam.0 as *const RawCopyData);
        let len = cds.cb_data as usize;
        if !cds.lp_data.is_null() && len > 0 {
            remember(cds.dw_data, cds.lp_data, len);
            let downstream = DOWNSTREAM.load(Ordering::Relaxed);
            if downstream != 0 && IsWindow(Some(HWND(downstream as *mut core::ffi::c_void))).as_bool() {
                let mut answer = 0usize;
                let ok = SendMessageTimeoutW(
                    downstream as *mut c_void,
                    WM_COPYDATA,
                    wparam.0,
                    lparam.0,
                    0x0002, // SMTO_ABORTIFHUNG
                    4000,
                    &mut answer,
                );
                if ok != 0 {
                    return LRESULT(answer as isize);
                }
            }
        }
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn broadcast_taskbar_created() {
    unsafe {
        let msg = RegisterWindowMessageW(w!("TaskbarCreated"));
        if msg != 0 {
            SendNotifyMessageW(0xFFFF, msg, 0, 0);
        }
    }
}

/// Create the front notification-area window.  Existing icons are asked to
/// register again, which makes the router useful immediately after launch.
pub fn start() -> Result<(), String> {
    unsafe {
        // Before our window exists, FindWindowExW finds the active tray host
        // (RustyFiles).  It remains the renderer and Explorer relay.
        let old = windows::Win32::UI::WindowsAndMessaging::FindWindowExW(
            None,
            None,
            w!("Shell_TrayWnd"),
            None,
        )
        .unwrap_or_default();
        if !old.0.is_null() {
            DOWNSTREAM.store(old.0 as isize, Ordering::Release);
        }
        let hinst = GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW: {e}"))?;
        let class_name = wide("Shell_TrayWnd");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(host_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        let atom = RegisterClassExW(&wc);
        if atom == 0 {
            return Err("RegisterClassExW(Shell_TrayWnd) failed".into());
        }
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            PCWSTR(class_name.as_ptr()),
            w!(""),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .map_err(|e| format!("CreateWindowExW(Shell_TrayWnd): {e}"))?;
        HOST.store(hwnd.0 as isize, Ordering::Release);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            1,
            1,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
    broadcast_taskbar_created();
    Ok(())
}

pub fn downstream() -> isize {
    DOWNSTREAM.load(Ordering::Acquire)
}

/// Leave the class before asking every icon to register again, so RustyFiles
/// and Explorer receive the complete set and no icon stays routed to a dead
/// window.
pub fn shutdown() {
    let raw = HOST.swap(0, Ordering::AcqRel);
    if raw != 0 {
        unsafe {
            let _ = DestroyWindow(HWND(raw as *mut core::ffi::c_void));
        }
    }
    if let Ok(mut list) = icons().lock() {
        list.clear();
    }
    broadcast_taskbar_created();
    DOWNSTREAM.store(0, Ordering::Release);
}

fn stem(path: &str) -> String {
    std::path::Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

fn clamp16(v: i32) -> u16 {
    v.clamp(i16::MIN as i32, i16::MAX as i32) as i16 as u16
}

/// Build the right-button callback sequence before it is posted to the icon
/// that registered its callback.  An icon that never told us its protocol
/// version must not be treated as a confirmed version-0 icon: Explorer-era
/// icons consume the v0 button pair, while modern v4 icons wait for the
/// separately packed WM_CONTEXTMENU.  Sending both is deliberate, and only
/// one of them is a recognised trigger for a given icon (RustyFiles tray_wire
/// `callbacks_unknown` follows the same compatibility rule).
fn callback_plan(uid: u32, version: u32, version_known: bool, x: i32, y: i32) -> Vec<(usize, isize)> {
    let anchor = (clamp16(x) as usize) | ((clamp16(y) as usize) << 16);
    let v4 = |event: u32| -> (usize, isize) {
        (anchor, ((event & 0xFFFF) | ((uid & 0xFFFF) << 16)) as usize as isize)
    };
    let old = |event: u32| -> (usize, isize) { (uid as usize, event as isize) };
    if version_known && version == 4 {
        return vec![v4(WM_RBUTTONDOWN), v4(WM_RBUTTONUP), v4(WM_CONTEXTMENU)];
    }
    let mut out = vec![(uid as usize, WM_RBUTTONDOWN as isize), (uid as usize, WM_RBUTTONUP as isize)];
    if version_known && version == 3 {
        out.push(old(WM_CONTEXTMENU));
    } else if !version_known {
        out.push(v4(WM_CONTEXTMENU));
    }
    out
}

/// Send the same right-click notification sequence an Explorer-compatible
/// tray host sends.  Known versions 3/4 get button messages followed by
/// WM_CONTEXTMENU; version 4 receives the cursor anchor in wParam and
/// (event, uID) in lParam.  When the version is unknown, the button pair is
/// followed by a v4 WM_CONTEXTMENU as a compatibility fallback.
pub fn right_click(entry_exe: &str, entry_name: &str, entry_tip: &str, x: i32, y: i32) -> Result<String, String> {
    let wanted = stem(entry_exe);
    let snapshot = {
        let list = icons().lock().map_err(|_| "tray map is busy".to_string())?;
        list.clone()
    };
    let alive = |i: &HostIcon| -> bool {
        let h = HWND((i.hwnd as i32 as isize) as *mut core::ffi::c_void);
        if !unsafe { IsWindow(Some(h)) }.as_bool() {
            return false;
        }
        let mut pid = 0u32;
        unsafe {
            let _ = GetWindowThreadProcessId(h, Some(&mut pid));
        }
        pid != 0 && pid == i.pid && i.callback != 0 && i.uid <= 0xFFFF
    };
    let mut candidates: Vec<HostIcon> = snapshot
        .iter()
        .filter(|i| stem(&i.exe) == wanted && alive(i))
        .cloned()
        .collect();
    if candidates.is_empty() {
        return Err(format!("no live tray callback for {wanted} ({entry_name})"));
    }
    if candidates.len() > 1 {
        let want_tip = if !entry_tip.is_empty() { entry_tip } else { entry_name };
        if let Some(exact) = candidates.iter().find(|i| i.tip.eq_ignore_ascii_case(want_tip)) {
            let exact = exact.clone();
            candidates.retain(|i| i.hwnd == exact.hwnd && i.uid == exact.uid);
        }
    }
    let icon = &candidates[0];
    let h = HWND((icon.hwnd as i32 as isize) as *mut core::ffi::c_void);
    let callback = icon.callback as u32;
    let uid = icon.uid;
    let version = icon.version;
    let plan = callback_plan(uid, version, icon.version_known, x, y);
    let fg = unsafe { AllowSetForegroundWindow(icon.pid) };
    for (i, (wp, lp)) in plan.iter().enumerate() {
        let ok = unsafe { SendNotifyMessageW(h.0 as isize, callback, *wp, *lp) };
        if ok == 0 {
            return Err(format!("SendNotifyMessageW failed for {wanted}, callback {i}/{}", plan.len()));
        }
    }
    let msg = format!(
        "native tray menu: app={wanted} pid={} hwnd={:#x} uid={uid} cb={callback:#x} v={version} known={} callbacks={:?} fg={fg}",
        icon.pid, icon.hwnd, icon.version_known, plan
    );
    Ok(msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_version_button_pair_then_v4_context_menu() {
        let p = callback_plan(7, 0, false, 1510, 20);
        let want: Vec<(usize, isize)> = vec![(7, 0x0204), (7, 0x0205), ((20usize << 16) | 1510, ((7usize << 16) | 0x007B) as isize)];
        assert_eq!(p, want);
    }

    #[test]
    fn unknown_version_keeps_both_halves_of_negative_and_large_coordinates_separate() {
        let p = callback_plan(42, 0, false, -3, 40000);
        assert_eq!(p[2].0, ((32767usize) << 16) | 0xFFFDu16 as usize);
        assert_eq!(p[2].1, ((42usize << 16) | 0x007B) as isize);
    }

    #[test]
    fn confirmed_old_versions_do_not_get_a_second_trigger() {
        let v0: Vec<(usize, isize)> = vec![(7, 0x0204), (7, 0x0205)];
        let v3: Vec<(usize, isize)> = vec![(7, 0x0204), (7, 0x0205), (7, 0x007B)];
        assert_eq!(callback_plan(7, 0, true, 10, 20), v0);
        assert_eq!(callback_plan(7, 3, true, 10, 20), v3);
    }

    #[test]
    fn confirmed_v4_packs_every_event_with_anchor_and_icon_id() {
        let anchor = (20usize << 16) | 1510;
        let want: Vec<(usize, isize)> = vec![
            (anchor, ((7usize << 16) | 0x0204) as isize),
            (anchor, ((7usize << 16) | 0x0205) as isize),
            (anchor, ((7usize << 16) | 0x007B) as isize),
        ];
        assert_eq!(
            callback_plan(7, 4, true, 1510, 20),
            want
        );
    }
}
