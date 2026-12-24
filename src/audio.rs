// Windows Core Audio — master volume, endpoint enumeration and default-device switching.
use windows::core::{GUID, PWSTR};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED, STGM_READ,
};

fn endpoint_for(render: bool) -> Option<IAudioEndpointVolume> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let flow = if render { eRender } else { eCapture };
        let device = enumerator.GetDefaultAudioEndpoint(flow, eConsole).ok()?;
        let vol: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None).ok()?;
        Some(vol)
    }
}

fn endpoint() -> Option<IAudioEndpointVolume> {
    endpoint_for(true)
}

pub fn get() -> Option<(u8, bool)> {
    let v = endpoint()?;
    unsafe {
        let scalar = v.GetMasterVolumeLevelScalar().ok()?;
        let mute = v.GetMute().ok()?;
        Some(((scalar.clamp(0.0, 1.0) * 100.0).round() as u8, mute.as_bool()))
    }
}

pub fn set(level: u8) -> bool {
    let Some(v) = endpoint() else { return false };
    unsafe {
        v.SetMasterVolumeLevelScalar((level.min(100) as f32) / 100.0, std::ptr::null())
            .is_ok()
    }
}

pub fn set_mute(muted: bool) -> bool {
    let Some(v) = endpoint() else { return false };
    unsafe { v.SetMute(muted, std::ptr::null()).is_ok() }
}

/// Mute state of Windows' default capture endpoint (console role).
/// `None` means the machine currently has no active microphone.
pub fn capture_muted() -> Option<bool> {
    let v = endpoint_for(false)?;
    unsafe { v.GetMute().ok().map(|mute| mute.as_bool()) }
}

pub fn set_capture_muted(muted: bool) -> bool {
    let Some(v) = endpoint_for(false) else { return false };
    unsafe { v.SetMute(muted, std::ptr::null()).is_ok() }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

unsafe fn take_pwstr(p: PWSTR) -> String {
    let s = p.to_string().unwrap_or_default();
    if !p.0.is_null() {
        CoTaskMemFree(Some(p.0 as *const core::ffi::c_void));
    }
    s
}

/// Active render (speakers) or capture (microphones) endpoints, default first.
pub fn devices(render: bool) -> Vec<AudioDevice> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let enumerator: IMMDeviceEnumerator =
            match CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) {
                Ok(e) => e,
                Err(_) => return Vec::new(),
            };
        let flow = if render { eRender } else { eCapture };
        let Ok(collection) = enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) else {
            return vec![];
        };
        let default_id = enumerator
            .GetDefaultAudioEndpoint(flow, eConsole)
            .ok()
            .and_then(|d| d.GetId().ok())
            .map(|p| take_pwstr(p));
        let count = collection.GetCount().unwrap_or(0);
        let mut out = Vec::new();
        for i in 0..count {
            let Ok(dev) = collection.Item(i) else { continue };
            let id = dev.GetId().ok().map(|p| take_pwstr(p)).unwrap_or_default();
            let name = match dev.OpenPropertyStore(STGM_READ) {
                Ok(store) => match store.GetValue(&PKEY_Device_FriendlyName) {
                    Ok(prop) => PropVariantToStringAlloc(&prop)
                        .ok()
                        .map(|p| take_pwstr(p))
                        .unwrap_or_default(),
                    Err(_) => String::new(),
                },
                Err(_) => String::new(),
            };
            if id.is_empty() || name.is_empty() {
                continue;
            }
            out.push(AudioDevice {
                is_default: default_id.as_deref() == Some(id.as_str()),
                id,
                name,
            });
        }
        out.sort_by_key(|d| if d.is_default { 0 } else { 1 });
        out
    }
}

// ── default endpoint switching via IPolicyConfig ────────────────────────────────
#[repr(C)]
struct PolicyConfigVtbl {
    query_interface: usize,
    add_ref: usize,
    release: unsafe extern "system" fn(*mut core::ffi::c_void) -> u32,
    get_mix_format: usize,
    get_device_format: usize,
    reset_device_format: usize,
    set_device_format: usize,
    get_processing_period: usize,
    set_processing_period: usize,
    get_share_mode: usize,
    set_share_mode: usize,
    get_property_value: usize,
    set_property_value: usize,
    set_default_endpoint: unsafe extern "system" fn(*mut core::ffi::c_void, *const u16, u32) -> i32,
    set_endpoint_visibility: usize,
}

#[link(name = "ole32")]
unsafe extern "system" {
    #[link_name = "CoCreateInstance"]
    fn raw_cocreateinstance(
        rclsid: *const GUID,
        punkouter: *mut core::ffi::c_void,
        dwclscontext: u32,
        riid: *const GUID,
        ppv: *mut *mut core::ffi::c_void,
    ) -> i32;
}

/// Make the endpoint with this device id the default for console, multimedia and communications.
pub fn set_default(device_id: &str) -> bool {
    if device_id.is_empty() {
        return false;
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let clsid = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
        let iid = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);
        let mut p: *mut core::ffi::c_void = std::ptr::null_mut();
        let hr = raw_cocreateinstance(&clsid, std::ptr::null_mut(), 23, &iid, &mut p);
        if hr < 0 || p.is_null() {
            return false;
        }
        let vtbl = *(p as *mut *const PolicyConfigVtbl);
        let wide: Vec<u16> = device_id.encode_utf16().chain(std::iter::once(0)).collect();
        let mut ok = true;
        for role in 0..3u32 {
            let r = ((*vtbl).set_default_endpoint)(p, wide.as_ptr(), role);
            if r < 0 {
                ok = false;
            }
        }
        let _ = ((*vtbl).release)(p);
        ok
    }
}
