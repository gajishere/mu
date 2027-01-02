//! mu's own engine (`local_runtime`) as the app uses it: one runtime for the process, and what
//! runs and the settings page call. Except where said, everything here blocks: never call it from
//! the UI thread, or from a tokio thread without `spawn_blocking`.

// The settings page, built later, calls what nothing else does yet.
#![allow(dead_code)]

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::Instant;

use tokio::sync::watch;
use tokio::task::futures::TaskLocalFuture;

use super::{LocalAiSettings, LocalModel, LocalServer, MANAGED_ENDPOINT, set_found};
use crate::local_runtime::catalog::{self, Catalog, Role};
use crate::local_runtime::fit::{self, Recommendation};
use crate::local_runtime::hardware::{self, Hardware};
use crate::local_runtime::server::{LoadState, LocalRuntime, ModelState, Status};
use crate::local_runtime::{Backend, Paths, RuntimeSettings, download, gguf};

/// The id of mu's own server in Settings and in `local/mu/…` model ids.
pub const MANAGED_ID: &str = "mu";

struct Engine {
    rt: Arc<LocalRuntime>,
    settings: RuntimeSettings,
    paths: Paths,
    /// The settings changed while it ran, so it still runs with the old ones.
    stale: bool,
}

static ENGINE: Mutex<Option<Engine>> = Mutex::new(None);
/// Runs and requests that are using the engine now.
static USERS: AtomicUsize = AtomicUsize::new(0);
/// Who uses the engine's memory, and who waits to.
#[derive(Default)]
struct Places {
    /// The models in use, and how many hold each.
    held: HashMap<String, usize>,
    /// Who waits for a turn, in order of arrival.
    line: VecDeque<(u64, String)>,
    arrived: u64,
}
static PLACES: LazyLock<Mutex<Places>> = LazyLock::new(Default::default);
static FREED: LazyLock<watch::Sender<()>> = LazyLock::new(|| watch::channel(()).0);
static QUITTING: AtomicBool = AtomicBool::new(false);
static CHANGED: LazyLock<watch::Sender<()>> = LazyLock::new(|| watch::channel(()).0);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The one runtime, told the saved settings, and where it keeps its files. Created when first
/// needed. Does not block.
fn engine() -> (Arc<LocalRuntime>, Paths) {
    let want = super::snapshot().engine;
    let mut held = lock(&ENGINE);
    if let Some(e) = held.as_mut() {
        let busy = USERS.load(Ordering::SeqCst) > 0 || matches!(e.rt.status(), Status::Starting | Status::Running { .. });
        // Another models folder needs another runtime, once this one is idle.
        if busy || e.paths.models == Paths::standard(&want).models {
            if e.settings != want {
                e.rt.set_settings(want.clone());
                e.settings = want;
                e.stale = busy;
            }
            return (e.rt.clone(), e.paths.clone());
        }
    }
    let paths = Paths::standard(&want);
    let rt = Arc::new(LocalRuntime::new(paths.clone(), want.clone()));
    *held = Some(Engine { rt: rt.clone(), settings: want, paths: paths.clone(), stale: false });
    (rt, paths)
}

/// The runtime, if there is one already. Does not block.
fn existing() -> Option<Arc<LocalRuntime>> {
    lock(&ENGINE).as_ref().map(|e| e.rt.clone())
}

fn startable() -> Result<Arc<LocalRuntime>, String> {
    if QUITTING.load(Ordering::SeqCst) || !super::snapshot().engine.enabled {
        return Err("Local AI on this PC is switched off in Settings".into());
    }
    Ok(engine().0)
}

/// `MANAGED_ENDPOINT`: only where a running engine is. It never starts or waits for one.
fn endpoint_now(_: &LocalServer) -> Result<(String, Option<String>), String> {
    let rt = existing();
    match rt.as_ref().and_then(|r| r.endpoint()) {
        Some((url, key)) => {
            crate::secrets::also_hide(&key);
            Ok((url, Some(key)))
        }
        None => Err(match rt.map(|r| r.status()) {
            Some(Status::Failed { reason }) => reason,
            _ => "The local AI engine on this PC isn't running".into(),
        }),
    }
}

// --- Life cycle -----------------------------------------------------------------------------

/// Called once when the app starts. Does not block.
pub fn init() {
    let _ = MANAGED_ENDPOINT.set(endpoint_now);
    if super::snapshot().engine.enabled {
        std::thread::spawn(publish_models);
    }
}

