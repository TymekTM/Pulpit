//! Boa-backed JS runtime for one extension package.

use std::path::Path;
use std::time::{Duration, Instant};

use boa_engine::{Context, JsResult, JsString, JsValue, NativeFunction, Source};
use serde_json::{json, Value};
use thiserror::Error;

#[derive(Error, Debug)]
pub enum HostError {
    #[error("js error: {0}")]
    Js(String),
    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, HostError>;

#[derive(Debug, Clone)]
pub enum HostEvent {
    SetValue(Value),
    IntervalStart(u64, u64),
    IntervalClear(u64),
    Log(String, String),
}

struct Timer {
    id: u64,
    ms: u64,
    due: Instant,
    once: bool,
}

const ONE_SHOT_ROUNDS: usize = 64;

pub struct ExtRuntime {
    context: Context,
    pub package: String,
    pub name: String,
    pub actions: Vec<String>,
    pub inputs: Vec<Value>,
    intervals: Vec<Timer>,
    pinned: bool,
    executed: bool,
}

impl ExtRuntime {
    pub fn load(root: &Path, package: &str, configs: &Value) -> Result<Self> {
        let mut context = Context::default();
        register_natives(&mut context);
        let prelude = include_str!("prelude.js")
            .replace("__EXT_ROOT__", &escape_js(&root.to_string_lossy()))
            .replace("__EXT_PACKAGE__", &escape_js(package));
        run(&mut context, &prelude)?;

        let setup = format!(
            "(function(){{try{{__require_entry();}}catch(e){{return{{error:String(e&&e.message||e)+(e&&e.stack?'\\n'+e.stack:'')}};}}var i=__ext_instance;return{{name:String(i.name||{}),inputs:i.inputs||[]}};}})()",
            escape_js(package)
        );
        let info = run(&mut context, &setup)?
            .to_json(&mut context)
            .map_err(|e| HostError::Js(e.to_string()))?
            .unwrap_or(Value::Null);
        if let Some(err) = info.get("error").and_then(Value::as_str) {
            return Err(HostError::Other(err.into()));
        }
        let name = info
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(package)
            .to_string();
        let inputs = info
            .get("inputs")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let actions = inputs
            .iter()
            .filter_map(|i| i.get("value").and_then(Value::as_str).map(str::to_string))
            .collect();

        let cfg = serde_json::to_string(configs).unwrap_or_else(|_| "{}".into());
        run(
            &mut context,
            &format!("__ext_instance.configs = JSON.parse({});", escape_js(&cfg)),
        )?;

        let mut rt = Self {
            context,
            package: package.into(),
            name,
            actions,
            inputs,
            intervals: Vec::new(),
            pinned: false,
            executed: false,
        };
        run(
            &mut rt.context,
            "if (typeof __ext_instance.initExtension === 'function') __ext_instance.initExtension();",
        )?;
        rt.drain();
        rt.refresh_pin();
        Ok(rt)
    }

    pub fn execute(&mut self, action: &str, args: &Value) -> Result<Vec<HostEvent>> {
        let args_json = serde_json::to_string(args).unwrap_or_else(|_| "null".into());
        let code = format!(
            "__ext_instance.execute({}, JSON.parse({} || 'null'));",
            escape_js(action),
            escape_js(&args_json)
        );
        self.executed = true;
        run(&mut self.context, &code)?;
        Ok(self.drain())
    }

    pub fn tick(&mut self, id: u64) -> Vec<HostEvent> {
        if run(&mut self.context, &format!("__run_timer({id});")).is_err() {
            return Vec::new();
        }
        let events = self.drain();
        self.refresh_pin();
        events
    }

    fn eval_json(&mut self, code: &str) -> Option<Value> {
        let s = run(&mut self.context, code)
            .ok()?
            .as_string()?
            .to_std_string_escaped();
        serde_json::from_str(&s).ok()
    }

