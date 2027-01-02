//! One `llama-server` in router mode, owned by mu. It loads, unloads and swaps models itself; this
//! starts it, asks it, and brings it back when it dies. Only programs started here are ever ended.

use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::catalog::{self, Role};
use super::{Backend, Job, Paths, RuntimeSettings, download, fit, gguf, hardware};

const LOG_LIMIT: u64 = 4 << 20;
const TAIL_LINES: usize = 400;
const START_TIMEOUT: Duration = Duration::from_secs(120);
const LOAD_TIMEOUT: Duration = Duration::from_secs(300);
const CRASH_WINDOW: Duration = Duration::from_secs(300);
const MAX_RESTARTS: usize = 3;
/// Not worth loading a model with less.
const LEAST_CONTEXT: u32 = 8192;

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Stopped,
    Starting,
    Running { port: u16 },
    Failed { reason: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadState {
    Unloaded,
    Loading,
    Loaded,
    /// Out of memory after idling; the next request brings it back.
    Sleeping,
    Failed,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModelState {
    pub id: String,
    pub name: String,
    pub context: u32,
    /// The part that reads pictures is there.
    pub vision: bool,
    pub state: LoadState,
}

/// One model as the server is told about it.
#[derive(Clone, Debug, PartialEq)]
struct Preset {
    id: String,
    name: String,
    context: u32,
    model: PathBuf,
    adapter: Option<PathBuf>,
    mmproj: Option<PathBuf>,
}

/// llama.cpp reads `#` and `;` as the start of a comment, even inside a path, and has no quoting.
fn writable(path: &Path) -> bool {
    path.to_str().is_some_and(|s| !s.contains(['#', ';', '\r', '\n']) && s.trim() == s)
}

/// Every model that is ready to run: the catalog's that are downloaded, and the user's own.
fn presets(paths: &Paths, settings: &RuntimeSettings, smaller: &BTreeMap<String, u32>) -> Vec<Preset> {
    let context = |id: &str, usual: u32| smaller.get(id).or_else(|| settings.context.get(id)).copied().unwrap_or(usual).max(512);
    let mut out = vec![];
    for m in &catalog::built_in().models {
        if !m.installed(&paths.models) {
            continue;
        }
        let file = |role| m.file(role).filter(|f| f.is_in(&paths.models)).map(|f| paths.models.join(f.local_name()));
        let Some(model) = file(Role::Model) else { continue };
        out.push(Preset { id: m.id.clone(), name: m.name.clone(), context: context(&m.id, m.default_context), model, adapter: file(Role::Adapter), mmproj: file(Role::Mmproj) });
    }
    for m in gguf::imported(&paths.state) {
        let Ok(info) = gguf::read(&m.path) else { continue };
        let usual = info.context_length.map_or(fit::MIN_CONTEXT, |c| c.min(fit::MIN_CONTEXT.into()) as u32);
        out.push(Preset { context: context(&m.id, usual), id: m.id, name: m.name, model: m.path, adapter: None, mmproj: None });
    }
    out.retain(|p| catalog::valid_id(&p.id) && [Some(&p.model), p.adapter.as_ref(), p.mmproj.as_ref()].into_iter().flatten().all(|f| writable(f)));
    out
}

fn preset_text(list: &[Preset], cpu_only: bool) -> String {
    let mut out = String::from("version = 1\n[*]\njinja = true\nparallel = 1\ncache-ram = 1024\n");
    if cpu_only {
        out.push_str("device = none\n");
    }
    for p in list {
        out.push_str(&format!("[{}]\nctx-size = {}\nmodel = {}\n", p.id, p.context, p.model.display()));
        if let Some(a) = &p.adapter {
            out.push_str(&format!("lora = {}\n", a.display()));
        }
        if let Some(a) = &p.mmproj {
            out.push_str(&format!("mmproj = {}\n", a.display()));
        }
    }
    out
}

/// The server's output: the file, and the last lines for finding out what went wrong.
#[derive(Default)]
struct Log {
    file: Option<File>,
    path: PathBuf,
    written: u64,
    tail: VecDeque<String>,
    lines: u64,
}

impl Log {
    fn open(path: PathBuf) -> Self {
        let file = File::options().create(true).append(true).open(&path).ok();
        let written = file.as_ref().and_then(|f| f.metadata().ok()).map_or(0, |m| m.len());
        Log { file, path, written, ..Default::default() }
    }

    fn push(&mut self, line: &str) {
        if self.written > LOG_LIMIT {
            // Closed before the rename, which Windows refuses on an open file.
            self.file = None;
            let _ = fs::rename(&self.path, self.path.with_extension("old.log"));
            *self = Log { tail: std::mem::take(&mut self.tail), lines: self.lines, ..Log::open(std::mem::take(&mut self.path)) };
        }
        if let Some(f) = &mut self.file {
            let _ = writeln!(f, "{line}");
        }
        self.written += line.len() as u64 + 1;
        self.lines += 1;
        if self.tail.len() == TAIL_LINES {
            self.tail.pop_front();
        }
        self.tail.push_back(line.chars().take(500).collect());
    }

    /// What was written after the first `mark` lines, as far as it is still held.
    fn since(&self, mark: u64) -> String {
        let new = (self.lines - mark.min(self.lines)) as usize;
        self.tail.iter().skip(self.tail.len().saturating_sub(new)).map(String::as_str).collect::<Vec<_>>().join("\n")
    }
}

fn pump(from: impl Read + Send + 'static, log: Arc<Mutex<Log>>) {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(from);
        let mut line = vec![];
        while reader.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
            lock(&log).push(String::from_utf8_lossy(&line).trim_end());
            line.clear();
        }
    });
}