/// mu is quitting: ends the engine and any download, and starts nothing again.
pub fn shutdown() {
    QUITTING.store(true, Ordering::SeqCst);
    CANCEL.store(true, Ordering::SeqCst);
    if let Some(rt) = existing() {
        rt.stop();
    }
}

/// Held while something uses the engine: a place for one model.
pub struct InUse(String);

impl Places {
    fn room(&self, model: &str, most: usize) -> bool {
        self.held.contains_key(model) || self.held.len() < most
    }

    fn take(&mut self, model: &str) -> InUse {
        *self.held.entry(model.into()).or_default() += 1;
        USERS.fetch_add(1, Ordering::SeqCst);
        InUse(model.into())
    }
}

impl InUse {
    /// A place for `model` at once: none while `most` other models are in use, or while anybody
    /// waits, who came first.
    fn try_new(model: &str, most: usize) -> Option<Self> {
        let mut places = lock(&PLACES);
        (places.line.is_empty() && places.room(model, most)).then(|| places.take(model))
    }

    /// Waits for a place. The engine keeps `most` models in memory and refuses to load another
    /// while they are answering, so the others take turns, in the order they came.
    async fn wait(model: &str, most: usize) -> Self {
        let mut freed = FREED.subscribe();
        if let Some(place) = Self::try_new(model, most) {
            return place;
        }
        let turn = Turn::join(model);
        loop {
            let place = {
                let mut places = lock(&PLACES);
                let mine = places.line.front().is_some_and(|w| w.0 == turn.0) && places.room(model, most);
                mine.then(|| {
                    places.line.pop_front();
                    places.take(model)
                })
            };
            if let Some(place) = place {
                return place;
            }
            // The sender is a static: it can't be gone.
            let _ = freed.changed().await;
        }
    }
}

impl Drop for InUse {
    fn drop(&mut self) {
        let mut places = lock(&PLACES);
        if let Some(n) = places.held.get_mut(&self.0) {
            *n -= 1;
            if *n == 0 {
                places.held.remove(&self.0);
            }
        }
        drop(places);
        USERS.fetch_sub(1, Ordering::SeqCst);
        FREED.send_replace(());
    }
}

tokio::task_local! {
    static QUEUED: watch::Sender<bool>;
}

/// Runs `work`, telling `queued` while it waits for its turn at a model.
pub fn watch_turns<F: Future>(queued: watch::Sender<bool>, work: F) -> TaskLocalFuture<watch::Sender<bool>, F> {
    QUEUED.scope(queued, work)
}

/// A place in the line, left when dropped (served, or given up).
struct Turn(u64);

impl Turn {
    fn join(model: &str) -> Self {
        let mut places = lock(&PLACES);
        places.arrived += 1;
        let number = places.arrived;
        places.line.push_back((number, model.into()));
        drop(places);
        let _ = QUEUED.try_with(|q| q.send_replace(true));
        CHANGED.send_replace(());
        Turn(number)
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        lock(&PLACES).line.retain(|w| w.0 != self.0);
        let _ = QUEUED.try_with(|q| q.send_replace(false));
        // The next in line looks again.
        FREED.send_replace(());
        CHANGED.send_replace(());
    }
}

/// Waits until the engine can answer with `model`: for its turn if other models are in use, then
/// starts it and loads the model. The note is for the user. Dropping the wait (Stop) ends the wait
/// for a turn at once, and leaves a start already under way to finish on its own.
pub async fn ready(model: &str) -> Result<(InUse, Option<String>), String> {
    let most = most_loaded();
    let using = InUse::wait(model, most).await;
    let model = model.to_string();
    let note = tokio::task::spawn_blocking(move || load_held(&model)).await.map_err(|e| format!("The local AI engine could not be started: {e}"))??;
    Ok((using, note))
}

fn most_loaded() -> usize {
    super::snapshot().engine.max_loaded.max(1) as usize
}

/// Which server process the models were in memory of, and which they were, when last looked.
static LOADED: Mutex<(Option<u32>, Vec<String>)> = Mutex::new((None, Vec::new()));

fn remember(rt: &LocalRuntime) {
    let models = rt.models().unwrap_or_default();
    let loaded = models.into_iter().filter(|m| matches!(m.state, LoadState::Loaded | LoadState::Sleeping)).map(|m| m.id);
    *lock(&LOADED) = (rt.pid(), loaded.collect());
}

