//! Extension manager: scans packages, caches metadata, dispatches actions, retires idle threads.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use tokio::sync::mpsc as tokio_mpsc;
use tracing::warn;

use crate::host::{ExtRuntime, HostError, HostEvent};

const CLASSIFIER: u32 = 1;
const JS_LOAD_TIMEOUT: Duration = Duration::from_secs(30);
pub const LAZY_IDLE_TTL: Duration = Duration::from_secs(60);
pub const IDLE_TICK_FLOOR: Duration = Duration::from_secs(15);

#[derive(Debug, Clone)]
pub enum ExtEvent {
    SetValue(Value),
}

pub enum ExtRequest {
    Execute {
        action: String,
        args: Value,
        reply: mpsc::Sender<Result<Vec<HostEvent>, HostError>>,
    },
    Shutdown,
}

#[derive(Clone)]
struct Env {
    events_tx: tokio_mpsc::UnboundedSender<ExtEvent>,
    active_clients: Arc<AtomicUsize>,
    lazy_idle_ttl: Duration,
}

struct StartingRuntime {
    handle: RuntimeHandle,
    res_rx: mpsc::Receiver<Result<(), HostError>>,
    deadline: Instant,
}

impl StartingRuntime {
    fn wait(self) -> Result<RuntimeHandle, HostError> {
        self.res_rx
            .recv_timeout(self.deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| HostError::Other("extension runtime did not start in time".into()))??;
        Ok(self.handle)
    }
}

impl Env {
    fn forward(&self, ev: HostEvent) {
        match ev {
            HostEvent::SetValue(v) => {
                let _ = self.events_tx.send(ExtEvent::SetValue(v));
            }
            HostEvent::Log(l, m) => match l.as_str() {
                "warn" => warn!(target: "pulpit_ext", "{m}"),
                "error" => tracing::error!(target: "pulpit_ext", "{m}"),
                "debug" => tracing::debug!(target: "pulpit_ext", "{m}"),
                _ => tracing::info!(target: "pulpit_ext", "{m}"),
            },
            _ => {}
        }
    }

    fn start_runtime(
        &self,
        path: &Path,
        pkg: &str,
        cfg: &Value,
        timeout: Duration,
        hold: bool,
    ) -> Result<StartingRuntime, HostError> {
        let ((req_tx, req_rx), (res_tx, res_rx)) = (mpsc::channel(), mpsc::channel());
        let gate = Arc::new(Mutex::new(false));
        let (env, p, c, g) = (self.clone(), pkg.to_string(), cfg.clone(), gate.clone());
        let deadline = Instant::now() + timeout;
        spawn_ext_thread(path, pkg, move |root| {
            let root = match root {
                Ok(root) => root,
                Err(e) => {
                    let _ = res_tx.send(Err(e));
                    return;
                }
            };
            match ExtRuntime::load(&root, &p, &c) {
                Ok(rt) => {
                    if res_tx.send(Ok(())).is_ok() {
                        let pin = rt.pinned();
                        let slot = ExtSlot {
                            root,
                            pkg: p,
                            cfg: c,
                            pinned: pin,
                            live: Some(rt),
                        };
                        runtime_loop(slot, req_rx, env, g, hold);
                    }
                }
                Err(e) => {
                    let _ = res_tx.send(Err(e));
                }
            }
        })?;
        Ok(StartingRuntime {
            handle: RuntimeHandle { tx: req_tx, gate },
            res_rx,
            deadline,
        })
    }

    fn spawn_runtime(
        &self,
        path: &Path,
        pkg: &str,
        cfg: &Value,
        timeout: Duration,
        hold: bool,
    ) -> Result<RuntimeHandle, HostError> {
        self.start_runtime(path, pkg, cfg, timeout, hold)?.wait()
    }