#[derive(Debug, PartialEq)]
enum Cause {
    Memory,
    BadModel,
    Port,
    Driver,
    MissingFiles,
    Unknown,
}

fn cause(log: &str, exit: Option<i32>) -> Cause {
    let log = log.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| log.contains(w));
    // Running out of memory also ends in "failed to load model", so it is looked for first.
    if has(&["out of memory", "outofdevicememory", "outofhostmemory", "erroroutofmemory", "failed to allocate", "unable to allocate", "cannot allocate", "insufficient memory", "bad_alloc"]) {
        Cause::Memory
    } else if has(&["couldn't bind", "could not bind", "address already in use", "failed to bind"]) {
        Cause::Port
    } else if has(&["errorincompatibledriver", "errorinitializationfailed", "errordevicelost", "vk::", "failed to initialize vulkan", "no vulkan"]) {
        Cause::Driver
    } else if exit == Some(-1_073_741_515) {
        // 0xC0000135: a DLL is not there.
        Cause::MissingFiles
    } else if has(&["gguf_init", "failed to load model", "error loading model", "invalid magic"]) {
        Cause::BadModel
    } else {
        Cause::Unknown
    }
}

/// Why the server itself ended. It loads no models, so what its log says about a model file (its
/// own look at each one, or an earlier failed load) is never why; only its last lines count.
fn server_died(log: &Log, exit: Option<i32>) -> Cause {
    match cause(&log.since(log.lines.saturating_sub(30)), exit) {
        Cause::BadModel => Cause::Unknown,
        other => other,
    }
}

fn reason(cause: &Cause, log_file: &Path) -> String {
    match cause {
        Cause::Memory => "There was not enough memory to run the model. Close other programs or choose a smaller model.".into(),
        Cause::BadModel => "The model file could not be read. It may be damaged or too new for this engine; try downloading it again.".into(),
        Cause::Port => "The local port was already taken by another program.".into(),
        Cause::Driver => "Your graphics driver could not run Vulkan. Update the graphics driver, or switch to the processor.".into(),
        Cause::MissingFiles => "Files of the local AI engine are missing. Download the engine again.".into(),
        Cause::Unknown => format!("The local AI engine stopped unexpectedly. Details are in {}.", log_file.display()),
    }
}

/// One request to our own server. Small JSON only, so no HTTP crate and no key on a command line.
fn http(port: u16, method: &str, path: &str, key: &str, body: Option<&Value>) -> std::io::Result<(u16, String)> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(2))?;
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    let body = body.map(Value::to_string).unwrap_or_default();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {key}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    let mut reply = vec![];
    stream.take(8 << 20).read_to_end(&mut reply)?;
    let reply = String::from_utf8_lossy(&reply);
    let status = reply.split(' ').nth(1).and_then(|s| s.parse().ok()).ok_or_else(|| std::io::Error::other("no answer"))?;
    Ok((status, reply.split_once("\r\n\r\n").map_or_else(String::new, |r| r.1.to_string())))
}

fn load_states(body: &str) -> BTreeMap<String, LoadState> {
    let v: Value = serde_json::from_str(body).unwrap_or_default();
    v["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let status = &m["status"];
            let state = match status["value"].as_str()? {
                "loaded" => LoadState::Loaded,
                "loading" | "downloading" => LoadState::Loading,
                "sleeping" => LoadState::Sleeping,
                _ if status["failed"].as_bool() == Some(true) => LoadState::Failed,
                _ => LoadState::Unloaded,
            };
            Some((m["id"].as_str()?.to_string(), state))
        })
        .collect()
}

/// A running server process. Dropping it ends it and the model processes it started.
struct Run {
    child: Child,
    job: Option<Job>,
    log: Arc<Mutex<Log>>,
}