/// The models in memory, or on their way there. Does not block.
pub fn in_memory() -> Vec<String> {
    let mut out: Vec<String> = lock(&PLACES).held.keys().cloned().collect();
    if let Some(rt) = existing() {
        let loaded = lock(&LOADED);
        if loaded.0.is_some() && loaded.0 == rt.pid() {
            out.extend(loaded.1.iter().cloned());
        }
    }
    out
}

/// Brings `model` into memory ahead of its first question. Does nothing while another model is in
/// use, and stops loading as soon as somebody needs another one.
pub fn warm(model: &str) {
    let Some(_place) = InUse::try_new(model, 1) else { return };
    let loading = AtomicBool::new(true);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while loading.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(100));
                if lock(&PLACES).line.iter().any(|w| w.1 != model) && loading.load(Ordering::SeqCst) {
                    // Refused until the server has begun to load it: tried again.
                    let _ = unload(model);
                }
            }
        });
        let _ = load_held(model);
        loading.store(false, Ordering::SeqCst);
    });
}

/// Models somebody is waiting for, once for each who waits.
static WAITING: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct Waiting(String);

impl Waiting {
    fn new(model: &str) -> Self {
        lock(&WAITING).push(model.into());
        CHANGED.send_replace(());
        Waiting(model.into())
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        let mut held = lock(&WAITING);
        if let Some(at) = held.iter().position(|m| *m == self.0) {
            held.swap_remove(at);
        }
        drop(held);
        CHANGED.send_replace(());
    }
}

/// What a request to `model` is waiting for right now, if anything. Does not block.
pub fn waiting(model: &str) -> Option<&'static str> {
    {
        let places = lock(&PLACES);
        if !places.held.contains_key(model) && places.line.iter().any(|w| w.1 == model) {
            return Some("Waiting for another local model");
        }
    }
    if !lock(&WAITING).iter().any(|m| m == model) {
        return None;
    }
    let running = existing().is_some_and(|rt| matches!(rt.status(), Status::Running { .. }));
    Some(if running { "Loading model" } else { "Starting" })
}

/// Starts the engine if needed and brings a model into memory. The note says so when it had to
/// take less context. Says so at once when other models are in use.
pub fn load(model: &str) -> Result<Option<String>, String> {
    let _place = InUse::try_new(model, most_loaded())
        .ok_or("Another local model is in use right now. Load this one when it has finished.")?;
    load_held(model)
}

/// [`load`] for somebody who has a place.
fn load_held(model: &str) -> Result<Option<String>, String> {
    static LOADING: Mutex<()> = Mutex::new(());
    let rt = startable()?;
    let mut waiting = (!matches!(rt.status(), Status::Running { .. })).then(|| Waiting::new(model));
    rt.start()?;
    let _one_at_a_time = match LOADING.try_lock() {
        Ok(held) => held,
        Err(_) => {
            waiting.get_or_insert_with(|| Waiting::new(model));
            lock(&LOADING)
        }
    };
    if rt.models()?.iter().any(|m| m.id == model && matches!(m.state, LoadState::Loaded | LoadState::Sleeping)) {
        remember(&rt);
        return Ok(None);
    }
    waiting.get_or_insert_with(|| Waiting::new(model));
    // Starting is over, loading begins.
    CHANGED.send_replace(());
    let note = rt.load(model);
    remember(&rt);
    // The context may be smaller now, and Pi has to be told the real one.
    publish_models();
    note
}

/// After a request to `model` failed: whether the engine, or the model's own process, stopped
/// under it, so that asking once more may work. Never once the engine gave up.
pub fn stopped_since(model: &str, since: Instant) -> bool {
    let Some(rt) = existing() else { return false };
    // The watcher looks every quarter second, and the router needs as long to see a model die.
    std::thread::sleep(std::time::Duration::from_millis(600));
    let was_loaded = {
        let loaded = lock(&LOADED);
        loaded.0.is_some() && loaded.0 == rt.pid() && loaded.1.iter().any(|m| m == model)
    };
    let gone = || rt.models().is_ok_and(|all| !all.iter().any(|m| m.id == model && matches!(m.state, LoadState::Loaded | LoadState::Sleeping)));
    !matches!(rt.status(), Status::Failed { .. } | Status::Stopped) && (rt.crashed_since(since) || (was_loaded && gone()))
}