    fn start_probe(&self, path: &Path, pkg: &str, cfg: &Value) -> Result<ProbeRx, HostError> {
        let (res_tx, res_rx) = mpsc::channel();
        let (env, p, c) = (self.clone(), pkg.to_string(), cfg.clone());
        spawn_ext_thread(path, pkg, move |root| {
            let root = match root {
                Ok(root) => root,
                Err(e) => {
                    let _ = res_tx.send(Err(e));
                    return;
                }
            };
            match ExtRuntime::load(&root, &p, &c) {
                Ok(mut rt) => {
                    for ev in rt.drain().into_iter().chain(rt.run_pending_one_shots()) {
                        env.forward(ev);
                    }
                    let resident = rt.has_real_intervals() || rt.pinned();
                    let meta = ProbeMeta {
                        name: rt.name.clone(),
                        actions: rt.actions.clone(),
                        inputs: rt.inputs.clone(),
                        has_timers: resident,
                    };
                    if resident {
                        let (tx, rx) = mpsc::channel();
                        let gate = Arc::new(Mutex::new(false));
                        let h = RuntimeHandle {
                            tx,
                            gate: gate.clone(),
                        };
                        if res_tx.send(Ok((meta, Some(h)))).is_ok() {
                            let pin = rt.pinned();
                            let slot = ExtSlot {
                                root,
                                pkg: p,
                                cfg: c,
                                pinned: pin,
                                live: Some(rt),
                            };
                            runtime_loop(slot, rx, env, gate, false);
                        }
                    } else {
                        let _ = res_tx.send(Ok((meta, None)));
                    }
                }
                Err(e) => {
                    let _ = res_tx.send(Err(e));
                }
            }
        })?;
        Ok(res_rx)
    }
}

#[derive(Clone)]
struct RuntimeHandle {
    tx: mpsc::Sender<ExtRequest>,
    gate: Arc<Mutex<bool>>,
}
impl RuntimeHandle {
    fn send(&self, req: ExtRequest) -> Result<(), ExtRequest> {
        let retired = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        if *retired {
            return Err(req);
        }
        self.tx.send(req).map_err(|e| e.0)
    }
    fn is_retired(&self) -> bool {
        *self.gate.lock().unwrap_or_else(|e| e.into_inner())
    }
}

enum Residence {
    Resident(RuntimeHandle),
    Lazy,
    Failed(String),
}
struct ExtEntry {
    package: String,
    name: String,
    actions: Vec<String>,
    path: PathBuf,
    configs: Value,
    residence: Mutex<Residence>,
}

#[derive(Debug, Clone)]
pub struct ExtInputInfo {
    pub value: String,
    pub icon: Option<String>,
    pub color: Option<String>,
    pub font_icon: Option<String>,
    pub mode: Option<String>,
    pub command: Option<String>,
    pub label: Option<String>,
    pub extension: String,
    pub fields: Vec<ExtFieldInfo>,
}

#[derive(Debug, Clone)]
pub struct ExtFieldInfo {
    pub kind: String,
    pub label: String,
    pub key: String,
    pub items: Vec<(String, String)>,
}

#[derive(Error, Debug)]
pub enum ManagerError {
    #[error("host error: {0}")]
    Host(#[from] HostError),
    #[error("extension thread unreachable: {0}")]
    Thread(String),
}

#[derive(Serialize, Deserialize, Clone)]
struct ProbeMeta {
    name: String,
    actions: Vec<String>,
    inputs: Vec<Value>,
    has_timers: bool,
}

#[derive(Serialize, Deserialize, Clone)]
struct CachedMeta {
    package: String,
    signature: u64,
    #[serde(flatten)]
    meta: ProbeMeta,
    #[serde(default)]
    classifier: u32,
}

type ProbeRx = mpsc::Receiver<Result<(ProbeMeta, Option<RuntimeHandle>), HostError>>;

pub struct ExtManager {
    entries: Vec<ExtEntry>,
    inputs: Vec<ExtInputInfo>,
    env: Env,
    spawn_timeout: Duration,
}

impl ExtManager {
    pub fn load(
        dir: &Path,
        settings: &Value,
        skip: &[String],
    ) -> (Arc<Self>, tokio_mpsc::UnboundedReceiver<ExtEvent>) {
        Self::load_with_spawn_timeout(dir, settings, skip, JS_LOAD_TIMEOUT)
    }

    pub fn load_with_spawn_timeout(
        dir: &Path,
        settings: &Value,
        skip: &[String],
        spawn_timeout: Duration,
    ) -> (Arc<Self>, tokio_mpsc::UnboundedReceiver<ExtEvent>) {
        Self::load_with_options(dir, settings, skip, spawn_timeout, LAZY_IDLE_TTL)
    }