impl Drop for Run {
    fn drop(&mut self) {
        self.job = None;
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct State {
    status: Status,
    settings: RuntimeSettings,
    /// Grows with every start and stop, so that work begun before can see it is out of date.
    generation: u64,
    run: Option<Run>,
    port: u16,
    key: String,
    presets: Vec<Preset>,
    /// Contexts made smaller because memory ran out.
    smaller: BTreeMap<String, u32>,
    crashes: Vec<Instant>,
}

struct Inner {
    paths: Paths,
    state: Mutex<State>,
    /// Held while the model files are read and the preset file written, which `state` never is.
    writing: Mutex<()>,
    changed: Condvar,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn free_port() -> Result<u16, String> {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).and_then(|l| l.local_addr()).map(|a| a.port()).map_err(|e| format!("No free local port: {e}"))
}

const STOPPED: &str = "The local AI engine was stopped.";

impl Inner {
    fn log_file(&self) -> PathBuf {
        self.paths.state.join("server.log")
    }

    fn preset_file(&self) -> PathBuf {
        self.paths.state.join(format!("presets-{}.ini", std::process::id()))
    }

    /// The models there are now. Reads files, so the state lock is not held for it.
    fn read_presets(&self) -> Vec<Preset> {
        let (settings, smaller) = {
            let st = lock(&self.state);
            (st.settings.clone(), st.smaller.clone())
        };
        presets(&self.paths, &settings, &smaller)
    }

    /// Writes the preset file for the models there are now.
    fn write_presets(&self, generation: u64, cpu_only: bool) -> Result<(), String> {
        let _writing = lock(&self.writing);
        let list = self.read_presets();
        if lock(&self.state).generation != generation {
            return Err(STOPPED.into());
        }
        fs::create_dir_all(&self.paths.state)
            .and_then(|()| fs::write(self.preset_file(), preset_text(&list, cpu_only)))
            .map_err(|e| format!("Could not write the local AI settings: {e}"))?;
        let mut st = lock(&self.state);
        if st.generation != generation {
            return Err(STOPPED.into());
        }
        st.presets = list;
        Ok(())
    }

    fn backend(&self, settings: &RuntimeSettings) -> Backend {
        settings.backend.unwrap_or_else(|| hardware::detect(&self.paths.models).backend())
    }

    fn command(&self, exe: &Path, settings: &RuntimeSettings, port: u16, key: &str) -> Command {
        let mut cmd = Command::new(exe);
        cmd.arg("--models-preset").arg(self.preset_file());
        cmd.args(["--models-max", &settings.max_loaded.max(1).to_string(), "--models-memory-margin", "512", "--no-ui", "--offline"]);
        cmd.args(["--host", "127.0.0.1", "--port", &port.to_string()]);
        if settings.idle_minutes > 0 {
            cmd.args(["--sleep-idle-seconds", &(u64::from(settings.idle_minutes) * 60).to_string()]);
        }
        // Settings the user has for their own llama.cpp must not reach ours (a host, for one).
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().to_ascii_uppercase().starts_with("LLAMA_") {
                cmd.env_remove(name);
            }
        }
        // In the environment, which the model processes inherit: they want the key too.
        cmd.env("LLAMA_API_KEY", key);
        // Otherwise it also offers whatever the user's other llama.cpp has downloaded.
        cmd.env("LLAMA_CACHE", self.paths.state.join("cache"));
        cmd.current_dir(&self.paths.state).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS, so mu stays smooth while a model works.
            cmd.creation_flags(0x0800_0000 | 0x0000_4000);
        }
        cmd
    }

    /// Starts one engine and waits until it answers with our key.
    fn launch(&self, exe: &Path, generation: u64, port: u16) -> Result<(), String> {
        let log;
        {
            let mut st = lock(&self.state);
            if st.generation != generation {
                return Err(STOPPED.into());
            }
            st.port = port;
            let mut child = self.command(exe, &st.settings, port, &st.key).spawn().map_err(|e| format!("Could not start the local AI engine: {e}"))?;
            let job = Job::hold(&child);
            log = Arc::new(Mutex::new(Log::open(self.log_file())));
            if let Some(out) = child.stdout.take() {
                pump(out, log.clone());
            }
            if let Some(out) = child.stderr.take() {
                pump(out, log.clone());
            }
            st.run = Some(Run { child, job, log: log.clone() });
        }
        let deadline = Instant::now() + START_TIMEOUT;
        loop {
            std::thread::sleep(Duration::from_millis(200));
            let key = {
                let mut st = lock(&self.state);
                if st.generation != generation {
                    return Err(STOPPED.into());
                }
                let exited = st.run.as_mut().and_then(|r| r.child.try_wait().ok().flatten());
                if let Some(exit) = exited {
                    // The last words may still be on their way through the pipe.
                    std::thread::sleep(Duration::from_millis(200));
                    st.run = None;
                    return Err(reason(&server_died(&lock(&log), exit.code()), &self.log_file()));
                }
                st.key.clone()
            };
            // Ours, and not some other program that had the port: it accepts our key and no other.
            let ours = || http(port, "GET", "/v1/models", &key, None).is_ok_and(|r| r.0 == 200) && http(port, "GET", "/v1/models", "not-the-key", None).is_ok_and(|r| r.0 == 401);
            if ours() {
                return Ok(());
            }
            if Instant::now() > deadline {
                return Err(self.give_up(generation));
            }
        }
    }

    /// Ends an engine that never answered, unless a stop or a newer start owns `run` by now.
    fn give_up(&self, generation: u64) -> String {
        let mut st = lock(&self.state);
        if st.generation != generation {
            return STOPPED.into();
        }
        st.run = None;
        "The local AI engine did not answer in time.".into()
    }