    pub fn drain(&mut self) -> Vec<HostEvent> {
        let mut events = Vec::new();
        if let Some(Value::Array(list)) = self.eval_json("JSON.stringify(__flush_set_values())") {
            events.extend(list.into_iter().map(HostEvent::SetValue));
        }
        if let Some(j) = self.eval_json(
            "JSON.stringify({n: __new_intervals.splice(0), c: __cleared_intervals.splice(0)})",
        ) {
            for iv in j.get("n").and_then(Value::as_array).into_iter().flatten() {
                let id = iv.get("id").and_then(Value::as_u64).unwrap_or(0);
                let ms = iv
                    .get("ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(1000)
                    .max(100);
                let once = iv.get("once").and_then(Value::as_bool).unwrap_or(false);
                self.intervals.retain(|t| t.id != id);
                self.intervals.push(Timer {
                    id,
                    ms,
                    due: Instant::now() + Duration::from_millis(ms),
                    once,
                });
                events.push(HostEvent::IntervalStart(id, ms));
            }
            for id in j.get("c").and_then(Value::as_array).into_iter().flatten() {
                let id = id.as_u64().unwrap_or(0);
                self.intervals.retain(|t| t.id != id);
                events.push(HostEvent::IntervalClear(id));
            }
        }
        events
    }

    pub fn tick_due(&mut self) -> Vec<HostEvent> {
        let now = Instant::now();
        let due: Vec<u64> = self
            .intervals
            .iter()
            .filter(|t| t.due <= now)
            .map(|t| t.id)
            .collect();
        let mut events = Vec::new();
        for id in due {
            tracing::debug!(package = %self.package, timer = id, intervals = self.intervals.len(), "timer tick");
            events.extend(self.tick(id));
            if let Some(t) = self.intervals.iter_mut().find(|t| t.id == id) {
                t.due = Instant::now() + Duration::from_millis(t.ms);
            }
        }
        events
    }

    pub fn tick_granularity(&self) -> Duration {
        let min = self.intervals.iter().map(|t| t.ms).min().unwrap_or(1000);
        Duration::from_millis(min.clamp(100, 60_000))
    }
    pub fn has_timers(&self) -> bool {
        !self.intervals.is_empty()
    }
    pub fn next_due_in(&self) -> Option<Duration> {
        let now = Instant::now();
        self.intervals
            .iter()
            .map(|t| t.due.saturating_duration_since(now))
            .min()
            .map(|d| d.max(Duration::from_millis(1)))
    }
    pub fn has_real_intervals(&self) -> bool {
        self.intervals.iter().any(|t| !t.once)
    }
    pub fn pinned(&self) -> bool {
        self.pinned
    }

    fn refresh_pin(&mut self) {
        if !self.executed && !self.pinned {
            if let Ok(v) = run(&mut self.context, "__keep_resident") {
                self.pinned = v.as_boolean().unwrap_or(false);
            }
        }
    }

    pub fn run_pending_one_shots(&mut self) -> Vec<HostEvent> {
        let mut events = Vec::new();
        for _ in 0..ONE_SHOT_ROUNDS {
            let mut batch: Vec<(u64, u64)> = self
                .intervals
                .iter()
                .filter(|t| t.once)
                .map(|t| (t.ms, t.id))
                .collect();
            if batch.is_empty() {
                break;
            }
            batch.sort_unstable();
            for (_, id) in batch {
                events.extend(self.tick(id));
                self.intervals.retain(|t| t.id != id);
            }
        }
        events
    }
}

fn run(context: &mut Context, code: &str) -> Result<JsValue> {
    let val = context
        .eval(Source::from_bytes(code))
        .map_err(|e| HostError::Js(e.to_string()))?;
    let _ = context.run_jobs();
    Ok(val)
}

fn escape_js(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

fn arg_str(args: &[JsValue], idx: usize) -> String {
    args.get(idx)
        .and_then(JsValue::as_string)
        .map(|s| s.to_std_string_escaped())
        .unwrap_or_default()
}

fn js_str(s: impl Into<JsString>) -> JsResult<JsValue> {
    Ok(JsValue::from(s.into()))
}

#[cfg(windows)]
fn shell_command(cmd: &str) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    let mut c = std::process::Command::new("cmd");
    c.args(["/C", cmd]).creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    c
}

#[cfg(not(windows))]
fn shell_command(cmd: &str) -> std::process::Command {
    let mut c = std::process::Command::new("sh");
    c.args(["-c", cmd]);
    c
}

fn run_shell_json(cmd: &str, with_code: bool) -> Value {
    match shell_command(cmd).output() {
        Ok(o) => {
            let (so, se) = (
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr),
            );
            if with_code {
                json!({ "stdout": so, "stderr": se, "code": o.status.code().unwrap_or(0), "error": Value::Null })
            } else {
                let err = (!o.status.success()).then(|| format!("exit code {}", o.status));
                json!({ "stdout": so, "stderr": se, "error": err })
            }
        }
        Err(e) if with_code => {
            json!({ "stdout": "", "stderr": "", "code": -1, "error": e.to_string() })
        }
        Err(e) => json!({ "stdout": "", "stderr": "", "error": e.to_string() }),
    }
}

fn encode_base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = ((c[0] as u32) << 16)
            | ((*c.get(1).unwrap_or(&0) as u32) << 8)
            | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

fn do_http(spec: &Value) -> std::result::Result<(u16, String), String> {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    let agent = AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(60)))
            .build()
            .new_agent()
    });
    let url = spec.get("url").and_then(Value::as_str).unwrap_or_default();
    let method = spec
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("GET")
        .to_uppercase();
    let body = spec.get("body").and_then(Value::as_str).map(str::as_bytes);
    let headers: Vec<(&str, &str)> = spec
        .get("headers")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| Some((k.as_str(), v.as_str()?)))
                .collect()
        })
        .unwrap_or_default();
    let timeout = Duration::from_millis(
        spec.get("timeout_ms")
            .and_then(Value::as_u64)
            .unwrap_or(15_000)
            .min(60_000),
    );
    let has_ct = headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("content-type"));

    fn prep<B>(
        mut b: ureq::RequestBuilder<B>,
        hdrs: &[(&str, &str)],
        t: Duration,
    ) -> ureq::RequestBuilder<B> {
        b = b.config().timeout_global(Some(t)).build();
        for &(k, v) in hdrs {
            b = b.header(k, v);
        }
        b
    }
    macro_rules! send_body {
        ($req:expr) => {{
            let mut r = prep($req, &headers, timeout);
            if !has_ct {
                r = r.content_type("application/json");
            }
            r.send(body.unwrap_or(&[]))
        }};
    }
    let resp = match method.as_str() {
        "POST" => send_body!(agent.post(url)),
        "PUT" => send_body!(agent.put(url)),
        "DELETE" => prep(agent.delete(url), &headers, timeout).call(),
        _ => prep(agent.get(url), &headers, timeout).call(),
    }
    .map_err(|e| e.to_string())?;
    let status = resp.status().as_u16();
    let text = resp
        .into_body()
        .read_to_string()
        .map_err(|e| e.to_string())?;
    Ok((status, text))
}

