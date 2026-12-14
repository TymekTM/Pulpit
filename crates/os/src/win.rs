//! Windows [`Speaker`] via WASAPI + `IPolicyConfig`.

use core::ffi::c_void;
use windows::core::{GUID, HRESULT, PCWSTR, PWSTR};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    eMultimedia, eRender, IMMDevice, IMMDeviceCollection, IMMDeviceEnumerator, MMDeviceEnumerator,
    DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED, STGM_READ,
};

use crate::{fail, AudioDevice, OsError, Result, Speaker};

const POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
const IID_IPOLICY_CONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);
const RPC_E_CHANGED_MODE: HRESULT = HRESULT(0x8001_0106u32 as i32);

pub struct WinSpeaker;
impl WinSpeaker {
    pub fn new() -> Self {
        Self
    }
}

pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
pub(crate) unsafe fn take_pwstr(ptr: PWSTR) -> String {
    let mut len = 0;
    while *ptr.0.add(len) != 0 {
        len += 1;
    }
    let s = String::from_utf16_lossy(std::slice::from_raw_parts(ptr.0, len));
    CoTaskMemFree(Some(ptr.0.cast()));
    s
}

fn ensure_com() -> Result<()> {
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if hr.is_err() && hr != RPC_E_CHANGED_MODE {
        return Err(OsError::Failed(format!("CoInitializeEx: {hr}")));
    }
    Ok(())
}
fn enumerator() -> Result<IMMDeviceEnumerator> {
    ensure_com()?;
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
        .map_err(fail("device enumerator"))
}
fn endpoint_id(dev: &IMMDevice) -> Result<String> {
    Ok(unsafe { take_pwstr(dev.GetId().map_err(fail("endpoint id"))?) })
}
fn device_name(dev: &IMMDevice) -> String {
    unsafe { dev.OpenPropertyStore(STGM_READ) }
        .and_then(|s| unsafe { s.GetValue(&PKEY_Device_FriendlyName) })
        .map(|v| v.to_string())
        .unwrap_or_default()
}
fn default_device(e: &IMMDeviceEnumerator) -> Result<IMMDevice> {
    unsafe { e.GetDefaultAudioEndpoint(eRender, eMultimedia) }.map_err(fail("default device"))
}
fn endpoint_volume(dev: &IMMDevice) -> Result<IAudioEndpointVolume> {
    unsafe { dev.Activate(CLSCTX_ALL, None) }.map_err(fail("endpoint volume"))
}
fn default_vol() -> Result<IAudioEndpointVolume> {
    endpoint_volume(&default_device(&enumerator()?)?)
}

/// Raw `IPolicyConfig` vtable: IUnknown (3) + 10 methods + `SetDefaultEndpoint` at slot 13.
#[repr(C)]
struct PolicyConfigVtbl {
    _qi: *mut c_void,
    _add_ref: *mut c_void,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    _pad: [*mut c_void; 10],
    set_default_endpoint: unsafe extern "system" fn(*mut c_void, PCWSTR, i32) -> i32,
    _vis: *mut c_void,
}
struct PolicyConfig {
    raw: *mut c_void,
    vtbl: *const PolicyConfigVtbl,
}
impl Drop for PolicyConfig {
    fn drop(&mut self) {
        unsafe { ((*self.vtbl).release)(self.raw) };
    }
}

#[link(name = "ole32")]
extern "system" {
    #[link_name = "CoCreateInstance"]
    fn raw_co_create_instance(
        c: *const GUID,
        o: *mut c_void,
        x: u32,
        i: *const GUID,
        p: *mut *mut c_void,
    ) -> HRESULT;
}

fn policy_config() -> Result<PolicyConfig> {
    ensure_com()?;
    let mut raw = std::ptr::null_mut();
    let hr = unsafe {
        raw_co_create_instance(
            &POLICY_CONFIG_CLIENT,
            std::ptr::null_mut(),
            CLSCTX_ALL.0,
            &IID_IPOLICY_CONFIG,
            &mut raw,
        )
    };
    if hr.is_err() {
        return Err(OsError::Failed(format!("policy config: {hr}")));
    }
    Ok(PolicyConfig {
        vtbl: unsafe { *(raw as *const *const PolicyConfigVtbl) },
        raw,
    })
}

impl Speaker for WinSpeaker {
    fn volume(&mut self) -> Result<f32> {
        let v =
            unsafe { default_vol()?.GetMasterVolumeLevelScalar() }.map_err(fail("get volume"))?;
        Ok((v * 100.0).clamp(0.0, 100.0))
    }
    fn muted(&mut self) -> Result<bool> {
        Ok(unsafe { default_vol()?.GetMute() }
            .map_err(fail("get mute"))?
            .as_bool())
    }
    fn status(&mut self, want_device: bool) -> Result<(f32, bool, Option<String>)> {
        let dev = default_device(&enumerator()?)?;
        let vol = endpoint_volume(&dev)?;
        let v = unsafe { vol.GetMasterVolumeLevelScalar() }.map_err(fail("get volume"))?;
        let m = unsafe { vol.GetMute() }.map_err(fail("get mute"))?;
        let id = if want_device {
            Some(endpoint_id(&dev)?)
        } else {
            None
        };
        Ok(((v * 100.0).clamp(0.0, 100.0), m.as_bool(), id))
    }
    fn set_volume(&mut self, percent: f32) -> Result<()> {
        let v = percent.clamp(0.0, 100.0) / 100.0;
        unsafe { default_vol()?.SetMasterVolumeLevelScalar(v, std::ptr::null()) }
            .map_err(fail("set volume"))
    }
    fn devices(&mut self) -> Result<Vec<AudioDevice>> {
        let e = enumerator()?;
        let default_id = endpoint_id(&default_device(&e)?)?;
        let col: IMMDeviceCollection =
            unsafe { e.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) }
                .map_err(fail("enum endpoints"))?;
        let count = unsafe { col.GetCount() }.map_err(fail("device count"))?;
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count {
            if let Ok(dev) = unsafe { col.Item(i) } {
                let id = endpoint_id(&dev)?;
                out.push(AudioDevice {
                    is_default: id == default_id,
                    name: device_name(&dev),
                    id,
                });
            }
        }
        Ok(out)
    }
    fn active_device(&mut self) -> Result<String> {
        endpoint_id(&default_device(&enumerator()?)?)
    }
    fn set_active_device(&mut self, id: &str) -> Result<()> {
        let (cfg, w) = (policy_config()?, wide(id));
        let mut err = None;
        for role in 0..3i32 {
            let hr = HRESULT(unsafe {
                ((*cfg.vtbl).set_default_endpoint)(cfg.raw, PCWSTR(w.as_ptr()), role)
            });
            if hr.is_err() && err.is_none() {
                err = Some(hr);
            }
        }
        err.map_or(Ok(()), |hr| {
            Err(OsError::Failed(format!("set default endpoint: {hr}")))
        })
    }
}