    pub fn load_with_options(
        dir: &Path,
        settings: &Value,
        skip: &[String],
        spawn_timeout: Duration,
        lazy_idle_ttl: Duration,
    ) -> (Arc<Self>, tokio_mpsc::UnboundedReceiver<ExtEvent>) {
        Self::load_impl(
            dir,
            settings,
            skip,
            spawn_timeout,
            lazy_idle_ttl,
            MetadataCache::load(),
        )
    }

    fn load_impl(
        dir: &Path,
        settings: &Value,
        skip: &[String],
        spawn_timeout: Duration,
        lazy_idle_ttl: Duration,
        mut cache: MetadataCache,
    ) -> (Arc<Self>, tokio_mpsc::UnboundedReceiver<ExtEvent>) {
        let (events_tx, events_rx) = tokio_mpsc::unbounded_channel();
        let env = Env {
            events_tx,
            active_clients: Arc::new(AtomicUsize::new(0)),
            lazy_idle_ttl,
        };
        let Ok(list) = std::fs::read_dir(dir) else {
            return (
                Arc::new(Self {
                    entries: Vec::new(),
                    inputs: Vec::new(),
                    env,
                    spawn_timeout,
                }),
                events_rx,
            );
        };
        let mut pkgs: Vec<(String, PathBuf)> = list
            .filter_map(Result::ok)
            .filter_map(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                if n.starts_with('.') || matches!(n.as_str(), "temp" | "database.db") {
                    return None;
                }
                let p = e.path();
                let pkg = if p.is_dir() {
                    n
                } else {
                    n.trim_end_matches(".asar").into()
                };
                (!skip.contains(&pkg)).then_some((pkg, p))
            })
            .collect();
        pkgs.sort();

        enum Plan {
            Ready(ProbeMeta, Option<RuntimeHandle>),
            Starting(ProbeMeta, StartingRuntime),
            Failed(Option<ProbeMeta>, String),
            Pending(ProbeRx, Option<u64>),
        }
        let deadline = Instant::now() + JS_LOAD_TIMEOUT;
        let mut plans = Vec::with_capacity(pkgs.len());
        for (pkg, path) in pkgs {
            let cfg = settings
                .get(&pkg)
                .cloned()
                .unwrap_or_else(|| Value::Object(Default::default()));
            let sig = source_signature(&path);
            let plan = if let Some(c) = sig.and_then(|s| cache.valid(&pkg, s)) {
                if !c.meta.has_timers {
                    Plan::Ready(c.meta, None)
                } else {
                    match env.start_runtime(&path, &pkg, &cfg, spawn_timeout, false) {
                        Ok(s) => Plan::Starting(c.meta, s),
                        Err(e) => Plan::Failed(Some(c.meta), e.to_string()),
                    }
                }
            } else {
                match env.start_probe(&path, &pkg, &cfg) {
                    Ok(rx) => Plan::Pending(rx, sig),
                    Err(e) => Plan::Failed(None, format!("probe thread spawn: {e}")),
                }
            };
            plans.push((pkg, path, cfg, plan));
        }

