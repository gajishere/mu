//! Settings, "Local AI": where AI runs, mu's own engine and its models, and other local servers.
//! Also the small marks elsewhere that say a model is local.

use std::path::Path;
use std::time::Instant;

use super::*;
use crate::cleanup::size_label;
use crate::local_ai::engine::{self, Download, DownloadState, Part};
use crate::local_ai::{self, AiMode, DEFAULT_ADDRESSES, LocalAiSettings, LocalModel, LocalServer, LocalServerKind, ServerError, mode};
use crate::local_runtime::catalog::{self, Model};
use crate::local_runtime::download::Stage;
use crate::local_runtime::fit::{self, Fit, Recommendation, Speed};
use crate::local_runtime::hardware::{Hardware, Vendor};
use crate::local_runtime::server::{LoadState, ModelState, Status};
use crate::local_runtime::{Backend, LLAMA_BUILD, Paths, RuntimeSettings, download, gguf};
use crate::mewstro;
use crate::ui::a11y::{a11y_button, a11y_option, settings_controls_interactive};
use crate::ui::model_logos::{self, Logo};
use crate::ui::palette::corner;
use crate::ui::primitives::{BadgeTone, ButtonVariant, action_button, status_badge};
use crate::ui::theme::ts;

const KEY_HINT: &str = "Only if the server asks for one";

const WEB_NOTE: &str = "Searches go to Exa, a free service.";
const OFFLINE_NOTE: &str = "No internet for mu and its agents, and no phone connection. Programs they start may still get around it.";
const ONLINE_NOTE: &str = "Only AI stays local. Web pages and commands still use the internet, and extensions you added may use cloud AI.";

/// What the page shows of this PC, as last looked at. Looking blocks, so it never happens while drawing.
struct Seen {
    pc: engine::Snapshot,
    /// Bytes each catalog model takes on the disk; none for one that isn't complete.
    sizes: HashMap<String, u64>,
    /// Bytes that are here of each catalog model whose download never finished.
    partial: HashMap<String, u64>,
    own: Vec<gguf::Imported>,
    /// What the engines that are here run on.
    engines: Vec<Backend>,
    models_dir: PathBuf,
    log: PathBuf,
}

fn look() -> Seen {
    let pc = engine::snapshot();
    let paths = Paths::standard(&local_ai::snapshot().engine);
    let on_disk = |m: &Model| m.files.iter().filter(|f| f.is_in(&paths.models)).map(|f| f.size).sum();
    let begun = |m: &Model| m.required().map(|f| if f.is_in(&paths.models) { f.size } else { download::partial_bytes(&paths.models.join(f.local_name())) }).sum::<u64>();
    Seen {
        pc,
        sizes: catalog::built_in().models.iter().filter(|m| m.installed(&paths.models)).map(|m| (m.id.clone(), on_disk(m))).collect(),
        partial: catalog::built_in().models.iter().filter(|m| !m.installed(&paths.models)).map(|m| (m.id.clone(), begun(m))).filter(|(_, n)| *n > 0).collect(),
        own: gguf::imported(&paths.state),
        engines: download::runtimes(&paths.runtimes).into_iter().map(|r| r.1).collect(),
        models_dir: paths.models,
        log: paths.state.join("server.log"),
    }
}

#[derive(Clone)]
enum Asked {
    Busy,
    Models(usize),
    Failed(String),
}

#[derive(Default)]
struct Form {
    /// The server being changed; `None` adds one.
    id: Option<String>,
    busy: bool,
    error: Option<String>,
    /// It did not answer, but may do so later.
    anyway: bool,
}

pub(super) struct LocalAi {
    seen: Option<Seen>,
    looking: bool,
    open: bool,
    /// The setup shows the models, or a download that runs behind its later steps.
    in_setup: bool,
    polling: bool,
    /// A download was asked for and has not ended.
    installing: bool,
    /// The model it is for.
    current: String,
    /// Models that download after it.
    queue: VecDeque<String>,
    /// Pause or Cancel was pressed.
    stopping: bool,
    /// This download has an engine part before the model.
    two_parts: bool,
    /// How much of the current part was there at the last looks, to tell the time left.
    pace: VecDeque<(Instant, u64)>,
    /// Where the progress bar stands and where it comes from; counted, so each step glides once.
    bar: (f32, f32, usize),
    /// What is being done to a model, by its id.
    doing: HashMap<String, &'static str>,
    /// What went wrong, or is worth knowing: by model id, server id, or the name of a section.
    notes: HashMap<String, String>,
    /// "Delete" or "Remove" was pressed once for this.
    sure: Option<String>,
    advanced: bool,
    scanning: bool,
    scanned: bool,
    found: Vec<(LocalServer, Result<Vec<LocalModel>, ServerError>)>,
    asked: HashMap<String, Asked>,
    /// The server whose models are shown.
    unfolded: Option<String>,
    form: Option<Form>,
    name: Entity<InputState>,
    address: Entity<InputState>,
    key: Entity<InputState>,
}

impl LocalAi {
    pub(super) fn new(window: &mut Window, cx: &mut Context<MuApp>) -> Self {
        let mut input = |hint: &str, hidden: bool| cx.new(|cx| InputState::new(window, cx).placeholder(hint.to_string()).masked(hidden));
        let (name, address, key) = (input("For example: Office PC", false), input("For example: http://192.168.1.20:11434", false), input(KEY_HINT, true));
        for field in [&name, &address, &key] {
            cx.subscribe_in(field, window, |this: &mut MuApp, _, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.local_ai_do(Act::SaveForm { anyway: false }, window, cx);
                }
            })
            .detach();
        }
        Self {
            name,
            address,
            key,
            seen: None,
            looking: false,
            open: false,
            in_setup: false,
            polling: false,
            installing: false,
            current: String::new(),
            queue: VecDeque::new(),
            stopping: false,
            two_parts: false,
            pace: VecDeque::new(),
            bar: (0., 0., 0),
            doing: HashMap::new(),
            notes: HashMap::new(),
            sure: None,
            advanced: false,
            scanning: false,
            scanned: false,
            found: Vec::new(),
            asked: HashMap::new(),
            unfolded: None,
            form: None,
        }
    }

    /// Changes with what the button of a note says (`can_get_model`).
    pub(super) fn sig(&self) -> u64 {
        let here = self.seen.as_ref().map_or(0, |s| s.sizes.len() as u64 + 1);
        here << 2 | u64::from(self.installing) << 1 | u64::from(engine::downloading())
    }

    /// Something on the page is moving, so it is looked at every second.
    fn active(&self) -> bool {
        let Some(s) = &self.seen else { return true };
        self.installing
            || !self.doing.is_empty()
            || s.pc.status == Status::Starting
            || s.pc.models.iter().any(|m| m.state == LoadState::Loading)
            || s.pc.download.as_ref().is_some_and(|d| d.state == DownloadState::Running)
    }
}

/// Everything a button on the page can do.
#[derive(Clone, Debug, PartialEq)]
enum Act {
    Mode(AiMode),
    /// Web search for local models: the Local only switch or the other one, and on or off.
    Web(bool, bool),
    Offline(bool),
    SetUp(String, bool),
    Pause,
    Cancel(String),
    Look,
    Power(bool),
    TryIt(String),
    Load(String),
    Unload(String),
    Sure(String),
    Keep,
    Delete(String),
    AddFile,
    Forget(String),
    Advanced,
    Engine(Change),
    PickFolder,
    Show(PathBuf),
    Scan,
    AddFound(usize),
    Form(Option<String>),
    CloseForm,
    SaveForm { anyway: bool },
    DropKey,
    Test(String),
    Unfold(String),
    CheckTools(String, String),
    Serve(String, bool),
    Remove(String),
}

#[derive(Clone, Debug, PartialEq)]
enum Change {
    Idle(u32),
    Loaded(u32),
    Context(String, u32),
    Backend(Option<Backend>),
    Folder(Option<PathBuf>),
}

fn apply_change(e: &mut RuntimeSettings, change: Change) {
    match change {
        Change::Idle(n) => e.idle_minutes = n,
        Change::Loaded(n) => e.max_loaded = n,
        Change::Context(id, n) => drop(e.context.insert(id, n)),
        Change::Backend(b) => e.backend = b,
        Change::Folder(f) => e.models_dir = f,
    }
}

// --- What the page says ---------------------------------------------------------------------

fn gb(mb: u64) -> String {
    format!("{} GB", (mb as f64 / 1024.).round())
}

/// This PC in plain words: what, and how much.
fn hardware_facts(h: &Hardware) -> Vec<(&'static str, String)> {
    let mut facts = match h.gpu() {
        Some(g) if g.vendor == Vendor::Apple => vec![("Chip", g.name.clone()), ("Memory", gb(h.ram_mb))],
        Some(g) => vec![("Graphics card", format!("{}, {}", g.name, gb(g.vram_mb))), ("Main memory", gb(h.ram_mb))],
        None => vec![("Graphics card", "None that helps with AI".into()), ("Main memory", gb(h.ram_mb))],
    };
    facts.extend(h.disk_free_mb.map(|mb| ("Free on the disk", gb(mb))));
    facts
}

/// The time left at the pace of the last looks, once there is a pace to speak of.
fn time_left(pace: &VecDeque<(Instant, u64)>, total: u64) -> Option<String> {
    let (&(from, before), &(to, done)) = (pace.front()?, pace.back()?);
    let secs = to.duration_since(from).as_secs_f64();
    if secs < 3. || done <= before || total <= done {
        return None;
    }
    let left = (total - done) as f64 * secs / (done - before) as f64 / 60.;
    Some(match left {
        m if m < 1. => "less than a minute left".into(),
        m if m < 1.5 => "about a minute left".into(),
        m if m < 90. => format!("about {} minutes left", m.round()),
        m => format!("about {} hours left", (m / 60.).round()),
    })
}

fn good_for(id: &str) -> &'static str {
    match id {
        "nemotron-3.5-bolt-e2b" => "Answers small questions and looks things up for mu Agent.",
        "qwen3.5-0.8b" => "For simple jobs with files on a weak PC.",
        "qwen3.5-4b" => "For work with files: small edits and everyday jobs.",
        "qwen3.5-9b" => "For work with files: longer and harder jobs.",
        "ajax-9b" => "For agent work.",
        _ => "",
    }
}

fn model_name(s: &Snap, id: &str) -> String {
    let known = catalog::built_in().models.iter().find(|m| m.id == id).map(|m| m.name.clone());
    known.or_else(|| s.models.iter().find(|m| m.id == id).map(|m| m.name.clone())).unwrap_or_else(|| id.to_string())
}

type Snap = engine::Snapshot;

/// The model "Try it" opens: one in memory, else the recommended one, else the first.
fn main_model(s: &Snap) -> Option<&ModelState> {
    let in_memory = s.models.iter().find(|m| matches!(m.state, LoadState::Loaded | LoadState::Loading | LoadState::Sleeping));
    let best = s.recommendation.best.as_ref().and_then(|b| s.models.iter().find(|m| m.id == b.model_id));
    in_memory.or(best).or(s.models.first())
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Tone {
    Plain,
    Good,
    Bad,
    /// Something is being waited for.
    Busy,
}

/// The card "AI on this PC": its words, progress and buttons. The first button is the main one.
#[derive(Debug, PartialEq)]
struct Card {
    /// A few small words over the title.
    over: &'static str,
    title: String,
    /// A word about how it is, beside the title, in `tone`.
    state: &'static str,
    /// The model it is about, for its logo.
    model: String,
    lines: Vec<String>,
    tone: Tone,
    /// How much of the current part is there.
    bar: Option<f32>,
    buttons: Vec<(&'static str, Act)>,
}

/// A download's title, line and progress. Each part has its own numbers: they are never added up.
fn download_words(name: &str, d: &Download, two_parts: bool) -> (String, String, Option<f32>) {
    let what = match d.part {
        Part::Engine => "the AI engine",
        Part::Model => name,
    };
    let part = match (two_parts, d.part) {
        (false, _) => "",
        (true, Part::Engine) => " (1 of 2)",
        (true, Part::Model) => " (2 of 2)",
    };
    let of = format!("{} of {}", size_label(d.done), size_label(d.total));
    let bar = (d.total > 0 && (d.done > 0 || d.state == DownloadState::Running)).then(|| (d.done as f64 / d.total as f64).clamp(0., 1.) as f32);
    match (d.stage, &d.state) {
        (_, DownloadState::Running) if d.total == 0 => ("Getting ready\u{2026}".into(), format!("Next: {what}."), None),
        (Stage::Checking, DownloadState::Running) => (format!("Checking {what}{part}"), String::new(), None),
        (Stage::Unpacking, DownloadState::Running) => (format!("Unpacking {what}{part}"), String::new(), None),
        (_, DownloadState::Running) => (format!("Downloading {what}{part}"), format!("{of}."), bar),
        // Here `done` counts what was checked, and all of it has arrived.
        (Stage::Checking | Stage::Unpacking, DownloadState::Paused) => (format!("Paused: {what}{part}"), "Everything has arrived.".into(), None),
        (_, DownloadState::Paused) => {
            (format!("Paused: {what}{part}"), if d.total > 0 { format!("{of} is here.") } else { String::new() }, bar)
        }
        (_, DownloadState::Failed(why)) => (format!("Could not finish downloading {what}{part}"), why.clone(), bar),
    }
}

/// What the engine takes to download, while it isn't here.
fn engine_bytes(s: &Snap) -> Option<u64> {
    download::runtime_bytes(s.hardware.backend()).filter(|_| !s.engine_installed)
}

/// `partial`: what is here of downloads that did not finish, by model.
fn card(s: &Snap, partial: &HashMap<String, u64>, installing: bool, two_parts: bool, idle_minutes: u32) -> Card {
    let plain = |title: &str, lines: Vec<String>, buttons| Card { over: "", title: title.into(), state: "", model: String::new(), lines, tone: Tone::Plain, bar: None, buttons };
    if let Some(d) = &s.download {
        let (title, line, bar) = download_words(&model_name(s, &d.model), d, two_parts);
        let again = || Act::SetUp(d.model.clone(), d.vision);
        let (tone, buttons) = match &d.state {
            DownloadState::Running => (Tone::Busy, vec![("Pause", Act::Pause), ("Cancel", Act::Cancel(d.model.clone()))]),
            DownloadState::Paused => (Tone::Plain, vec![("Resume", again()), ("Cancel", Act::Cancel(d.model.clone()))]),
            DownloadState::Failed(_) => (Tone::Bad, vec![("Try again", again()), ("Cancel", Act::Cancel(d.model.clone()))]),
        };
        return Card { model: d.model.clone(), tone, bar, ..plain(&title, vec![line], buttons) };
    }
    if installing {
        return Card { tone: Tone::Busy, ..plain("Getting ready\u{2026}", vec![], vec![]) };
    }
    let engine_size = || engine_bytes(s).map(|b| format!(", plus {} for the engine", size_label(b))).unwrap_or_default();
    let Some(model) = main_model(s) else {
        // mu was closed in the middle of a download.
        if let Some((m, here)) = catalog::built_in().models.iter().filter_map(|m| Some((m, *partial.get(&m.id)?))).max_by_key(|(_, here)| *here) {
            let total: u64 = m.required().map(|f| f.size).sum();
            let line = format!("{} of {} is here{}.", size_label(here), size_label(total), if s.engine_installed { "" } else { ", without the engine that runs it" });
            let buttons = vec![("Resume", Act::SetUp(m.id.clone(), false)), ("Cancel", Act::Cancel(m.id.clone()))];
            return Card { over: "Download not finished", model: m.id.clone(), bar: Some((here as f64 / total as f64).clamp(0., 1.) as f32), ..plain(&m.name, vec![line], buttons) };
        }
        let Some(best) = &s.recommendation.best else {
            let least = s.recommendation.all.iter().filter(|f| f.download_bytes > 0).min_by_key(|f| f.download_bytes);
            let full = least.filter(|f| s.hardware.disk_free_mb.is_some_and(|free| free < f.download_bytes.div_ceil(1 << 20) + 1024));
            if let Some(f) = full {
                return Card {
                    tone: Tone::Bad,
                    ..plain("Not enough free disk space", vec![format!(
                        "The smallest model, {}, needs {} free ({} to download).",
                        model_name(s, &f.model_id),
                        size_label(f.download_bytes + (1 << 30)),
                        size_label(f.download_bytes)
                    )], vec![("Look again", Act::Look)])
                };
            }
            let why = least.map(|f| f.reason.clone()).unwrap_or_default();
            return plain(
                "Cloud models suit this PC better",
                vec![format!("Even the smallest local model can't run here. {why}").trim().to_string()],
                vec![("Look again", Act::Look)],
            );
        };
        let name = model_name(s, &best.model_id);
        let size = format!("{} to download{}. {}", size_label(best.download_bytes), engine_size(), best.reason);
        let set_up = Act::SetUp(best.model_id.clone(), false);
        if best.speed == Speed::TooSlowForAgents {
            return plain(
                "Cloud models suit this PC better",
                vec![
                    "A local model would run here, but too slowly for agents.".into(),
                    format!("{name}: {size}"),
                ],
                vec![("Set up anyway", set_up)],
            );
        }
        let mut lines = vec![size, format!("{} Free, no account needed.", good_for(&best.model_id))];
        lines.extend(s.recommendation.note.clone());
        return Card { over: "Recommended for this PC", model: best.model_id.clone(), ..plain(&name, lines, vec![("Set up", set_up)]) };
    };
    if !s.enabled {
        return plain("Off", vec!["Your models stay on the disk.".into()], vec![]);
    }
    let about = |state, tone, line: String, buttons| Card { state, tone, model: model.id.clone(), ..plain(&model.name, vec![line], buttons) };
    if !s.engine_installed {
        let size = engine_size();
        let size = size.strip_prefix(", plus ").and_then(|t| t.split(" for ").next()).unwrap_or("A small download");
        return plain("One part is missing", vec![format!("The engine that runs your model: {size}.")], vec![("Download it", Act::SetUp(model.id.clone(), false))]);
    }
    let try_it = ("Try it", Act::TryIt(model.id.clone()));
    let leaves = match idle_minutes {
        0 => String::new(),
        1 => " Leaves after a quiet minute.".into(),
        n => format!(" Leaves after {n} quiet minutes."),
    };
    match &s.status {
        Status::Failed { reason } => Card { tone: Tone::Bad, ..plain("The AI engine stopped", vec![reason.clone()], vec![("Start again", Act::Load(model.id.clone()))]) },
        Status::Starting => about("Starting\u{2026}", Tone::Busy, String::new(), vec![]),
        Status::Stopped => about("Ready", Tone::Good, "Starts by itself when you use it.".into(), vec![try_it]),
        Status::Running { .. } => match model.state {
            LoadState::Loading => about("Loading\u{2026}", Tone::Busy, String::new(), vec![try_it]),
            LoadState::Loaded => about("Running", Tone::Good, format!("In memory.{leaves}"), vec![try_it]),
            LoadState::Sleeping => about("Asleep", Tone::Plain, "Your next message wakes it.".into(), vec![try_it]),
            LoadState::Unloaded | LoadState::Failed => about("Running", Tone::Good, "Loads when you use it.".into(), vec![try_it]),
        },
    }
}

/// A model's state in a word or two, for its badge.
fn state_badge(state: LoadState, running: bool) -> (&'static str, BadgeTone) {
    match state {
        LoadState::Loading => ("Loading", BadgeTone::Accent),
        LoadState::Loaded => ("In memory", BadgeTone::Success),
        LoadState::Sleeping => ("Asleep", BadgeTone::Neutral),
        LoadState::Failed => ("Did not load", BadgeTone::Danger),
        LoadState::Unloaded if running => ("Not in memory", BadgeTone::Neutral),
        LoadState::Unloaded => ("Downloaded", BadgeTone::Neutral),
    }
}

/// How a model fits this PC: the verdict at the context it would run with.
fn fit_of<'a>(s: &'a Snap, id: &str, context: Option<u32>) -> Option<&'a Fit> {
    let mut of_it = s.recommendation.all.iter().filter(|f| f.model_id == id);
    let first = of_it.clone().next();
    of_it.find(|f| Some(f.context) == context).or(first)
}