    /// Writes the presets and starts the newest engine that works. `port`: the one used before a
    /// crash, so that programs already talking to it carry on.
    fn bring_up(&self, generation: u64, port: Option<u16>) -> Result<u16, String> {
        let settings = lock(&self.state).settings.clone();
        let backend = self.backend(&settings);
        let installed = download::runtimes(&self.paths.runtimes);
        let mut engines: Vec<&PathBuf> = installed.iter().filter(|r| r.1 == backend).map(|r| &r.2).collect();
        // Any engine can work on the processor alone.
        if engines.is_empty() && backend == Backend::Cpu {
            engines = installed.iter().map(|r| &r.2).collect();
        }
        if engines.is_empty() {
            return Err("The local AI engine is not installed yet.".into());
        }
        self.write_presets(generation, backend == Backend::Cpu)?;
        if lock(&self.state).presets.is_empty() {
            return Err("No model is ready. Download one first (a model in a folder with # or ; in its name cannot be used).".into());
        }
        let mut port = match port {
            Some(p) => p,
            None => free_port()?,
        };
        let mut failure = String::new();
        // An older engine is the way back if the newest one will not start.
        for exe in engines {
            let mut result = self.launch(exe, generation, port);
            if result.as_ref().is_err_and(|e| *e == reason(&Cause::Port, &self.log_file())) {
                port = free_port()?;
                result = self.launch(exe, generation, port);
            }
            match result {
                Ok(()) => return Ok(port),
                Err(e) if e == STOPPED => return Err(e),
                Err(e) => failure = e,
            }
        }
        Err(failure)
    }

    /// Records how a start went, unless a stop or a newer start came in between.
    fn settle(&self, generation: u64, result: &Result<u16, String>) -> bool {
        let mut st = lock(&self.state);
        if st.generation != generation {
            return false;
        }
        st.status = match result {
            Ok(port) => Status::Running { port: *port },
            Err(reason) => {
                st.run = None;
                Status::Failed { reason: reason.clone() }
            }
        };
        self.changed.notify_all();
        true
    }