        let (mut entries, mut inputs) = (Vec::new(), Vec::new());
        for (pkg, path, configs, plan) in plans {
            let outcome = match plan {
                Plan::Ready(m, h) => Ok((m, h)),
                Plan::Starting(m, s) => match s.wait() {
                    Ok(h) => Ok((m, Some(h))),
                    Err(e) => Err((Some(m), e.to_string())),
                },
                Plan::Failed(m, err) => Err((m, err)),
                Plan::Pending(rx, sig) => {
                    match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                        Ok(Ok((meta, h))) => {
                            if let Some(signature) = sig {
                                let cm = CachedMeta {
                                    package: pkg.clone(),
                                    signature,
                                    meta: meta.clone(),
                                    classifier: CLASSIFIER,
                                };
                                cache.store(cm);
                            }
                            Ok((meta, h))
                        }
                        Ok(Err(e)) => Err((None, e.to_string())),
                        Err(_) => Err((None, "load timed out after 30s".into())),
                    }
                }
            };
            let (name, actions, res) = match outcome {
                Ok((m, h)) => {
                    inputs.extend(parse_inputs(&m.inputs, &m.name));
                    (
                        m.name,
                        m.actions,
                        h.map_or(Residence::Lazy, Residence::Resident),
                    )
                }
                Err((m, err)) => {
                    warn!(package = %pkg, error = %err, "extension disabled");
                    let (n, a) =
                        m.map_or_else(|| (pkg.clone(), Vec::new()), |m| (m.name, m.actions));
                    (n, a, Residence::Failed(err))
                }
            };
            entries.push(ExtEntry {
                package: pkg,
                name,
                actions,
                path,
                configs,
                residence: Mutex::new(res),
            });
        }
        cache.flush();
        (
            Arc::new(Self {
                entries,
                inputs,
                env,
                spawn_timeout,
            }),
            events_rx,
        )
    }

    pub fn set_activity(&self, clients: usize) {
        self.env.active_clients.store(clients, Ordering::Relaxed);
    }
    pub fn has_action(&self, action: &str) -> bool {
        self.entries
            .iter()
            .any(|e| e.actions.iter().any(|a| a == action))
    }

    pub fn execute(&self, action: &str, command: Option<&str>) -> Result<(), ManagerError> {
        let args = match command {
            Some(c) if !c.trim().is_empty() => {
                serde_json::from_str(c).unwrap_or_else(|_| Value::String(c.into()))
            }
            _ => Value::Null,
        };
        let Some(entry) = self
            .entries
            .iter()
            .find(|e| e.actions.iter().any(|a| a == action))
        else {
            return Err(ManagerError::Host(HostError::Other(format!(
                "no extension handles action '{action}'"
            ))));
        };
        for _ in 0..3 {
            let h = self.runtime_for(entry)?;
            if let Some(res) = self.dispatch_to(&h, action, args.clone()) {
                return res;
            }
            let mut r = entry.residence.lock().unwrap();
            if matches!(&*r, Residence::Resident(c) if Arc::ptr_eq(&c.gate, &h.gate)) {
                *r = Residence::Lazy;
            }
        }
        Err(ManagerError::Thread("runtime thread gone".into()))
    }

    fn runtime_for(&self, e: &ExtEntry) -> Result<RuntimeHandle, ManagerError> {
        match &*e.residence.lock().unwrap() {
            Residence::Resident(h) if !h.is_retired() => return Ok(h.clone()),
            Residence::Failed(err) => {
                let msg = format!("extension {} is disabled (load error: {err})", e.package);
                return Err(ManagerError::Host(HostError::Other(msg)));
            }
            _ => {}
        }
        let h = match self.env.spawn_runtime(
            &e.path,
            &e.package,
            &e.configs,
            self.spawn_timeout,
            true,
        ) {
            Ok(h) => h,
            Err(err) => {
                let mut r = e.residence.lock().unwrap();
                if matches!(&*r, Residence::Lazy)
                    || matches!(&*r, Residence::Resident(h) if h.is_retired())
                {
                    warn!(package = %e.package, error = %err, "extension failed to load - disabled");
                    *r = Residence::Failed(err.to_string());
                }
                return Err(err.into());
            }
        };
        let mut r = e.residence.lock().unwrap();
        if let Residence::Resident(cur) = &*r {
            if !cur.is_retired() {
                return Ok(cur.clone());
            }
        }
        *r = Residence::Resident(h.clone());
        Ok(h)
    }

    fn dispatch_to(
        &self,
        h: &RuntimeHandle,
        action: &str,
        args: Value,
    ) -> Option<Result<(), ManagerError>> {
        let (reply, rx) = mpsc::channel();
        h.send(ExtRequest::Execute {
            action: action.into(),
            args,
            reply,
        })
        .ok()?;
        Some(match rx.recv_timeout(JS_LOAD_TIMEOUT) {
            Ok(Ok(evs)) => {
                for ev in evs {
                    self.env.forward(ev);
                }
                Ok(())
            }
            Ok(Err(e)) => Err(e.into()),
            Err(_) => Err(ManagerError::Thread(
                "extension did not answer in time".into(),
            )),
        })
    }

    pub fn resident_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| matches!(&*e.residence.lock().unwrap(), Residence::Resident(h) if !h.is_retired()))
            .count()
    }
    pub fn inputs(&self) -> &[ExtInputInfo] {
        &self.inputs
    }
    pub fn summary(&self) -> Vec<(String, String, Option<String>)> {
        self.entries
            .iter()
            .map(|e| {
                let err = match &*e.residence.lock().unwrap() {
                    Residence::Failed(s) => Some(s.clone()),
                    _ => None,
                };
                (e.package.clone(), e.name.clone(), err)
            })
            .collect()
    }
}