/// The model has less context than asked, because memory ran out when it was loaded.
pub fn short_of_memory(model: &str) -> bool {
    existing().is_some_and(|rt| rt.shrunk(model))
}

/// Takes a model out of memory.
pub fn unload(model: &str) -> Result<(), String> {
    match existing() {
        Some(rt) if matches!(rt.status(), Status::Running { .. }) => {
            let out = rt.unload(model);
            remember(&rt);
            out
        }
        _ => Ok(()),
    }
}

/// Turns mu's engine on or off in `local`. Cheap: then save the config and call [`apply`].
pub fn set_enabled(local: &mut LocalAiSettings, on: bool) {
    local.engine.enabled = on;
    local.sync_managed();
}

/// After the saved settings changed: stops a disabled engine, restarts one that runs with old
/// settings and that nothing is using (a used one takes them at its next start), and lists the
/// models again.
pub fn apply() {
    let (rt, _) = engine();
    if !super::snapshot().engine.enabled {
        rt.stop();
    } else if USERS.load(Ordering::SeqCst) == 0
        && lock(&ENGINE).as_mut().is_some_and(|e| std::mem::take(&mut e.stale))
        && matches!(rt.status(), Status::Running { .. })
    {
        rt.stop();
        // A failed start shows in the status.
        let _ = engine().0.start();
    }
    publish_models();
}

// --- Models ---------------------------------------------------------------------------------

/// The engine's models as Settings and Pi know them.
fn described(list: Vec<ModelState>, catalog: &Catalog) -> Vec<LocalModel> {
    list.into_iter()
        .map(|m| {
            let known = catalog.models.iter().find(|c| c.id == m.id);
            let can = |what: &str| known.is_some_and(|c| c.capabilities.iter().any(|x| x == what));
            // A file of the user's own says nothing but its name.
            let switch = super::server::template_switch(known.map_or(m.id.as_str(), |c| c.family.as_str()));
            let reasoning = if known.is_some() { can("reasoning") } else { switch };
            LocalModel {
                context_window: m.context.into(),
                tools: known.map(|_| can("tools")),
                vision: m.vision && can("vision"),
                reasoning,
                thinking_format: if reasoning && switch { "qwen-chat-template".into() } else { String::new() },
                id: m.id,
                name: m.name,
                ..Default::default()
            }
        })
        .collect()
}

/// What mu's server offers, running or not. Never starts it.
pub fn listed() -> Vec<LocalModel> {
    if !super::snapshot().engine.enabled {
        return Vec::new();
    }
    described(engine().0.list(), catalog::built_in())
}

/// Reads the models again and tells the pickers (see [`changes`]).
pub fn publish_models() {
    set_found(MANAGED_ID, listed());
    CHANGED.send_replace(());
}

/// Fires whenever mu's server or its models changed.
pub fn changes() -> watch::Receiver<()> {
    CHANGED.subscribe()
}

/// Refused while the model is in memory.
fn not_loaded(rt: &LocalRuntime, model: &str) -> Result<(), String> {
    let busy = |s| matches!(s, LoadState::Loaded | LoadState::Loading | LoadState::Sleeping);
    if rt.models()?.iter().any(|m| m.id == model && busy(m.state)) {
        return Err("This model is loaded. Unload it first.".into());
    }
    Ok(())
}

/// The files that go with a downloaded model, leaving those another downloaded model needs.
fn removable(catalog: &Catalog, model: &str, dir: &Path) -> Result<Vec<PathBuf>, String> {
    let this = catalog.models.iter().find(|m| m.id == model).ok_or("Only a model mu downloaded can be deleted")?;
    let mut out = Vec::new();
    for file in &this.files {
        let other = catalog.models.iter().find(|m| m.id != this.id && m.installed(dir) && m.required().any(|f| f.local_name() == file.local_name()));
        match other {
            Some(other) if file.role == Role::Model => return Err(format!("{} needs this model's file. Delete {} first.", other.name, other.name)),
            Some(_) => {}
            None => out.push(dir.join(file.local_name())),
        }
    }
    Ok(out)
}