    /// Watches the server and restarts it when it dies, a few times.
    fn watch(self: Arc<Self>, generation: u64) {
        loop {
            std::thread::sleep(Duration::from_millis(250));
            let mut failure;
            {
                let mut st = lock(&self.state);
                if st.generation != generation {
                    return;
                }
                let Some(run) = st.run.as_mut() else { return };
                let Ok(Some(exit)) = run.child.try_wait() else { continue };
                failure = reason(&server_died(&lock(&run.log), exit.code()), &self.log_file());
                st.run = None;
                st.status = Status::Starting;
            }
            let port = lock(&self.state).port;
            loop {
                let tries = {
                    let mut st = lock(&self.state);
                    if st.generation != generation {
                        return;
                    }
                    st.crashes.retain(|t| t.elapsed() < CRASH_WINDOW);
                    st.crashes.push(Instant::now());
                    st.crashes.len()
                };
                if tries > MAX_RESTARTS {
                    self.settle(generation, &Err(format!("It stopped {tries} times in five minutes, so mu no longer restarts it. {failure}")));
                    return;
                }
                // 1, 3 and 9 seconds, in small steps so a stop is not kept waiting.
                let until = Instant::now() + Duration::from_secs(3u64.pow(tries as u32 - 1));
                while Instant::now() < until {
                    if lock(&self.state).generation != generation {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                match self.bring_up(generation, Some(port)) {
                    Ok(port) => {
                        if !self.settle(generation, &Ok(port)) {
                            return;
                        }
                        break;
                    }
                    Err(e) if e == STOPPED => return,
                    Err(e) => failure = e,
                }
            }
        }
    }
}

/// mu's local model server. Share it in an `Arc`; dropping it stops the server.
pub struct LocalRuntime {
    inner: Arc<Inner>,
}

impl LocalRuntime {
    pub fn new(paths: Paths, settings: RuntimeSettings) -> Self {
        let state = State {
            status: Status::Stopped,
            settings,
            generation: 0,
            run: None,
            port: 0,
            key: String::new(),
            presets: vec![],
            smaller: BTreeMap::new(),
            crashes: vec![],
        };
        Self { inner: Arc::new(Inner { paths, state: Mutex::new(state), writing: Mutex::new(()), changed: Condvar::new() }) }
    }

    /// Takes effect at the next start.
    pub fn set_settings(&self, settings: RuntimeSettings) {
        let mut st = lock(&self.inner.state);
        st.settings = settings;
        st.smaller.clear();
    }

    /// Starts the server if it is not running and returns its port. Calls made while one start is
    /// under way wait for that one and get its answer. Blocking.
    pub fn start(&self) -> Result<u16, String> {
        let inner = &self.inner;
        let mut st = lock(&inner.state);
        let mut waited = false;
        while st.status == Status::Starting {
            waited = true;
            st = inner.changed.wait(st).unwrap_or_else(|e| e.into_inner());
        }
        match &st.status {
            Status::Running { port } => return Ok(*port),
            Status::Failed { reason } if waited => return Err(reason.clone()),
            Status::Stopped if waited => return Err(STOPPED.into()),
            _ => {}
        }
        st.status = Status::Starting;
        st.generation += 1;
        let generation = st.generation;
        st.crashes.clear();
        st.run = None;
        st.key = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
        drop(st);
        let result = inner.bring_up(generation, None);
        if !inner.settle(generation, &result) {
            return Err(STOPPED.into());
        }
        if result.is_ok() {
            let inner = inner.clone();
            std::thread::spawn(move || inner.watch(generation));
        }
        result
    }

    pub fn stop(&self) {
        let mut st = lock(&self.inner.state);
        st.generation += 1;
        st.run = None;
        st.status = Status::Stopped;
        let _ = fs::remove_file(self.inner.preset_file());
        self.inner.changed.notify_all();
    }

    pub fn status(&self) -> Status {
        lock(&self.inner.state).status.clone()
    }

    /// `(base URL, API key)` for an OpenAI-style client, while running.
    pub fn endpoint(&self) -> Option<(String, String)> {
        let st = lock(&self.inner.state);
        match st.status {
            Status::Running { port } => Some((format!("http://127.0.0.1:{port}/v1"), st.key.clone())),
            _ => None,
        }
    }

    /// The server ended on its own after `since` (or didn't come back from that).
    pub fn crashed_since(&self, since: Instant) -> bool {
        lock(&self.inner.state).crashes.iter().any(|at| *at >= since)
    }

    /// The server process, while there is one.
    pub fn pid(&self) -> Option<u32> {
        lock(&self.inner.state).run.as_ref().map(|r| r.child.id())
    }

    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<(u16, String), String> {
        let (port, key) = {
            let st = lock(&self.inner.state);
            let Status::Running { port } = st.status else { return Err("The local AI engine is not running.".into()) };
            (port, st.key.clone())
        };
        http(port, method, path, &key, body).map_err(|e| format!("The local AI engine did not answer: {e}"))
    }

    /// Every model that is ready to run, as the server was told about it or would be. Asks the
    /// server nothing, so all of them read as unloaded.
    pub fn list(&self) -> Vec<ModelState> {
        let told = {
            let st = lock(&self.inner.state);
            matches!(st.status, Status::Running { .. }).then(|| st.presets.clone())
        };
        told.unwrap_or_else(|| self.inner.read_presets())
            .into_iter()
            .map(|p| ModelState { vision: p.mmproj.is_some(), state: LoadState::Unloaded, id: p.id, name: p.name, context: p.context })
            .collect()
    }

    /// Every model that is ready to run and whether it is in memory.
    pub fn models(&self) -> Result<Vec<ModelState>, String> {
        let mut list = self.list();
        if matches!(self.status(), Status::Running { .. }) {
            let states = load_states(&self.call("GET", "/v1/models", None)?.1);
            for m in &mut list {
                m.state = states.get(&m.id).copied().unwrap_or(LoadState::Unloaded);
            }
        }
        Ok(list)
    }

    /// Tells a running server about models downloaded, imported or changed since it started.
    pub fn refresh(&self) -> Result<(), String> {
        let (settings, generation) = {
            let st = lock(&self.inner.state);
            if !matches!(st.status, Status::Running { .. }) {
                return Ok(());
            }
            (st.settings.clone(), st.generation)
        };
        let cpu_only = self.inner.backend(&settings) == Backend::Cpu;
        self.inner.write_presets(generation, cpu_only)?;
        match self.call("GET", "/models?reload=1", None)? {
            (200, _) => Ok(()),
            (code, _) => Err(format!("The local AI engine could not read its model list again ({code}).")),
        }
    }

    /// Brings a model into memory, starting the server if needed. Returns a note for the user when
    /// it had to be loaded with less context than asked. Blocking.
    pub fn load(&self, id: &str) -> Result<Option<String>, String> {
        self.start()?;
        if !lock(&self.inner.state).presets.iter().any(|p| p.id == id) {
            self.refresh()?;
        }
        let Some(context) = lock(&self.inner.state).presets.iter().find(|p| p.id == id).map(|p| p.context) else {
            return Err("This model is not downloaded, or its file can no longer be used.".into());
        };
        let Err((why, cause)) = self.try_load(id)? else { return Ok(None) };
        let half = context / 2;
        if cause != Cause::Memory || half < LEAST_CONTEXT {
            return Err(why);
        }
        lock(&self.inner.state).smaller.insert(id.into(), half);
        self.refresh()?;
        match self.try_load(id)? {
            Ok(()) => Ok(Some(format!("There was not enough memory for {context} tokens of context, so the model was loaded with {half}."))),
            Err((why, _)) => Err(why),
        }
    }

    /// The outer error is "could not ask", the inner one "the model did not load".
    fn try_load(&self, id: &str) -> Result<Result<(), (String, Cause)>, String> {
        let log = lock(&self.inner.state).run.as_ref().map(|r| r.log.clone()).ok_or(STOPPED)?;
        let mark = lock(&log).lines;
        let (code, body) = self.call("POST", "/models/load", Some(&json!({ "model": id })))?;
        // Loaded, loading and sleeping models are all "already running".
        if code != 200 && !body.contains("already") {
            return Err(format!("The local AI engine would not load the model ({code})."));
        }
        let begun = Instant::now();
        let mut seen_loading = false;
        loop {
            std::thread::sleep(Duration::from_millis(250));
            let state = load_states(&self.call("GET", "/v1/models", None)?.1).get(id).copied().unwrap_or(LoadState::Unloaded);
            // An old failure can still show for a moment before the new try does.
            let settled = seen_loading || begun.elapsed() > Duration::from_secs(3);
            match state {
                LoadState::Loaded | LoadState::Sleeping => return Ok(Ok(())),
                LoadState::Loading => seen_loading = true,
                LoadState::Failed | LoadState::Unloaded if settled => {
                    let cause = cause(&lock(&log).since(mark), None);
                    return Ok(Err((reason(&cause, &self.inner.log_file()), cause)));
                }
                _ => {}
            }
            if begun.elapsed() > LOAD_TIMEOUT {
                return Err("The model took too long to load.".into());
            }
        }
    }

    /// [`Self::load`] made this model's context smaller because memory ran out.
    pub fn shrunk(&self, id: &str) -> bool {
        lock(&self.inner.state).smaller.contains_key(id)
    }

    /// Takes a model out of memory. Not being in memory is not an error.
    pub fn unload(&self, id: &str) -> Result<(), String> {
        let (code, body) = self.call("POST", "/models/unload", Some(&json!({ "model": id })))?;
        if code != 200 {
            return if body.contains("not running") { Ok(()) } else { Err(format!("The local AI engine would not unload the model ({code}).")) };
        }
        let begun = Instant::now();
        while begun.elapsed() < Duration::from_secs(30) {
            if self.models()?.iter().any(|m| m.id == id && matches!(m.state, LoadState::Unloaded | LoadState::Failed)) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        Err("The model did not leave memory.".into())
    }
}

impl Drop for LocalRuntime {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preset(id: &str, model: &str) -> Preset {
        Preset { id: id.into(), name: id.into(), context: 4096, model: model.into(), adapter: None, mmproj: None }
    }

    #[test]
    fn preset_file_keeps_paths_and_refuses_what_llama_cpp_would_cut() {
        let mut ajax = preset("ajax-9b", r"C:\A Folder\m é.gguf");
        ajax.adapter = Some(r"C:\A Folder\a.gguf".into());
        let text = preset_text(&[ajax], true);
        assert!(text.starts_with("version = 1\n[*]\n") && text.contains("device = none\n"));
        assert!(text.contains("[ajax-9b]\nctx-size = 4096\nmodel = C:\\A Folder\\m é.gguf\nlora = C:\\A Folder\\a.gguf\n"), "{text}");
        assert!(writable(Path::new(r"C:\A Folder\[x] = y\m.gguf")));
        for bad in [r"C:\c#\m.gguf", r"C:\a;b\m.gguf", "C:\\m.gguf\n[x]", "C:\\m.gguf "] {
            assert!(!writable(Path::new(bad)), "{bad:?}");
        }
    }

    #[test]
    fn failures_get_plain_reasons() {
        for (log, exit, want) in [
            ("ggml_vulkan: vk::Device::allocateMemory: ErrorOutOfDeviceMemory\nfailed to load model", Some(1), Cause::Memory),
            ("ggml_backend_alloc: failed to allocate buffer", Some(1), Cause::Memory),
            ("gguf_init_from_file: failed to open GGUF file", Some(1), Cause::BadModel),
            ("srv start: couldn't bind HTTP server socket, hostname: 127.0.0.1", Some(1), Cause::Port),
            ("ggml_vulkan: vk::createInstance: ErrorIncompatibleDriver", Some(1), Cause::Driver),
            ("", Some(-1_073_741_515), Cause::MissingFiles),
            ("all fine", Some(1), Cause::Unknown),
        ] {
            assert_eq!(cause(log, exit), want, "{log}");
        }
        assert!(reason(&Cause::Unknown, Path::new("x.log")).ends_with("x.log."));
        let mut log = Log::default();
        log.push("measuring memory for model name=x failed: failed to load model");
        assert_eq!(server_died(&log, Some(1)), Cause::Unknown);
        log.push("couldn't bind HTTP server socket");
        assert_eq!(server_died(&log, Some(1)), Cause::Port);
    }

    #[test]
    fn model_states_from_the_router() {
        let body = r#"{"data":[{"id":"a","status":{"value":"unloaded","failed":true,"exit_code":1}},{"id":"b","status":{"value":"sleeping"}},{"id":"c","status":{"value":"loaded"}},{"id":"d","status":{"value":"unloaded"}}]}"#;
        let s = load_states(body);
        assert_eq!(s.into_values().collect::<Vec<_>>(), [LoadState::Failed, LoadState::Sleeping, LoadState::Loaded, LoadState::Unloaded]);
    }

    #[test]
    fn the_log_stays_small_and_remembers_the_end() {
        let dir = std::env::temp_dir().join(format!("mu-log-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let mut log = Log::open(dir.join("server.log"));
        let line = "x".repeat(1000);
        for _ in 0..10_000 {
            log.push(&line);
        }
        let mark = log.lines;
        log.push("the end");
        assert_eq!(log.since(mark), "the end");
        assert_eq!(log.tail.len(), TAIL_LINES);
        let total: u64 = fs::read_dir(&dir).unwrap().flatten().map(|e| e.metadata().unwrap().len()).sum();
        assert!(total <= 2 * LOG_LIMIT + 4000, "{total}");
        drop(log);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn stopped_runtime_reports_and_fails_plainly() {
        let dir = std::env::temp_dir().join(format!("mu-rt-{}", uuid::Uuid::new_v4()));
        let paths = Paths { runtimes: dir.join("runtimes"), models: dir.join("models"), state: dir.join("state") };
        let rt = Arc::new(LocalRuntime::new(paths, RuntimeSettings { backend: Some(Backend::Vulkan), ..Default::default() }));
        assert_eq!((rt.status(), rt.endpoint(), rt.models()), (Status::Stopped, None, Ok(vec![])));
        // Calls at the same time share one start and one answer.
        let all: Vec<_> = (0..4).map(|_| {
            let rt = rt.clone();
            std::thread::spawn(move || rt.start())
        }).collect();
        for t in all {
            assert_eq!(t.join().unwrap(), Err("The local AI engine is not installed yet.".to_string()));
        }
        assert!(matches!(rt.status(), Status::Failed { .. }));
        rt.stop();
        assert_eq!(rt.status(), Status::Stopped);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn an_old_start_that_timed_out_leaves_the_newer_engine_alone() {
        let rt = LocalRuntime::new(Paths { runtimes: "x".into(), models: "x".into(), state: "x".into() }, RuntimeSettings::default());
        let (program, args): (&str, &[&str]) = if cfg!(windows) { ("ping", &["-n", "30", "127.0.0.1"]) } else { ("sleep", &["30"]) };
        let child = super::super::hidden(program).args(args).stdout(Stdio::null()).spawn().unwrap();
        {
            let mut st = lock(&rt.inner.state);
            st.generation = 2;
            st.run = Some(Run { job: Job::hold(&child), child, log: Default::default() });
        }
        assert_eq!(rt.inner.give_up(1), STOPPED);
        assert!(rt.pid().is_some());
        assert!(rt.inner.give_up(2).contains("in time"));
        assert!(rt.pid().is_none());
    }

    fn alive(pid: u32) -> bool {
        let out = super::super::hidden("tasklist").args(["/FI", &format!("PID eq {pid}"), "/NH"]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).contains("llama-server")
    }

    fn children(pid: u32) -> Vec<u32> {
        let out = super::super::hidden("powershell").args(["-NoProfile", "-Command", &format!("(Get-CimInstance Win32_Process -Filter 'ParentProcessId={pid}').ProcessId")]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).split_whitespace().filter_map(|s| s.parse().ok()).filter(|p| alive(*p)).collect()
    }

    /// A streamed answer, as an agent would get it: the text of all pieces.
    fn ask(rt: &LocalRuntime, model: &str) -> String {
        let body = json!({"model": model, "stream": true, "max_tokens": 40, "chat_template_kwargs": {"enable_thinking": false},
            "messages": [{"role": "user", "content": "Name three colors. Answer in one short line."}]});
        let (_, reply) = rt.call("POST", "/v1/chat/completions", Some(&body)).unwrap();
        let pieces: Vec<String> = reply
            .lines()
            .filter_map(|l| l.strip_prefix("data: "))
            .filter_map(|d| serde_json::from_str::<Value>(d).ok())
            .filter_map(|v| v["choices"][0]["delta"]["content"].as_str().map(str::to_string))
            .collect();
        println!("  streamed {} pieces: {:?}", pieces.len(), pieces.concat());
        assert!(reply.contains("data: [DONE]"));
        pieces.concat()
    }

    fn state_of(rt: &LocalRuntime, id: &str) -> LoadState {
        rt.models().unwrap().into_iter().find(|m| m.id == id).unwrap().state
    }

    /// Starts the installed engine for real, with the downloaded 0.8B model.
    /// `MU_RT_HOLD=<seconds>` keeps it loaded, to check by hand that killing the test ends it.
    #[test]
    #[ignore]
    fn live_router_load_chat_crash_recover_unload_stop() {
        let scratch = std::env::temp_dir().join(format!("mu rt {}", uuid::Uuid::new_v4()));
        let paths = Paths { state: scratch.clone(), ..Paths::standard(&RuntimeSettings::default()) };
        let rt = Arc::new(LocalRuntime::new(paths.clone(), RuntimeSettings { idle_minutes: 1, ..Default::default() }));
        let id = "qwen3.5-0.8b";

        let t = Instant::now();
        let both: Vec<_> = (0..2).map(|_| {
            let rt = rt.clone();
            std::thread::spawn(move || rt.start())
        }).collect();
        let ports: Vec<u16> = both.into_iter().map(|t| t.join().unwrap().unwrap()).collect();
        assert_eq!(ports[0], ports[1]);
        let pid = rt.pid().unwrap();
        let (url, key) = rt.endpoint().unwrap();
        println!("started in {:?}: pid {pid}, {url}, key of {} chars", t.elapsed(), key.len());
        println!("models: {:?}", rt.models().unwrap());
        assert_eq!(http(ports[0], "GET", "/v1/models", "wrong", None).unwrap().0, 401);

        let t = Instant::now();
        let note = rt.load(id).unwrap();
        println!("loaded in {:?}, note {note:?}, state {:?}", t.elapsed(), state_of(&rt, id));
        assert!(rt.load(id).unwrap().is_none());
        assert!(!ask(&rt, id).is_empty());
        let model_pids = children(pid);
        println!("model processes: {model_pids:?}");
        assert_eq!(model_pids.len(), 1);
        // The model's own port wants the key too.
        let priority = super::super::hidden("powershell").args(["-NoProfile", "-Command", &format!("(Get-Process -Id {pid},{}).PriorityClass", model_pids[0])]).output().unwrap();
        println!("priority: {}", String::from_utf8_lossy(&priority.stdout).split_whitespace().collect::<Vec<_>>().join(", "));
        let netstat = super::super::hidden("netstat").args(["-ano", "-p", "TCP"]).output().unwrap();
        for line in String::from_utf8_lossy(&netstat.stdout).lines().filter(|l| l.contains("LISTENING")) {
            let f: Vec<&str> = line.split_whitespace().collect();
            let owner: u32 = f[4].parse().unwrap();
            if owner == pid || model_pids.contains(&owner) {
                let port: u16 = f[1].rsplit(':').next().unwrap().parse().unwrap();
                let without = http(port, "GET", "/slots", "wrong", None).map(|r| r.0);
                println!("listening: {} (pid {owner}); /slots without the key -> {without:?}", f[1]);
                assert!(f[1].starts_with("127.0.0.1:"));
                assert_eq!(without.unwrap(), 401);
            }
        }

        if let Some(secs) = std::env::var("MU_RT_HOLD").ok().and_then(|s| s.parse().ok()) {
            println!("holding: router {pid} model {}", model_pids[0]);
            std::thread::sleep(Duration::from_secs(secs));
        }

        // Kill it behind mu's back.
        let t = Instant::now();
        super::super::hidden("taskkill").args(["/F", "/PID", &pid.to_string()]).output().unwrap();
        while rt.pid() == Some(pid) || rt.status() != (Status::Running { port: ports[0] }) {
            assert!(t.elapsed() < Duration::from_secs(60), "{:?}", rt.status());
            std::thread::sleep(Duration::from_millis(100));
        }
        let second = rt.pid().unwrap();
        println!("recovered in {:?}: pid {second}, same port and key: {}", t.elapsed(), rt.endpoint() == Some((url, key)));
        std::thread::sleep(Duration::from_secs(1));
        println!("old model processes still alive: {:?}", model_pids.iter().filter(|p| alive(**p)).collect::<Vec<_>>());
        assert!(model_pids.iter().all(|p| !alive(*p)));
        rt.load(id).unwrap();
        assert!(!ask(&rt, id).is_empty());

        // A changed context reaches a running server.
        lock(&rt.inner.state).settings.context.insert(id.into(), 16384);
        rt.unload(id).unwrap();
        println!("unloaded: {:?}", state_of(&rt, id));
        rt.refresh().unwrap();
        rt.load(id).unwrap();
        let (_, body) = rt.call("GET", "/v1/models", None).unwrap();
        println!("after refresh the server runs with --ctx-size 16384: {}", body.contains(r#""--ctx-size","16384""#));
        assert!(body.contains(r#""--ctx-size","16384""#));

        let t = Instant::now();
        while state_of(&rt, id) != LoadState::Sleeping {
            assert!(t.elapsed() < Duration::from_secs(100));
            std::thread::sleep(Duration::from_secs(2));
        }
        println!("asleep after {:?} idle; asking wakes it:", t.elapsed());
        assert!(!ask(&rt, id).is_empty());
        println!("state {:?}", state_of(&rt, id));
        rt.unload(id).unwrap();
        rt.unload(id).unwrap();
        println!("unloaded: {:?}", state_of(&rt, id));

        rt.load(id).unwrap();
        let ours: Vec<u32> = [vec![second], children(second)].concat();
        rt.stop();
        std::thread::sleep(Duration::from_secs(1));
        let left: Vec<_> = ours.iter().filter(|p| alive(**p)).collect();
        println!("stopped: {:?}; ran {ours:?}, still running: {left:?}", rt.status());
        assert!(left.is_empty() && ours.len() == 2);
        assert!(!rt.inner.preset_file().exists());

        // On the processor alone, with a file of the user's own that cannot load.
        let rt = LocalRuntime::new(paths.clone(), RuntimeSettings { backend: Some(Backend::Cpu), ..Default::default() });
        let broken = scratch.join("broken one.gguf");
        fs::write(&broken, gguf::tests::sample()).unwrap();
        let broken = gguf::import(&scratch, &broken).unwrap();
        rt.load(id).unwrap();
        assert!(!ask(&rt, id).is_empty());
        println!("processor only: {}", lock(&rt.inner.state).run.as_ref().map(|r| lock(&r.log).since(0)).unwrap().contains("--device"));
        let failed = rt.load(&broken.id);
        println!("broken file: {failed:?}, state {:?}", state_of(&rt, &broken.id));
        assert!(failed.unwrap_err().contains("model file could not be read"));

        // Killed again and again: mu gives up and says why.
        let t = Instant::now();
        let mut kills = 0;
        while !matches!(rt.status(), Status::Failed { .. }) {
            assert!(t.elapsed() < Duration::from_secs(120));
            if let (Status::Running { .. }, Some(pid)) = (rt.status(), rt.pid()) {
                super::super::hidden("taskkill").args(["/F", "/PID", &pid.to_string()]).output().unwrap();
                kills += 1;
                std::thread::sleep(Duration::from_millis(600));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        println!("after {kills} kills in {:?}: {:?}", t.elapsed(), rt.status());
        assert_eq!((kills, rt.pid(), rt.endpoint()), (4, None, None));
        assert!(matches!(rt.status(), Status::Failed { reason } if !reason.contains("model file")));
        let _ = fs::remove_dir_all(scratch);
    }

    #[test]
    fn the_engine_gets_no_proxy_when_mu_is_offline() {
        let _offline = crate::local_ai::mode::TestMode::offline();
        let server = LocalRuntime::new(Paths { runtimes: "r".into(), models: "m".into(), state: "s".into() }, Default::default());
        let cmd = server.inner.command(Path::new("llama-server"), &Default::default(), 1, "k");
        assert!(!cmd.get_envs().any(|(name, value)| value.is_some() && name.to_string_lossy().to_ascii_uppercase().ends_with("_PROXY")));
    }
}