fn parse_inputs(raw: &[Value], ext: &str) -> Vec<ExtInputInfo> {
    let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    let parse_field = |f: &Value| -> Option<ExtFieldInfo> {
        let items = f.get("items").and_then(Value::as_array).map(|xs| {
            xs.iter()
                .filter_map(|it| Some((s(it, "value")?, s(it, "label")?)))
                .collect()
        });
        Some(ExtFieldInfo {
            kind: s(f, "type")?,
            label: s(f, "label")?,
            key: s(f, "ref")?,
            items: items.unwrap_or_default(),
        })
    };
    raw.iter()
        .filter_map(|i| {
            let fields = i
                .get("inputs")
                .or_else(|| i.get("input"))
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(parse_field).collect())
                .unwrap_or_default();
            Some(ExtInputInfo {
                value: s(i, "value")?,
                icon: s(i, "icon"),
                color: s(i, "color"),
                font_icon: s(i, "fontIcon"),
                mode: s(i, "mode"),
                command: s(i, "command"),
                label: s(i, "label"),
                extension: ext.into(),
                fields,
            })
        })
        .collect()
}

fn spawn_ext_thread<F: FnOnce(Result<PathBuf, HostError>) + Send + 'static>(
    path: &Path,
    pkg: &str,
    body: F,
) -> Result<(), HostError> {
    let path = path.to_path_buf();
    let pkg_name = pkg.to_string();
    std::thread::Builder::new()
        .name(format!("ext-{pkg}"))
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            let opened = crate::source::PackageSource::open(&path, pkg_name)
                .map(crate::source::PackageSource::into_root)
                .map_err(|e| HostError::Other(e.to_string()));
            match opened {
                Ok((root, keep)) => {
                    let _keep = keep;
                    body(Ok(root));
                }
                Err(e) => body(Err(e)),
            }
        })
        .map_err(|e| HostError::Other(e.to_string()))?;
    Ok(())
}

struct ExtSlot {
    root: PathBuf,
    pkg: String,
    cfg: Value,
    pinned: bool,
    live: Option<ExtRuntime>,
}

struct RetireOnDrop(Arc<Mutex<bool>>);
impl Drop for RetireOnDrop {
    fn drop(&mut self) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
    }
}

