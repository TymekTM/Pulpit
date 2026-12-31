//! Native Voicemeeter remote integration.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    ffi::{c_void, CStr, CString},
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Debug, thiserror::Error)]
pub enum VmError {
    #[error("Voicemeeter remote DLL not found (is Voicemeeter installed?)")]
    Unavailable,
    #[error("DLL symbol missing: {0}")]
    Symbol(&'static str),
    #[error("Voicemeeter call failed: {0} (rc={1})")]
    Call(&'static str, i32),
    #[error("bad payload for {0}: {1}")]
    BadPayload(&'static str, String),
    #[error("not logged in")]
    NotLoggedIn,
    #[error("Voicemeeter is not running")]
    NotRunning,
}
pub type Result<T> = std::result::Result<T, VmError>;
pub const SUPPORTED: bool = cfg!(windows);
pub const GAIN_MIN: f32 = -60.0;
pub const GAIN_MAX: f32 = 12.0;

type S = &'static str;
const MAX_INDEX: i64 = 32;
const BUS_LABELS: [&str; 8] = [
    "0 (A1)", "1 (A2)", "2 (A3)", "3 (A4)", "4 (A5)", "5 (B1)", "6 (B2)", "7 (B3)",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VoicemeeterType {
    Basic,
    Banana,
    Potato,
    Unknown(i32),
}
impl VoicemeeterType {
    pub fn from_raw(code: i32) -> Self {
        match code {
            1 | 4 => Self::Basic,
            2 | 5 => Self::Banana,
            3 | 6 => Self::Potato,
            other => Self::Unknown(other),
        }
    }
    fn info(&self) -> (S, usize, usize) {
        match self {
            Self::Basic => ("Voicemeeter", 3, 2),
            Self::Banana => ("Voicemeeter Banana", 5, 5),
            Self::Potato => ("Voicemeeter Potato", 8, 8),
            Self::Unknown(_) => ("Nieznany", 8, 8),
        }
    }
    pub fn as_str(&self) -> S {
        self.info().0
    }
    pub fn strip_count(&self) -> usize {
        self.info().1
    }
    pub fn bus_count(&self) -> usize {
        self.info().2
    }
}

pub fn format_version(v: i32) -> String {
    format!(
        "{}.{}.{}.{}",
        (v >> 24) & 255,
        (v >> 16) & 255,
        (v >> 8) & 255,
        v & 255
    )
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoicemeeterStatus {
    #[serde(default = "default_true")]
    pub supported: bool,
    pub installed: bool,
    pub dll_path: Option<String>,
    pub logged_in: bool,
    pub vm_type: Option<String>,
    pub version: Option<String>,
    pub strip_count: usize,
    pub bus_count: usize,
    pub dll_override: Option<String>,
}
fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceItem {
    pub value: i64,
    pub label: String,
}

pub fn slider_gain(value: f64) -> f32 {
    let v = value.clamp(0.0, 1.0) as f32;
    (GAIN_MIN + (GAIN_MAX - GAIN_MIN) * v).clamp(GAIN_MIN, GAIN_MAX)
}
pub fn gain_to_slider(gain: f32) -> f64 {
    ((gain.clamp(GAIN_MIN, GAIN_MAX) - GAIN_MIN) / (GAIN_MAX - GAIN_MIN)) as f64
}
pub fn slider_param_range(param: &str) -> (f32, f32) {
    if param.eq_ignore_ascii_case("Comp") || param.eq_ignore_ascii_case("Gate") {
        (0.0, 10.0)
    } else {
        (GAIN_MIN, GAIN_MAX)
    }
}
pub fn slider_value_for_param(param: &str, value: f64) -> f32 {
    let (min, max) = slider_param_range(param);
    let v = value.clamp(0.0, 1.0) as f32;
    (min + (max - min) * v).clamp(min, max)
}
pub fn param_to_slider(param: &str, raw: f32) -> f64 {
    let (min, max) = slider_param_range(param);
    ((raw.clamp(min, max) - min) / (max - min)) as f64
}
fn is_slider_param(param: &str) -> bool {
    param.eq_ignore_ascii_case("Gain")
        || param.eq_ignore_ascii_case("Comp")
        || param.eq_ignore_ascii_case("Gate")
}
fn round3(v: f64) -> f64 {
    (v.clamp(0.0, 1.0) * 1000.0).round() / 1000.0
}

/// Live-state target referenced by a Voicemeeter toggle or slider tile.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct VmTarget {
    pub is_bus: bool,
    pub number: i64,
    pub param: String,
    pub is_slider: bool,
}

impl VmTarget {
    pub fn state_key(&self) -> String {
        vm_key(self.is_bus, self.number, &self.param)
    }
    pub fn param_path(&self) -> String {
        let kind = if self.is_bus { "Bus" } else { "Strip" };
        format!("{kind}[{}].{}", self.number, self.param)
    }
}

/// Wire state channel key (without the `ext.` prefix) for a Strip/Bus parameter.
pub fn vm_key(is_bus: bool, number: i64, param: &str) -> String {
    format!(
        "vm-{}-{number}-{param}",
        if is_bus { "bus" } else { "strip" }
    )
}

fn json_i64(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

/// Extract a live-state target from a button's `kind` and JSON `command`.
pub fn parse_vm_target(kind: &str, command: Option<&str>) -> Option<VmTarget> {
    let (is_slider, is_bus) = match kind {
        "vm-toggle-strip" => (false, false),
        "vm-toggle-bus" => (false, true),
        "vm-slider-strip" => (true, false),
        "vm-slider-bus" => (true, true),
        _ => return None,
    };
    let obj = serde_json::from_str::<Value>(command?).ok()?;
    let number = obj.get("number").and_then(json_i64)?;
    let param = obj.get("param").and_then(Value::as_str)?.trim();
    check_target(number, param).ok()?;
    Some(VmTarget {
        is_bus,
        number,
        param: param.into(),
        is_slider,
    })
}

/// Wire state key (without `ext.`) for a Voicemeeter toggle or slider button.
pub fn vm_state_key(kind: &str, command: Option<&str>) -> Option<String> {
    parse_vm_target(kind, command).map(|t| t.state_key())
}

fn is_toggle_param(param: &str) -> bool {
    matches!(
        param,
        "Mono"
            | "Mute"
            | "Solo"
            | "MC"
            | "EQ.on"
            | "Sel"
            | "A1"
            | "A2"
            | "A3"
            | "A4"
            | "A5"
            | "B1"
            | "B2"
            | "B3"
    ) || param.starts_with("mode.")
}

fn vm_state_update(
    is_bus: bool,
    number: i64,
    param: &str,
    force_toggle: bool,
    raw: f32,
) -> Option<(String, Value)> {
    let key = vm_key(is_bus, number, param);
    if is_slider_param(param) {
        Some((key, json!(round3(param_to_slider(param, raw)))))
    } else if force_toggle || is_toggle_param(param) {
        Some((key, json!(if raw.round() != 0.0 { "ON" } else { "OFF" })))
    } else {
        None
    }
}

type NullaryFn = extern "system" fn() -> i32;
type GetFloatFn = extern "system" fn(*const u8, *mut f32) -> i32;
type SetFloatFn = extern "system" fn(*const u8, f32) -> i32;
type SetParamsFn = extern "system" fn(*const u8) -> i32;
type OutI32Fn = extern "system" fn(*mut i32) -> i32;
type GetStrFn = extern "system" fn(*const u8, *mut u8) -> i32;
type RunFn = extern "system" fn(i32) -> i32;

#[allow(non_snake_case)]
mod sys {
    use std::ffi::c_void;
    #[cfg(windows)]
    extern "system" {
        pub fn LoadLibraryA(name: *const u8) -> *mut c_void;
        pub fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
        pub fn FreeLibrary(module: *mut c_void) -> i32;
    }
    #[cfg(not(windows))]
    pub unsafe fn LoadLibraryA(_: *const u8) -> *mut c_void {
        std::ptr::null_mut()
    }
    #[cfg(not(windows))]
    pub unsafe fn GetProcAddress(_: *mut c_void, _: *const u8) -> *mut c_void {
        std::ptr::null_mut()
    }
    #[cfg(not(windows))]
    pub unsafe fn FreeLibrary(_: *mut c_void) -> i32 {
        0
    }
}

macro_rules! define_symbols {
    (req: [ $($rf:ident : $rt:ty = $rn:literal),* $(,)? ], opt: [ $($of:ident : $ot:ty = $on:literal),* $(,)? ]) => {
        struct Symbols { $($rf: $rt,)* $($of: Option<$ot>,)* module: *mut c_void }
        unsafe impl Send for Symbols {}
        unsafe fn load_symbols(path: &CStr) -> Result<Symbols> {
            let module = unsafe { sys::LoadLibraryA(path.as_ptr() as *const u8) };
            if module.is_null() { return Err(VmError::Unavailable); }
            let find = |n: &str| {
                let c = CString::new(n).ok()?;
                let p = unsafe { sys::GetProcAddress(module, c.as_ptr() as *const u8) };
                (!p.is_null()).then_some(p)
            };
            Ok(Symbols {
                $( $rf: unsafe { std::mem::transmute::<*mut c_void, $rt>(find($rn).ok_or(VmError::Symbol($rn))?) }, )*
                $( $of: find($on).map(|p| unsafe { std::mem::transmute::<*mut c_void, $ot>(p) }), )*
                module,
            })
        }
    };
}
define_symbols!(
    req: [
        login: NullaryFn = "VBVMR_Login",
        logout: NullaryFn = "VBVMR_Logout",
        is_parameters_dirty: NullaryFn = "VBVMR_IsParametersDirty",
        get_parameter_float: GetFloatFn = "VBVMR_GetParameterFloat",
        set_parameters: SetParamsFn = "VBVMR_SetParameters",
    ],
    opt: [
        set_parameter_float: SetFloatFn = "VBVMR_SetParameterFloat",
        get_voicemeeter_type: OutI32Fn = "VBVMR_GetVoicemeeterType",
        get_voicemeeter_version: OutI32Fn = "VBVMR_GetVoicemeeterVersion",
        get_parameter_string: GetStrFn = "VBVMR_GetParameterStringA",
        run_voicemeeter: RunFn = "VBVMR_RunVoicemeeter",
    ]
);

pub fn dll_candidates() -> Vec<PathBuf> {
    let base =
        std::env::var("ProgramFiles(x86)").unwrap_or_else(|_| r"C:\Program Files (x86)".into());
    [
        r"VB\Voicemeeter\VoicemeeterRemote64.dll",
        r"VB\Voicemeeter\Potato\VoicemeeterRemote64.dll",
        r"VB\Voicemeeter\Banana\VoicemeeterRemote64.dll",
    ]
    .into_iter()
    .map(|r| PathBuf::from(&base).join(r))
    .collect()
}
pub fn dll_candidates_with_override(custom: Option<&Path>) -> Vec<PathBuf> {
    custom
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .into_iter()
        .chain(dll_candidates())
        .collect()
}

pub struct Remote {
    symbols: Symbols,
    path: PathBuf,
}
fn check_rc(rc: i32, name: S) -> Result<()> {
    if rc < 0 {
        Err(VmError::Call(name, rc))
    } else {
        Ok(())
    }
}
/// `-3` (unknown parameter) and `-5` (structure mismatch) mean the specific target does not
/// exist on the active Voicemeeter edition — not that Voicemeeter itself went away.
fn is_param_error(err: &VmError) -> bool {
    matches!(err, VmError::Call(_, -3 | -5))
}
fn is_connection_error(err: &VmError) -> bool {
    matches!(err, VmError::Call(_, _)) && !is_param_error(err)
}
const INITIAL_SYNC_WAIT_MAX: Duration = Duration::from_millis(150);
const INITIAL_SYNC_POLL_INTERVAL: Duration = Duration::from_millis(5);
const SET_PARAMS_WAIT_MAX: Duration = Duration::from_millis(200);
const SET_PARAMS_POLL_INTERVAL: Duration = Duration::from_millis(2);
const GET_PARAM_WAIT_MAX: Duration = Duration::from_millis(20);
const GET_PARAM_POLL_INTERVAL: Duration = Duration::from_millis(1);
const RECENT_WRITE_TTL: Duration = Duration::from_millis(250);
const POLL_RECONNECT_BACKOFF: Duration = Duration::from_secs(5);

fn wait_while_dirty(
    mut is_dirty: impl FnMut() -> i32,
    max_wait: Duration,
    poll_interval: Duration,
) {
    let deadline = Instant::now() + max_wait;
    while is_dirty() == 1 {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        std::thread::sleep(poll_interval.min(deadline - now));
    }
}

/// Waits for Voicemeeter to apply a just-written parameter update: `VBVMR_SetParameters` is
/// asynchronous (processed on Voicemeeter's ~20 ms tick), so `VBVMR_IsParametersDirty` starts
/// at `0` immediately after the write, flips to `1` once Voicemeeter publishes the updated
/// mirror, and then returns to `0`. Polling until `1` is observed and drained (capped at
/// `max_wait`) avoids both the old fixed 200 ms sleep and returning before the write lands.
fn wait_for_param_sync(
    mut is_dirty: impl FnMut() -> i32,
    max_wait: Duration,
    poll_interval: Duration,
) -> bool {
    let deadline = Instant::now() + max_wait;
    let mut saw_dirty = false;
    loop {
        let rc = is_dirty();
        if rc < 0 {
            return false;
        }
        if rc == 1 {
            saw_dirty = true;
        } else if saw_dirty {
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            return saw_dirty;
        }
        std::thread::sleep(poll_interval.min(deadline - now));
    }
}

/// Waits for a specific float parameter to reflect an asynchronous write in the DLL mirror.
/// Unlike bare dirty-flag polling, verifying the readback prevents an unrelated parameter
/// change from ending the wait early (which caused back-to-back toggles to read stale pre-write
/// state and take two clicks). Returns `Some(actual)` when synced, `None` on timeout/error.
fn wait_for_param_value(
    mut is_dirty: impl FnMut() -> i32,
    mut read_float: impl FnMut() -> Result<f32>,
    expected: f32,
    before: Option<f32>,
    require_exact: bool,
    max_wait: Duration,
    poll_interval: Duration,
) -> Option<f32> {
    let tol = if require_exact {
        0.01
    } else {
        before.map_or(0.05, |b| {
            let delta = (expected - b).abs();
            if delta == 0.0 {
                0.05
            } else {
                (delta * 0.25).clamp(1e-4, 0.05)
            }
        })
    };
    let deadline = Instant::now() + max_wait;
    let mut saw_dirty = false;
    loop {
        let rc = is_dirty();
        if rc < 0 {
            return None;
        }
        if rc == 1 {
            saw_dirty = true;
        }
        if let Ok(actual) = read_float() {
            if (actual - expected).abs() <= tol {
                return Some(actual);
            }
            if !require_exact
                && saw_dirty
                && rc == 0
                && before.is_none_or(|b| (actual - b).abs() > 1e-4)
            {
                return Some(actual);
            }
        }
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        std::thread::sleep(poll_interval.min(deadline - now));
    }
}

fn cstr(field: S, s: &str) -> Result<CString> {
    CString::new(s).map_err(|_| VmError::BadPayload(field, s.into()))
}

impl Remote {
    pub fn open() -> Result<Remote> {
        Self::open_with_override(None)
    }
    pub fn open_with_override(custom: Option<&Path>) -> Result<Remote> {
        let path = dll_candidates_with_override(custom)
            .into_iter()
            .find(|p| p.exists())
            .ok_or(VmError::Unavailable)?;
        let c =
            CString::new(path.to_string_lossy().as_bytes()).map_err(|_| VmError::Unavailable)?;
        Ok(Remote {
            symbols: unsafe { load_symbols(&c) }?,
            path,
        })
    }
    pub fn dll_path(&self) -> &Path {
        &self.path
    }
    /// Logs in to the Voicemeeter Remote DLL.
    /// Returns `Ok(true)` when Voicemeeter is running (`rc == 0` or `-2` already logged in),
    /// `Ok(false)` when the DLL logged in while Voicemeeter is not yet launched (`rc == 1`).
    pub fn login(&self) -> Result<bool> {
        match (self.symbols.login)() {
            0 | -2 => Ok(true),
            1 => Ok(false),
            rc => Err(VmError::Call("VBVMR_Login", rc)),
        }
    }
    pub fn logout(&self) -> Result<()> {
        check_rc((self.symbols.logout)(), "VBVMR_Logout")
    }
    pub fn is_parameters_dirty(&self) -> i32 {
        (self.symbols.is_parameters_dirty)()
    }
    fn out_i32(func: Option<OutI32Fn>, name: S) -> Result<i32> {
        let mut raw = 0;
        check_rc((func.ok_or(VmError::Symbol(name))?)(&mut raw), name)?;
        Ok(raw)
    }
    pub fn get_voicemeeter_type(&self) -> Result<VoicemeeterType> {
        Self::out_i32(
            self.symbols.get_voicemeeter_type,
            "VBVMR_GetVoicemeeterType",
        )
        .map(VoicemeeterType::from_raw)
    }
    pub fn get_voicemeeter_version(&self) -> Result<String> {
        Self::out_i32(
            self.symbols.get_voicemeeter_version,
            "VBVMR_GetVoicemeeterVersion",
        )
        .map(format_version)
    }
    pub fn get_parameter_string(&self, param: &str) -> Result<String> {
        let f = self
            .symbols
            .get_parameter_string
            .ok_or(VmError::Symbol("VBVMR_GetParameterStringA"))?;
        let (cp, mut buf) = (cstr("parameter", param)?, [0u8; 512]);
        check_rc(
            f(cp.as_ptr() as *const u8, buf.as_mut_ptr()),
            "VBVMR_GetParameterStringA",
        )?;
        let nul = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        Ok(String::from_utf8_lossy(&buf[..nul]).trim().into())
    }
    pub fn run_voicemeeter(&self, v_type: i32) -> Result<()> {
        let f = self
            .symbols
            .run_voicemeeter
            .ok_or(VmError::Symbol("VBVMR_RunVoicemeeter"))?;
        check_rc(f(v_type), "VBVMR_RunVoicemeeter")
    }
    fn get_parameter_float_cstr(&self, cp: &CStr) -> Result<f32> {
        let mut v = 0f32;
        let rc = (self.symbols.get_parameter_float)(cp.as_ptr() as *const u8, &mut v);
        check_rc(rc, "VBVMR_GetParameterFloat")?;
        Ok(v)
    }
    /// Reads a parameter from the DLL's current mirror without polling `IsParametersDirty`.
    pub fn get_parameter_float_raw(&self, param: &str) -> Result<f32> {
        let cp = cstr("parameter", param)?;
        self.get_parameter_float_cstr(&cp)
    }
    pub fn get_parameter_float(&self, param: &str) -> Result<f32> {
        let cp = cstr("parameter", param)?;
        wait_while_dirty(
            || (self.symbols.is_parameters_dirty)(),
            GET_PARAM_WAIT_MAX,
            GET_PARAM_POLL_INTERVAL,
        );
        self.get_parameter_float_cstr(&cp)
    }
    pub fn set_parameter_float_nowait(&self, param: &str, value: f32) -> Result<()> {
        if let Some(f) = self.symbols.set_parameter_float {
            let cp = cstr("parameter", param)?;
            return check_rc(
                f(cp.as_ptr() as *const u8, value),
                "VBVMR_SetParameterFloat",
            );
        }
        self.set_parameters_nowait(&param_text(param, value))
    }
    pub fn set_parameter_float(
        &self,
        param: &str,
        value: f32,
        before: Option<f32>,
        require_exact: bool,
    ) -> Result<Option<f32>> {
        let cp = cstr("parameter", param)?;
        wait_while_dirty(
            || (self.symbols.is_parameters_dirty)(),
            GET_PARAM_WAIT_MAX,
            GET_PARAM_POLL_INTERVAL,
        );
        self.set_parameter_float_nowait(param, value)?;
        Ok(wait_for_param_value(
            || (self.symbols.is_parameters_dirty)(),
            || self.get_parameter_float_cstr(&cp),
            value,
            before,
            require_exact,
            SET_PARAMS_WAIT_MAX,
            SET_PARAMS_POLL_INTERVAL,
        ))
    }
    pub fn set_parameters(&self, text: &str) -> Result<()> {
        // Clear any pending dirty flag from earlier unrelated changes so we observe the
        // `0 -> 1 -> 0` transition caused by this write.
        wait_while_dirty(
            || (self.symbols.is_parameters_dirty)(),
            GET_PARAM_WAIT_MAX,
            GET_PARAM_POLL_INTERVAL,
        );
        self.set_parameters_nowait(text)?;
        wait_for_param_sync(
            || (self.symbols.is_parameters_dirty)(),
            SET_PARAMS_WAIT_MAX,
            SET_PARAMS_POLL_INTERVAL,
        );
        Ok(())
    }
    pub fn set_parameters_nowait(&self, text: &str) -> Result<()> {
        let c = cstr("parameters", text)?;
        check_rc(
            (self.symbols.set_parameters)(c.as_ptr() as *const u8),
            "VBVMR_SetParameters",
        )
    }
}
impl Drop for Remote {
    fn drop(&mut self) {
        if !self.symbols.module.is_null() {
            unsafe { sys::FreeLibrary(self.symbols.module) };
        }
    }
}

fn read_with_recent(
    recent: &mut HashMap<String, (f32, Instant)>,
    idx: &str,
    read_raw: impl FnOnce() -> Result<f32>,
) -> Result<f32> {
    let raw = read_raw()?;
    if let Some(&(expected, at)) = recent.get(idx) {
        if at.elapsed() < RECENT_WRITE_TTL {
            if (raw - expected).abs() <= 0.05 {
                recent.remove(idx);
                return Ok(raw);
            }
            return Ok(expected);
        }
        recent.remove(idx);
    }
    Ok(raw)
}

#[derive(Default)]
pub struct VoicemeeterState {
    remote: Option<Remote>,
    logged_in: bool,
    vm_running: bool,
    initial_synced: bool,
    needs_refresh: bool,
    override_path: Option<PathBuf>,
    recent_writes: HashMap<String, (f32, Instant)>,
    last_poll_connect_attempt: Option<Instant>,
}

impl Drop for VoicemeeterState {
    fn drop(&mut self) {
        self.drop_session();
    }
}

impl VoicemeeterState {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn with_override(override_path: Option<PathBuf>) -> Self {
        let mut s = Self::default();
        s.override_path = override_path;
        s
    }
    pub fn get_override_path(&self) -> Option<&Path> {
        self.override_path.as_deref()
    }
    pub fn set_override_path(&mut self, path: Option<PathBuf>) {
        if self.override_path != path {
            self.override_path = path;
            self.drop_session();
        }
    }
    pub fn drop_session(&mut self) {
        if let Some(r) = self.remote.take() {
            if self.logged_in {
                let _ = r.logout();
            }
        }
        self.logged_in = false;
        self.vm_running = false;
        self.initial_synced = false;
        self.needs_refresh = true;
        self.recent_writes.clear();
    }
    pub fn reconnect(&mut self) -> Result<()> {
        self.drop_session();
        self.last_poll_connect_attempt = None;
        self.ensure_connected().map(|_| ())
    }
    fn ensure_logged_in(&mut self) -> Result<&Remote> {
        if self.remote.is_none() {
            self.remote = Some(Remote::open_with_override(self.override_path.as_deref())?);
        }
        let r = self.remote.as_ref().unwrap();
        if !self.logged_in {
            let running = r.login()?;
            self.logged_in = true;
            self.vm_running = running;
            self.initial_synced = false;
            self.needs_refresh = true;
        }
        Ok(self.remote.as_ref().unwrap())
    }
    fn ensure_connected(&mut self) -> Result<&Remote> {
        self.ensure_logged_in()?;
        if !self.vm_running {
            let r = self.remote.as_ref().unwrap();
            if r.get_voicemeeter_type().is_ok() {
                self.vm_running = true;
                self.initial_synced = false;
                self.needs_refresh = true;
            } else {
                return Err(VmError::NotRunning);
            }
        }
        if !self.initial_synced {
            let r = self.remote.as_ref().unwrap();
            // After `VBVMR_Login()` returns 0, the DLL needs one Voicemeeter tick (~20-60 ms)
            // to receive its initial parameter snapshot. Without waiting, the first toggle reads
            // uninitialized 0.0 for an already-muted channel and becomes a no-op on click #1.
            wait_for_param_sync(
                || r.is_parameters_dirty(),
                INITIAL_SYNC_WAIT_MAX,
                INITIAL_SYNC_POLL_INTERVAL,
            );
            self.initial_synced = true;
            self.needs_refresh = true;
        }
        Ok(self.remote.as_ref().unwrap())
    }
    fn with_remote<T>(&mut self, f: impl FnOnce(&Remote) -> Result<T>) -> Result<T> {
        self.ensure_connected()?;
        let res = f(self.remote.as_ref().unwrap());
        if res.as_ref().is_err_and(is_connection_error) {
            self.drop_session();
        }
        res
    }

    pub fn status(&mut self) -> VoicemeeterStatus {
        let dll_override = self
            .override_path
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned());
        let dll_path = dll_candidates_with_override(self.override_path.as_deref())
            .into_iter()
            .find(|p| p.exists())
            .map(|p| p.to_string_lossy().into_owned());
        let mut out = VoicemeeterStatus {
            supported: SUPPORTED,
            installed: dll_path.is_some(),
            dll_path,
            dll_override,
            ..Default::default()
        };
        if out.installed {
            if let Ok((t, ver)) = self.with_remote(|r| {
                Ok((
                    r.get_voicemeeter_type().ok(),
                    r.get_voicemeeter_version().ok(),
                ))
            }) {
                out.logged_in = self.logged_in && self.vm_running;
                out.vm_type = t.map(|x| x.as_str().into());
                out.version = ver;
                out.strip_count = t.map_or(8, |x| x.strip_count());
                out.bus_count = t.map_or(8, |x| x.bus_count());
            }
        }
        out
    }

    pub fn devices(&mut self) -> (Vec<DeviceItem>, Vec<DeviceItem>) {
        if !self.logged_in || !self.vm_running || self.remote.is_none() {
            return Default::default();
        }
        self.with_remote(|r| {
            let t = r.get_voicemeeter_type()?;
            let build = |pre: &str, n: usize, bus: bool| -> Vec<DeviceItem> {
                (0..n as i64)
                    .map(|i| {
                        let s = r
                            .get_parameter_string(&format!("{pre}[{i}].Label"))
                            .unwrap_or_default();
                        let label = if !s.is_empty() {
                            format!("{i} ({s})")
                        } else if bus {
                            BUS_LABELS.get(i as usize).copied().unwrap_or("").into()
                        } else {
                            i.to_string()
                        };
                        DeviceItem { value: i, label }
                    })
                    .collect()
            };
            Ok((
                build("Strip", t.strip_count(), false),
                build("Bus", t.bus_count(), true),
            ))
        })
        .unwrap_or_default()
    }

    pub fn run_voicemeeter(&mut self, v_type: Option<i32>) -> Result<()> {
        self.ensure_logged_in()?;
        let res = self
            .remote
            .as_ref()
            .unwrap()
            .run_voicemeeter(v_type.unwrap_or(2));
        if res.as_ref().is_err_and(is_connection_error) {
            self.drop_session();
        }
        res
    }

    /// Executes a Voicemeeter action and returns any immediate live-state update `(key, value)`
    /// for the mutated parameter so tablets and touch mode update without waiting for a poll.
    pub fn execute(&mut self, action: &str, args: &Value) -> Result<Option<(String, Value)>> {
        if action == "vm-restart" {
            self.recent_writes.clear();
            self.needs_refresh = true;
            return self
                .with_remote(|r| r.set_parameters("Command.Restart=1;"))
                .map(|()| None);
        }
        if action == "vm-set-output" {
            self.needs_refresh = true;
            return self.set_output(args).map(|()| None);
        }
        let bad = |f, m: &str| VmError::BadPayload(f, m.into());
        let (base, kind, is_bus) = action
            .strip_suffix("-strip")
            .map(|b| (b, "Strip", false))
            .or_else(|| action.strip_suffix("-bus").map(|b| (b, "Bus", true)))
            .filter(|(b, _, _)| {
                matches!(
                    *b,
                    "vm-set" | "vm-toggle" | "vm-increase" | "vm-decrease" | "vm-slider"
                )
            })
            .ok_or_else(|| bad("action", action))?;
        let obj = args
            .as_object()
            .ok_or_else(|| bad("args", "expected object"))?;
        let num = obj
            .get("number")
            .and_then(json_i64)
            .ok_or_else(|| bad("number", "missing"))?;
        let param = obj
            .get("param")
            .and_then(Value::as_str)
            .ok_or_else(|| bad("param", "missing"))?;
        check_target(num, param)?;
        let idx = format!("{kind}[{num}].{param}");
        let slider_bounds = is_slider_param(param).then(|| slider_param_range(param));

        // Validate payload values before attempting to connect so bad payloads fail fast.
        let parsed_val = match base {
            "vm-set" | "vm-increase" | "vm-decrease" | "vm-slider" => Some(parse_value(obj)?),
            _ => None,
        };

        self.ensure_connected()?;
        // Any execute() call may consume `VBVMR_IsParametersDirty()` (either draining before
        // write or polling after write), so the next background poll must re-read all tracked
        // targets rather than trusting a cleared dirty flag.
        self.needs_refresh = true;
        let res = (|| -> Result<Option<(String, Value)>> {
            let r = self.remote.as_ref().unwrap();
            match base {
                "vm-set" => {
                    let raw_v = parsed_val.unwrap() as f32;
                    let v = match slider_bounds {
                        Some((min, max)) => raw_v.clamp(min, max),
                        None => raw_v,
                    };
                    let before = r.get_parameter_float(&idx).ok();
                    let synced = r.set_parameter_float(&idx, v, before, false)?;
                    if synced.is_some() {
                        self.recent_writes.remove(&idx);
                    } else {
                        self.recent_writes.insert(idx.clone(), (v, Instant::now()));
                    }
                    Ok(vm_state_update(
                        is_bus,
                        num,
                        param,
                        false,
                        synced.unwrap_or(v),
                    ))
                }
                "vm-toggle" => {
                    let cur = read_with_recent(&mut self.recent_writes, &idx, || {
                        r.get_parameter_float(&idx)
                    })?;
                    let target = if cur.round() == 0.0 { 1.0 } else { 0.0 };
                    let synced = r.set_parameter_float(&idx, target, Some(cur), true)?;
                    if synced.is_some() {
                        self.recent_writes.remove(&idx);
                    } else {
                        self.recent_writes
                            .insert(idx.clone(), (target, Instant::now()));
                    }
                    Ok(vm_state_update(
                        is_bus,
                        num,
                        param,
                        true,
                        synced.unwrap_or(target),
                    ))
                }
                "vm-increase" | "vm-decrease" => {
                    let d =
                        parsed_val.unwrap() as f32 * if base == "vm-decrease" { -1.0 } else { 1.0 };
                    let cur = read_with_recent(&mut self.recent_writes, &idx, || {
                        r.get_parameter_float(&idx)
                    })?;
                    let raw_target = cur + d;
                    let target = match slider_bounds {
                        Some((min, max)) => raw_target.clamp(min, max),
                        None => raw_target,
                    };
                    let synced = r.set_parameter_float(&idx, target, Some(cur), false)?;
                    if synced.is_some() {
                        self.recent_writes.remove(&idx);
                    } else {
                        self.recent_writes
                            .insert(idx.clone(), (target, Instant::now()));
                    }
                    Ok(vm_state_update(
                        is_bus,
                        num,
                        param,
                        false,
                        synced.unwrap_or(target),
                    ))
                }
                "vm-slider" => {
                    let slider_v = parsed_val.unwrap().clamp(0.0, 1.0);
                    let raw = slider_value_for_param(param, slider_v);
                    r.set_parameter_float_nowait(&idx, raw)?;
                    self.recent_writes.insert(idx, (raw, Instant::now()));
                    Ok(Some((vm_key(is_bus, num, param), json!(round3(slider_v)))))
                }
                other => Err(bad("action", other)),
            }
        })();
        if res.as_ref().is_err_and(is_connection_error) {
            self.drop_session();
        }
        res
    }

    /// Cheap background poll for Voicemeeter live state: checks `VBVMR_IsParametersDirty()`
    /// and reads only the requested `targets` when Voicemeeter reports a change (or when
    /// `force_read` / `needs_refresh` is true).
    pub fn poll_changes(
        &mut self,
        targets: &[VmTarget],
        force_read: bool,
    ) -> Option<serde_json::Map<String, Value>> {
        if !SUPPORTED {
            return None;
        }
        self.poll_changes_inner(targets, force_read)
    }

    fn poll_changes_inner(
        &mut self,
        targets: &[VmTarget],
        force_read: bool,
    ) -> Option<serde_json::Map<String, Value>> {
        if targets.is_empty() {
            return None;
        }
        let was_connected = self.logged_in && self.vm_running;
        if !was_connected {
            if self
                .last_poll_connect_attempt
                .is_some_and(|at| at.elapsed() < POLL_RECONNECT_BACKOFF)
            {
                return None;
            }
            self.last_poll_connect_attempt = Some(Instant::now());
            if self.ensure_connected().is_err() {
                return None;
            }
        }
        let force = force_read || !was_connected || self.needs_refresh;
        let r = self.remote.as_ref()?;
        let rc = r.is_parameters_dirty();
        if rc < 0 {
            self.vm_running = false;
            self.initial_synced = false;
            self.needs_refresh = true;
            self.last_poll_connect_attempt = Some(Instant::now());
            return None;
        }
        if rc == 0 && !force {
            return None;
        }
        if rc == 1 {
            wait_while_dirty(
                || r.is_parameters_dirty(),
                Duration::from_millis(10),
                GET_PARAM_POLL_INTERVAL,
            );
        }
        let mut out = serde_json::Map::new();
        let mut skipped_recent = false;
        for t in targets {
            let path = t.param_path();
            match r.get_parameter_float_raw(&path) {
                Ok(raw) => {
                    if let Some(&(expected, at)) = self.recent_writes.get(&path) {
                        if at.elapsed() < RECENT_WRITE_TTL && (raw - expected).abs() > 0.05 {
                            skipped_recent = true;
                            continue;
                        }
                        self.recent_writes.remove(&path);
                    }
                    let val = if t.is_slider || is_slider_param(&t.param) {
                        json!(round3(param_to_slider(&t.param, raw)))
                    } else {
                        json!(if raw.round() != 0.0 { "ON" } else { "OFF" })
                    };
                    out.insert(t.state_key(), val);
                }
                Err(ref e) if is_param_error(e) => {
                    // Unsupported strip/bus index or parameter on this Voicemeeter edition
                    // (rc == -3 / -5): skip just this tile so the rest keep syncing.
                }
                Err(ref e) if is_connection_error(e) => {
                    self.vm_running = false;
                    self.initial_synced = false;
                    self.needs_refresh = true;
                    self.last_poll_connect_attempt = Some(Instant::now());
                    return None;
                }
                Err(_) => {}
            }
        }
        // Keep `needs_refresh` armed if any target was skipped by a `recent_writes` TTL so
        // the next poll after expiry reconciles any missed external change or timed-out write.
        self.needs_refresh = skipped_recent;
        (!out.is_empty()).then_some(out)
    }

    pub fn read_strip(&mut self, n: i64, p: &str) -> Result<f32> {
        self.read_param("Strip", n, p)
    }
    pub fn read_bus(&mut self, n: i64, p: &str) -> Result<f32> {
        self.read_param("Bus", n, p)
    }
    fn read_param(&mut self, kind: &str, n: i64, p: &str) -> Result<f32> {
        check_target(n, p)?;
        let idx = format!("{kind}[{n}].{p}");
        self.needs_refresh = true;
        self.with_remote(|r| r.get_parameter_float(&idx))
    }
    fn set_output(&mut self, args: &Value) -> Result<()> {
        let dev = args
            .get("device")
            .and_then(Value::as_str)
            .ok_or_else(|| VmError::BadPayload("device", "missing".into()))?;
        let (kind, name) = dev
            .split_once(": ")
            .ok_or_else(|| VmError::BadPayload("device", dev.into()))?;
        let kind = kind.to_lowercase();
        if !is_plain_token(&kind) || !is_quotable_text(name) {
            return Err(VmError::BadPayload("device", dev.into()));
        }
        self.with_remote(|r| r.set_parameters(&format!("Bus[0].Device.{kind}=\"{name}\";")))
    }
}

pub fn load_dll_override(settings: &Value) -> Option<PathBuf> {
    let vm = settings.get("voicemeeter")?;
    let v = vm.get("dllPath").or_else(|| vm.get("dll_path"))?;
    let s = v.as_str().or_else(|| v.get("value")?.as_str())?.trim();
    (!s.is_empty()).then(|| PathBuf::from(s))
}

pub fn save_dll_override(path: &Path, dll_path: Option<&str>) -> io::Result<()> {
    let bad = |m: String| io::Error::new(ErrorKind::InvalidData, m);
    let raw = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == ErrorKind::NotFound => "{}".into(),
        Err(e) => return Err(e),
    };
    let mut settings: Value =
        serde_json::from_str(&raw).map_err(|e| bad(format!("invalid JSON: {e}")))?;
    let vm = settings
        .as_object_mut()
        .ok_or_else(|| bad("not an object".into()))?
        .entry("voicemeeter")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| bad("voicemeeter not an object".into()))?;
    match dll_path.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => {
            let e = vm.entry("dllPath").or_insert_with(|| {
                json!({"descriptions":"VoicemeeterRemote DLL path override","name":"dllPath","type":"text","value":""})
            });
            if let Some(f) = e.as_object_mut() {
                f.insert("value".into(), json!(s));
            }
        }
        None => {
            vm.remove("dllPath");
            vm.remove("dll_path");
        }
    }
    let out = serde_json::to_string_pretty(&settings).map_err(io::Error::other)?;
    pulpit_db::write_atomic(path, out.as_bytes())
}

fn parse_value(args: &serde_json::Map<String, Value>) -> Result<f64> {
    match args.get("value") {
        Some(Value::Number(n)) => n
            .as_f64()
            .ok_or_else(|| VmError::BadPayload("value", "NaN".into())),
        Some(Value::String(s)) => s
            .trim()
            .parse()
            .map_err(|_| VmError::BadPayload("value", s.clone())),
        _ => Err(VmError::BadPayload("value", "missing".into())),
    }
}
fn param_text(idx: &str, v: f32) -> String {
    if (v - v.round()).abs() < f32::EPSILON {
        format!("{idx}={};", v.round() as i64)
    } else {
        format!("{idx}={v};")
    }
}
fn is_plain_token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_'))
}
fn is_quotable_text(s: &str) -> bool {
    !s.is_empty()
        && !s
            .bytes()
            .any(|b| matches!(b, b'"' | b';') || b.is_ascii_control())
}
fn check_target(n: i64, p: &str) -> Result<()> {
    if !(0..=MAX_INDEX).contains(&n) {
        return Err(VmError::BadPayload(
            "number",
            format!("{n} outside 0..={MAX_INDEX}"),
        ));
    }
    if !is_plain_token(p) {
        return Err(VmError::BadPayload("param", p.into()));
    }
    Ok(())
}

