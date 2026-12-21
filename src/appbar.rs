// AppBar reservation: a dedicated message-only thread registers a top AppBar so the work
// area stays free and maximised windows never sit underneath the bar. Removed cleanly on
// stop() / exit. State (wanted height + live window) is guarded by a mutex so a fast
// stop() → start() cycle can neither leak a registration nor orphan a thread.

use std::sync::{Mutex, MutexGuard};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    SHAppBarMessage, ABE_TOP, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, APPBARDATA,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, GetSystemMetrics,
    KillTimer, PostMessageW, PostQuitMessage, RegisterClassW, SetTimer, TranslateMessage, MSG,
    SM_CXSCREEN, WINDOW_EX_STYLE, WNDCLASSW, WM_CLOSE, WM_DESTROY, WM_TIMER, WS_POPUP,
};

struct State {
    /// Live AppBar window handle, 0 while none is registered.
    hwnd: isize,
    /// Desired reservation height; 0 = reservation disabled.
    wanted: i32,
    /// Temporarily withdraw the reserved work area while a fullscreen game owns the display.
    suspended: bool,
    /// Whether Explorer currently holds a live ABM_NEW registration for this window.
    registered: bool,
}

static STATE: Mutex<State> = Mutex::new(State {
    hwnd: 0,
    wanted: 0,
    suspended: false,
    registered: false,
});
const WM_APPBAR: u32 = 0x8000 + 0x31;
const WM_APPBAR_SUSPEND: u32 = 0x8000 + 0x32;
const REGISTER_RETRY_TIMER: usize = 0x71;
const REGISTER_RETRY_MS: u32 = 400;
/// Callback message offset used by shell AppBars; notifications arrive in lParam.
const ABN_POSCHANGED: u32 = 1;

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn start(height: i32) {
    let spawn = {
        let mut st = state();
        let was_off = st.wanted == 0 && st.hwnd == 0;
        st.wanted = height.max(1);
        was_off
    };
    if spawn {
        std::thread::spawn(move || unsafe { run() });
    }
}

/// Hide or restore the reservation without destroying the AppBar thread. Used
/// while a borderless/fullscreen game owns the whole monitor: the bar window
/// itself is hidden by the app, and the work area becomes whole again too.
pub fn set_suspended(suspend: bool) {
    let hwnd = {
        let mut st = state();
        if st.suspended == suspend {
            return;
        }
        st.suspended = suspend;
        st.hwnd
    };
    if hwnd != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(hwnd as *mut core::ffi::c_void)), WM_APPBAR_SUSPEND, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn stop() {
    let hwnd = {
        let mut st = state();
        st.wanted = 0;
        std::mem::replace(&mut st.hwnd, 0)
    };
    if hwnd != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(hwnd as *mut core::ffi::c_void)), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        crate::config::log_line("appbar: stop requested");
    }
}

unsafe fn abm(msg: u32, hwnd: HWND, edit: impl FnOnce(&mut APPBARDATA)) -> usize {
    let mut abd = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        uCallbackMessage: WM_APPBAR,
        uEdge: ABE_TOP,
        ..Default::default()
    };
    edit(&mut abd);
    SHAppBarMessage(msg, &mut abd)
}

unsafe fn apply(hwnd: HWND) {
    let (height, suspended) = {
        let st = state();
        (st.wanted, st.suspended)
    };
    if height <= 0 || suspended {
        return;
    }
    let width = GetSystemMetrics(SM_CXSCREEN);
    let mut abd = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        uCallbackMessage: WM_APPBAR,
        uEdge: ABE_TOP,
        rc: RECT { left: 0, top: 0, right: width, bottom: height },
        ..Default::default()
    };
    SHAppBarMessage(ABM_QUERYPOS, &mut abd);
    let top = abd.rc.top;
    abd.rc = RECT { left: 0, top, right: width, bottom: top + height };
    let set = SHAppBarMessage(ABM_SETPOS, &mut abd);
    crate::config::log_line(format!(
        "appbar: pos top={top} height={height} width={width} applied={}",
        set != 0
    ));
}