fn runtime_loop(
    mut slot: ExtSlot,
    req_rx: mpsc::Receiver<ExtRequest>,
    env: Env,
    gate: Arc<Mutex<bool>>,
    mut hold: bool,
) {
    let _retire = RetireOnDrop(gate.clone());
    let mut idle_deadline: Option<Instant> = None;
    loop {
        enum Wait {
            Timeout(Duration),
            Block,
            RetireNow,
        }
        let wait = if let Some(rt) = slot.live.as_mut() {
            for ev in rt.tick_due() {
                env.forward(ev);
            }
            if rt.has_real_intervals() {
                idle_deadline = None;
                let g = rt
                    .tick_granularity()
                    .clamp(Duration::from_millis(50), Duration::from_secs(1));
                Wait::Timeout(if env.active_clients.load(Ordering::Relaxed) == 0 {
                    g.max(IDLE_TICK_FLOOR)
                } else {
                    g
                })
            } else if rt.has_timers() {
                idle_deadline = None;
                match rt.next_due_in() {
                    Some(d) if !d.is_zero() => Wait::Timeout(d),
                    _ => Wait::RetireNow,
                }
            } else if slot.pinned || hold {
                idle_deadline = None;
                Wait::Block
            } else if env.lazy_idle_ttl.is_zero() {
                Wait::RetireNow
            } else {
                let deadline =
                    *idle_deadline.get_or_insert_with(|| Instant::now() + env.lazy_idle_ttl);
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    Wait::RetireNow
                } else {
                    Wait::Timeout(remaining)
                }
            }
        } else if hold {
            idle_deadline = None;
            Wait::Block
        } else {
            Wait::RetireNow
        };

        let req = match wait {
            Wait::Timeout(d) => match req_rx.recv_timeout(d) {
                Ok(r) => r,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if idle_deadline.is_some_and(|dl| Instant::now() >= dl) {
                        let mut retired = gate.lock().unwrap_or_else(|e| e.into_inner());
                        match req_rx.try_recv() {
                            Ok(r) => r,
                            Err(mpsc::TryRecvError::Disconnected) => break,
                            Err(mpsc::TryRecvError::Empty) => {
                                *retired = true;
                                break;
                            }
                        }
                    } else {
                        continue;
                    }
                }
            },
            Wait::Block => match req_rx.recv() {
                Ok(r) => r,
                Err(_) => break,
            },
            Wait::RetireNow => {
                let mut retired = gate.lock().unwrap_or_else(|e| e.into_inner());
                match req_rx.try_recv() {
                    Ok(r) => r,
                    Err(mpsc::TryRecvError::Disconnected) => break,
                    Err(mpsc::TryRecvError::Empty) => {
                        *retired = true;
                        break;
                    }
                }
            }
        };

        match req {
            ExtRequest::Execute {
                action,
                args,
                reply,
            } => {
                hold = false;
                let res = (|| {
                    if slot.live.is_none() {
                        let rt = ExtRuntime::load(&slot.root, &slot.pkg, &slot.cfg)?;
                        slot.pinned = rt.pinned();
                        slot.live = Some(rt);
                    }
                    let rt = slot.live.as_mut().unwrap();
                    let evs = rt.execute(&action, &args)?;
                    Ok(evs)
                })();
                idle_deadline = match slot.live.as_ref() {
                    Some(rt) if !rt.has_timers() && !slot.pinned => {
                        Some(Instant::now() + env.lazy_idle_ttl)
                    }
                    _ => None,
                };
                let _ = reply.send(res);
            }
            ExtRequest::Shutdown => break,
        }
    }
}

fn source_signature(path: &Path) -> Option<u64> {
    let mtime = |p: &Path| {
        std::fs::metadata(p)
            .and_then(|m| m.modified())
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .map(|d| d.as_nanos() as u64)
    };
    if path.is_dir() {
        Some(
            mtime(&path.join("index.js"))
                .unwrap_or(0)
                .max(mtime(&path.join("package.json")).unwrap_or(0)),
        )
    } else {
        mtime(path)
    }
}