#[cfg(windows)]
fn system_cpu_times() -> (u64, u64, u64) {
    #[repr(C)]
    #[derive(Default)]
    struct Ft {
        low: u32,
        high: u32,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemTimes(i: *mut Ft, k: *mut Ft, u: *mut Ft) -> i32;
    }
    let (mut i, mut k, mut u) = (Ft::default(), Ft::default(), Ft::default());
    if unsafe { GetSystemTimes(&mut i, &mut k, &mut u) } == 0 {
        return (0, 0, 0);
    }
    let raw = |f: Ft| ((f.high as u64) << 32) | f.low as u64;
    (raw(i), raw(k), raw(u))
}
#[cfg(not(windows))]
fn system_cpu_times() -> (u64, u64, u64) {
    (0, 0, 0)
}

#[cfg(windows)]
fn system_mem_info() -> (u64, u64) {
    #[repr(C)]
    #[derive(Default)]
    struct Mem {
        length: u32,
        load: u32,
        total_phys: u64,
        avail_phys: u64,
        _rest: [u64; 5],
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalMemoryStatusEx(buf: *mut Mem) -> i32;
    }
    let mut b = Mem {
        length: std::mem::size_of::<Mem>() as u32,
        ..Default::default()
    };
    debug_assert_eq!(b.length, 64);
    if unsafe { GlobalMemoryStatusEx(&mut b) } == 0 {
        (0, 0)
    } else {
        (b.total_phys, b.avail_phys)
    }
}
#[cfg(not(windows))]
fn system_mem_info() -> (u64, u64) {
    (0, 0)
}

macro_rules! register_natives_table {
    ($ctx:expr, $( $js_name:literal => |$args:ident, $c:ident| $body:expr ),* $(,)?) => {
        $(
            let _ = $ctx.register_global_callable(
                JsString::from($js_name),
                1,
                NativeFunction::from_fn_ptr(|_: &JsValue, $args: &[JsValue], $c: &mut Context| -> JsResult<JsValue> {
                    $body
                }),
            );
        )*
    };
}