fn kind_name(kind: LocalServerKind) -> &'static str {
    match kind {
        LocalServerKind::Managed => "This PC",
        LocalServerKind::LlamaCpp => "llama.cpp",
        LocalServerKind::Ollama => "Ollama",
        LocalServerKind::LmStudio => "LM Studio",
        LocalServerKind::Vllm => "vLLM",
        LocalServerKind::OpenAiCompatible => "AI server",
    }
}

/// Where a server is, when mu can tell.
fn place(server: &LocalServer) -> Option<&'static str> {
    if server.kind == LocalServerKind::Managed || local_ai::is_loopback(&server.base_url) {
        Some("Runs on this PC")
    } else {
        local_ai::is_private_network(&server.base_url).then_some("Runs on your network")
    }
}

fn tools_line(tools: Option<bool>) -> &'static str {
    match tools {
        Some(true) => "Can use tools: yes",
        Some(false) => "Can use tools: no",
        None => "Can use tools: not tested",
    }
}

/// Free memory moves all the time. The advice stays while it still holds, so that it does not
/// change under the user's hand.
fn keep_best(before: &Recommendation, now: &mut Recommendation) {
    let Some(old) = &before.best else { return };
    let same = now.all.iter().find(|f| f.model_id == old.model_id && f.context == old.context && f.speed == old.speed && f.offload.is_some());
    if let Some(same) = same.cloned() {
        now.best = Some(same);
        now.note = before.note.clone();
    }
}

/// Somebody who switches a local model on has both from now on, and "Cloud" would no longer be true.
fn beside_the_cloud(l: &mut LocalAiSettings) {
    if l.mode == AiMode::Cloud {
        l.mode = AiMode::Hybrid;
    }
}

/// The id of a new server, never that of mu's own engine, which may be switched on later.
fn new_id(name: &str, taken: &[LocalServer]) -> String {
    match local_ai::slug(name, taken) {
        id if id == engine::MANAGED_ID => local_ai::slug("mu server", taken),
        id => id,
    }
}

/// What a server said now, kept with what is stored about its models.
fn learn(server: &mut LocalServer, told: &[LocalModel]) {
    for m in server.models.iter_mut().filter(|m| !m.manual) {
        if let Some(now) = told.iter().find(|t| t.id == m.id) {
            let tools = m.tools;
            *m = now.clone();
            m.tools = tools.or(now.tools);
        }
    }
}

// --- What the setup offers ------------------------------------------------------------------

/// Answers the small questions. It talks to mu directly and needs no Pi.
pub(super) const QUICK: &str = "nemotron-3.5-bolt-e2b";
/// Work with files, best first. These run through Pi.
const WORK: [&str; 3] = ["qwen3.5-9b", "qwen3.5-4b", "qwen3.5-0.8b"];

#[derive(Debug, Clone, PartialEq)]
pub(super) enum OfferState {
    Free,
    /// Why it can't be picked.
    Held(String),
    Here,
    Next,
    Running(String, Option<f32>),
    Paused(String),
    Failed(String),
}

/// A model in the setup.
#[derive(Debug, PartialEq)]
pub(super) struct Offer {
    pub id: &'static str,
    pub name: &'static str,
    pub state: OfferState,
    /// Still to download.
    pub bytes: u64,
}

impl Offer {
    /// Whether it can be ticked: to download it, or to let mu Agent, which is off, use what is here.
    pub fn can_pick(&self, mu_agent: bool) -> bool {
        self.state == OfferState::Free || (self.state == OfferState::Here && self.id == QUICK && !mu_agent)
    }
}

/// What is going on with the downloads besides what was seen of the PC.
struct Going<'a> {
    /// The model whose download runs.
    current: Option<&'a str>,
    queue: &'a VecDeque<String>,
    notes: &'a HashMap<String, String>,
}

/// At most two: the model for small questions, and the best one for work that runs well here.
fn offers(s: &Snap, sizes: &HashMap<String, u64>, partial: &HashMap<String, u64>, going: &Going, picks: &[String]) -> Vec<Offer> {
    let fits = &s.recommendation.all;
    let here = |id: &str| sizes.contains_key(id) && s.engine_installed;
    let picked = |id: &str| picks.iter().any(|p| p == id);
    let bytes = |id: &str| fit_of(s, id, None).map_or(0, |f| f.download_bytes.saturating_sub(partial.get(id).copied().unwrap_or(0)));
    let under_way = |id: &str| {
        let d = s.download.as_ref().filter(|d| d.model == id);
        let words = |d: &Download| {
            let (title, line, bar) = download_words(&model_name(s, id), d, false);
            (if d.part == Part::Model && !line.is_empty() && d.total > 0 { line.trim_end_matches('.').to_string() } else { title }, bar)
        };
        Some(match (d, d.map(|d| &d.state)) {
            _ if going.queue.iter().any(|m| m == id) => OfferState::Next,
            (Some(d), Some(DownloadState::Running)) => {
                let (line, bar) = words(d);
                OfferState::Running(line, bar)
            }
            _ if going.current == Some(id) => OfferState::Running("Getting ready\u{2026}".into(), None),
            (Some(d), Some(DownloadState::Paused)) => OfferState::Paused(if d.part == Part::Model { format!("Paused. {}", words(d).0) } else { "Paused".into() }),
            (_, Some(DownloadState::Failed(why))) => OfferState::Failed(why.clone()),
            _ if here(id) => return None,
            _ => OfferState::Failed(going.notes.get(id)?.clone()),
        })
    };
    // Full, or held by other programs: something the user can change.
    let held = |id: &str| fit_of(s, id, None).map(|f| f.reason.clone()).filter(|why| why.starts_with("Not enough"));
    let taken = |id: &str| under_way(id).is_some() || picked(id) || here(id) || crate::mu_agent::runs_well(fits, id);
    let work = WORK.into_iter().find(|id| under_way(id).is_some() || picked(id)).or_else(|| WORK.into_iter().find(|id| taken(id)));
    let slots = [Some(QUICK), work.or(WORK.last().copied())];
    let coming: Vec<&str> = slots.iter().flatten().copied().filter(|id| picked(id) || matches!(under_way(id), Some(OfferState::Next | OfferState::Running(..)))).collect();
    let room = |id: &str| {
        let others: Vec<_> = coming.iter().filter(|o| **o != id).collect();
        let need = others.iter().map(|o| bytes(o)).sum::<u64>() + bytes(id) + engine_bytes(s).unwrap_or(0);
        let fits = s.hardware.disk_free_mb.is_none_or(|free| need.div_ceil(1 << 20) + fit::SPARE_DISK <= free);
        if fits { None } else if others.is_empty() { Some("Not enough free disk space.") } else { Some("Not enough free disk space for both.") }
    };
    slots
        .into_iter()
        .flatten()
        .filter_map(|id| {
            let model = catalog::built_in().models.iter().find(|m| m.id == id)?;
            let state = match under_way(id) {
                Some(state) => state,
                None if here(id) => OfferState::Here,
                None if picked(id) => OfferState::Free,
                None if taken(id) => room(id).map_or(OfferState::Free, |why| OfferState::Held(why.into())),
                None => OfferState::Held(held(id)?),
            };
            Some(Offer { id: &model.id, name: &model.name, state, bytes: bytes(id) })
        })
        .collect()
}

/// What the button downloads: every pick, and the engine with the first of them.
fn picks_bytes(offers: &[Offer], picks: &[String], engine: u64) -> u64 {
    let models: Vec<_> = offers.iter().filter(|o| o.state == OfferState::Free && picks.iter().any(|p| p == o.id)).collect();
    if models.is_empty() { 0 } else { models.iter().map(|o| o.bytes).sum::<u64>() + engine }
}

/// After a download ended: the one that begins now. A paused one goes on later and keeps the
/// others waiting; one the user cancelled takes them along.
fn next_download(queue: &mut VecDeque<String>, stopped: bool, left: Option<&Download>) -> Option<String> {
    if left.is_some_and(|d| d.state == DownloadState::Paused) {
        return None;
    }
    if stopped {
        queue.clear();
    }
    queue.pop_front()
}

/// What changes in mu when these models are picked in the setup.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Afterwards {
    /// New sessions begin with mu Agent.
    pub mu_agent: bool,
    /// The model new sessions begin with.
    pub lead: Option<String>,
    pub install_pi: bool,
}

/// `cloud`: the user has a tool of a cloud company, or picked one.
pub(super) fn afterwards(picks: &[String], cloud: bool, has_pi: bool) -> Afterwards {
    let work = picks.iter().find(|p| WORK.contains(&p.as_str()));
    Afterwards {
        mu_agent: picks.iter().any(|p| p == QUICK),
        lead: work.filter(|_| !cloud).map(|id| crate::model::local_id(engine::MANAGED_ID, id)),
        install_pi: work.is_some() && !has_pi,
    }
}

impl MuApp {
    /// What the setup offers; `None` until mu has looked at the PC.
    pub(super) fn local_offers(&self, picks: &[String]) -> Option<Vec<Offer>> {
        let (la, seen) = (&self.local_ai, self.local_ai.seen.as_ref()?);
        let going = Going { current: la.installing.then_some(la.current.as_str()), queue: &la.queue, notes: &la.notes };
        Some(offers(&seen.pc, &seen.sizes, &seen.partial, &going, picks))
    }

    pub(super) fn local_picks_bytes(&self, offers: &[Offer], picks: &[String]) -> u64 {
        // A download that runs brings the engine.
        let engine = self.local_ai.seen.as_ref().filter(|_| !self.local_ai.installing).and_then(|s| engine_bytes(&s.pc));
        picks_bytes(offers, picks, engine.unwrap_or(0))
    }

    /// Downloads these one after the other, behind one that runs.
    pub(super) fn queue_local_models(&mut self, models: Vec<String>, cx: &mut Context<Self>) {
        let la = &mut self.local_ai;
        for id in models {
            la.notes.remove(&id);
            if !la.queue.contains(&id) && !(la.installing && la.current == id) {
                la.queue.push_back(id);
            }
        }
        if !la.installing && let Some(first) = la.queue.pop_front() {
            self.set_up_local_ai(first, false, cx);
        }
        cx.notify();
    }

    /// The download that runs, in a few words for the setup's later steps.
    pub(super) fn local_download_note(&self) -> Option<String> {
        let s = &self.local_ai.seen.as_ref().filter(|_| self.local_ai.installing)?.pc;
        let d = s.download.as_ref().filter(|d| d.state == DownloadState::Running)?;
        let (title, _, bar) = download_words(&model_name(s, &d.model), d, false);
        Some(bar.map_or(title.clone(), |at| format!("{title}, {}%", (at * 100.) as u32)))
    }

    pub(super) fn local_installing(&self) -> bool {
        self.local_ai.installing
    }
}

// --- What the page does ---------------------------------------------------------------------

impl MuApp {
    /// The page is on screen, or its rows are in the search results.
    fn local_ai_shown(&self, cx: &App) -> bool {
        if !self.settings_open {
            return false;
        }
        let query = SettingsQuery::new(&self.settings_search_input.read(cx).value());
        if query.is_empty() {
            return self.settings_tab == SettingsTab::LocalAi;
        }
        SETTINGS_INDEX.iter().any(|e| e.tab == SettingsTab::LocalAi && query.match_row(e.title, e.desc, e.kw).is_some())
    }