struct MetadataCache {
    path: Option<PathBuf>,
    entries: HashMap<String, CachedMeta>,
    dirty: bool,
}
impl MetadataCache {
    fn load() -> Self {
        let path = dirs::cache_dir().map(|d| d.join("pulpit/extmeta.json"));
        let entries = path
            .as_deref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice::<Vec<CachedMeta>>(&b).ok())
            .map(|l| l.into_iter().map(|m| (m.package.clone(), m)).collect())
            .unwrap_or_default();
        Self {
            path,
            entries,
            dirty: false,
        }
    }
    fn valid(&self, pkg: &str, sig: u64) -> Option<CachedMeta> {
        self.entries
            .get(pkg)
            .filter(|m| m.signature == sig && m.classifier == CLASSIFIER)
            .cloned()
    }
    fn store(&mut self, meta: CachedMeta) {
        self.entries.insert(meta.package.clone(), meta);
        self.dirty = true;
    }
    fn flush(&mut self) {
        let Some(path) = self.path.as_ref().filter(|_| self.dirty) else {
            return;
        };
        if let Some(p) = path.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        if let Ok(b) = serde_json::to_vec_pretty(&self.entries.values().collect::<Vec<_>>()) {
            let _ = pulpit_db::write_atomic(path, &b);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_distinguish_subsecond_edits() {
        let dir = tempfile::tempdir().unwrap();
        let pkg = dir.path().join("pkg");
        std::fs::create_dir_all(&pkg).unwrap();
        std::fs::write(pkg.join("index.js"), "module.exports = 1").unwrap();
        let set = |off| {
            let f = std::fs::File::options()
                .write(true)
                .open(pkg.join("index.js"))
                .unwrap();
            let b = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
            f.set_times(
                std::fs::FileTimes::new()
                    .set_accessed(b)
                    .set_modified(b + off),
            )
            .unwrap();
        };
        set(Duration::ZERO);
        let a = source_signature(&pkg).unwrap();
        set(Duration::from_millis(100));
        assert_ne!(a, source_signature(&pkg).unwrap());
    }

    #[test]
    fn cached_resident_extensions_start_in_parallel() {
        let dir = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        let mut cache = MetadataCache {
            path: Some(cache_dir.path().join("extmeta.json")),
            entries: HashMap::new(),
            dirty: false,
        };
        let sleep_ms = 500u64;
        for name in ["par-a", "par-b", "par-c"] {
            let pkg = dir.path().join(name);
            std::fs::create_dir_all(&pkg).unwrap();
            let js = format!(
                "module.exports={{name:'{name}',inputs:[{{value:'{name}-act',label:'Act'}}],initExtension:function(){{var end=Date.now()+{sleep_ms};while(Date.now()<end){{}}setInterval(function(){{}},60000);}},execute:function(){{}}}};"
            );
            std::fs::write(pkg.join("index.js"), js).unwrap();
            let signature = source_signature(&pkg).unwrap();
            cache.store(CachedMeta {
                package: name.into(),
                signature,
                meta: ProbeMeta {
                    name: name.into(),
                    actions: vec![format!("{name}-act")],
                    inputs: Vec::new(),
                    has_timers: true,
                },
                classifier: CLASSIFIER,
            });
        }
        cache.flush();

        let t0 = Instant::now();
        let (mgr, _evs) = ExtManager::load_impl(
            dir.path(),
            &Value::Null,
            &[],
            Duration::from_secs(10),
            LAZY_IDLE_TTL,
            cache,
        );
        let elapsed = t0.elapsed();
        assert_eq!(mgr.resident_count(), 3);
        // Three ~500ms cached resident startups running serially would take >= 1.5s.
        assert!(
            elapsed < Duration::from_millis(1200),
            "cached resident startup was not parallel: elapsed={elapsed:?}"
        );
    }

    #[test]
    fn uncached_probe_uses_single_ext_thread_without_wrapper() {
        let dir = tempfile::tempdir().unwrap();
        let pkg = dir.path().join("nowrp");
        std::fs::create_dir_all(&pkg).unwrap();
        let marker = dir.path().join("threads.txt");
        let marker_js = serde_json::to_string(&marker.to_string_lossy()).unwrap();
        #[cfg(target_os = "linux")]
        let init = format!(
            "var names=__host_list_dir('/proc/self/task').map(function(t){{return (__host_read_file('/proc/self/task/'+t+'/comm')||'').trim();}});__host_write_file({marker_js},names.join('\\n'));"
        );
        #[cfg(not(target_os = "linux"))]
        let init = format!("__host_write_file({marker_js},'ok');");
        let js = format!(
            "module.exports={{name:'nowrp',inputs:[{{value:'nowrp-act',label:'Act'}}],initExtension:function(){{{init}}},execute:function(){{}}}};"
        );
        std::fs::write(pkg.join("index.js"), js).unwrap();
        let cache = MetadataCache {
            path: None,
            entries: HashMap::new(),
            dirty: false,
        };
        let (mgr, _evs) = ExtManager::load_impl(
            dir.path(),
            &Value::Null,
            &[],
            Duration::from_secs(10),
            LAZY_IDLE_TTL,
            cache,
        );
        assert!(mgr.has_action("nowrp-act"));
        let recorded = std::fs::read_to_string(&marker).unwrap();
        #[cfg(target_os = "linux")]
        {
            assert!(
                recorded.lines().any(|l| l == "ext-nowrp"),
                "expected ext-nowrp thread, got: {recorded:?}"
            );
            assert!(
                !recorded.lines().any(|l| l.starts_with("ext-probe-")),
                "unexpected ext-probe wrapper thread in: {recorded:?}"
            );
        }
        #[cfg(not(target_os = "linux"))]
        assert_eq!(recorded, "ok");
    }
}
