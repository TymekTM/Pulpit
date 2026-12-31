//! Native Voicemeeter remote integration.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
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
    #[error("Voicemeeter call failed: {0}")]
    Call(&'static str),
    #[error("bad payload for {0}: {1}")]
    BadPayload(&'static str, String),
    #[error("not logged in")]
    NotLoggedIn,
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

type NullaryFn = extern "system" fn() -> i32;
type GetFloatFn = extern "system" fn(*const u8, *mut f32) -> i32;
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
        Err(VmError::Call(name))
    } else {
        Ok(())
    }
}
const SET_PARAMS_WAIT_MAX: Duration = Duration::from_millis(200);
const SET_PARAMS_POLL_INTERVAL: Duration = Duration::from_millis(2);
const GET_PARAM_WAIT_MAX: Duration = Duration::from_millis(20);
const GET_PARAM_POLL_INTERVAL: Duration = Duration::from_millis(1);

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
) {
    let deadline = Instant::now() + max_wait;
    let mut saw_dirty = false;
    loop {
        let rc = is_dirty();
        if rc < 0 {
            break;
        }
        if rc == 1 {
            saw_dirty = true;
        } else if saw_dirty {
            break;
        }
        let now = Instant::now();
        if now >= deadline {
            break;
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
    pub fn login(&self) -> Result<()> {
        check_rc((self.symbols.login)(), "VBVMR_Login")
    }
    pub fn logout(&self) -> Result<()> {
        check_rc((self.symbols.logout)(), "VBVMR_Logout")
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
    pub fn get_parameter_float(&self, param: &str) -> Result<f32> {
        let cp = cstr("parameter", param)?;
        wait_while_dirty(
            || (self.symbols.is_parameters_dirty)(),
            GET_PARAM_WAIT_MAX,
            GET_PARAM_POLL_INTERVAL,
        );
        let mut v = 0f32;
        let rc = (self.symbols.get_parameter_float)(cp.as_ptr() as *const u8, &mut v);
        check_rc(rc, "VBVMR_GetParameterFloat")?;
        Ok(v)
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

#[derive(Default)]
pub struct VoicemeeterState {
    remote: Option<Remote>,
    logged_in: bool,
    override_path: Option<PathBuf>,
}

impl VoicemeeterState {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn with_override(override_path: Option<PathBuf>) -> Self {
        Self {
            override_path,
            ..Self::default()
        }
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
    }
    pub fn reconnect(&mut self) -> Result<()> {
        self.drop_session();
        self.ensure_connected().map(|_| ())
    }
    fn ensure_connected(&mut self) -> Result<&Remote> {
        if self.remote.is_none() {
            self.remote = Some(Remote::open_with_override(self.override_path.as_deref())?);
        }
        let r = self.remote.as_ref().unwrap();
        if !self.logged_in {
            r.login()?;
            self.logged_in = true;
        }
        Ok(self.remote.as_ref().unwrap())
    }
    fn with_remote<T>(&mut self, f: impl FnOnce(&Remote) -> Result<T>) -> Result<T> {
        self.ensure_connected()?;
        f(self.remote.as_ref().unwrap()).inspect_err(|_| {
            (self.logged_in, self.remote) = (false, None);
        })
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
                out.logged_in = self.logged_in;
                out.vm_type = t.map(|x| x.as_str().into());
                out.version = ver;
                out.strip_count = t.map_or(8, |x| x.strip_count());
                out.bus_count = t.map_or(8, |x| x.bus_count());
            }
        }
        out
    }

    pub fn devices(&mut self) -> (Vec<DeviceItem>, Vec<DeviceItem>) {
        if !self.logged_in || self.remote.is_none() {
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
        self.with_remote(|r| r.run_voicemeeter(v_type.unwrap_or(2)))
    }

    pub fn execute(&mut self, action: &str, args: &Value) -> Result<()> {
        if action == "vm-restart" {
            return self.with_remote(|r| r.set_parameters("Command.Restart=1;"));
        }
        if action == "vm-set-output" {
            return self.set_output(args);
        }
        let bad = |f, m: &str| VmError::BadPayload(f, m.into());
        let (base, kind) = action
            .strip_suffix("-strip")
            .map(|b| (b, "Strip"))
            .or_else(|| action.strip_suffix("-bus").map(|b| (b, "Bus")))
            .filter(|(b, _)| {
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
            .and_then(Value::as_i64)
            .ok_or_else(|| bad("number", "missing"))?;
        let param = obj
            .get("param")
            .and_then(Value::as_str)
            .ok_or_else(|| bad("param", "missing"))?;
        check_target(num, param)?;
        let idx = format!("{kind}[{num}].{param}");
        match base {
            "vm-set" => {
                let v = parse_value(obj)? as f32;
                self.with_remote(|r| r.set_parameters(&param_text(&idx, v)))
            }
            "vm-toggle" => self.with_remote(|r| {
                let t = if r.get_parameter_float(&idx)?.round() == 0.0 {
                    1.0
                } else {
                    0.0
                };
                r.set_parameters(&param_text(&idx, t))
            }),
            "vm-increase" | "vm-decrease" => {
                let d = parse_value(obj)? as f32 * if base == "vm-decrease" { -1.0 } else { 1.0 };
                self.with_remote(|r| {
                    r.set_parameters(&param_text(&idx, r.get_parameter_float(&idx)? + d))
                })
            }
            "vm-slider" => {
                let g = slider_gain(parse_value(obj)?);
                self.with_remote(|r| r.set_parameters_nowait(&param_text(&idx, g)))
            }
            other => Err(bad("action", other)),
        }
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