pub fn input_declarations() -> Vec<(S, Option<S>, S, S)> {
    const ITEMS: [(S, S); 12] = [
        ("vm-set-strip", "headphones"),
        ("vm-toggle-strip", "microphone-slash"),
        ("vm-increase-strip", "volume-up"),
        ("vm-decrease-strip", "volume-down"),
        ("vm-set-bus", "headphones"),
        ("vm-toggle-bus", "volume-mute"),
        ("vm-increase-bus", "volume-up"),
        ("vm-decrease-bus", "volume-down"),
        ("vm-slider-strip", "sliders-h"),
        ("vm-slider-bus", "sliders-h"),
        ("vm-restart", "sync"),
        ("vm-set-output", "headphones"),
    ];
    ITEMS
        .into_iter()
        .map(|(v, i)| (v, Some(i), "fas", "#171A21"))
        .collect()
}
pub fn is_vm_action(kind: &str) -> bool {
    kind.starts_with("vm-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_formatting_sliders_and_settings() {
        use VoicemeeterType::*;
        for (raw, want, s, b) in [
            (1, Basic, 3, 2),
            (4, Basic, 3, 2),
            (2, Banana, 5, 5),
            (5, Banana, 5, 5),
            (3, Potato, 8, 8),
            (6, Potato, 8, 8),
            (99, Unknown(99), 8, 8),
        ] {
            let t = VoicemeeterType::from_raw(raw);
            assert_eq!((t, t.strip_count(), t.bus_count()), (want, s, b));
        }
        assert_eq!(format_version((2 << 24) | (6 << 8) | 8), "2.0.6.8");
        assert_eq!(param_text("Strip[5].Gain", 3.0), "Strip[5].Gain=3;");
        assert_eq!(param_text("Bus[0].Gain", -10.5), "Bus[0].Gain=-10.5;");
        for (x, want) in [
            (0.0, GAIN_MIN),
            (1.0, GAIN_MAX),
            (-1.0, GAIN_MIN),
            (2.0, GAIN_MAX),
        ] {
            assert!((slider_gain(x) - want).abs() < f32::EPSILON);
        }
        assert!((gain_to_slider(slider_gain(0.5)) - 0.5).abs() < 1e-6);
        let list = dll_candidates();
        assert!(list.len() >= 3 && list[0].ends_with(r"VB\Voicemeeter\VoicemeeterRemote64.dll"));

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, r#"{"foreign":{"k":{"value":"s"}}}"#).unwrap();
        let read =
            || serde_json::from_str::<Value>(&std::fs::read_to_string(&path).unwrap()).unwrap();
        save_dll_override(&path, Some(r"C:\Custom\Vm64.dll")).unwrap();
        let v = read();
        assert_eq!(v["foreign"]["k"]["value"], "s");
        assert_eq!(
            load_dll_override(&v),
            Some(PathBuf::from(r"C:\Custom\Vm64.dll"))
        );
        save_dll_override(&path, None).unwrap();
        let v2 = read();
        assert_eq!(v2["foreign"]["k"]["value"], "s");
        assert_eq!(load_dll_override(&v2), None);
    }

    #[test]
    fn payload_validation_and_session_drop() {
        let mut vm = VoicemeeterState::new();
        for (a, p, f) in [
            ("vm-explode", Value::Null, "action"),
            ("vm-toggle-x", json!({"param":"Mute","number":0}), "action"),
            ("vm-toggle-strip", json!({"param":"Mute"}), "number"),
            (
                "vm-toggle-strip",
                json!({"param":"Mute","number":-1}),
                "number",
            ),
            (
                "vm-toggle-strip",
                json!({"param":"Mute","number":999}),
                "number",
            ),
            (
                "vm-slider-strip",
                json!({"param":"Gain","number":0}),
                "value",
            ),
            ("vm-set-output", json!({"device":"no-colon"}), "device"),
            ("vm-set-output", json!({"device":"WDM: x\";=;"}), "device"),
            ("vm-set-output", json!({"device":"WD;M: y"}), "device"),
            ("vm-set-output", json!({"device":"WDM: a\nb"}), "device"),
            ("vm-set-output", json!({"device":""}), "device"),
        ] {
            assert!(matches!(vm.execute(a, &p), Err(VmError::BadPayload(x, _)) if x == f));
        }
        for e in ["Mute=0;x", "Mute;", "Mu\"te", "Mu\nte", "", "Mu te"] {
            let p = json!({"param": e, "number": 1});
            assert!(matches!(
                vm.execute("vm-toggle-strip", &p),
                Err(VmError::BadPayload("param", _))
            ));
        }
        assert!(is_plain_token("mode.center") && is_quotable_text("Speakers (Audio)"));
        assert!(!is_plain_token("Ga in") && !is_quotable_text("a; b"));
        for (v, w) in [
            (json!({"value":"1"}), Some(1.0)),
            (json!({"value":2}), Some(2.0)),
            (json!({"value":"x"}), None),
        ] {
            assert_eq!(parse_value(v.as_object().unwrap()).ok(), w);
        }
        if vm.execute("vm-restart", &Value::Null).is_err() {
            assert!(vm.remote.is_none() && !vm.logged_in);
        }
    }

    #[test]
    fn wait_helpers_sync_dirty_transition_and_cap() {
        let mut calls = 0;
        wait_while_dirty(
            || {
                calls += 1;
                i32::from(calls < 4)
            },
            Duration::from_millis(25),
            Duration::from_millis(1),
        );
        assert_eq!(calls, 4);

        // Models Voicemeeter's ~15 ms async apply: dirty stays 0, flips to 1 when applied, then 0.
        let t0 = Instant::now();
        let mut phase = 0;
        wait_for_param_sync(
            || {
                if phase == 0 && t0.elapsed() >= Duration::from_millis(12) {
                    phase = 1;
                    1
                } else if phase == 1 {
                    phase = 2;
                    0
                } else {
                    0
                }
            },
            SET_PARAMS_WAIT_MAX,
            SET_PARAMS_POLL_INTERVAL,
        );
        assert_eq!(phase, 2);
        assert!(t0.elapsed() >= Duration::from_millis(10));
        assert!(t0.elapsed() < Duration::from_millis(100));

        // Negative return code aborts immediately; never-dirty caps at max_wait.
        let mut err_calls = 0;
        wait_for_param_sync(
            || {
                err_calls += 1;
                -1
            },
            SET_PARAMS_WAIT_MAX,
            SET_PARAMS_POLL_INTERVAL,
        );
        assert_eq!(err_calls, 1);

        let t1 = Instant::now();
        wait_for_param_sync(|| 0, Duration::from_millis(15), Duration::from_millis(3));
        assert!(t1.elapsed() >= Duration::from_millis(10));
        assert!(t1.elapsed() < Duration::from_millis(100));
    }

    #[test]
    fn value_verified_sync_ignores_unrelated_dirty_and_recent_writes_prevent_double_click() {
        use std::cell::Cell;

        // An unrelated dirty pulse at 4 ms while Mute is still 0.0 must NOT end the wait;
        // the wait succeeds only when the target value 1.0 actually lands at ~15 ms.
        let t0 = Instant::now();
        let pulse = Cell::new(0);
        let got = wait_for_param_value(
            || {
                let ms = t0.elapsed().as_millis();
                if pulse.get() == 0 && ms >= 4 {
                    pulse.set(1);
                    1
                } else if pulse.get() == 1 && ms >= 15 {
                    pulse.set(2);
                    1
                } else {
                    0
                }
            },
            || Ok(if pulse.get() >= 2 { 1.0 } else { 0.0 }),
            1.0,
            Some(0.0),
            true,
            SET_PARAMS_WAIT_MAX,
            SET_PARAMS_POLL_INTERVAL,
        );
        assert_eq!(got, Some(1.0));
        assert!(t0.elapsed() >= Duration::from_millis(13));

        // No-op vm-set (target already matches current value) returns immediately without stalling.
        let t1 = Instant::now();
        let got = wait_for_param_value(
            || 0,
            || Ok(1.0),
            1.0,
            Some(1.0),
            false,
            SET_PARAMS_WAIT_MAX,
            SET_PARAMS_POLL_INTERVAL,
        );
        assert_eq!(got, Some(1.0));
        assert!(t1.elapsed() < Duration::from_millis(20));

        // Non-exact vm-set clamped by Voicemeeter (e.g. Comp=99 -> 10.0) returns clamped value
        // once the dirty 1 -> 0 transition finishes.
        let step = Cell::new(0);
        let got = wait_for_param_value(
            || {
                let next = step.get() + 1;
                step.set(next);
                i32::from(next == 2)
            },
            || Ok(if step.get() >= 2 { 10.0 } else { 2.0 }),
            99.0,
            Some(2.0),
            false,
            SET_PARAMS_WAIT_MAX,
            SET_PARAMS_POLL_INTERVAL,
        );
        assert_eq!(got, Some(10.0));

        // Timeout returns None; recent_writes then protects a rapid follow-up toggle from
        // reading stale pre-write DLL memory.
        let got = wait_for_param_value(
            || 0,
            || Ok(0.0),
            1.0,
            Some(0.0),
            true,
            Duration::from_millis(12),
            Duration::from_millis(2),
        );
        assert_eq!(got, None);

        let mut recent = HashMap::new();
        recent.insert("Strip[0].Mute".into(), (1.0, Instant::now()));
        // DLL still lags at 0.0 -> returns expected 1.0 so the 2nd click toggles back to 0.0.
        assert_eq!(
            read_with_recent(&mut recent, "Strip[0].Mute", || Ok(0.0)).unwrap(),
            1.0
        );
        assert!(recent.contains_key("Strip[0].Mute"));
        // Once DLL catches up to 1.0, the entry is cleared.
        assert_eq!(
            read_with_recent(&mut recent, "Strip[0].Mute", || Ok(1.0)).unwrap(),
            1.0
        );
        assert!(!recent.contains_key("Strip[0].Mute"));
        // Expired entries are ignored and cleaned up.
        recent.insert(
            "Strip[0].Mute".into(),
            (
                1.0,
                Instant::now() - RECENT_WRITE_TTL - Duration::from_millis(5),
            ),
        );
        assert_eq!(
            read_with_recent(&mut recent, "Strip[0].Mute", || Ok(0.0)).unwrap(),
            0.0
        );
        assert!(!recent.contains_key("Strip[0].Mute"));
    }

    #[test]
    fn target_parsing_state_keys_and_live_updates() {
        assert_eq!(
            vm_state_key("vm-toggle-strip", Some(r#"{"number":0,"param":"Mute"}"#)).as_deref(),
            Some("vm-strip-0-Mute")
        );
        assert_eq!(
            vm_state_key("vm-toggle-bus", Some(r#"{"number":"2","param":"EQ.on"}"#)).as_deref(),
            Some("vm-bus-2-EQ.on")
        );
        assert_eq!(
            vm_state_key("vm-slider-strip", Some(r#"{"number":3,"param":"Gain"}"#)).as_deref(),
            Some("vm-strip-3-Gain")
        );
        assert_eq!(
            vm_state_key("vm-slider-bus", Some(r#"{"number":1,"param":"Gain"}"#)).as_deref(),
            Some("vm-bus-1-Gain")
        );
        for (k, c) in [
            ("vm-set-strip", Some(r#"{"number":0,"param":"Mute"}"#)),
            ("vm-toggle-strip", None),
            ("vm-toggle-strip", Some("{}")),
            ("vm-toggle-strip", Some(r#"{"number":-1,"param":"Mute"}"#)),
            (
                "vm-toggle-strip",
                Some(r#"{"number":0,"param":"Bad;Param"}"#),
            ),
        ] {
            assert_eq!(vm_state_key(k, c), None, "{k} {c:?}");
        }
        assert_eq!(
            vm_state_update(false, 0, "Mute", true, 1.0),
            Some(("vm-strip-0-Mute".into(), json!("ON")))
        );
        assert_eq!(
            vm_state_update(true, 1, "Mute", false, 0.0),
            Some(("vm-bus-1-Mute".into(), json!("OFF")))
        );
        assert_eq!(
            vm_state_update(false, 2, "Gain", false, 0.0),
            Some(("vm-strip-2-Gain".into(), json!(0.833)))
        );
        assert_eq!(
            vm_state_update(false, 0, "Comp", false, 0.0),
            Some(("vm-strip-0-Comp".into(), json!(0.0)))
        );
        assert_eq!(
            vm_state_update(false, 0, "Gate", false, 5.0),
            Some(("vm-strip-0-Gate".into(), json!(0.5)))
        );
        assert!((slider_value_for_param("Comp", 0.5) - 5.0).abs() < 1e-6);
        assert_eq!(vm_state_update(false, 0, "Pan_x", false, 0.5), None);
    }

    #[test]
    fn small_increment_does_not_match_pre_write_value() {
        use std::cell::Cell;
        let applied = Cell::new(false);
        let polls = Cell::new(0);
        let got = wait_for_param_value(
            || {
                let n = polls.get() + 1;
                polls.set(n);
                if n == 3 {
                    applied.set(true);
                    1
                } else {
                    0
                }
            },
            || Ok(if applied.get() { 0.02 } else { 0.0 }),
            0.02,
            Some(0.0),
            false,
            SET_PARAMS_WAIT_MAX,
            Duration::from_millis(1),
        );
        assert_eq!(got, Some(0.02));
        assert!(
            polls.get() >= 3,
            "small step +0.02 must wait until applied, not match before=0.0"
        );
    }

    #[test]
    fn mock_dll_unsupported_param_skips_and_consumed_dirty_still_refreshes() {
        use std::sync::Mutex;

        #[derive(Default)]
        struct MockDll {
            login_rc: i32,
            type_rc: i32,
            dirty: i32,
            params: HashMap<String, std::result::Result<f32, i32>>,
            defer_writes: bool,
        }
        static MOCK: Mutex<Option<MockDll>> = Mutex::new(None);
        fn with_mock<R>(f: impl FnOnce(&mut MockDll) -> R) -> R {
            let mut g = MOCK.lock().unwrap_or_else(|p| p.into_inner());
            f(g.get_or_insert_with(MockDll::default))
        }

        extern "system" fn m_login() -> i32 {
            with_mock(|m| m.login_rc)
        }
        extern "system" fn m_logout() -> i32 {
            0
        }
        extern "system" fn m_dirty() -> i32 {
            with_mock(|m| {
                let d = m.dirty;
                if d == 1 {
                    m.dirty = 0;
                }
                d
            })
        }
        extern "system" fn m_get(name: *const u8, out: *mut f32) -> i32 {
            let k = unsafe { CStr::from_ptr(name as *const _) }
                .to_string_lossy()
                .into_owned();
            with_mock(|m| match m.params.get(&k).copied() {
                Some(Ok(v)) => {
                    unsafe { *out = v };
                    0
                }
                Some(Err(rc)) => rc,
                None => -3,
            })
        }
        extern "system" fn m_set_float(name: *const u8, val: f32) -> i32 {
            let k = unsafe { CStr::from_ptr(name as *const _) }
                .to_string_lossy()
                .into_owned();
            with_mock(|m| {
                if !m.defer_writes {
                    m.params.insert(k, Ok(val));
                    m.dirty = 1;
                }
                0
            })
        }
        extern "system" fn m_set_params(_: *const u8) -> i32 {
            0
        }
        extern "system" fn m_type(out: *mut i32) -> i32 {
            with_mock(|m| {
                if m.type_rc == 0 {
                    unsafe { *out = 1 };
                }
                m.type_rc
            })
        }

        fn mock_state() -> VoicemeeterState {
            let mut s = VoicemeeterState::new();
            s.remote = Some(Remote {
                symbols: Symbols {
                    login: m_login,
                    logout: m_logout,
                    is_parameters_dirty: m_dirty,
                    get_parameter_float: m_get,
                    set_parameters: m_set_params,
                    set_parameter_float: Some(m_set_float),
                    get_voicemeeter_type: Some(m_type),
                    get_voicemeeter_version: None,
                    get_parameter_string: None,
                    run_voicemeeter: None,
                    module: std::ptr::null_mut(),
                },
                path: PathBuf::from("mock.dll"),
            });
            s
        }

        let _lock = live_lock();
        with_mock(|m| {
            *m = MockDll {
                login_rc: -2, // already logged in should succeed
                type_rc: 0,
                dirty: 1,
                params: HashMap::from([
                    ("Strip[0].Mute".into(), Ok(1.0)),
                    ("Strip[1].Mute".into(), Ok(0.0)),
                    ("Strip[0].Comp".into(), Ok(0.0)),
                    ("Strip[7].Mute".into(), Err(-3)), // unsupported on Basic/Banana
                ]),
                defer_writes: false,
            };
        });

        let mut vm = mock_state();
        let targets = vec![
            VmTarget {
                is_bus: false,
                number: 0,
                param: "Mute".into(),
                is_slider: false,
            },
            VmTarget {
                is_bus: false,
                number: 1,
                param: "Mute".into(),
                is_slider: false,
            },
            VmTarget {
                is_bus: false,
                number: 0,
                param: "Comp".into(),
                is_slider: true,
            },
            VmTarget {
                is_bus: false,
                number: 7,
                param: "Mute".into(),
                is_slider: false,
            },
        ];

        // Blocker #1: Strip[7] returning -3 skips only Strip[7]; Strip[0]/Strip[1]/Comp succeed
        // and Voicemeeter stays marked running.
        let snap = vm.poll_changes_inner(&targets, true).unwrap();
        assert_eq!(snap.get("vm-strip-0-Mute"), Some(&json!("ON")));
        assert_eq!(snap.get("vm-strip-1-Mute"), Some(&json!("OFF")));
        assert_eq!(snap.get("vm-strip-0-Comp"), Some(&json!(0.0)));
        assert!(!snap.contains_key("vm-strip-7-Mute"));
        assert!(vm.logged_in && vm.vm_running && !vm.needs_refresh);

        // Execute against an unsupported parameter (-3) returns Call(_, -3) without dropping session.
        let err = vm
            .execute("vm-toggle-strip", &json!({"number": 7, "param": "Mute"}))
            .unwrap_err();
        assert!(matches!(err, VmError::Call("VBVMR_GetParameterFloat", -3)));
        assert!(vm.remote.is_some() && vm.logged_in && vm.vm_running);

        // Blocker #4 (case A): external change on Strip[1] happens right before a tap on Strip[0].
        // The tap consumes `dirty == 1`, yet `needs_refresh` forces the next poll to read Strip[1].
        with_mock(|m| {
            m.params.insert("Strip[1].Mute".into(), Ok(1.0));
            m.dirty = 1;
        });
        let upd = vm
            .execute("vm-toggle-strip", &json!({"number": 0, "param": "Mute"}))
            .unwrap();
        assert_eq!(upd, Some(("vm-strip-0-Mute".into(), json!("OFF"))));
        with_mock(|m| assert_eq!(m.dirty, 0));
        let snap = vm.poll_changes_inner(&targets, false).unwrap();
        assert_eq!(snap.get("vm-strip-0-Mute"), Some(&json!("OFF")));
        assert_eq!(snap.get("vm-strip-1-Mute"), Some(&json!("ON")));
        assert!(!vm.needs_refresh);

        // Subsequent clean poll returns None.
        assert!(vm.poll_changes_inner(&targets, false).is_none());

        // Blocker #4 (case C): external change during an active recent_writes TTL keeps
        // `needs_refresh` armed so the poll after TTL expiry reconciles even with dirty == 0.
        vm.recent_writes
            .insert("Strip[0].Mute".into(), (1.0, Instant::now()));
        with_mock(|m| {
            m.params.insert("Strip[0].Mute".into(), Ok(0.0));
            m.dirty = 1;
        });
        let snap = vm.poll_changes_inner(&targets, false).unwrap();
        assert!(!snap.contains_key("vm-strip-0-Mute"));
        assert!(
            vm.needs_refresh,
            "TTL skip must keep needs_refresh armed for post-TTL reconciliation"
        );
        // Age the recent_writes entry past TTL and poll again with dirty == 0 -> reconciles!
        vm.recent_writes.insert(
            "Strip[0].Mute".into(),
            (
                1.0,
                Instant::now() - RECENT_WRITE_TTL - Duration::from_millis(5),
            ),
        );
        let snap = vm.poll_changes_inner(&targets, false).unwrap();
        assert_eq!(snap.get("vm-strip-0-Mute"), Some(&json!("OFF")));
        assert!(!vm.needs_refresh);

        // Real connection loss (-2) DOES mark vm_running = false and return None.
        with_mock(|m| {
            m.params.insert("Strip[0].Mute".into(), Err(-2));
            m.dirty = 1;
        });
        assert!(vm.poll_changes_inner(&targets, false).is_none());
        assert!(!vm.vm_running && vm.needs_refresh);
    }

    fn live_lock() -> std::sync::MutexGuard<'static, ()> {
        static L: std::sync::Mutex<()> = std::sync::Mutex::new(());
        L.lock().unwrap_or_else(|p| p.into_inner())
    }
    #[test]
    #[ignore = "needs live Voicemeeter installation"]
    fn live_query_status_and_labels() {
        let (_g, mut vm) = (live_lock(), VoicemeeterState::new());
        println!("status={:?} devices={:?}", vm.status(), vm.devices());
    }
    #[test]
    #[ignore = "reads the live Voicemeeter state"]
    fn live_get_strip2_a1() {
        let _g = live_lock();
        let v = VoicemeeterState::new().read_strip(2, "A1").unwrap();
        assert!(v == 0.0 || v == 1.0);
    }
    #[test]
    #[ignore = "flips live audio routing twice"]
    fn live_toggle_probe() {
        let (_g, mut vm) = (live_lock(), VoicemeeterState::new());
        let (init, a) = (
            vm.read_strip(2, "A1").unwrap(),
            json!({"param":"A1","number":2}),
        );
        vm.execute("vm-toggle-strip", &a).unwrap();
        assert_ne!(init, vm.read_strip(2, "A1").unwrap());
        vm.execute("vm-toggle-strip", &a).unwrap();
        assert_eq!(init, vm.read_strip(2, "A1").unwrap());
    }
    #[test]
    #[ignore = "fires Command.Restart on the live audio engine"]
    fn live_restart() {
        let _g = live_lock();
        VoicemeeterState::new()
            .execute("vm-restart", &Value::Null)
            .unwrap();
    }
    #[test]
    #[ignore = "moves the live A3 bus fader twice"]
    fn live_slider_bus_a3() {
        let (_g, mut vm) = (live_lock(), VoicemeeterState::new());
        let init = vm.read_bus(2, "Gain").unwrap();
        vm.execute(
            "vm-slider-bus",
            &json!({"param":"Gain","number":2,"value":0.5}),
        )
        .unwrap();
        assert!((vm.read_bus(2, "Gain").unwrap() - slider_gain(0.5)).abs() < 0.2);
        vm.execute(
            "vm-set-bus",
            &json!({"param":"Gain","number":2,"value":init}),
        )
        .unwrap();
    }
}