    /// Called with every frame: starts looking when the page opens, and tidies up when it closes.
    pub(super) fn local_ai_tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let in_setup = self.setup.shows_local() || (self.setup.open && self.local_ai.installing);
        if std::mem::replace(&mut self.local_ai.in_setup, in_setup) != in_setup && in_setup {
            self.poll_local_ai(cx);
        }
        let open = self.local_ai_shown(cx);
        if open == self.local_ai.open {
            return;
        }
        self.local_ai.open = open;
        if !open {
            self.local_ai.sure = None;
            self.close_local_form(window, cx);
            return;
        }
        self.local_ai.notes.clear();
        self.scan_servers(cx);
        // Those on this PC are asked again by themselves; one elsewhere only when told to.
        let here: Vec<String> = self.config.local_ai.servers.iter().filter(|s| s.enabled && local_ai::is_loopback(&s.base_url)).map(|s| s.id.clone()).collect();
        for id in here {
            self.test_server(id, cx);
        }
        self.poll_local_ai(cx);
    }

    /// Looks at the PC again and again while that is on screen.
    fn poll_local_ai(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.local_ai.polling, true) {
            return;
        }
        cx.spawn(async move |weak, cx| {
            let mut quiet = 0u32;
            loop {
                let go_on = weak.update(cx, |this, cx| {
                    if !this.local_ai.open && !this.local_ai.in_setup {
                        this.local_ai.polling = false;
                        return false;
                    }
                    let active = this.local_ai.active();
                    if active || quiet % 6 == 0 {
                        this.look_at_pc(cx);
                    }
                    quiet = if active { 0 } else { quiet + 1 };
                    true
                });
                if !matches!(go_on, Ok(true)) {
                    return;
                }
                cx.background_executor().timer(Duration::from_secs(1)).await;
            }
        })
        .detach();
    }

    fn look_at_pc(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.local_ai.looking, true) {
            return;
        }
        let seen = self.runtime.spawn_blocking(look);
        cx.spawn(async move |weak, cx| {
            let seen = seen.await.ok();
            let _ = weak.update(cx, |this, cx| {
                this.local_ai.looking = false;
                if let Some(mut seen) = seen {
                    if let Some(before) = &this.local_ai.seen {
                        keep_best(&before.pc.recommendation, &mut seen.pc.recommendation);
                    }
                    this.saw(seen);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn saw(&mut self, seen: Seen) {
        // An engine part with something in it: the model is the second of two.
        self.local_ai.two_parts |= seen.pc.download.as_ref().is_some_and(|d| d.part == Part::Engine && d.total > 0);
        let pace = &mut self.local_ai.pace;
        match &seen.pc.download {
            Some(d) if d.state == DownloadState::Running && d.stage == Stage::Downloading => {
                // Another part, or one that began again, has a pace of its own.
                if pace.back().is_some_and(|(_, before)| d.done < *before) {
                    pace.clear();
                }
                pace.push_back((Instant::now(), d.done));
                if pace.len() > 20 {
                    pace.pop_front();
                }
            }
            _ => pace.clear(),
        }
        let at = card(&seen.pc, &seen.partial, self.local_ai.installing, self.local_ai.two_parts, 0).bar.unwrap_or(0.);
        let (_, before, step) = self.local_ai.bar;
        if at != before {
            self.local_ai.bar = (before, at, step + 1);
        }
        self.local_ai.seen = Some(seen);
    }

    /// Runs `work` away from the screen, then looks at the PC again. An error is shown at `at`.
    fn local_ai_work(&mut self, at: String, doing: Option<&'static str>, cx: &mut Context<Self>, work: impl FnOnce() -> Result<Option<String>, String> + Send + 'static) {
        if let Some(what) = doing {
            if self.local_ai.doing.contains_key(&at) {
                return;
            }
            self.local_ai.doing.insert(at.clone(), what);
        }
        self.local_ai.notes.remove(&at);
        let done = self.runtime.spawn_blocking(move || (work(), look()));
        cx.spawn(async move |weak, cx| {
            let done = done.await;
            let _ = weak.update(cx, |this, cx| {
                this.local_ai.doing.remove(&at);
                let said = match done {
                    Ok((said, seen)) => {
                        // A failed engine says why in its card, and not a second time here.
                        let twice = matches!((&said, &seen.pc.status), (Err(why), Status::Failed { reason }) if why == reason);
                        this.saw(seen);
                        if twice { Ok(None) } else { said }
                    }
                    Err(_) => Err("That did not work. Try again.".into()),
                };
                if let Some(text) = said.unwrap_or_else(Some) {
                    this.local_ai.notes.insert(at, text);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Changes the saved settings at once, or not at all.
    fn change_local_ai(&mut self, at: &str, cx: &mut Context<Self>, change: impl FnOnce(&mut LocalAiSettings)) -> bool {
        let before = self.config.local_ai.clone();
        change(&mut self.config.local_ai);
        self.local_ai.notes.remove(at);
        let saved = self.save_config();
        if let Err(e) = &saved {
            self.config.local_ai = before;
            local_ai::publish(&self.config.local_ai);
            self.local_ai.notes.insert(at.into(), format!("This could not be saved: {e}"));
        }
        self.provider_catalog.set_local(&self.config.local_ai);
        cx.notify();
        saved.is_ok()
    }

    fn set_up_local_ai(&mut self, model: String, vision: bool, cx: &mut Context<Self>) {
        if self.local_ai.installing || !self.change_local_ai("engine", cx, |l| {
            engine::set_enabled(l, true);
            beside_the_cloud(l);
        }) {
            return;
        }
        self.local_ai.notes.remove(&model);
        self.local_ai.queue.retain(|m| *m != model);
        self.local_ai.current = model.clone();
        self.local_ai.installing = true;
        self.local_ai.stopping = false;
        self.local_ai.two_parts = self.local_ai.seen.as_ref().is_some_and(|s| !s.pc.engine_installed);
        let done = self.runtime.spawn_blocking(move || {
            engine::apply();
            (engine::install(&model, vision), look())
        });
        cx.spawn(async move |weak, cx| {
            let done = done.await;
            let _ = weak.update(cx, |this, cx| {
                this.local_ai.installing = false;
                let stopped = std::mem::take(&mut this.local_ai.stopping);
                let mut next = None;
                if let Ok((result, seen)) = done {
                    next = next_download(&mut this.local_ai.queue, stopped, seen.pc.download.as_ref());
                    // The next download takes the place of this one's failure.
                    if let (Some(_), Some(Download { model, state: DownloadState::Failed(why), .. })) = (&next, &seen.pc.download) {
                        this.local_ai.notes.insert(model.clone(), why.clone());
                    }
                    // A pause or failure shows in the download itself.
                    if let Err(why) = result && seen.pc.download.is_none() && !stopped {
                        this.local_ai.notes.insert("engine".into(), why);
                    }
                    this.saw(seen);
                }
                if let Some(next) = next {
                    this.set_up_local_ai(next, false, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// A chat with a model of this PC, ready to type in.
    fn try_local_model(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let full = crate::model::local_id(engine::MANAGED_ID, id);
        let spec = self.provider_catalog.models.iter().find(|m| m.cli_model_id == full).cloned();
        let spec = spec.unwrap_or_else(|| ModelSpec::custom(full, Provider::Local));
        self.close_overlays_with_window(window, cx);
        let sid = self.new_chat(cx);
        if let Some(node) = self.session_by_id_mut(&sid).and_then(|s| s.nodes.first_mut()) {
            node.model = spec;
            // Small models think for long, and a first answer should come soon.
            node.effort = EffortLevel::Low;
        }
        self.set_mu_agent(&sid, false, cx);
        self.persist_session(&sid, cx);
        self.composer_input.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    /// Opens Settings on this page.
    pub(super) fn open_local_ai(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(window, cx);
        self.settings_tab = SettingsTab::LocalAi;
    }

    /// Whether the button of a note may download this model: it is neither here nor on its way.
    pub(super) fn can_get_model(&self, model: &Model, cx: &mut Context<Self>) -> bool {
        if self.local_ai.seen.is_none() {
            // A model that is here while the engine is off is in no list: only a look tells.
            cx.spawn(async move |weak, cx| weak.update(cx, |this, cx| if this.local_ai.seen.is_none() { this.look_at_pc(cx) })).detach();
        }
        let listed = self.config.local_ai.server(engine::MANAGED_ID).is_some_and(|s| local_ai::models_of(s).iter().any(|m| m.id == model.id));
        let here = listed || self.local_ai.seen.as_ref().is_some_and(|s| s.sizes.contains_key(&model.id));
        !here && !self.local_ai.installing && !engine::downloading()
    }

    /// The button of a note: shows the page, and begins the download the note asks for.
    pub(super) fn get_model(&mut self, model: Option<&'static Model>, window: &mut Window, cx: &mut Context<Self>) {
        // Asked before the page opens, as the button was drawn; the files have the last word.
        let get = model.filter(|m| self.can_get_model(m, cx) && !m.installed(&Paths::standard(&self.config.local_ai.engine).models));
        self.open_local_ai(window, cx);
        // Opening clears what the page said before, so that comes first.
        self.local_ai_tick(window, cx);
        if let Some(model) = get {
            self.local_ai_do(Act::SetUp(model.id.clone(), false), window, cx);
        }
    }

    /// What the phone is told when Local only has nothing for its message.
    pub(super) fn needs_model_text(&self) -> String {
        self.local_ai.seen.as_ref().map_or_else(|| crate::mu_agent::NEEDS_MODEL.into(), |s| crate::mu_agent::needs_model_note(&s.pc.recommendation.all))
    }

    /// Asks the usual addresses on this PC whether an AI server listens there.
    fn scan_servers(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.local_ai.scanning, true) {
            return;
        }
        let known: HashSet<String> = self.config.local_ai.servers.iter().map(|s| s.base_url.replace("localhost", "127.0.0.1")).collect();
        let asking = DEFAULT_ADDRESSES.into_iter().filter(|(url, _)| !known.contains(*url)).map(|(url, kind)| {
            let mut server = LocalServer { name: kind_name(kind).into(), kind, base_url: url.into(), enabled: true, ..Default::default() };
            async move {
                let answer = local_ai::probe(&server, None).await;
                if let Ok(probe) = &answer {
                    server.kind = probe.kind;
                    server.name = kind_name(probe.kind).into();
                }
                match answer {
                    Ok(probe) => Some((server, Ok(probe.models))),
                    Err(ServerError::KeyRefused) => Some((server, Err(ServerError::KeyRefused))),
                    Err(_) => None,
                }
            }
        });
        let mut asking: tokio::task::JoinSet<_> = {
            let _in_runtime = self.runtime.enter();
            asking.collect()
        };
        let answers = self.runtime.spawn(async move {
            let mut found: Vec<(LocalServer, Result<Vec<LocalModel>, ServerError>)> = Vec::new();
            while let Some(answer) = asking.join_next().await {
                found.extend(answer.ok().flatten());
            }
            found.sort_by(|a, b| a.0.base_url.cmp(&b.0.base_url));
            found
        });
        cx.spawn(async move |weak, cx| {
            let found = answers.await.unwrap_or_default();
            let _ = weak.update(cx, |this, cx| {
                this.local_ai.found = found;
                this.local_ai.scanning = false;
                this.local_ai.scanned = true;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// `asked`: what the server said, for its badge.
    fn add_server(&mut self, mut server: LocalServer, told: Vec<LocalModel>, asked: Asked, cx: &mut Context<Self>) -> bool {
        if server.id.is_empty() {
            server.id = new_id(&server.name, &self.config.local_ai.servers);
        }
        let (id, url) = (server.id.clone(), server.base_url.clone());
        local_ai::set_found(&id, told);
        let added = self.change_local_ai("servers", cx, |l| {
            l.servers.push(server);
            beside_the_cloud(l);
        });
        if added {
            self.local_ai.found.retain(|(s, _)| s.base_url != url);
            self.local_ai.asked.insert(id, asked);
        }
        added
    }

    /// When mu starts: what a server offers is not saved, so without this its models would be
    /// missing from the pickers until the page is opened.
    pub(super) fn ask_local_servers(&mut self, cx: &mut Context<Self>) {
        let on: Vec<String> = self.config.local_ai.servers.iter().filter(|s| s.enabled && s.kind != LocalServerKind::Managed).map(|s| s.id.clone()).collect();
        for id in on {
            self.test_server(id, cx);
        }
    }

    fn test_server(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(server) = self.config.local_ai.server(&id).cloned() else { return };
        if matches!(self.local_ai.asked.insert(id.clone(), Asked::Busy), Some(Asked::Busy)) {
            return;
        }
        let asking = self.runtime.spawn(ask(server, None));
        cx.spawn(async move |weak, cx| {
            let answer = asking.await.unwrap_or(Err(ServerError::TimedOut));
            let _ = weak.update(cx, |this, cx| {
                let said = match answer {
                    Ok(probe) => {
                        local_ai::set_found(&id, probe.models.clone());
                        let learned = this.config.local_ai.server(&id).cloned().map(|mut s| {
                            learn(&mut s, &probe.models);
                            s
                        });
                        if let Some(new) = learned.filter(|n| this.config.local_ai.server(&id) != Some(n)) {
                            this.change_local_ai(&id, cx, |l| l.servers.iter_mut().filter(|s| s.id == id).for_each(|s| *s = new.clone()));
                        }
                        this.provider_catalog.set_local(&this.config.local_ai);
                        Asked::Models(probe.models.len())
                    }
                    Err(e) => Asked::Failed(e.to_string()),
                };
                this.local_ai.asked.insert(id, said);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn check_model_tools(&mut self, server_id: String, model_id: String, cx: &mut Context<Self>) {
        let full = crate::model::local_id(&server_id, &model_id);
        let Some((server, model)) = self.config.local_ai.resolve(&full).map(|(s, m)| (s.clone(), m)) else { return };
        if self.local_ai.doing.insert(full.clone(), "Testing").is_some() {
            return;
        }
        self.local_ai.notes.remove(&full);
        let asked = model.clone();
        let asking = self.runtime.spawn(async move { local_ai::check_tools(&server, &asked).await });
        cx.spawn(async move |weak, cx| {
            let answer = asking.await.unwrap_or(Err(ServerError::TimedOut));
            let _ = weak.update(cx, |this, cx| {
                this.local_ai.doing.remove(&full);
                match answer {
                    Ok(check) => {
                        let model = LocalModel { tools: Some(check.tools), ..model };
                        this.change_local_ai(&full, cx, |l| {
                            if let Some(s) = l.servers.iter_mut().find(|s| s.id == server_id) {
                                s.models.retain(|m| m.id != model.id);
                                s.models.push(model);
                            }
                        });
                    }
                    Err(e) => drop(this.local_ai.notes.insert(full, e.to_string())),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn open_local_form(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let server = id.as_deref().and_then(|id| self.config.local_ai.server(id)).cloned().unwrap_or_default();
        let hint = if server.has_key { "Leave empty to keep the saved key" } else { KEY_HINT };
        self.local_ai.name.update(cx, |s, cx| s.set_value(server.name, window, cx));
        self.local_ai.address.update(cx, |s, cx| {
            s.set_value(server.base_url, window, cx);
            s.focus(window, cx);
        });
        self.local_ai.key.update(cx, |s, cx| {
            s.set_value("", window, cx);
            s.set_placeholder(hint, window, cx);
        });
        self.local_ai.form = Some(Form { id, ..Default::default() });
        cx.notify();
    }

    fn close_local_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.local_ai.form.take().is_some() {
            self.local_ai.key.update(cx, |s, cx| s.set_value("", window, cx));
            cx.notify();
        }
    }

    fn save_local_form(&mut self, anyway: bool, window: &mut Window, cx: &mut Context<Self>) {
        let text = |e: &Entity<InputState>, cx: &App| e.read(cx).value().trim().to_string();
        let (name, address, key) = (text(&self.local_ai.name, cx), text(&self.local_ai.address, cx), text(&self.local_ai.key, cx));
        let Some(form) = self.local_ai.form.as_mut().filter(|f| !f.busy) else { return };
        (form.error, form.anyway) = (None, false);
        let old = form.id.as_deref().and_then(|id| self.config.local_ai.server(id)).cloned();
        let mut server = old.clone().unwrap_or(LocalServer { enabled: true, ..Default::default() });
        match local_ai::base_url(&address) {
            Ok(url) => server.base_url = url,
            Err(why) => {
                form.error = Some(why);
                return cx.notify();
            }
        }
        // A saved key goes to the address it was given for, and nowhere else.
        let moved = old.as_ref().is_some_and(|o| o.base_url != server.base_url);
        if moved && server.has_key && key.is_empty() {
            form.error = Some("The saved key belongs to the old address. Enter the key again, or remove it first.".into());
            return cx.notify();
        }
        server.name = name;
        form.busy = true;
        let new_key = (!key.is_empty()).then_some(key);
        let asking = self.runtime.spawn(ask(server.clone(), new_key.clone()));
        cx.spawn_in(window, async move |weak, cx| {
            let answer = asking.await.unwrap_or(Err(ServerError::TimedOut));
            let _ = weak.update_in(cx, |this, window, cx| {
                // Closed in the meantime: nothing is saved.
                let Some(form) = this.local_ai.form.as_mut().filter(|f| f.busy && f.id.as_deref().unwrap_or("") == server.id) else { return };
                form.busy = false;
                let (told, asked) = match answer {
                    Ok(probe) => {
                        server.kind = probe.kind;
                        let asked = Asked::Models(probe.models.len());
                        (probe.models, asked)
                    }
                    Err(e @ (ServerError::NotRunning | ServerError::TimedOut)) if anyway => (Vec::new(), Asked::Failed(e.to_string())),
                    Err(e) => {
                        form.anyway = matches!(e, ServerError::NotRunning | ServerError::TimedOut);
                        form.error = Some(e.to_string());
                        return cx.notify();
                    }
                };
                if server.name.is_empty() {
                    server.name = kind_name(server.kind).into();
                }
                learn(&mut server, &told);
                this.keep_server(server, told, asked, new_key, window, cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn keep_server(&mut self, mut server: LocalServer, told: Vec<LocalModel>, asked: Asked, key: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let adding = server.id.is_empty();
        if adding {
            server.id = new_id(&server.name, &self.config.local_ai.servers);
        }
        if let Some(key) = &key {
            if let Err(why) = local_ai::set_key(&server.id, Some(key)) {
                if let Some(form) = &mut self.local_ai.form {
                    form.error = Some(why);
                }
                return cx.notify();
            }
            server.has_key = true;
        }
        let saved = if adding {
            self.add_server(server, told, asked, cx)
        } else {
            let id = server.id.clone();
            self.local_ai.asked.insert(id.clone(), asked);
            local_ai::set_found(&id, told);
            self.change_local_ai("servers", cx, |l| l.servers.iter_mut().filter(|s| s.id == id).for_each(|s| *s = server.clone()))
        };
        if saved {
            self.close_local_form(window, cx);
        }
    }

    fn pick_local_path(&mut self, folder: bool, cx: &mut Context<Self>) {
        let prompt = if folder { "Choose a folder for models" } else { "Choose a model file (.gguf)" };
        let rx = cx.prompt_for_paths(PathPromptOptions { files: !folder, directories: folder, multiple: false, prompt: Some(prompt.into()) });
        cx.spawn(async move |weak, cx| {
            let picked = rx.await.ok().and_then(|r| r.ok()).flatten().and_then(|v| v.into_iter().next());
            let Some(path) = picked else { return };
            let _ = weak.update(cx, |this, cx| {
                if folder {
                    this.change_engine(Change::Folder(Some(path)), cx);
                } else {
                    this.local_ai_work("models".into(), None, cx, move || engine::import(&path).map(|_| None).map_err(|why| format!("This file can't be used: {why}.")));
                }
            });
        })
        .detach();
    }

    fn change_engine(&mut self, change: Change, cx: &mut Context<Self>) {
        if self.change_local_ai("advanced", cx, |l| apply_change(&mut l.engine, change)) {
            self.local_ai_work("advanced".into(), None, cx, || {
                engine::apply();
                Ok(None)
            });
        }
    }

    fn local_ai_do(&mut self, act: Act, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(act, Act::Sure(_)) {
            self.local_ai.sure = None;
        }
        match act {
            Act::Mode(mode) => drop(self.change_local_ai("mode", cx, |l| l.mode = mode)),
            Act::Web(local_only, on) => drop(self.change_local_ai("mode", cx, |l| *(if local_only { &mut l.web_search_local_only } else { &mut l.web_search }) = on)),
            Act::Offline(on) => drop(self.change_local_ai("mode", cx, |l| l.offline = on)),
            Act::SetUp(model, vision) => self.set_up_local_ai(model, vision, cx),
            Act::Pause => {
                self.local_ai.stopping = true;
                engine::pause();
            }
            Act::Cancel(model) => {
                self.local_ai.stopping = self.local_ai.installing;
                if self.local_ai.current == model {
                    self.local_ai.queue.clear();
                }
                self.local_ai_work("engine".into(), None, cx, move || {
                    engine::discard(&model);
                    Ok(None)
                });
            }
            Act::Look => {
                self.local_ai.seen = None;
                self.look_at_pc(cx);
            }
            Act::Power(on) => {
                if !on {
                    engine::pause();
                }
                if self.change_local_ai("engine", cx, |l| {
                    engine::set_enabled(l, on);
                    if on {
                        beside_the_cloud(l);
                    }
                }) {
                    self.local_ai_work("engine".into(), None, cx, || {
                        engine::apply();
                        Ok(None)
                    });
                }
            }
            Act::TryIt(id) => self.try_local_model(&id, window, cx),
            Act::Load(id) => self.local_ai_work(id.clone(), Some("Loading"), cx, move || engine::load(&id)),
            Act::Unload(id) => self.local_ai_work(id.clone(), Some("Leaving memory"), cx, move || engine::unload(&id).map(|()| None)),
            Act::Sure(what) => self.local_ai.sure = Some(what),
            Act::Keep => {}
            Act::Delete(id) => self.local_ai_work(id.clone(), Some("Deleting"), cx, move || engine::delete(&id).map(|()| None)),
            Act::AddFile => self.pick_local_path(false, cx),
            Act::Forget(id) => self.local_ai_work(id.clone(), Some("Removing"), cx, move || engine::forget(&id).map(|()| None)),
            Act::Advanced => self.local_ai.advanced = !self.local_ai.advanced,
            Act::Engine(change) => self.change_engine(change, cx),
            Act::PickFolder => self.pick_local_path(true, cx),
            Act::Show(path) => cx.reveal_path(&path),
            Act::Scan => self.scan_servers(cx),
            Act::AddFound(at) => {
                let Some((server, answer)) = self.local_ai.found.get(at).cloned() else { return };
                match answer {
                    Ok(told) => {
                        let asked = Asked::Models(told.len());
                        self.add_server(server, told, asked, cx);
                    }
                    Err(_) => {
                        self.open_local_form(None, window, cx);
                        self.local_ai.name.update(cx, |s, cx| s.set_value(server.name, window, cx));
                        self.local_ai.address.update(cx, |s, cx| s.set_value(server.base_url, window, cx));
                        self.local_ai.key.update(cx, |s, cx| s.focus(window, cx));
                    }
                }
            }
            Act::Form(id) => self.open_local_form(id, window, cx),
            Act::CloseForm => self.close_local_form(window, cx),
            Act::SaveForm { anyway } => self.save_local_form(anyway, window, cx),
            Act::DropKey => {
                let Some(id) = self.local_ai.form.as_ref().and_then(|f| f.id.clone()) else { return };
                match local_ai::set_key(&id, None) {
                    Ok(()) => {
                        self.change_local_ai("servers", cx, |l| l.servers.iter_mut().filter(|s| s.id == id).for_each(|s| s.has_key = false));
                        // What the form says about the key no longer holds.
                        if let Some(form) = &mut self.local_ai.form {
                            (form.error, form.anyway) = (None, false);
                        }
                        self.local_ai.key.update(cx, |s, cx| s.set_placeholder(KEY_HINT, window, cx));
                    }
                    Err(why) => drop(self.local_ai.notes.insert("servers".into(), why)),
                }
            }
            Act::Test(id) => self.test_server(id, cx),
            Act::Unfold(id) => {
                let same = self.local_ai.unfolded.as_ref() == Some(&id);
                self.local_ai.unfolded = (!same).then_some(id);
            }
            Act::CheckTools(server, model) => self.check_model_tools(server, model, cx),
            Act::Serve(id, on) => {
                let changed = self.change_local_ai(&id.clone(), cx, |l| {
                    l.servers.iter_mut().filter(|s| s.id == id).for_each(|s| s.enabled = on);
                    if on {
                        beside_the_cloud(l);
                    }
                });
                if changed && on {
                    self.test_server(id, cx);
                }
            }
            Act::Remove(id) => {
                // The key first: a server that is gone would leave it behind unseen.
                if let Err(why) = local_ai::set_key(&id, None) {
                    self.local_ai.notes.insert(id, why);
                } else {
                    self.change_local_ai("servers", cx, |l| l.servers.retain(|s| s.id != id));
                    self.close_local_form(window, cx);
                    self.scan_servers(cx);
                }
            }
        }
        cx.notify();
    }
}

/// Lists a server's models. In Local only, one outside is not asked at all.
async fn ask(server: LocalServer, key: Option<String>) -> Result<local_ai::Probe, ServerError> {
    mode::address(&server.name, &server.base_url).map_err(ServerError::WrongAddress)?;
    let key = match key {
        None if server.has_key => local_ai::endpoint(&server).map_err(ServerError::WrongAddress)?.key,
        key => key,
    };
    local_ai::probe(&server, key.as_deref()).await
}

// --- The marks outside Settings -------------------------------------------------------------

/// A model as it is shown next to its logo.
#[derive(Clone)]
pub(super) struct LocalMark {
    pub name: String,
    /// Small and grey behind the name: the server when the model is there twice, or that a server
    /// passes it on to a cloud.
    pub tag: Option<String>,
    /// Where a local model runs.
    pub place: Option<&'static str>,
}

impl LocalMark {
    /// A name and nothing else.
    pub(super) fn named(name: &str) -> Self {
        LocalMark { name: name.into(), tag: None, place: None }
    }
}

impl MuApp {
    /// How a model is shown. The name comes from the list as it is now: what a session saved may
    /// be older than a second copy of the model, or than the first one's end.
    pub(super) fn local_mark(&self, model: &ModelSpec) -> LocalMark {
        let plain = LocalMark::named;
        if model.provider != Provider::Local {
            return plain(&model.display_name);
        }
        let id = model.full_id();
        let now = self.provider_catalog.models.iter().find(|m| m.provider == Provider::Local && m.full_id() == id);
        let mut name = now.map_or(&model.display_name, |m| &m.display_name).as_str();
        // Typed by hand: an id, which begins with `local/<server>/`.
        if name == id {
            name = model.effective_pi_model();
            // One of mu's own that is still on its way is in no list yet.
            name = catalog::built_in().models.iter().find(|m| m.id == name).map_or(name, |m| &m.name);
        }
        let Some((server, found)) = self.config.local_ai.resolve(id) else { return plain(name) };
        let (name, twice) = match name.strip_suffix(&format!(" ({})", server.shown_name())) {
            Some(short) => (short, now.is_some()),
            None => (name, false),
        };
        let tags: Vec<&str> = [(twice, server.shown_name()), (found.remote, "In the cloud")].into_iter().filter(|t| t.0).map(|t| t.1).collect();
        LocalMark { name: name.into(), tag: (!tags.is_empty()).then(|| tags.join(" \u{b7} ")), place: place(server).filter(|_| !found.remote) }
    }

    /// The same for a worker, of which only the model's name is kept.
    pub(super) fn local_mark_named(&self, provider: Provider, name: &str) -> LocalMark {
        let known = self.provider_catalog.models.iter().find(|m| provider == Provider::Local && m.provider == provider && m.display_name == name);
        known.map_or_else(|| LocalMark { name: name.into(), tag: None, place: None }, |m| self.local_mark(m))
    }

    /// The small chip beside a local model's name. Pointing at it says where the model runs.
    pub(super) fn local_chip(&self, id: impl Into<ElementId>, mark: &LocalMark) -> Option<AnyElement> {
        let place = mark.place?;
        let p = self.palette();
        Some(
            div()
                .id(id)
                .flex_shrink_0()
                .p(px(2.))
                .m(px(-2.))
                .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(place).build(window, cx))
                .child(svg().path(provider_svg_path(Provider::Local)).size(px(10.)).text_color(p.provider_color(Provider::Local)))
                .into_any_element(),
        )
    }

    /// What an empty chat says its model can do.
    pub(super) fn chat_hint(&self, sess: &Session) -> &'static str {
        if sess.mu_agent {
            return "mu Agent answers easy things itself and finds the right AI for the rest. Ask for something that needs your files and it goes on in Code.";
        }
        let local = sess.nodes.first().filter(|n| n.model.provider == Provider::Local).map(|n| self.local_mark(&n.model).place);
        model_hint(local, mode::web_search())
    }

    /// The small "Local only" mark in the composer. It opens the page.
    pub(super) fn render_local_only_mark(&self, interactive: bool, cx: &mut Context<Self>) -> Option<gpui_kit::Stateful<Div>> {
        if self.config.local_ai.mode != AiMode::LocalOnly {
            return None;
        }
        let p = self.palette();
        let (mark, say, tip) = if mode::offline() {
            ("Offline", "Offline is on. Open the Local AI settings", "No internet for mu and its agents. Click to change")
        } else {
            ("Local only", "Local only is on. Open the Local AI settings", "Only models on this PC or your network are asked. Click to change")
        };
        Some(
            a11y_button(div().id("local-only-mark"), p.signal, say, interactive)
                .relative()
                .flex_shrink_0()
                .h(px(22.))
                .px(px(7.))
                .rounded(corner(6.))
                .flex()
                .items_center()
                .text_size(self.fs(11.))
                .text_color(p.ink_2)
                .cursor_pointer()
                .hover(|s| s.bg(p.hover))
                .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tip).build(window, cx))
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .on_click(cx.listener(|this, _, window, cx| {
                    if !this.has_modal_overlay_open() {
                        this.open_local_ai(window, cx);
                    }
                }))
                .child(mark),
        )
    }
}

/// What a running stage waits for before its local model can answer.
pub(super) fn local_wait(model: &ModelSpec) -> Option<&'static str> {
    if model.provider != Provider::Local {
        return None;
    }
    let (server, id) = crate::model::split_local_id(model.full_id())?;
    (server == engine::MANAGED_ID).then(|| engine::waiting(id)).flatten()
}

// --- What the page looks like ---------------------------------------------------------------

/// What an empty chat says its one model can do. `local`: `None` for a cloud model, otherwise
/// where the local one runs, if that is known. `web`: local models may search.
fn model_hint(local: Option<Option<&str>>, web: bool) -> &'static str {
    match (local, web) {
        (None, _) => "One model with web search and a calculator. Ask for something that needs your files and it goes on in Code.",
        (Some(Some("Runs on this PC")), false) => "One model that runs on this PC, without web search or a calculator. Ask for something that needs your files and it goes on in Code.",
        (Some(Some("Runs on this PC")), true) => "One model that runs on this PC, with web search but no calculator. Ask for something that needs your files and it goes on in Code.",
        (Some(Some(_)), false) => "One model that runs on your network, without web search or a calculator. Ask for something that needs your files and it goes on in Code.",
        (Some(Some(_)), true) => "One model that runs on your network, with web search but no calculator. Ask for something that needs your files and it goes on in Code.",
        (Some(None), false) => "One model, without web search or a calculator. Ask for something that needs your files and it goes on in Code.",
        (Some(None), true) => "One model, with web search but no calculator. Ask for something that needs your files and it goes on in Code.",
    }
}

/// The web switch of local models is pointless in Cloud mode with no local model and no server of
/// the user's own.
fn web_row_shown(mode: AiMode, has_model: bool, servers: &[LocalServer]) -> bool {
    mode != AiMode::Cloud || has_model || servers.iter().any(|s| s.kind != LocalServerKind::Managed)
}

/// Beside its neighbour while `width` is free, else on a line of its own, and never wider than that.
fn can_shrink(width: f32) -> Div {
    div().flex_1().flex_basis(px(width)).min_w_0()
}

/// The second click of a double click: it would hit whatever the first one put in its place.
fn again(ev: &ClickEvent) -> bool {
    ev.click_count() > 1
}

impl MuApp {
    fn la_button(&self, variant: ButtonVariant, label: &str, about: &str, act: Act, on: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        // Every set-up button downloads something.
        let on = on && !(matches!(act, Act::SetUp(..)) && mode::offline());
        let live = on && settings_controls_interactive(self.settings_open);
        // With `about`: two rows can offer the same thing, and ids are unique. The card's are its own.
        let id = ElementId::Name(format!("local-ai-{act:?}-{about}").into());
        let say = if about.is_empty() { label.to_string() } else { format!("{label}: {about}") };
        a11y_button(action_button(id, &p, variant, label, ts(12.), corner(6.)), p.signal, say, live)
            .when(!on, |d| d.opacity(0.45).cursor_default())
            .when(live, |d| {
                d.on_click(cx.listener(move |this, ev, window, cx| {
                    cx.stop_propagation();
                    if !again(ev) {
                        this.local_ai_do(act.clone(), window, cx);
                    }
                }))
            })
            .into_any_element()
    }

    fn la_note(&self, at: &str, bad: bool) -> Option<AnyElement> {
        let text = self.local_ai.notes.get(at)?.clone();
        let p = self.palette();
        let (bg, fg) = if bad { (p.diff_del_bg, p.diff_del_fg) } else { (p.bg_2, p.ink_2) };
        Some(div().w_full().p_2().rounded(corner(6.)).bg(bg).text_size(ts(12.)).text_color(fg).child(text).into_any_element())
    }

    /// A row of choices of which one holds.
    fn la_choice(&self, title: &str, desc: &str, options: Vec<(String, bool, Act)>, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let live = settings_controls_interactive(self.settings_open);
        let buttons: Vec<AnyElement> = options
            .into_iter()
            .map(|(label, chosen, act)| {
                let id = ElementId::Name(format!("local-ai-{act:?}").into());
                a11y_option(div().id(id), p.signal, format!("{title}: {label}"), chosen, live)
                    .px(px(9.))
                    .py(px(4.))
                    .rounded(corner(6.))
                    .bg(if chosen { p.signal_soft } else { p.bg_1 })
                    .border_1()
                    .border_color(if chosen { p.signal } else { p.line })
                    .text_size(ts(12.))
                    .text_color(if chosen { p.signal_soft_fg } else { p.ink_2 })
                    .cursor_pointer()
                    .hover(|s| s.bg(p.hover))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if settings_controls_interactive(this.settings_open) && !chosen {
                            this.local_ai_do(act.clone(), window, cx);
                        }
                    }))
                    .child(label)
                    .into_any_element()
            })
            .collect();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_x_4()
            .gap_y_1p5()
            .child(
                can_shrink(230.)
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(div().text_size(ts(12.5)).text_color(p.ink_1).child(title.to_string()))
                    .when(!desc.is_empty(), |d| d.child(div().text_size(ts(12.)).text_color(p.ink_3).child(desc.to_string()))),
            )
            .child(div().max_w_full().flex().flex_wrap().gap_1p5().children(buttons))
            .into_any_element()
    }

    pub(super) fn la_section(&self, sr: &SettingRow, last: bool) -> Div {
        self.la_section_with(sr, last, None)
    }

    /// A section with something at the right of its title.
    pub(super) fn la_section_with(&self, sr: &SettingRow, last: bool, right: Option<AnyElement>) -> Div {
        let p = self.palette();
        div().w_full().min_w_0().flex().flex_col().gap_2().when(!last, |d| d.pb_4().border_b_1().border_color(p.line)).child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(div().text_size(ts(13.)).font_medium().text_color(p.ink_1).child(sr.title_el(&p)))
                        .when(!sr.desc.is_empty(), |d| d.child(div().text_size(ts(12.)).text_color(p.ink_3).child(sr.desc_el(&p))))
                        .children(sr.hint_el(&p)),
                )
                .children(right),
        )
    }

    /// A box of rows with a hairline between them.
    fn la_box(&self, rows: Vec<AnyElement>) -> Div {
        let p = self.palette();
        div().w_full().rounded(corner(8.)).bg(p.bg_0).border_1().border_color(p.line).flex().flex_col().children(
            rows.into_iter().enumerate().map(|(i, row)| div().w_full().px_3().py_2p5().when(i > 0, |d| d.border_t_1().border_color(p.line)).child(row)),
        )
    }

    /// The same for a small table, its first row the names of the columns.
    pub(super) fn la_table(&self, rows: Vec<AnyElement>) -> Div {
        let p = self.palette();
        div().w_full().rounded(corner(8.)).bg(p.bg_0).border_1().border_color(p.line).flex().flex_col().children(
            rows.into_iter().enumerate().map(|(i, row)| div().w_full().px_3().py(px(6.)).when(i > 0, |d| d.border_t_1().border_color(p.line)).child(row)),
        )
    }

    /// A logo on a small tile, or the plain chip for a model of an unknown maker.
    fn la_tile(&self, logo: Option<&'static Logo>, side: f32) -> Div {
        let p = self.palette();
        let mark = self.la_mark(logo, (side * 0.56).round());
        div().flex_shrink_0().size(px(side)).rounded(corner(7.)).bg(p.bg_2).border_1().border_color(p.line).flex().items_center().justify_center().child(mark)
    }

    pub(super) fn la_mark(&self, logo: Option<&'static Logo>, side: f32) -> AnyElement {
        let p = self.palette();
        let size = px(side);
        match logo {
            Some(logo) => match logo.color(p.is_light) {
                Some(color) => svg().path(logo.path).size(size).flex_shrink_0().text_color(p.readable_mark(color)).into_any_element(),
                None => img(logo.path).size(size).flex_shrink_0().into_any_element(),
            },
            None => svg().path(provider_svg_path(Provider::Local)).size(size).flex_shrink_0().text_color(p.ink_3).into_any_element(),
        }
    }

    /// The thin bar of the current download. `at`: `None` while there are no numbers.
    pub(super) fn la_bar(&self, say: String, at: Option<f32>, running: bool) -> AnyElement {
        let p = self.palette();
        let (from, to, step) = self.local_ai.bar;
        let fill = div().h_full().rounded_full().bg(p.signal);
        let fill = if at.is_none() {
            // The whole bar breathes.
            let fill = fill.w_full();
            if self.motion().allow_ambient_pulse() { scene_pulse(pulse_half_sine(1400, 0.0, 0.25, 0.7), fill) } else { fill.opacity(0.5).into_any_element() }
        } else if self.motion().popover_duration().is_zero() || to < from || !running {
            fill.w(gpui_kit::relative(at.unwrap_or(0.))).into_any_element()
        } else {
            // Each look at the download is a step; the bar glides from one to the next.
            let glide = self.motion().animation(Duration::from_millis(700)).with_easing(crate::ui::motion::ease_out_ui());
            fill.with_animation(ElementId::Name(format!("local-ai-bar-{step}").into()), glide, move |d, t| d.w(gpui_kit::relative(from + (to - from) * t))).into_any_element()
        };
        div()
            .id("local-ai-progress")
            .role(Role::ProgressIndicator)
            .aria_label(say)
            .w_full()
            .h(px(5.))
            .rounded_full()
            .overflow_hidden()
            .bg(p.bg_3)
            .child(fill)
            .into_any_element()
    }

    /// A small dot and a few words in its color. It breathes while something is being waited for.
    fn la_state(&self, words: &str, tone: Tone) -> Div {
        let p = self.palette();
        let color = match tone {
            Tone::Plain => p.ink_3,
            Tone::Good => p.diff_add_fg,
            Tone::Bad => p.diff_del_fg,
            Tone::Busy => p.signal,
        };
        let dot = div().flex_shrink_0().size(px(6.)).rounded_full().bg(color);
        let dot = if tone == Tone::Busy && self.motion().allow_ambient_pulse() { scene_pulse(pulse_half_sine(900, 0.0, 0.3, 1.0), dot) } else { dot.into_any_element() };
        div().flex().items_center().gap_1p5().child(dot).child(div().text_size(ts(12.)).text_color(if matches!(tone, Tone::Plain | Tone::Busy) { p.ink_2 } else { color }).child(words.to_string()))
    }

    /// One of a few choices that exclude each other, with a line about it.
    pub(super) fn la_tile_option(&self, id: String, name: &'static str, line: &'static str, badge: Option<Div>, chosen: bool, live: bool) -> gpui_kit::Stateful<Div> {
        let p = self.palette();
            a11y_option(div().id(ElementId::Name(id.into())), p.signal, format!("{name}: {line}"), chosen, live)
                .flex_1()
                .min_w(px(132.))
                .px(px(11.))
                .py(px(9.))
                .rounded(corner(8.))
                .border_1()
                .border_color(if chosen { p.signal } else { p.line })
                .bg(if chosen { p.bg_2 } else { p.bg_0 })
                .flex()
                .flex_col()
                .gap_1()
                .cursor_pointer()
                .when(!chosen, |d| d.hover(|s| s.bg(p.hover)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .size(px(13.))
                                .flex_shrink_0()
                                .rounded_full()
                                .border_1()
                                .border_color(if chosen { p.signal } else { p.ink_3 })
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(chosen, |d| d.child(div().size(px(6.)).rounded_full().bg(p.signal))),
                        )
                        .child(div().text_size(ts(12.5)).font_medium().text_color(p.ink_1).child(name))
                        .children(badge),
                )
                .child(div().text_size(ts(12.)).text_color(p.ink_2).child(line))
    }

    pub(super) fn render_local_mode(&self, sr: &SettingRow, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let live = settings_controls_interactive(self.settings_open);
        let now = self.config.local_ai.mode;
        let tiles = [
            (AiMode::Cloud, "Cloud", "The AI models of your own accounts."),
            (AiMode::Hybrid, "Hybrid", "Cloud and local models side by side."),
            (AiMode::LocalOnly, "Local only", "mu asks no AI model outside this PC or your network."),
        ]
        .map(|(mode, name, line)| {
            let chosen = now == mode;
            self.la_tile_option(format!("local-ai-mode-{mode:?}"), name, line, None, chosen, live)
                .on_click(cx.listener(move |this, _, window, cx| {
                    if settings_controls_interactive(this.settings_open) && !chosen {
                        this.local_ai_do(Act::Mode(mode), window, cx);
                    }
                }))
                .into_any_element()
        });
        let local = local_ai::catalog_models(&self.config.local_ai);
        let none_ready = now == AiMode::LocalOnly && !local.iter().any(|m| mode::model(m, &self.config.local_ai).is_ok());
        // The switch of the mode that is chosen.
        let only = now == AiMode::LocalOnly;
        let web = if only { self.config.local_ai.web_search_local_only } else { self.config.local_ai.web_search };
        let switch = self.render_toggle_switch("local-ai-web", "Web search for local models", web, cx.listener(move |this, ev, window, cx| {
            if !again(ev) {
                this.local_ai_do(Act::Web(only, !web), window, cx);
            }
        }));
        let search = self.la_row(None, "Web search for local models", vec![], vec![self.la_line(WEB_NOTE)], vec![switch]);
        // A model that is downloaded counts, also while the engine is off.
        let downloaded = self.local_ai.seen.as_ref().is_some_and(|s| !s.pc.models.is_empty());
        // Offline, there is no web to search and nothing else goes out, so neither is shown.
        let offline = mode::offline();
        let searches = !offline && web_row_shown(now, !local.is_empty() || downloaded, &self.config.local_ai.servers);
        let cut = only.then(|| {
            let set = self.config.local_ai.offline;
            let switch = self.render_toggle_switch("local-ai-offline", "Offline", set, cx.listener(move |this, ev, window, cx| {
                if !again(ev) {
                    this.local_ai_do(Act::Offline(!set), window, cx);
                }
            }));
            self.la_box(vec![self.la_row(None, "Offline", vec![], vec![self.la_line(OFFLINE_NOTE)], vec![switch]).into_any_element()])
        });
        // Work on files needs one of the bigger Qwen models: offer it where none is here.
        let bigger = only.then(|| self.local_ai.seen.as_ref()).flatten().and_then(|seen| {
            let s = &seen.pc;
            let here = mewstro::local_pick(&mewstro::local_models(&self.config.local_ai, |s| s.enabled), mewstro::Job::Scouting).is_some()
                || s.models.iter().any(|m| matches!(m.id.as_str(), "qwen3.5-9b" | "qwen3.5-4b"));
            let model = crate::mu_agent::work_model(&s.recommendation.all).filter(|_| !here)?;
            let free = !self.local_ai.installing && !s.download.as_ref().is_some_and(|d| d.state == DownloadState::Running);
            let line = format!("Work on files needs {}.", model.name);
            let button = self.la_button(ButtonVariant::Secondary, &crate::mu_agent::download_label(model), &model.name, Act::SetUp(model.id.clone(), false), free, cx);
            Some(div().w_full().flex().flex_wrap().items_center().gap_2().child(can_shrink(220.).child(self.la_line(line))).child(button))
        });
        self.la_section(sr, false)
            .child(div().w_full().flex().flex_wrap().gap_2().children(tiles))
            .children(cut)
            .children(bigger)
            .when(searches, |d| d.child(self.la_box(vec![search.into_any_element()])))
            .when(none_ready, |d| d.child(div().w_full().p_2().rounded(corner(6.)).bg(p.warn_bg).text_size(ts(12.)).text_color(p.warn_fg).child(crate::mu_agent::NONE_READY)))
            .when(only && !offline, |d| d.child(div().text_size(ts(12.)).text_color(p.ink_2).child(ONLINE_NOTE)))
            .children(self.la_note("mode", true))
            .into_any_element()
    }

    pub(super) fn render_local_engine(&self, sr: &SettingRow, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let Some(seen) = &self.local_ai.seen else {
            return self.la_section(sr, false).child(self.la_box(vec![self.la_state("Looking at this PC\u{2026}", Tone::Busy).into_any_element()])).into_any_element();
        };
        let s = &seen.pc;
        let c = card(s, &seen.partial, self.local_ai.installing, self.local_ai.two_parts, self.config.local_ai.engine.idle_minutes);
        let on = self.config.local_ai.engine.enabled;
        let stopping = self.local_ai.stopping;
        // Nothing to switch before there is a model.
        let power = (!s.models.is_empty())
            .then(|| self.render_toggle_switch("local-ai-power", "AI on this PC", on, cx.listener(move |this, ev, window, cx| if !again(ev) { this.local_ai_do(Act::Power(!on), window, cx) })));
        let about = c.title.clone();
        let buttons: Vec<AnyElement> = c
            .buttons
            .into_iter()
            .enumerate()
            .map(|(i, (label, act))| {
                let pausing = act == Act::Pause && stopping;
                let main = i == 0 && !matches!(act, Act::Pause | Act::Look) && label != "Set up anyway";
                let variant = if main { ButtonVariant::Primary } else { ButtonVariant::Secondary };
                self.la_button(variant, if pausing { "Stopping\u{2026}" } else { label }, &about, act, !stopping, cx)
            })
            .collect();
        let running = s.download.as_ref().filter(|d| d.state == DownloadState::Running);
        let words = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .when(!c.over.is_empty(), |d| d.child(div().text_size(ts(11.5)).text_color(p.ink_3).child(c.over)))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x_2()
                    .child(div().text_size(ts(14.)).font_medium().text_color(if c.tone == Tone::Bad { p.diff_del_fg } else { p.ink_1 }).child(c.title.clone()))
                    .when(!c.state.is_empty(), |d| d.child(self.la_state(c.state, c.tone))),
            );
        let head = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_3()
            .gap_y_2()
            .child(can_shrink(240.).flex().items_center().gap_2p5().when(!c.model.is_empty(), |d| d.child(self.la_tile(model_logos::of_model(&c.model).or_else(|| model_logos::of_model(&c.title)), 34.))).child(words))
            .when(!buttons.is_empty(), |d| d.child(div().id("local-ai-card").flex().gap_1p5().children(buttons)));
        let left = running.filter(|d| d.stage == Stage::Downloading && !stopping).and_then(|d| time_left(&self.local_ai.pace, d.total));
        let amount = c.bar.map(|at| [format!("{}%", (at * 100.) as u32)].into_iter().chain(left).collect::<Vec<_>>().join(", "));
        // Checking and unpacking have no numbers, so the whole bar breathes.
        let unknown = c.bar.is_none() && running.is_some();
        let mut lines = c.lines.into_iter().filter(|l| !l.is_empty());
        let first = lines.next();
        let line = |l: String| div().text_size(ts(12.)).text_color(p.ink_2).child(l);
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(head)
            .when(c.bar.is_some() || unknown, |d| d.child(self.la_bar(format!("{} {}", c.title, amount.clone().unwrap_or_default()), c.bar, running.is_some())))
            .children(first.map(|l| {
                // On a line of its own: beside the text it would move down once it also tells the time left.
                div().flex().flex_col().child(line(l)).children(amount.map(|a| div().text_size(ts(12.)).text_color(p.ink_3).child(a)))
            }))
            .children(lines.map(line));
        let facts = div().flex().flex_wrap().gap_x_6().gap_y_1p5().children(hardware_facts(&s.hardware).into_iter().map(|(what, much)| {
            div().flex().flex_col().child(div().text_size(ts(11.)).text_color(p.ink_3).child(what)).child(div().text_size(ts(12.)).text_color(p.ink_2).child(much))
        }));
        self.la_section_with(sr, false, power).child(self.la_box(vec![body.into_any_element(), facts.into_any_element()])).children(self.la_note("engine", true)).into_any_element()
    }

    /// A tile, name and badges, then lines of text, then buttons on the right (or below, when narrow).
    fn la_row(&self, tile: Option<Div>, name: &str, badges: Vec<(&str, BadgeTone)>, lines: Vec<AnyElement>, buttons: Vec<AnyElement>) -> Div {
        let p = self.palette();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_x_3()
            .gap_y_2()
            .child(
                can_shrink(290.).flex().map(|d| if lines.is_empty() { d.items_center() } else { d.items_start() }).gap_2p5().children(tile).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap_1p5()
                                .child(div().min_w_0().text_size(ts(12.5)).font_medium().text_color(p.ink_1).child(name.to_string()))
                                .children(badges.into_iter().map(|(text, tone)| status_badge(&p, text, tone))),
                        )
                        .children(lines),
                ),
            )
            .when(!buttons.is_empty(), |d| d.child(div().flex().flex_wrap().gap_1p5().children(buttons)))
    }

    fn la_line(&self, text: impl Into<String>) -> AnyElement {
        div().text_size(ts(12.)).text_color(self.palette().ink_3).child(text.into()).into_any_element()
    }

    /// The question before something is deleted or removed.
    fn la_sure(&self, question: String, yes: &str, act: Act, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(can_shrink(210.).text_size(ts(12.)).text_color(p.ink_1).child(question))
            .child(self.la_button(ButtonVariant::Secondary, "Keep", "", Act::Keep, true, cx))
            .child(self.la_button(ButtonVariant::Danger, yes, "", act, true, cx))
            .into_any_element()
    }

    pub(super) fn render_local_models(&self, sr: &SettingRow, cx: &mut Context<Self>) -> AnyElement {
        use ButtonVariant::{Ghost, Secondary};
        let p = self.palette();
        let section = self.la_section(sr, false);
        let Some(seen) = &self.local_ai.seen else { return section.into_any_element() };
        let s = &seen.pc;
        let running = matches!(s.status, Status::Running { .. });
        let usable = s.enabled && s.engine_installed;
        let best = s.recommendation.best.as_ref().map(|b| b.model_id.as_str());
        // What is on this PC, and what could be.
        let (mut mine, mut more): (Vec<AnyElement>, Vec<AnyElement>) = Default::default();
        // In memory or out, the same for mu's models and the user's own.
        let memory = |this: &Self, id: &str, name: &str, state: LoadState, idle: bool, cx: &mut Context<Self>| {
            let inside = matches!(state, LoadState::Loaded | LoadState::Sleeping);
            let (label, act) = if inside { ("Unload", Act::Unload(id.into())) } else { ("Load", Act::Load(id.into())) };
            let on = idle && state != LoadState::Loading;
            usable.then(|| [this.la_button(Ghost, "Try it", name, Act::TryIt(id.into()), true, cx), this.la_button(Secondary, label, name, act, on, cx)])
        };
        let note = |this: &Self, id: &str, state: Option<LoadState>| {
            // What loading had to give up is said while the model is in memory; the rest is an error.
            this.la_note(id, !matches!(state, Some(LoadState::Loaded | LoadState::Sleeping)))
        };
        for m in &catalog::built_in().models {
            let here = s.models.iter().find(|x| x.id == m.id);
            let size = seen.sizes.get(&m.id).copied();
            let doing = self.local_ai.doing.get(&m.id).copied();
            let coming = s.download.as_ref().is_some_and(|d| d.model == m.id);
            let begun = seen.partial.get(&m.id).copied().filter(|_| !coming);
            // The card with the progress may be scrolled out of sight.
            let coming_now = s.download.as_ref().filter(|d| d.model == m.id).map(|d| match &d.state {
                DownloadState::Running if d.part == Part::Model && d.total > 0 => format!("Downloading, {}%", d.done * 100 / d.total),
                DownloadState::Running => "Downloading".into(),
                DownloadState::Paused => "Paused".into(),
                DownloadState::Failed(_) => "Download not finished".into(),
            });
            let mut badges = Vec::new();
            if best == Some(m.id.as_str()) {
                badges.push(("Recommended", BadgeTone::Accent));
            }
            if m.experimental {
                badges.push(("Experimental", BadgeTone::Warning));
            }
            match (doing, here, &coming_now) {
                (Some(what), ..) => badges.push((what, BadgeTone::Accent)),
                (None, Some(x), _) => badges.push(state_badge(x.state, running)),
                (.., Some(words)) => badges.push((words, BadgeTone::Neutral)),
                _ if begun.is_some() => badges.push(("Download not finished", BadgeTone::Neutral)),
                _ => {}
            }
            let bytes = size.unwrap_or_else(|| m.required().map(|f| f.size).sum());
            let amount = match (size, seen.partial.get(&m.id).copied()) {
                (Some(_), _) => format!("{} on the disk", size_label(bytes)),
                (None, Some(part)) => format!("{} of {} is here", size_label(part), size_label(bytes)),
                (None, None) => format!("{} to download", size_label(bytes)),
            };
            // A model in memory has found its place, whatever is free now.
            let inside = here.is_some_and(|x| matches!(x.state, LoadState::Loaded | LoadState::Sleeping));
            let fit = fit_of(s, &m.id, here.map(|x| x.context)).filter(|f| f.offload.is_some() || !inside);
            let fit = fit.map(|f| {
                let color = match (&f.offload, f.speed) {
                    (None, _) => p.diff_del_fg,
                    (_, Speed::Good) => p.diff_add_fg,
                    _ => p.warn_fg,
                };
                let dot = div().flex_shrink_0().mt(px(6.)).size(px(5.)).rounded_full().bg(color);
                div().min_w_0().flex().items_start().gap_1p5().child(dot).child(div().min_w_0().text_size(ts(12.)).text_color(p.ink_3).child(f.reason.clone()))
            });
            let facts = div().flex().flex_wrap().gap_x_3().child(self.la_line(amount)).children(fit).into_any_element();
            let mut lines = vec![div().text_size(ts(12.)).text_color(p.ink_2).child(good_for(&m.id)).into_any_element(), facts];
            lines.extend(m.note.clone().map(|n| self.la_line(n)));
            let mut buttons = Vec::new();
            if let Some(x) = here {
                buttons.extend(memory(self, &m.id, &m.name, x.state, doing.is_none(), cx).into_iter().flatten());
            }
            if size.is_some() {
                let free = !here.is_some_and(|x| matches!(x.state, LoadState::Loaded | LoadState::Loading | LoadState::Sleeping));
                buttons.push(self.la_button(Ghost, "Delete\u{2026}", &m.name, Act::Sure(m.id.clone()), free && doing.is_none(), cx));
            } else if !coming {
                let free = !self.local_ai.installing && !s.download.as_ref().is_some_and(|d| d.state == DownloadState::Running);
                buttons.push(self.la_button(Secondary, if begun.is_some() { "Resume" } else { "Download" }, &m.name, Act::SetUp(m.id.clone(), false), free, cx));
                if begun.is_some() {
                    buttons.push(self.la_button(Ghost, "Cancel", &format!("the download of {}. What is here is deleted", m.name), Act::Cancel(m.id.clone()), free, cx));
                }
            }
            let sure = self.local_ai.sure.as_ref() == Some(&m.id);
            let row = div()
                .flex()
                .flex_col()
                .gap_2()
                .child(self.la_row(Some(self.la_tile(model_logos::of_model(&m.id), 30.)), &m.name, badges, lines, if sure { vec![] } else { buttons }))
                .when(sure, |d| {
                    let question = format!("Delete {}? This frees {}.", m.name, size_label(bytes));
                    d.child(self.la_sure(question, "Delete", Act::Delete(m.id.clone()), cx))
                })
                .children(note(self, &m.id, here.map(|x| x.state)))
                .into_any_element();
            if size.is_some() { mine.push(row) } else { more.push(row) }
        }
        for m in &seen.own {
            let here = s.models.iter().find(|x| x.id == m.id);
            let doing = self.local_ai.doing.get(&m.id).copied();
            let mut badges = vec![("Your file", BadgeTone::Neutral)];
            badges.extend(doing.map(|what| (what, BadgeTone::Accent)).or(here.filter(|_| running).map(|x| state_badge(x.state, running))));
            let mut lines = vec![self.la_line(m.path.display().to_string())];
            if here.is_none() {
                lines.push(self.la_line("This file is gone or can no longer be used."));
            }
            let mut buttons = Vec::new();
            if let Some(x) = here {
                buttons.extend(memory(self, &m.id, &m.name, x.state, doing.is_none(), cx).into_iter().flatten());
                if !s.engine_installed {
                    buttons.push(self.la_button(Secondary, "Set up", &m.name, Act::SetUp(m.id.clone(), false), !self.local_ai.installing, cx));
                }
            }
            let free = !here.is_some_and(|x| matches!(x.state, LoadState::Loaded | LoadState::Loading | LoadState::Sleeping));
            buttons.push(self.la_button(Ghost, "Remove", &format!("{} from the list. The file stays", m.name), Act::Forget(m.id.clone()), free && doing.is_none(), cx));
            // The file says what it is better than the name somebody gave it.
            let logo = model_logos::of_model(&m.name).or_else(|| model_logos::of_model(&m.id));
            let row = self.la_row(Some(self.la_tile(logo, 30.)), &m.name, badges, lines, buttons);
            mine.push(div().flex().flex_col().gap_2().child(row).children(note(self, &m.id, here.map(|x| x.state))).into_any_element());
        }
        let both = !mine.is_empty() && !more.is_empty();
        let group = |title: &'static str, rows: Vec<AnyElement>| {
            (!rows.is_empty()).then(|| {
                div().w_full().flex().flex_col().gap_1p5().when(both, |d| d.child(crate::ui::primitives::section_label(&p, title))).child(self.la_box(rows))
            })
        };
        section
            .children(group("On this PC", mine))
            .children(group("To download", more).map(|d| d.when(both, |d| d.pt_1())))
            .child(div().flex().child(self.la_button(Secondary, "Add a model file\u{2026}", "a .gguf file you already have", Act::AddFile, true, cx)))
            .children(self.la_note("models", true))
            .into_any_element()
    }

    fn render_local_form(&self, form: &Form, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let live = settings_controls_interactive(self.settings_open);
        let old = form.id.as_deref().and_then(|id| self.config.local_ai.server(id));
        let input = |label: &'static str, entity: &Entity<InputState>| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_size(ts(12.)).text_color(p.ink_2).child(label))
                .child(self.render_dialog_input(entity, live && !form.busy, true, true, &p, cx))
        };
        let fields = [input("Address", &self.local_ai.address), input("Name", &self.local_ai.name), input("Key (optional)", &self.local_ai.key)];
        let save = match (form.busy, old.is_some()) {
            (true, _) => "Asking the server\u{2026}",
            (false, true) => "Save",
            (false, false) => "Add server",
        };
        div()
            .flex()
            .flex_col()
            .gap_2p5()
            .child(div().text_size(ts(12.5)).font_medium().text_color(p.ink_1).child(old.map_or("Add a server".into(), |s| format!("Change {}", s.name))))
            .children(fields)
            .child(div().text_size(ts(12.)).text_color(p.ink_3).child("The key is encrypted on this PC."))
            .children(form.error.clone().map(|e| div().w_full().p_2().rounded(corner(6.)).bg(p.diff_del_bg).text_size(ts(12.)).text_color(p.diff_del_fg).child(e)))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(self.la_button(ButtonVariant::Primary, save, "", Act::SaveForm { anyway: false }, !form.busy, cx))
                    .when(form.anyway, |d| d.child(self.la_button(ButtonVariant::Secondary, "Save anyway", "the server may be off right now", Act::SaveForm { anyway: true }, !form.busy, cx)))
                    .when(old.is_some_and(|s| s.has_key), |d| d.child(self.la_button(ButtonVariant::Secondary, "Remove the key", "", Act::DropKey, !form.busy, cx)))
                    .child(self.la_button(ButtonVariant::Ghost, "Cancel", "", Act::CloseForm, true, cx)),
            )
            .into_any_element()
    }

    fn render_server_models(&self, server: &LocalServer, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let mut models = local_ai::models_of(server);
        models.sort_by(|a, b| a.id.cmp(&b.id));
        let rows = models.into_iter().map(|m| {
            let full = crate::model::local_id(&server.id, &m.id);
            let busy = self.local_ai.doing.contains_key(&full);
            let allowed = mode::local(server, &m).is_ok();
            let name = if m.name.is_empty() { m.id.clone() } else { m.name.clone() };
            let badges = if m.remote { vec![("Runs in the cloud", BadgeTone::Warning)] } else { vec![] };
            let tools = self.la_line(tools_line(m.tools));
            let test = self.la_button(ButtonVariant::Ghost, if busy { "Testing\u{2026}" } else { "Test tools" }, &name, Act::CheckTools(server.id.clone(), m.id.clone()), !busy && allowed && server.enabled, cx);
            let tile = self.la_tile(model_logos::of_model(&m.id), 24.);
            div().flex().flex_col().gap_1().child(self.la_row(Some(tile), &name, badges, vec![], vec![div().flex().items_center().gap_1p5().child(tools).child(test).into_any_element()])).children(self.la_note(&full, true)).into_any_element()
        });
        div().flex().flex_col().gap_1p5().pt_2().border_t_1().border_color(p.line).children(rows.collect::<Vec<_>>()).into_any_element()
    }

    pub(super) fn render_local_servers(&self, sr: &SettingRow, cx: &mut Context<Self>) -> AnyElement {
        use ButtonVariant::{Ghost, Secondary};
        let p = self.palette();
        let mut rows: Vec<AnyElement> = Vec::new();
        for s in self.config.local_ai.servers.iter().filter(|s| s.kind != LocalServerKind::Managed) {
            if let Some(form) = self.local_ai.form.as_ref().filter(|f| f.id.as_ref() == Some(&s.id)) {
                rows.push(self.render_local_form(form, cx));
                continue;
            }
            let models = local_ai::models_of(s);
            let count = |n: usize| if n == 1 { "1 model".to_string() } else { format!("{n} models") };
            let asked = self.local_ai.asked.get(&s.id).cloned();
            let busy = matches!(asked, Some(Asked::Busy));
            let held = mode::address(&s.name, &s.base_url).err();
            let (badge, bad) = match (&asked, s.enabled) {
                (_, false) => (("Off".to_string(), BadgeTone::Neutral), None),
                (_, true) if held.is_some() => (("Not used".into(), BadgeTone::Warning), held),
                (Some(Asked::Busy), _) => (("Asking\u{2026}".into(), BadgeTone::Accent), None),
                (Some(Asked::Models(n)), _) => ((format!("Connected, {}", count(*n)), BadgeTone::Success), None),
                (Some(Asked::Failed(why)), _) => (("No connection".into(), BadgeTone::Danger), Some(why.clone())),
                (None, _) => (("Not tested yet".into(), BadgeTone::Neutral), None),
            };
            let badges = vec![(badge.0.as_str(), badge.1)];
            let about = [place(s).unwrap_or(""), kind_name(s.kind), s.base_url.as_str(), if s.has_key { "key saved" } else { "" }];
            let line = about.into_iter().filter(|t| !t.is_empty() && *t != s.name).collect::<Vec<_>>().join(" \u{b7} ");
            let open = self.local_ai.unfolded.as_ref() == Some(&s.id);
            let (id, on) = (s.id.clone(), s.enabled);
            let sure = self.local_ai.sure.as_ref() == Some(&s.id);
            let switch = self.render_toggle_switch(
                ElementId::Name(format!("local-ai-serve-{id}").into()),
                format!("Use {}", s.name),
                on,
                cx.listener({
                    let id = id.clone();
                    move |this, ev, window, cx| if !again(ev) { this.local_ai_do(Act::Serve(id.clone(), !on), window, cx) }
                }),
            );
            let mut buttons = vec![self.la_button(Secondary, "Test", &s.name, Act::Test(id.clone()), on && !busy, cx)];
            if !models.is_empty() {
                let label = if open { "Hide models".into() } else { format!("Models ({})", models.len()) };
                buttons.push(self.la_button(Secondary, &label, &s.name, Act::Unfold(id.clone()), true, cx));
            }
            buttons.push(self.la_button(Ghost, "Edit", &s.name, Act::Form(Some(id.clone())), true, cx));
            buttons.push(self.la_button(Ghost, "Remove\u{2026}", &s.name, Act::Sure(id.clone()), true, cx));
            rows.push(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().flex().items_start().gap_3().child(div().flex_1().min_w_0().child(self.la_row(Some(self.la_tile(model_logos::of_server(s.kind), 30.)), &s.name, badges, vec![self.la_line(line)], vec![]))).child(switch))
                    .children(bad.map(|why| div().pl(px(40.)).text_size(ts(12.)).text_color(p.diff_del_fg).child(why)))
                    .children(self.la_note(&s.id, true))
                    .child(if sure {
                        let key = if s.has_key { " Its saved key is deleted too." } else { "" };
                        self.la_sure(format!("Remove {} from mu?{key}", s.name), "Remove", Act::Remove(id.clone()), cx)
                    } else {
                        // In line with the name.
                        div().pl(px(40.)).flex().flex_wrap().gap_1p5().children(buttons).into_any_element()
                    })
                    .when(open && !models.is_empty(), |d| d.child(self.render_server_models(s, cx)))
                    .into_any_element(),
            );
        }
        for (i, (s, answer)) in self.local_ai.found.iter().enumerate() {
            let line = match answer {
                Ok(m) if m.is_empty() => format!("Found at {}. No models yet.", s.base_url),
                Ok(m) => format!("Found at {}: {} model{}.", s.base_url, m.len(), if m.len() == 1 { "" } else { "s" }),
                Err(_) => format!("Found at {}. It asks for a key.", s.base_url),
            };
            let add = self.la_button(Secondary, "Add", &s.name, Act::AddFound(i), true, cx);
            rows.push(self.la_row(Some(self.la_tile(model_logos::of_server(s.kind), 30.)), &s.name, vec![], vec![self.la_line(line)], vec![add]).into_any_element());
        }
        let adding = self.local_ai.form.as_ref().filter(|f| f.id.is_none());
        rows.extend(adding.map(|f| self.render_local_form(f, cx)));
        if rows.is_empty() {
            let text = if self.local_ai.scanning || !self.local_ai.scanned {
                "Looking on this PC\u{2026}"
            } else {
                "None is running on this PC."
            };
            rows.push(div().text_size(ts(12.)).text_color(p.ink_3).child(text).into_any_element());
        }
        self.la_section(sr, false)
            .child(self.la_box(rows))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(self.la_button(Secondary, if self.local_ai.scanning { "Looking\u{2026}" } else { "Look again" }, "for AI servers on this PC", Act::Scan, !self.local_ai.scanning, cx))
                    .when(adding.is_none(), |d| d.child(self.la_button(Secondary, "Add by address\u{2026}", "a server on this PC or your network", Act::Form(None), true, cx))),
            )
            .children(self.la_note("servers", true))
            .into_any_element()
    }

    pub(super) fn render_local_advanced(&self, sr: &SettingRow, searching: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let live = settings_controls_interactive(self.settings_open);
        let open = self.local_ai.advanced || searching;
        let head = a11y_button(div().id("local-ai-advanced"), p.signal, if open { "Hide advanced settings" } else { "Show advanced settings" }, live)
            .aria_expanded(open)
            .flex()
            .items_center()
            .gap_1p5()
            .cursor_pointer()
            .on_click(cx.listener(|this, _, window, cx| this.local_ai_do(Act::Advanced, window, cx)))
            .child(svg().path(if open { "icons/chevron-down.svg" } else { "icons/chevron-right.svg" }).size(px(11.)).text_color(p.ink_3))
            .child(self.la_section(sr, true).flex_1());
        let Some(seen) = self.local_ai.seen.as_ref().filter(|_| open) else { return head.into_any_element() };
        let e = &self.config.local_ai.engine;
        let set = |c: Change| Act::Engine(c);
        let mut idle = vec![5, 10, 30, 60, 0];
        if !idle.contains(&e.idle_minutes) {
            idle.push(e.idle_minutes);
            idle.sort_by_key(|n| n.wrapping_sub(1));
        }
        let idle = idle.into_iter().map(|n| (if n == 0 { "Never".into() } else { format!("{n} min") }, e.idle_minutes == n, set(Change::Idle(n)))).collect();
        let loaded = [1, 2, 3].map(|n| (n.to_string(), e.max_loaded == n, set(Change::Loaded(n)))).into();
        let nvidia = seen.pc.hardware.gpus.iter().any(|g| g.vendor == Vendor::Nvidia);
        // Only what is still to download has a size. Any engine can use the processor.
        let size = |b| {
            let here = seen.engines.iter().any(|e| *e == b || b == Backend::Cpu);
            download::runtime_bytes(b).filter(|_| !here).map(|n| format!(" ({} to download)", size_label(n))).unwrap_or_default()
        };
        let mut runs_on = vec![("Automatic".to_string(), None)];
        if cfg!(target_os = "macos") {
            runs_on.push(("Metal".into(), Some(Backend::Metal)));
        } else {
            runs_on.push((format!("Graphics card, Vulkan{}", size(Backend::Vulkan)), Some(Backend::Vulkan)));
            if nvidia || e.backend == Some(Backend::Cuda) {
                runs_on.push((format!("NVIDIA card, CUDA{}", size(Backend::Cuda)), Some(Backend::Cuda)));
            }
            runs_on.push((format!("Processor{}", size(Backend::Cpu)), Some(Backend::Cpu)));
        }
        let runs_on = runs_on.into_iter().map(|(label, b)| (label, e.backend == b, set(Change::Backend(b)))).collect();
        let mut rows = vec![
            self.la_choice("A model leaves memory after", "Counted from its last answer.", idle, cx),
            self.la_choice("Models in memory at once", "Each one takes memory.", loaded, cx),
        ];
        for m in &seen.pc.models {
            let known = catalog::built_in().models.iter().find(|c| c.id == m.id);
            let now = e.context.get(&m.id).copied().or(known.map(|c| c.default_context)).unwrap_or(m.context);
            let options = [fit::MIN_CONTEXT, fit::GOOD_CONTEXT].map(|n| {
                let memory = known.map(|c| {
                    let file: u64 = c.required().map(|f| f.size.div_ceil(1 << 20)).sum();
                    format!(", needs {:.1} GB", fit::memory_on_gpu(file, c.kv_kib_per_token, n).0.saturating_sub(c.ram_only_mb.into()) as f64 / 1024.)
                });
                (format!("{}k{}", n / 1024, memory.unwrap_or_default()), now == n, set(Change::Context(m.id.clone(), n)))
            });
            let title = format!("Context of {}", m.name);
            let less = if m.context < now { format!(" {}k for now: not enough memory.", m.context / 1024) } else { String::new() };
            rows.push(self.la_choice(&title, &format!("How much text it can keep in mind, in tokens.{less}"), options.into(), cx));
        }
        rows.push(self.la_choice("Runs on", "", runs_on, cx));
        let place = |title: &str, path: &Path, more: Option<&str>, buttons: Vec<AnyElement>| self.la_row(None, title, vec![], std::iter::once(path.display().to_string()).chain(more.map(String::from)).map(|l| self.la_line(l)).collect(), buttons).into_any_element();
        let mut folder = Vec::new();
        if seen.models_dir.is_dir() {
            folder.push(self.la_button(ButtonVariant::Ghost, "Show", "the models folder", Act::Show(seen.models_dir.clone()), true, cx));
        }
        folder.push(self.la_button(ButtonVariant::Secondary, "Change\u{2026}", "the models folder. Models already downloaded stay where they are", Act::PickFolder, !self.local_ai.installing, cx));
        if e.models_dir.is_some() {
            folder.push(self.la_button(ButtonVariant::Ghost, "Use the standard one", "", set(Change::Folder(None)), !self.local_ai.installing, cx));
        }
        rows.push(place("Models folder", &seen.models_dir, e.models_dir.as_ref().map(|_| "Models downloaded before stay in the old folder."), folder));
        let log = if seen.log.is_file() { vec![self.la_button(ButtonVariant::Ghost, "Show", "the log", Act::Show(seen.log.clone()), true, cx)] } else { vec![] };
        rows.push(place(&format!("Log of the engine (llama.cpp b{LLAMA_BUILD})"), &seen.log, None, log));
        div().flex().flex_col().gap_2().child(head).child(self.la_box(rows)).children(self.la_note("advanced", true)).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_runtime::hardware::{Cpu, Gpu};

    fn snap(vram_mb: u64, ram_mb: u64, disk_mb: u64) -> Snap {
        let gpus = if vram_mb > 0 { vec![Gpu { name: "Card".into(), vendor: Vendor::Amd, vram_mb, free_mb: vram_mb }] } else { vec![] };
        let hardware = Hardware { cpu: Cpu { cores: 8, threads: 16, avx2: true, ..Default::default() }, gpus, ram_mb, ram_free_mb: ram_mb * 7 / 10, disk_free_mb: Some(disk_mb) };
        let nowhere = PathBuf::from("no-such-folder");
        let paths = Paths { runtimes: nowhere.clone(), models: nowhere.clone(), state: nowhere };
        let recommendation = fit::recommend(&hardware, catalog::built_in(), None, &paths);
        Snap { enabled: false, status: Status::Stopped, engine_installed: false, models: vec![], hardware, recommendation, download: None }
    }

    fn with_model(state: LoadState, status: Status) -> Snap {
        let model = ModelState { id: "qwen3.5-0.8b".into(), name: "Qwen3.5 0.8B".into(), context: 32_768, vision: false, state };
        Snap { enabled: true, engine_installed: true, models: vec![model], status, ..snap(12_288, 32_768, 200_000) }
    }

    fn says(s: &Snap) -> (String, String, Vec<&'static str>) {
        let c = card(s, &HashMap::new(), false, true, 10);
        // As it is read: the small words, the name, how it is.
        let title = [c.over, c.title.as_str(), c.state].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(": ");
        (title, c.lines.join(" "), c.buttons.iter().map(|b| b.0).collect())
    }

    #[test]
    fn a_first_visit_offers_one_button_or_says_why_not() {
        let good = snap(12_288, 32_768, 200_000);
        let (title, text, buttons) = says(&good);
        assert_eq!((title.as_str(), buttons), ("Recommended for this PC: Nemotron 3.5 Bolt", vec!["Set up"]));
        assert!(text.contains("4.1 GB") && text.contains("32 MB for the engine") && text.contains("Fits your graphics card"), "{text}");
        let none = HashMap::new();
        assert_eq!(card(&good, &none, false, true, 10).buttons[0].1, Act::SetUp("nemotron-3.5-bolt-e2b".into(), false));
        assert!(card(&good, &none, true, true, 10).buttons.is_empty(), "the button goes at once, so a second click finds none");

        // Closed in the middle of a download: it goes on, and says how much is there.
        let c = card(&good, &HashMap::from([("qwen3.5-0.8b".to_string(), 266_258_560)]), false, true, 10);
        assert_eq!((c.over, c.title.as_str(), c.bar), ("Download not finished", "Qwen3.5 0.8B", Some(0.5)));
        assert!(c.lines[0].starts_with("267 MB of 533 MB is here"), "{}", c.lines[0]);
        assert_eq!(c.buttons, [("Resume", Act::SetUp("qwen3.5-0.8b".into(), false)), ("Cancel", Act::Cancel("qwen3.5-0.8b".into()))]);

        let (title, text, buttons) = says(&snap(12_288, 32_768, 900));
        assert_eq!((title.as_str(), buttons), ("Not enough free disk space", vec!["Look again"]));
        assert!(text.contains("533 MB"), "{text}");

        let (title, text, buttons) = says(&snap(0, 2_048, 200_000));
        assert_eq!((title.as_str(), buttons), ("Cloud models suit this PC better", vec!["Look again"]));
        assert!(text.contains("can't run here"), "{text}");

        let mut slow = snap(0, 16_384, 200_000);
        slow.recommendation.best.as_mut().unwrap().speed = Speed::TooSlowForAgents;
        assert_eq!(says(&slow).2, ["Set up anyway"]);
    }

    #[test]
    fn a_download_shows_each_part_by_itself() {
        let at = |part, stage, done, state| {
            let d = Download { model: "qwen3.5-0.8b".into(), vision: false, part, stage, done, total: if done == 0 { 0 } else { 500_000_000 }, state };
            Snap { download: Some(d), ..snap(12_288, 32_768, 200_000) }
        };
        use DownloadState::*;
        let (title, text, buttons) = says(&at(Part::Model, Stage::Downloading, 250_000_000, Running));
        assert_eq!((title.as_str(), buttons), ("Downloading Qwen3.5 0.8B (2 of 2)", vec!["Pause", "Cancel"]));
        assert!(text.starts_with("250 MB of 500 MB"), "{text}");
        let c = card(&at(Part::Model, Stage::Downloading, 250_000_000, Running), &HashMap::new(), true, false, 10);
        assert_eq!((c.title.as_str(), c.bar), ("Downloading Qwen3.5 0.8B", Some(0.5)));
        assert_eq!(says(&at(Part::Engine, Stage::Unpacking, 1, Running)).0, "Unpacking the AI engine (1 of 2)");
        assert_eq!(says(&at(Part::Model, Stage::Checking, 1, Running)).0, "Checking Qwen3.5 0.8B (2 of 2)");
        assert_eq!(card(&at(Part::Engine, Stage::Downloading, 0, Running), &HashMap::new(), true, true, 10).bar, None);
        assert_eq!(says(&at(Part::Model, Stage::Downloading, 9, Paused)).2, ["Resume", "Cancel"]);
        let (_, text, buttons) = says(&at(Part::Model, Stage::Checking, 9, Paused));
        assert!(text.contains("Everything has arrived") && buttons == ["Resume", "Cancel"], "{text}");
        let (_, text, buttons) = says(&at(Part::Model, Stage::Downloading, 9, Failed("No network.".into())));
        assert_eq!((text.as_str(), buttons), ("No network.", vec!["Try again", "Cancel"]));
    }

    #[test]
    fn a_model_that_is_here_is_ready_running_or_explained() {
        use LoadState::*;
        let running = || Status::Running { port: 1 };
        for (state, status, title, word, buttons) in [
            (Unloaded, Status::Stopped, "Qwen3.5 0.8B: Ready", "by itself", vec!["Try it"]),
            (Unloaded, Status::Starting, "Qwen3.5 0.8B: Starting\u{2026}", "", vec![]),
            (Unloaded, running(), "Qwen3.5 0.8B: Running", "Loads when", vec!["Try it"]),
            (Loading, running(), "Qwen3.5 0.8B: Loading\u{2026}", "", vec!["Try it"]),
            (Loaded, running(), "Qwen3.5 0.8B: Running", "Leaves after 10 quiet minutes", vec!["Try it"]),
            (Sleeping, running(), "Qwen3.5 0.8B: Asleep", "wakes it", vec!["Try it"]),
            (Unloaded, Status::Failed { reason: "Too little memory.".into() }, "The AI engine stopped", "Too little memory.", vec!["Start again"]),
        ] {
            let (t, text, b) = says(&with_model(state, status));
            assert_eq!((t.as_str(), b), (title, buttons));
            assert!(text.contains(word), "{text}");
        }
        assert_eq!(says(&Snap { enabled: false, ..with_model(Unloaded, Status::Stopped) }).0, "Off");
        let (title, text, buttons) = says(&Snap { engine_installed: false, ..with_model(Unloaded, Status::Stopped) });
        assert_eq!((title.as_str(), buttons), ("One part is missing", vec!["Download it"]));
        assert!(text.contains("32 MB"), "{text}");
    }

    #[test]
    fn the_time_left_is_told_once_there_is_a_pace() {
        let start = Instant::now();
        let pace = |secs, done| VecDeque::from([(start, 1_000), (start + Duration::from_secs(secs), done)]);
        assert_eq!(time_left(&pace(1, 2_000), 10_000), None);
        assert_eq!(time_left(&pace(10, 1_000), 10_000), None, "it stands still");
        assert_eq!(time_left(&pace(10, 2_000), 10_000).as_deref(), Some("about a minute left"));
        assert_eq!(time_left(&pace(10, 2_000), 62_000).as_deref(), Some("about 10 minutes left"));
        assert_eq!(time_left(&pace(10, 9_000), 10_000).as_deref(), Some("less than a minute left"));
    }

    #[test]
    fn advice_stays_while_it_holds() {
        let roomy = snap(12_288, 32_768, 200_000).recommendation;
        let mut now = roomy.clone();
        now.best = now.all.iter().find(|f| f.model_id == "qwen3.5-4b").cloned();
        keep_best(&roomy, &mut now);
        assert_eq!(now.best, roomy.best);
        let mut full = snap(0, 2_048, 200_000).recommendation;
        keep_best(&roomy, &mut full);
        assert_eq!(full.best, None);
    }

    #[test]
    fn servers_say_where_they_are_and_keep_what_was_tested() {
        let at = |url: &str| place(&LocalServer { base_url: url.into(), ..Default::default() });
        assert_eq!(at("http://127.0.0.1:11434"), Some("Runs on this PC"));
        assert_eq!(at("http://192.168.1.20:11434"), Some("Runs on your network"));
        assert_eq!(at("https://example.com"), None);

        let model = |tools, context_window| LocalModel { id: "a".into(), tools, context_window, ..Default::default() };
        // A key saved for a new server is found again under the id it gets.
        let named = |id: &str| LocalServer { id: id.into(), ..Default::default() };
        assert_eq!(new_id("Mu", &[]), "mu-server");
        assert_eq!(new_id("mu", &[named("mu-server")]), "mu-server-2");
        assert_eq!(new_id("mu", &[named("mu")]), "mu-2");

        let mut server = LocalServer { models: vec![model(Some(true), 4096)], ..Default::default() };
        learn(&mut server, &[model(None, 32_768)]);
        assert_eq!(server.models, [model(Some(true), 32_768)]);
    }

    #[test]
    fn the_welcome_follows_web_search_and_the_switch_has_a_use() {
        let here = Some(Some("Runs on this PC"));
        assert!(model_hint(here, true).contains("with web search but no calculator"));
        assert!(model_hint(here, false).contains("without web search or a calculator"));
        assert_eq!(model_hint(None, true), model_hint(None, false));
        let server = |kind| LocalServer { kind, ..Default::default() };
        let (mine, users) = (server(LocalServerKind::Managed), server(LocalServerKind::Ollama));
        assert!(!web_row_shown(AiMode::Cloud, false, &[]));
        assert!(!web_row_shown(AiMode::Cloud, false, std::slice::from_ref(&mine)), "the engine with no model");
        assert!(web_row_shown(AiMode::Cloud, true, &[]) && web_row_shown(AiMode::Cloud, false, &[mine, users]));
        assert!(web_row_shown(AiMode::Hybrid, false, &[]) && web_row_shown(AiMode::LocalOnly, false, &[]));
    }

    // --- The setup ---

    fn offered(s: &Snap, picks: &[&str]) -> Vec<(&'static str, OfferState)> {
        let none = HashMap::new();
        let going = Going { current: None, queue: &VecDeque::new(), notes: &HashMap::new() };
        let picks: Vec<String> = picks.iter().map(|p| p.to_string()).collect();
        offers(s, &none, &none, &going, &picks).into_iter().map(|o| (o.id, o.state)).collect()
    }

    #[test]
    fn the_setup_offers_what_runs_well_here() {
        use OfferState::Free;
        assert_eq!(offered(&snap(12_288, 32_768, 200_000), &[]), [(QUICK, Free), ("qwen3.5-9b", Free)]);
        assert_eq!(offered(&snap(3_072, 16_384, 200_000), &[]), [(QUICK, Free), ("qwen3.5-4b", Free)]);
        assert_eq!(offered(&snap(0, 16_384, 200_000), &[]), [(QUICK, Free), ("qwen3.5-0.8b", Free)]);
        assert_eq!(offered(&snap(0, 2_048, 200_000), &[]), [], "cloud models suit it better");
        // A full disk can be emptied, so it is said.
        let full = offered(&snap(12_288, 32_768, 900), &[]);
        assert_eq!(full.len(), 2);
        assert!(full.iter().all(|(_, s)| matches!(s, OfferState::Held(why) if why.starts_with("Not enough free disk space"))), "{full:?}");
        // So can memory that other programs hold.
        let mut busy = snap(0, 16_384, 200_000);
        busy.hardware.ram_free_mb = 1_500;
        let paths = Paths { runtimes: "x".into(), models: "no-such-folder".into(), state: "x".into() };
        busy.recommendation = fit::recommend(&busy.hardware, catalog::built_in(), None, &paths);
        let busy = offered(&busy, &[]);
        assert!(busy.len() == 2 && busy.iter().all(|(_, s)| matches!(s, OfferState::Held(why) if why.contains("Close some programs"))), "{busy:?}");
    }

    #[test]
    fn two_picks_need_room_for_both_and_the_engine() {
        let s = snap(12_288, 32_768, 9_000);
        assert_eq!(offered(&s, &[])[1].1, OfferState::Free);
        let one = offered(&s, &[QUICK]);
        assert_eq!(one, [(QUICK, OfferState::Free), ("qwen3.5-9b", OfferState::Held("Not enough free disk space for both.".into()))]);

        let roomy = snap(12_288, 32_768, 200_000);
        let (none, engine) = (HashMap::new(), engine_bytes(&roomy).unwrap());
        let (queue, notes) = (VecDeque::new(), HashMap::new());
        let going = Going { current: None, queue: &queue, notes: &notes };
        let sum = |picks: &[&str], partial: &HashMap<String, u64>| {
            let picks: Vec<String> = picks.iter().map(|p| p.to_string()).collect();
            picks_bytes(&offers(&roomy, &none, partial, &going, &picks), &picks, engine)
        };
        assert_eq!(sum(&[], &none), 0);
        assert_eq!(sum(&["qwen3.5-9b"], &none), 5_680_522_464 + engine);
        assert_eq!(sum(&[QUICK, "qwen3.5-9b"], &none), 4_094_252_352 + 5_680_522_464 + engine);
        assert_eq!(sum(&[QUICK], &HashMap::from([(QUICK.to_string(), 4_000_000_000)])), 94_252_352 + engine, "part of it is here");
    }

    #[test]
    fn the_setup_follows_its_downloads() {
        let at = |model: &str, state| Download { model: model.into(), vision: false, part: Part::Model, stage: Stage::Downloading, done: 1_200_000_000, total: 5_680_522_464, state };
        let state = |s: &Snap, sizes: &[&str], current, queue: &[&str], notes: &[(&str, &str)]| {
            let sizes = sizes.iter().map(|id| (id.to_string(), 1)).collect();
            let queue = queue.iter().map(|q| q.to_string()).collect();
            let notes = notes.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
            let going = Going { current, queue: &queue, notes: &notes };
            offers(s, &sizes, &HashMap::new(), &going, &[]).into_iter().map(|o| (o.id, o.state)).collect::<Vec<_>>()
        };
        use OfferState::*;
        let pc = |d| Snap { download: d, engine_installed: true, ..snap(12_288, 32_768, 200_000) };
        let running = state(&pc(Some(at("qwen3.5-9b", DownloadState::Running))), &[QUICK], Some("qwen3.5-9b"), &[], &[]);
        assert!(matches!(&running[..], [(QUICK, Here), ("qwen3.5-9b", Running(line, Some(bar)))] if line == "1.2 GB of 5.7 GB" && *bar > 0.2), "{running:?}");
        // The first one's failure stays while the second runs.
        let second = state(&pc(Some(at("qwen3.5-9b", DownloadState::Running))), &[], Some("qwen3.5-9b"), &[], &[(QUICK, "No network.")]);
        assert_eq!(second[0], (QUICK, Failed("No network.".into())));
        // "Try again" was pressed, and the next look has not come yet.
        let again = state(&pc(Some(at(QUICK, DownloadState::Failed("No network.".into())))), &[], Some(QUICK), &["qwen3.5-9b"], &[]);
        assert!(matches!(&again[..], [(QUICK, Running(_, None)), ("qwen3.5-9b", Next)]), "{again:?}");
        // The smaller one on its way is the one shown, and so is one that is here.
        assert_eq!(state(&pc(None), &[], Some("qwen3.5-4b"), &[], &[])[1].0, "qwen3.5-4b");
        let mut weak = snap(0, 2_048, 200_000);
        weak.engine_installed = true;
        assert_eq!(state(&weak, &["qwen3.5-9b"], None, &[], &[]), [("qwen3.5-9b", Here)]);
        // Files without the engine are no model yet.
        assert_eq!(state(&snap(12_288, 32_768, 200_000), &[QUICK], None, &[], &[])[0], (QUICK, Free));
    }

    #[test]
    fn the_second_download_waits_its_turn() {
        let left = |state| Download { model: QUICK.into(), vision: false, part: Part::Model, stage: Stage::Downloading, done: 1, total: 2, state };
        let after = |stopped, left: Option<Download>| {
            let mut queue = VecDeque::from(["qwen3.5-9b".to_string()]);
            let next = next_download(&mut queue, stopped, left.as_ref());
            (next.is_some(), queue.len())
        };
        assert_eq!(after(false, None), (true, 0), "the first is done");
        assert_eq!(after(false, Some(left(DownloadState::Failed("No network.".into())))), (true, 0));
        assert_eq!(after(true, Some(left(DownloadState::Paused))), (false, 1), "it goes on once the first did");
        assert_eq!(after(true, None), (false, 0), "cancelled");
    }

    #[test]
    fn the_picks_are_put_to_use() {
        let then = |picks: &[&str], cloud, pi| afterwards(&picks.iter().map(|p| p.to_string()).collect::<Vec<_>>(), cloud, pi);
        let quick = Afterwards { mu_agent: true, ..Default::default() };
        assert_eq!(then(&[], false, false), Afterwards::default());
        assert_eq!(then(&[QUICK], false, false), quick, "it needs no Pi");
        let lead = Some("local/mu/qwen3.5-9b".to_string());
        assert_eq!(then(&["qwen3.5-9b"], false, false), Afterwards { mu_agent: false, lead: lead.clone(), install_pi: true });
        assert_eq!(then(&[QUICK, "qwen3.5-9b"], false, true), Afterwards { mu_agent: true, lead, install_pi: false });
        assert_eq!(then(&[QUICK, "qwen3.5-9b"], true, true), quick, "a cloud tool keeps its lead");

        // The model is here and mu Agent is off: a tick turns it on, with nothing to download.
        let pc = Snap { engine_installed: true, ..snap(12_288, 32_768, 200_000) };
        let (none, queue, notes) = (HashMap::new(), VecDeque::new(), HashMap::new());
        let going = Going { current: None, queue: &queue, notes: &notes };
        let here = |id: &str, picks: &[String]| offers(&pc, &HashMap::from([(id.to_string(), 1)]), &none, &going, picks);
        let picks = [QUICK.to_string()];
        let mine = here(QUICK, &picks);
        assert_eq!(mine[0].state, OfferState::Here);
        assert!(mine[0].can_pick(false) && !mine[0].can_pick(true));
        assert_eq!(picks_bytes(&mine, &picks, 0), 0);
        assert!(mine[1].can_pick(true), "the other can still be downloaded");
        assert!(!here("qwen3.5-9b", &[])[1].can_pick(false), "only mu Agent has something to turn on");
    }
}