/// Deletes a catalog model's files from mu's models folder.
pub fn delete(model: &str) -> Result<(), String> {
    if lock(&DOWNLOAD).as_ref().is_some_and(|d| d.model == model && d.state == DownloadState::Running) {
        return Err("This model is still downloading. Pause it first.".into());
    }
    let (rt, paths) = engine();
    not_loaded(&rt, model)?;
    for path in removable(catalog::built_in(), model, &paths.models)? {
        download::discard(&path);
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("Could not delete {}: {e}", path.display())),
        }
    }
    // A running engine that cannot be told now reads the list at its next start.
    let _ = rt.refresh();
    publish_models();
    Ok(())
}

/// Adds the user's own `.gguf` file where it is, and returns its model id.
pub fn import(path: &Path) -> Result<String, String> {
    let (rt, paths) = engine();
    let added = gguf::import(&paths.state, path).map_err(|e| format!("{e:#}"))?;
    let _ = rt.refresh();
    publish_models();
    Ok(added.id)
}

/// Takes an added file off the list. The file stays.
pub fn forget(model: &str) -> Result<(), String> {
    let (rt, paths) = engine();
    not_loaded(&rt, model)?;
    gguf::forget(&paths.state, model).map_err(|e| format!("{e:#}"))?;
    let _ = rt.refresh();
    publish_models();
    Ok(())
}

// --- Downloads ------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Engine,
    Model,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DownloadState {
    Running,
    Paused,
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct Download {
    pub model: String,
    pub vision: bool,
    /// What `done` and `total` are counting.
    pub part: Part,
    pub stage: download::Stage,
    /// Bytes; 0 of 0 until the first of them.
    pub done: u64,
    pub total: u64,
    pub state: DownloadState,
}

static DOWNLOAD: Mutex<Option<Download>> = Mutex::new(None);
static CANCEL: AtomicBool = AtomicBool::new(false);
static DISCARD: AtomicBool = AtomicBool::new(false);

fn backend(settings: &RuntimeSettings, paths: &Paths) -> Backend {
    settings.backend.unwrap_or_else(|| hardware::detect(&paths.models).backend())
}

fn report(part: Part) -> impl FnMut(download::Progress) {
    move |p| {
        if let Some(d) = lock(&DOWNLOAD).as_mut() {
            (d.part, d.stage, d.done, d.total) = (part, p.stage, p.done, p.total);
        }
    }
}

/// Downloads the engine (if missing) and a catalog model, `vision` with the part that reads
/// pictures. For a file of the user's own only the engine is needed. One at a time. Returns when done, paused or failed; calling again resumes.
pub fn install(model: &str, vision: bool) -> Result<(), String> {
    let chosen = catalog::built_in().models.iter().find(|m| m.id == model);
    let (rt, paths) = engine();
    if chosen.is_none() && !gguf::imported(&paths.state).iter().any(|m| m.id == model) {
        return Err("mu does not offer that model".into());
    }
    let backend = backend(&super::snapshot().engine, &paths);
    {
        let mut held = lock(&DOWNLOAD);
        if held.as_ref().is_some_and(|d| d.state == DownloadState::Running) {
            return Err("Another download is running".into());
        }
        CANCEL.store(false, Ordering::SeqCst);
        DISCARD.store(false, Ordering::SeqCst);
        *held = Some(Download { model: model.into(), vision, part: Part::Engine, stage: download::Stage::Downloading, done: 0, total: 0, state: DownloadState::Running });
    }
    let result = download::install_runtime(backend, &paths.runtimes, &CANCEL, &mut report(Part::Engine))
        .and_then(|_| chosen.map_or(Ok(()), |m| download::model(m, vision, &paths.models, &CANCEL, &mut report(Part::Model))));
    let mut held = lock(&DOWNLOAD);
    match &result {
        Ok(()) => *held = None,
        Err(download::Error::Cancelled) if DISCARD.load(Ordering::SeqCst) => {
            drop_partial(model, backend, &paths);
            *held = None;
        }
        Err(e) => {
            if let Some(d) = held.as_mut() {
                d.state = if *e == download::Error::Cancelled { DownloadState::Paused } else { DownloadState::Failed(e.to_string()) };
            }
        }
    }
    drop(held);
    result.map_err(|e| e.to_string())?;
    let _ = rt.refresh();
    publish_models();
    Ok(())
}

/// A download that runs, or that the page offers to go on with. Does not block.
pub fn downloading() -> bool {
    lock(&DOWNLOAD).is_some()
}

/// Stops the running download and keeps what is there. Does not block.
pub fn pause() {
    CANCEL.store(true, Ordering::SeqCst);
}

fn drop_partial(model: &str, backend: Backend, paths: &Paths) {
    download::discard_runtime(backend, &paths.runtimes);
    for file in catalog::built_in().models.iter().filter(|m| m.id == model).flat_map(|m| &m.files) {
        download::discard(&paths.models.join(file.local_name()));
    }
}

/// Throws away a model's unfinished download, stopping it if it runs. Finished files stay.
pub fn discard(model: &str) {
    let (_, paths) = engine();
    let backend = backend(&super::snapshot().engine, &paths);
    let mut held = lock(&DOWNLOAD);
    match held.as_ref() {
        Some(d) if d.state == DownloadState::Running => {
            if d.model == model {
                DISCARD.store(true, Ordering::SeqCst);
                CANCEL.store(true, Ordering::SeqCst);
            }
            return;
        }
        Some(d) if d.model == model => *held = None,
        _ => {}
    }
    drop_partial(model, backend, &paths);
}

// --- For the settings page ------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub enabled: bool,
    pub status: Status,
    pub engine_installed: bool,
    /// Downloaded and added models, with whether each is in memory.
    pub models: Vec<ModelState>,
    pub hardware: Hardware,
    pub recommendation: Recommendation,
    pub download: Option<Download>,
}