/// Register with Explorer, retrying on a window timer when a stale registration
/// from a just-terminated instance (or an Explorer still starting) makes ABM_NEW
/// fail.  A single failed attempt used to leave the desktop with no reservation
/// until the next fullscreen transition happened to register us again.
unsafe fn register(hwnd: HWND) {
    let (height, suspended) = {
        let st = state();
        (st.wanted, st.suspended)
    };
    if height <= 0 || suspended {
        return;
    }
    let mut ok = abm(ABM_NEW, hwnd, |_| {});
    if ok == 0 {
        // Explorer may still hold a dead entry whose HWND value was reused.
        // Removing this handle is harmless when it was never registered and
        // lets the second attempt take over when it was.
        let _ = abm(ABM_REMOVE, hwnd, |_| {});
        ok = abm(ABM_NEW, hwnd, |_| {});
    }
    let registered = ok != 0;
    state().registered = registered;
    crate::config::log_line(format!(
        "appbar: register={} height={height} retry_pending={}",
        usize::from(registered),
        !registered
    ));
    if registered {
        let _ = KillTimer(Some(hwnd), REGISTER_RETRY_TIMER);
        apply(hwnd);
    } else {
        let timer = SetTimer(Some(hwnd), REGISTER_RETRY_TIMER, REGISTER_RETRY_MS, None);
        crate::config::log_line(format!(
            "appbar: Explorer still releasing reservation; retry timer={timer} every {REGISTER_RETRY_MS}ms"
        ));
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, _wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_APPBAR {
        // wParam is our own window handle; the notification code lives in lParam.
        if lparam.0 as u32 == ABN_POSCHANGED && state().registered {
            apply(hwnd);
        }
        return LRESULT(0);
    }
    if msg == WM_TIMER && _wparam.0 == REGISTER_RETRY_TIMER {
        if !state().registered {
            register(hwnd);
        }
        return LRESULT(0);
    }
    if msg == WM_APPBAR_SUSPEND {
        let suspended = state().suspended;
        if suspended {
            abm(ABM_REMOVE, hwnd, |_| {});
            state().registered = false;
            let _ = KillTimer(Some(hwnd), REGISTER_RETRY_TIMER);
            crate::config::log_line("appbar: suspended for fullscreen app");
        } else if state().wanted > 0 {
            register(hwnd);
        }
        return LRESULT(0);
    }
    if msg == WM_CLOSE {
        let _ = KillTimer(Some(hwnd), REGISTER_RETRY_TIMER);
        abm(ABM_REMOVE, hwnd, |_| {});
        state().registered = false;
        let _ = DestroyWindow(hwnd);
        return LRESULT(0);
    }
    if msg == WM_DESTROY {
        {
            let mut st = state();
            if st.hwnd == hwnd.0 as isize {
                st.hwnd = 0;
                st.registered = false;
            }
        }
        PostQuitMessage(0);
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, _wparam, lparam)
}

unsafe fn run() {
    let Ok(hinst) = GetModuleHandleW(None) else { return };
    let cls = w!("LumenBarNativeAppBar");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wndproc),
        hInstance: hinst.into(),
        lpszClassName: cls,
        ..Default::default()
    };
    RegisterClassW(&wc);
    let Ok(hwnd) = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        cls,
        cls,
        WS_POPUP,
        0,
        0,
        0,
        0,
        None,
        None,
        Some(hinst.into()),
        None,
    ) else {
        crate::config::log_line("appbar: CreateWindowExW failed");
        return;
    };
    // Publish only if reservation is still wanted; a stop() that landed while we were
    // starting up has already reset `wanted`, so this fresh window is simply torn down.
    let (go, suspended) = {
        let mut st = state();
        if st.wanted > 0 && st.hwnd == 0 {
            st.hwnd = hwnd.0 as isize;
            (true, st.suspended)
        } else {
            (false, false)
        }
    };
    if !go {
        let _ = DestroyWindow(hwnd);
        return;
    }
    if !suspended {
        register(hwnd);
    }
    let mut msg = MSG::default();
    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
}