fn register_natives(context: &mut Context) {
    register_natives_table!(context,
        "__host_read_file" => |a, _c| {
            let p = arg_str(a, 0);
            match std::fs::read_to_string(&p) {
                Ok(t) => js_str(t),
                Err(_) => Ok(JsValue::null()),
            }
        },
        "__host_read_file_base64" => |a, _c| match std::fs::read(arg_str(a, 0)) {
            Ok(b) => js_str(encode_base64(&b)),
            Err(_) => Ok(JsValue::null()),
        },
        "__host_file_exists" => |a, _c| Ok(JsValue::from(Path::new(&arg_str(a, 0)).exists())),
        "__host_list_dir" => |a, c| match std::fs::read_dir(arg_str(a, 0)) {
            Ok(es) => {
                let ns: Vec<Value> = es
                    .filter_map(|e| Some(Value::String(e.ok()?.file_name().to_string_lossy().into_owned())))
                    .collect();
                JsValue::from_json(&Value::Array(ns), c)
            }
            Err(_) => Ok(JsValue::null()),
        },
        "__host_write_file" => |a, _c| Ok(JsValue::from(std::fs::write(arg_str(a, 0), arg_str(a, 1)).is_ok())),
        "__host_shell_exec" => |a, c| JsValue::from_json(&run_shell_json(&arg_str(a, 0), false), c),
        "__host_spawn_capture" => |a, c| JsValue::from_json(&run_shell_json(&arg_str(a, 0), true), c),
        "__host_spawn" => |a, _c| {
            let cmd = arg_str(a, 0);
            let res = shell_command(&cmd).spawn();
            if let Err(e) = &res { tracing::warn!(command = %cmd, err = %e, "extension spawn failed"); }
            Ok(JsValue::from(res.is_ok()))
        },
        "__host_open" => |a, _c| {
            let target = arg_str(a, 0);
            let res = open::that(&target);
            if let Err(e) = &res { tracing::warn!(target = %target, err = %e, "extension open failed"); }
            Ok(JsValue::from(res.is_ok()))
        },
        "__host_http" => |a, c| {
            let spec: Value = serde_json::from_str(&arg_str(a, 0)).unwrap_or(Value::Null);
            let v = match do_http(&spec) {
                Ok((status, body)) => json!({ "status": status, "body": body, "error": Value::Null }),
                Err(e) => json!({ "status": 0, "body": "", "error": e }),
            };
            JsValue::from_json(&v, c)
        },
        "__host_dialog_error" => |a, _c| {
            tracing::warn!(title = %arg_str(a, 0), msg = %arg_str(a, 1), "extension dialog");
            Ok(JsValue::undefined())
        },
        "__host_log" => |a, _c| {
            let (lvl, msg) = (arg_str(a, 0), arg_str(a, 1));
            match lvl.as_str() {
                "warn" => tracing::warn!(target: "pulpit_ext", "{msg}"),
                "error" => tracing::error!(target: "pulpit_ext", "{msg}"),
                "debug" => tracing::debug!(target: "pulpit_ext", "{msg}"),
                _ => tracing::info!(target: "pulpit_ext", "{msg}"),
            }
            Ok(JsValue::undefined())
        },
        "__host_hostname" => |_a, _c| js_str(std::env::var("COMPUTERNAME").unwrap_or_else(|_| "PC".into())),
        "__host_home_dir" => |_a, _c| js_str(dirs::home_dir().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()),
        "__host_tmp_dir" => |_a, _c| js_str(std::env::temp_dir().to_string_lossy().into_owned()),
        "__host_cpu_times" => |_a, c| {
            let (idle, kernel, user) = system_cpu_times();
            JsValue::from_json(&json!({ "idle": idle, "kernel": kernel, "user": user }), c)
        },
        "__host_cpu_count" => |_a, _c| Ok(JsValue::from(std::thread::available_parallelism().map_or(1, |n| n.get()) as u32)),
        "__host_mem_info" => |_a, c| {
            let (total, free) = system_mem_info();
            JsValue::from_json(&json!({ "total": total, "free": free }), c)
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read as _, Write as _};

    #[test]
    fn fetch_sends_url_and_headers_and_resolves() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let (mut buf, mut chunk) = (Vec::new(), [0u8; 4096]);
            while buf.windows(4).all(|w| w != b"\r\n\r\n") {
                let n = s.read(&mut chunk).unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            let _ = tx.send(String::from_utf8_lossy(&buf).into_owned());
            let _ = s.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
            );
        });

        let mut ctx = Context::default();
        register_natives(&mut ctx);
        let prelude = include_str!("prelude.js")
            .replace("__EXT_ROOT__", &escape_js("."))
            .replace("__EXT_PACKAGE__", &escape_js("test-pkg"));
        run(&mut ctx, &prelude).unwrap();
        let script = format!(
            "globalThis.__t={{}};__fetch('http://{addr}/probe',{{headers:{{'X-Pulpit-Probe':'probe-42'}}}}).then(function(r){{__t.status=r.status;__t.ok=r.ok;return r.text();}}).then(function(b){{__t.body=b;}}).catch(function(e){{__t.error=String(e);}});"
        );
        run(&mut ctx, &script).unwrap();
        let out = run(&mut ctx, "JSON.stringify(__t)")
            .unwrap()
            .as_string()
            .unwrap()
            .to_std_string_escaped();
        let parsed: Value = serde_json::from_str(&out).unwrap();

        let req = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            req.starts_with("GET /probe ")
                && req
                    .to_ascii_lowercase()
                    .contains("x-pulpit-probe: probe-42")
        );
        assert_eq!(
            (&parsed["status"], &parsed["ok"], &parsed["body"]),
            (&json!(200), &json!(true), &json!("hello"))
        );
        assert!(parsed.get("error").is_none());
    }
}