/// Everything the page shows. Works while the engine is off.
pub fn snapshot() -> Snapshot {
    // Measured with nothing of mu's loaded, or its own model counts as somebody else's.
    static MEASURED: Mutex<Option<Hardware>> = Mutex::new(None);
    let settings = super::snapshot().engine;
    let (rt, paths) = engine();
    let models = rt.models().unwrap_or_else(|_| rt.list());
    let loaded = models.iter().any(|m| !matches!(m.state, LoadState::Unloaded | LoadState::Failed));
    let earlier = loaded.then(|| lock(&MEASURED).clone()).flatten();
    let hardware = earlier.unwrap_or_else(|| {
        let now = hardware::detect(&paths.models);
        if !loaded {
            *lock(&MEASURED) = Some(now.clone());
        }
        now
    });
    let wanted = settings.backend.unwrap_or_else(|| hardware.backend());
    Snapshot {
        enabled: settings.enabled,
        status: rt.status(),
        engine_installed: download::runtimes(&paths.runtimes).iter().any(|r| r.1 == wanted || wanted == Backend::Cpu),
        recommendation: fit::recommend(&hardware, catalog::built_in(), settings.backend, &paths),
        models,
        hardware,
        download: lock(&DOWNLOAD).clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::waiting as waiting_for;
    use super::*;
    use crate::local_ai::LocalServerKind;

    #[test]
    fn mus_server_is_listed_only_while_its_engine_is_on() {
        let own = LocalServer { id: "ollama".into(), enabled: true, ..Default::default() };
        let mut local = LocalAiSettings { servers: vec![own.clone()], ..Default::default() };
        set_enabled(&mut local, true);
        set_enabled(&mut local, true);
        let mu = local.server(MANAGED_ID).unwrap();
        assert_eq!((mu.name.as_str(), mu.kind, mu.enabled, local.servers.len()), ("This PC", LocalServerKind::Managed, true, 2));
        let back: LocalAiSettings = toml::from_str(&toml::to_string_pretty(&local).unwrap()).unwrap();
        assert_eq!(back, local);
        // A settings file from before the engine, and one with a field of a later mu.
        let old: LocalAiSettings = toml::from_str("mode = \"Hybrid\"\n[engine]\nlater = 1\n").unwrap();
        assert_eq!(old.engine, RuntimeSettings::default());
        set_enabled(&mut local, false);
        assert_eq!(local.servers, [own]);
    }

    /// The places are one for the process.
    static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[tokio::test]
    async fn turns_are_taken_in_the_order_of_arrival() {
        let _mine = ONE_AT_A_TIME.lock().await;
        let settle = || tokio::time::sleep(std::time::Duration::from_millis(50));
        let first = InUse::wait("a", 1).await;
        let order = Arc::new(Mutex::new(Vec::new()));
        let mut waiting = Vec::new();
        // "b" waits, then more for "a": they may not go on sharing the place ahead of it.
        for (name, model) in [("b", "b"), ("a2", "a"), ("a3", "a"), ("c", "c")] {
            let order = order.clone();
            waiting.push(tokio::spawn(async move {
                let place = InUse::wait(model, 1).await;
                lock(&order).push(name);
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                drop(place);
            }));
            settle().await;
        }
        assert!(InUse::try_new("a", 1).is_none(), "nobody jumps the line");
        assert_eq!(waiting_for("b"), Some("Waiting for another local model"));
        assert_eq!(waiting_for("a"), None, "a stage of \"a\" is answering");
        drop(first);
        for task in waiting {
            tokio::time::timeout(std::time::Duration::from_secs(5), task).await.unwrap().unwrap();
        }
        assert_eq!(*lock(&order), ["b", "a2", "a3", "c"]);
        assert!(lock(&PLACES).held.is_empty() && lock(&PLACES).line.is_empty());
    }

    #[tokio::test]
    async fn a_wait_for_a_turn_is_told_and_the_load_button_does_not_wait() {
        let _mine = ONE_AT_A_TIME.lock().await;
        let settle = || tokio::time::sleep(std::time::Duration::from_millis(50));
        let first = InUse::wait("a", 1).await;
        assert!(load("b").unwrap_err().starts_with("Another local model is in use"));
        let (tx, rx) = watch::channel(false);
        let second = tokio::spawn(watch_turns(tx, InUse::wait("b", 1)));
        settle().await;
        assert!(*rx.borrow());
        drop(first);
        let second = tokio::time::timeout(std::time::Duration::from_secs(5), second).await.unwrap().unwrap();
        assert!(!*rx.borrow());
        drop(second);
    }

    #[tokio::test]
    async fn a_second_model_waits_for_the_first_and_stop_ends_the_wait() {
        let _mine = ONE_AT_A_TIME.lock().await;
        let soon = std::time::Duration::from_millis(100);
        let first = InUse::wait("a", 1).await;
        // The same model shares the place.
        let again = InUse::wait("a", 1).await;
        // Giving up is dropping the wait: it leaves nothing held.
        assert!(tokio::time::timeout(soon, InUse::wait("b", 1)).await.is_err());
        let second = tokio::spawn(InUse::wait("b", 1));
        drop(first);
        tokio::time::sleep(soon).await;
        assert!(!second.is_finished());
        drop(again);
        let second = tokio::time::timeout(std::time::Duration::from_secs(5), second).await.unwrap().unwrap();
        assert!(InUse::try_new("a", 1).is_none() && InUse::try_new("a", 2).is_some());
        drop(second);
        assert!(lock(&PLACES).held.is_empty() && lock(&PLACES).line.is_empty());
    }

    #[test]
    fn engine_models_carry_what_the_catalog_says() {
        let state = |id: &str, vision| ModelState { id: id.into(), name: id.into(), context: 16_384, vision, state: LoadState::Unloaded };
        let out = described(vec![state("qwen3.5-0.8b", true), state("qwen3.5-4b", false), state("file-qwen-x", false), state("file-llama", false)], catalog::built_in());
        let bolt = described(vec![state("nemotron-3.5-bolt-e2b", false), state("file-nemotron-3.5-bolt-x", false), state("file-nemotron-mini", false)], catalog::built_in());
        assert_eq!(bolt.iter().map(|m| (m.reasoning, m.thinking_format.as_str())).collect::<Vec<_>>(), [(true, "qwen-chat-template"), (true, "qwen-chat-template"), (false, "")]);
        let flags: Vec<_> = out.iter().map(|m| (m.tools, m.vision, m.reasoning, !m.thinking_format.is_empty(), m.context_window)).collect();
        assert_eq!(
            flags,
            [(Some(true), true, true, true, 16_384), (Some(true), false, true, true, 16_384), (None, false, true, true, 16_384), (None, false, false, false, 16_384)]
        );
    }

    #[test]
    fn deleting_takes_only_the_models_own_files() {
        let catalog = catalog::built_in();
        let dir = Path::new("no-such-folder");
        let files = removable(catalog, "qwen3.5-0.8b", dir).unwrap();
        assert_eq!(files, [dir.join("Qwen3.5-0.8B-Q4_K_M.gguf"), dir.join("Qwen3.5-0.8B-mmproj-F16.gguf")]);
        assert!(removable(catalog, "file-mine", dir).is_err());
        assert!(removable(catalog, "../x", dir).is_err());
    }
}
