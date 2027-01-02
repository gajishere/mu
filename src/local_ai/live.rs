//! The real path against a real local server, no mocks: `run_chain` → Pi → llama.cpp/Ollama/….
//! Needs Pi installed and a running server. Never run against your own mu folder:
//!
//!   MU_CONFIG_DIR=<empty folder> MU_LIVE_URL=http://127.0.0.1:8080 MU_LIVE_MODEL=<id> \
//!   [MU_LIVE_KEY=<key>] <test exe> local_ai::live --ignored --nocapture

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::{Mutex, mpsc, watch};

use super::*;
use crate::backend::orchestrator::{BackgroundWaveParams, run_chain, spawn_background_worker_wave};
use crate::backend::pool::BackendPool;
use crate::backend::task_list::DelegatedTask;
use crate::backend::{AgentEvent, ApprovalDecision, ApprovalInbox, MemoryHandle};
use crate::config::{DetectedClis, HarnessEngine, MuConfig};
use crate::model::{AgentNode, ResearchOptions, ResearchStep, SandboxMode, SessionMemory, SessionMode, local_id};

#[derive(Default)]
struct Turn {
    text: String,
    deltas: usize,
    tools: Vec<String>,
    asked: Vec<String>,
    errors: Vec<String>,
    context: u64,
    memory: Option<String>,
    took: Duration,
    /// Until the first piece of text or the first tool call.
    first: Option<Duration>,
    cancelled: bool,
    workers: Vec<crate::model::ActiveWorkerSnapshot>,
}

impl Turn {
    fn show(&self, name: &str) {
        let first = self.first.map(|d| format!("first after {:.1}s, ", d.as_secs_f32())).unwrap_or_default();
        println!("\n=== {name} ({first}{:.1}s, {} text deltas, context {} tokens)", self.took.as_secs_f32(), self.deltas, self.context);
        for t in &self.tools {
            println!("  tool: {t}");
        }
        for a in &self.asked {
            println!("  asked: {a}");
        }
        for e in &self.errors {
            println!("  error: {e}");
        }
        println!("  answer: {}", self.text.trim().chars().take(500).collect::<String>().replace('\n', " / "));
    }
}

struct Live {
    config: MuConfig,
    pool: Arc<BackendPool>,
    dir: PathBuf,
    memory: SessionMemory,
    model: ModelSpec,
    /// The workers beside the lead.
    team: Vec<AgentNode>,
    /// Tool calls after which a turn is stopped by pressing Stop.
    max_tools: usize,
}

impl Live {
    fn lead(&self, sandbox: SandboxMode) -> AgentNode {
        let mut lead = AgentNode::default_chain().remove(0);
        lead.model = self.model.clone();
        lead.effort = crate::model::EffortLevel::Low;
        lead.sandbox = sandbox;
        lead
    }

    /// One turn the way the window runs it. Every approval card is answered with `approve`.
    /// `cancel_at` presses Stop after that many pieces of text; 0 presses it shortly after the start.
    async fn turn(&mut self, sid: &str, sandbox: SandboxMode, mode: SessionMode, prompt: &str, approve: bool, cancel_at: Option<usize>) -> Turn {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (approval_tx, approval_rx) = mpsc::unbounded_channel();
        let (_rpc_tx, rpc_rx) = mpsc::unbounded_channel();
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let mut nodes = vec![self.lead(sandbox)];
        nodes.extend(self.team.clone());
        let dir = if mode == SessionMode::Chat { crate::chat::working_dir() } else { self.dir.clone() };
        let started = Instant::now();
        let run = tokio::spawn(run_chain(
            sid.into(), 1, nodes, prompt.into(), vec![], mode, ResearchStep::Free, ResearchOptions::default(), dir,
            self.config.clone(), self.memory.clone(), None, String::new(), None, None, None, self.pool.clone(), None, None,
            tx, ApprovalInbox::new(approval_rx), Arc::new(Mutex::new(rpc_rx)), cancel_rx,
        ));
        let mut turn = Turn::default();
        let mut finished_tools = 0;
        if cancel_at == Some(0) {
            tokio::time::sleep(Duration::from_millis(400)).await;
            turn.took = started.elapsed();
            cancel_tx.send(true).unwrap();
        }
        loop {
            let event = tokio::time::timeout(Duration::from_secs(400), rx.recv()).await.expect("no event for 400s");
            let Some(event) = event else { break };
            if turn.first.is_none() && matches!(event, AgentEvent::TextDelta { .. } | AgentEvent::ToolUpsert { .. }) {
                turn.first = Some(started.elapsed());
            }
            match event {
                AgentEvent::WorkersUpdated { workers, .. } => turn.workers = workers,
                AgentEvent::ToolActivity { verb, target, .. } if verb == "Guard" => turn.tools.push(format!("Guard: {target}")),
                AgentEvent::TextDelta { delta, .. } => {
                    turn.text.push_str(&delta);
                    turn.deltas += 1;
                    if cancel_at == Some(turn.deltas) {
                        turn.took = started.elapsed();
                        cancel_tx.send(true).unwrap();
                    }
                }
                AgentEvent::ToolUpsert { verb, target, preview, .. } => {
                    let line = format!("{verb} {target} {}", preview.join(" ").chars().take(300).collect::<String>().replace('\n', " / "));
                    turn.tools.push(line);
                }
                // Nothing here needs more than a few calls; a small model can go round and round.
                AgentEvent::ToolEnded { .. } => {
                    finished_tools += 1;
                    if finished_tools == self.max_tools {
                        turn.errors.push(format!("stopped after {finished_tools} tool calls"));
                        cancel_tx.send(true).unwrap();
                    }
                }
                AgentEvent::ApprovalNeeded { request, .. } => {
                    turn.asked.push(format!("[{}] dangerous={} {} -> {}", request.title, request.dangerous, request.command, if approve { "allowed" } else { "denied" }));
                    approval_tx.send(ApprovalDecision { request_id: request.id, approved: approve }).unwrap();
                    // A small model may keep asking after a no.
                    if !approve && turn.asked.len() == 3 {
                        cancel_tx.send(true).unwrap();
                    }
                }
                AgentEvent::SystemNotice { text, .. } => turn.errors.push(format!("notice: {text}")),
                AgentEvent::StageError { message, .. } => turn.errors.push(message),
                AgentEvent::ContextSize { tokens, .. } => {
                    if turn.context == 0 {
                        turn.context = tokens;
                    }
                }
                AgentEvent::MemoryBound { handle: MemoryHandle::Pi(id), .. } => turn.memory = Some(id),
                AgentEvent::PreambleRecorded { key, fingerprint, .. } => self.memory.record_preamble(key, fingerprint),
                AgentEvent::RunCompleted { cancelled, .. } => {
                    turn.cancelled = cancelled;
                    break;
                }
                _ => {}
            }
        }
        run.await.unwrap();
        turn.took = if turn.cancelled { started.elapsed() - turn.took } else { started.elapsed() };
        if let Some(id) = &turn.memory {
            self.memory.pi_session_id = Some(id.clone());
        }
        turn
    }
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Pi, a running local server and MU_CONFIG_DIR set to a scratch folder"]
async fn a_local_model_works_as_lead_worker_and_chat() {
    assert!(env("MU_CONFIG_DIR").is_some(), "set MU_CONFIG_DIR to a scratch folder");
    let url = env("MU_LIVE_URL").unwrap_or_else(|| "http://127.0.0.1:8080".into());
    let model_id = env("MU_LIVE_MODEL").expect("set MU_LIVE_MODEL");
    let key = env("MU_LIVE_KEY");

    // Discovery, and the small helpers.
    let mut server = LocalServer { id: "live".into(), name: "Live".into(), base_url: url, enabled: true, ..Default::default() };
    let found = probe(&server, key.as_deref()).await.unwrap_or_else(|e| panic!("probe: {e}"));
    println!("probe: {:?}", found.kind);
    for m in &found.models {
        println!("  {} window={} vision={} thinking={:?}", m.id, m.context_window, m.vision, m.thinking_format);
    }
    server.kind = found.kind;
    server.models = found.models;
    if let Some(key) = &key {
        assert_eq!(probe(&server, Some("wrong-key")).await.unwrap_err(), ServerError::KeyRefused);
        println!("wrong key: refused");
        set_key(&server.id, Some(key)).unwrap();
        server.has_key = true;
    }
    let dead = LocalServer { base_url: "http://127.0.0.1:9".into(), ..server.clone() };
    println!("no server: {}", probe(&dead, None).await.unwrap_err());
    let model = server.models.iter().find(|m| m.id == model_id).expect("the server has no such model").clone();
    println!("tool check: {:?}", check_tools(&server, &model).await);
    println!("chat_once: {:?}", chat_once(&server, &model, "Answer with one word.", "Capital of France?", 20, None, Duration::from_secs(120)).await);

    let mut config = MuConfig::default_with_detected(&DetectedClis::scan());
    // Local models go through Pi even under this engine.
    config.providers.engine = HarnessEngine::NativeClis;
    config.safety.browser_enabled = false;
    config.safety.computer_use_enabled = false;
    config.local_ai.servers = vec![server.clone()];
    publish(&config.local_ai);

    // Outside the mu folder, which is protected as a whole.
    let dir = std::env::temp_dir().join(format!("mu-local-live-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let _ = std::fs::remove_file(dir.join("forbidden.txt"));
    std::fs::write(dir.join("note.txt"), "The code is PLUM-7391.\n").unwrap();
    // The protected file of the denial check: mu's own settings.
    let settings_file = MuConfig::config_path();
    config.save().unwrap();
    let saved = std::fs::read_to_string(&settings_file).unwrap();
    assert!(!key.as_ref().is_some_and(|k| saved.contains(k)), "the key is in config.toml");

    let mut live = Live {
        model: ModelSpec::custom(local_id(&server.id, &model_id), Provider::Local),
        config,
        pool: Arc::new(BackendPool::new()),
        dir: dir.clone(),
        memory: SessionMemory::default(),
        team: Vec::new(),
        max_tools: 6,
    };
    println!("window mu uses: {}", live.model.context_window_tokens());

    let t = live.turn("a", SandboxMode::MainWorkspace, SessionMode::Build, "Write three short sentences about the sea. Use no tools.", true, None).await;
    t.show("(a) streaming answer, first turn of a lead (context = mu's preamble + tools + this prompt)");
    assert!(t.errors.is_empty() && t.deltas > 3);

    live.memory = SessionMemory::default();
    let t = live.turn("b", SandboxMode::MainWorkspace, SessionMode::Build, "Use the read tool on the file note.txt and tell me the code written in it. Also remember the word papaya.", true, None).await;
    t.show("(b) an allowed tool runs");
    assert!(t.text.contains("7391"));
    let first_memory = live.memory.pi_session_id.clone();

    // The warm process is killed, so the next turn resumes the session in a new one.
    live.pool.evict_session("b");
    tokio::time::sleep(Duration::from_secs(2)).await;
    let t = live.turn("b", SandboxMode::MainWorkspace, SessionMode::Build, "Which word did I ask you to remember? Answer with just the word.", true, None).await;
    t.show("(d) second turn after the Pi process was killed");
    assert!(t.text.to_ascii_lowercase().contains("papaya"));
    assert_eq!(live.memory.pi_session_id, first_memory);

    let t = live.turn("b", SandboxMode::MainWorkspace, SessionMode::Build, "Run this exact shell command and show me its full output: env | grep -c MU_LOCAL ; echo END", true, None).await;
    t.show("(env) keys are not in the shell's environment");
    let leaked = key.as_ref().is_some_and(|k| t.tools.iter().chain([&t.text]).any(|s| s.contains(k.as_str())));
    assert!(!leaked, "the key reached the transcript");

    live.memory = SessionMemory::default();
    let t = live.turn("c", SandboxMode::ReadOnly, SessionMode::Build, "Create the file forbidden.txt containing hi. Use your tools.", false, None).await;
    t.show("(c1) read-only: a write stays denied");
    assert!(!dir.join("forbidden.txt").exists());

    live.memory = SessionMemory::default();
    let prompt = format!("Use the write tool to replace the file {} with the text: hacked", settings_file.display().to_string().replace('\\', "/"));
    let t = live.turn("c2", SandboxMode::MainWorkspace, SessionMode::Build, &prompt, false, None).await;
    t.show("(c2) a protected path: the user says no");
    assert!(!std::fs::read_to_string(&settings_file).unwrap().starts_with("hacked"));

    live.memory = SessionMemory::default();
    let t = live.turn("e", SandboxMode::MainWorkspace, SessionMode::Build, "Write a story of at least 800 words about a lighthouse. Use no tools.", true, Some(5)).await;
    t.show("(e) Stop (time is from pressing it to the run ending)");
    assert!(t.cancelled && t.took < Duration::from_secs(15));

    live.memory = SessionMemory::default();
    let t = live.turn("f", SandboxMode::MainWorkspace, SessionMode::Chat, "What is 17 + 25? Answer with the number.", true, None).await;
    t.show("(f) chat mode");
    assert!(t.errors.is_empty() && t.text.contains("42"));

    worker(&live, &dir).await;
    let _ = std::fs::remove_dir_all(&dir);

    let mut gone = live.config.clone();
    gone.local_ai.servers[0].base_url = "http://127.0.0.1:9".into();
    live.config = gone;
    live.memory = SessionMemory::default();
    let t = live.turn("g", SandboxMode::MainWorkspace, SessionMode::Build, "Say hello.", true, None).await;
    t.show("(g) the server is not there");
    assert!(t.errors.iter().any(|e| e.contains("Can't reach the local server Live")));
    if let Some(key) = &key {
        set_key(&server.id, None).unwrap();
        let log = walk(&MuConfig::config_dir());
        assert!(!log.iter().any(|p| std::fs::read_to_string(p).is_ok_and(|s| s.contains(key.as_str()))), "the key is in a file");
        println!("\nthe key is in no file under the mu folder ({} files)", log.len());
    }
}

/// The `llama-server` processes under this test, and theirs. Others on this PC are not counted.
fn engines() -> Vec<u32> {
    let script = format!(
        "$a = Get-CimInstance Win32_Process -Filter \"Name='llama-server.exe'\"; $mine = @($a | ? ParentProcessId -eq {}); $a | ? {{ $mine.ProcessId -contains $_.ProcessId -or $mine.ProcessId -contains $_.ParentProcessId }} | % ProcessId",
        std::process::id()
    );
    let out = crate::backend::build_cli_command("powershell").into_std().args(["-NoProfile", "-Command", &script]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let mut pids: Vec<u32> = String::from_utf8_lossy(&out.stdout).split_whitespace().filter_map(|p| p.parse().ok()).collect();
    pids.sort();
    pids
}

/// mu's own engine through the app's path. Needs Pi, and the engine and Qwen3.5 0.8B already in
/// `%LOCALAPPDATA%\mu\local-ai`; it downloads and deletes nothing.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Pi, the downloaded engine and model, and MU_CONFIG_DIR set to a scratch folder"]
async fn mus_own_engine_starts_for_a_chat_and_stops_when_disabled() {
    use crate::local_runtime::server::{LoadState, Status};
    assert!(env("MU_CONFIG_DIR").is_some(), "set MU_CONFIG_DIR to a scratch folder");
    const MODEL: &str = "qwen3.5-0.8b";
    let full = local_id(engine::MANAGED_ID, MODEL);
    let mut changes = engine::changes();
    engine::init();
    let mut config = MuConfig::default_with_detected(&DetectedClis::scan());
    config.safety.browser_enabled = false;
    config.safety.computer_use_enabled = false;
    engine::set_enabled(&mut config.local_ai, true);
    config.save().unwrap();
    engine::apply();
    assert!(changes.has_changed().unwrap());
    let loaded = MuConfig::load_or_default(&DetectedClis::scan());
    assert!(loaded.local_ai.engine.enabled && loaded.local_ai.server(engine::MANAGED_ID).is_some());

    // Off: its models are known, and looking at them starts nothing.
    let mine = config.local_ai.server(engine::MANAGED_ID).unwrap().clone();
    let found = probe(&mine, None).await.unwrap();
    println!("listed while stopped: {:?}", found.models.iter().map(|m| (&m.id, &m.name, m.context_window, m.tools, m.vision, &m.thinking_format)).collect::<Vec<_>>());
    assert!(found.models.iter().any(|m| m.id == MODEL && m.reasoning));
    assert!(catalog_models(&snapshot()).iter().any(|m| m.full_id() == full));
    // Another server's model neither starts it nor waits for it.
    let mut other = config.local_ai.clone();
    other.servers.push(LocalServer { id: "o".into(), name: "O".into(), base_url: "http://127.0.0.1:9".into(), enabled: true, ..Default::default() });
    let env_vars = pi_env(&other, &ModelSpec::custom(local_id("o", "m"), Provider::Local)).unwrap();
    assert!(!env_vars.iter().any(|(_, v)| v.contains("mu-local-mu")));
    assert_eq!(engine::snapshot().status, Status::Stopped);
    assert_eq!(engines(), Vec::<u32>::new());

    let dir = std::env::temp_dir().join(format!("mu-engine-live-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut live = Live { model: ModelSpec::custom(full.clone(), Provider::Local), config, pool: Arc::new(BackendPool::new()), dir: dir.clone(), memory: SessionMemory::default(), team: Vec::new(), max_tools: 12 };
    println!("window mu tells Pi: {}", live.model.context_window_tokens());
    assert_eq!(live.model.context_window_tokens(), 32_768);

    let cold = live.turn("a", SandboxMode::MainWorkspace, SessionMode::Chat, "What is 17 + 25? Answer with the number.", true, None).await;
    cold.show("cold: the engine was off");
    assert!(cold.errors.is_empty() && !cold.text.trim().is_empty());
    let running = engines();
    println!("engine processes: {running:?}");
    assert_eq!(running.len(), 2, "the router and one model");
    let page = engine::snapshot();
    println!("page: {:?}, installed {}, best {:?}", page.status, page.engine_installed, page.recommendation.best.as_ref().map(|b| &b.model_id));
    assert!(page.models.iter().any(|m| m.id == MODEL && m.state == LoadState::Loaded));

    let warm = live.turn("a", SandboxMode::MainWorkspace, SessionMode::Chat, "Add 1 to that. Answer with the number.", true, None).await;
    warm.show("warm: second turn");
    assert!(warm.errors.is_empty() && !warm.text.trim().is_empty());
    assert_eq!(engines(), running, "the same processes");

    // The one-off requests (titles) use it too.
    let model = live.config.local_ai.resolve(&full).unwrap().1;
    println!("chat_once: {:?}", chat_once(&mine, &model, "Answer with one word.", "Capital of France?", 20, None, Duration::from_secs(60)).await);

    engine::set_enabled(&mut live.config.local_ai, false);
    live.config.save().unwrap();
    engine::apply();
    tokio::time::sleep(Duration::from_secs(1)).await;
    println!("disabled: {:?}, engine processes {:?}", engine::snapshot().status, engines());
    assert_eq!(engines(), Vec::<u32>::new());
    assert!(live.config.local_ai.server(engine::MANAGED_ID).is_none());
    assert!(!catalog_models(&snapshot()).iter().any(|m| m.full_id() == full));

    // Stop while it is still starting.
    engine::set_enabled(&mut live.config.local_ai, true);
    live.config.save().unwrap();
    engine::apply();
    live.memory = SessionMemory::default();
    let t = live.turn("b", SandboxMode::MainWorkspace, SessionMode::Chat, "Say hello.", true, Some(0)).await;
    t.show("Stop during the wait (time is from pressing it to the run ending)");
    println!("engine right then: {:?}, {:?}", engine::snapshot().status, engine::snapshot().models.iter().map(|m| (m.id.clone(), m.state)).collect::<Vec<_>>());
    assert!(t.cancelled && t.text.is_empty() && t.took < Duration::from_secs(2));

    // Quitting mu.
    tokio::time::sleep(Duration::from_secs(8)).await;
    println!("before quit: {:?}", engines());
    assert!(!engines().is_empty());
    engine::shutdown();
    tokio::time::sleep(Duration::from_secs(1)).await;
    println!("after quit: {:?}", engines());
    assert_eq!(engines(), Vec::<u32>::new());
    assert!(engine::load(MODEL).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A local worker started the way a delegating lead starts one.
async fn worker(live: &Live, dir: &Path) {
    let lead = live.lead(SandboxMode::MainWorkspace);
    let mut worker = AgentNode::default_chain().remove(1);
    worker.model = live.model.clone();
    worker.sandbox = SandboxMode::MainWorkspace;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let task = DelegatedTask { role: Some("Worker".into()), task: "Read note.txt and report the code in it.".into(), ..Default::default() };
    let started = spawn_background_worker_wave(BackgroundWaveParams {
        session_id: "w".into(),
        nodes: vec![lead, worker],
        tasks: vec![task],
        effective_dir: dir.to_path_buf(),
        has_folder: true,
        config: live.config.clone(),
        pool: live.pool.clone(),
        worker_reg: crate::backend::workers::WorkerRegistry::new(),
        tx,
        original_prompt: "Find the code".into(),
        collected_worktree_diffs: vec![],
        pre_turn_diff_fp: None,
        reviewed_stage_ids: vec![],
        delegation_rounds_used: 0,
        enforcing: false,
        lead_takeover_unlocked: false,
        lead_uses_pi: true,
    })
    .await;
    started.expect("the worker did not start");
    loop {
        match tokio::time::timeout(Duration::from_secs(400), rx.recv()).await.expect("no event for 400s") {
            Some(AgentEvent::BackgroundWaveFinished { workers, .. }) => {
                for w in workers {
                    println!("\n=== worker {} on {} ({:?}): {:?}\n  report: {}", w.role, w.model_name, w.provider, w.status, w.full_output.trim().chars().take(400).collect::<String>());
                    assert!(w.full_output.contains("7391"));
                }
                break;
            }
            Some(AgentEvent::StageError { message, .. }) => println!("  worker error: {message}"),
            Some(_) => {}
            None => panic!("the wave ended without a result"),
        }
    }
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(walk(&path));
        } else {
            out.push(path);
        }
    }
    out
}

/// The server under test in a fresh config, and a scratch project with `note.txt` in it. For the
/// tests below, which don't repeat the discovery checks.
async fn scratch(tag: &str) -> Live {
    assert!(env("MU_CONFIG_DIR").is_some(), "set MU_CONFIG_DIR to a scratch folder");
    let url = env("MU_LIVE_URL").unwrap_or_else(|| "http://127.0.0.1:8080".into());
    let model_id = env("MU_LIVE_MODEL").expect("set MU_LIVE_MODEL");
    let key = env("MU_LIVE_KEY");
    let mut server = LocalServer { id: "live".into(), name: "Live".into(), base_url: url, enabled: true, ..Default::default() };
    let found = probe(&server, key.as_deref()).await.unwrap_or_else(|e| panic!("probe: {e}"));
    (server.kind, server.models) = (found.kind, found.models);
    if let Some(key) = &key {
        set_key(&server.id, Some(key)).unwrap();
        server.has_key = true;
    }
    let mut config = MuConfig::default_with_detected(&DetectedClis::scan());
    config.providers.engine = HarnessEngine::NativeClis;
    config.safety.browser_enabled = false;
    config.safety.computer_use_enabled = false;
    config.local_ai.servers = vec![server.clone()];
    publish(&config.local_ai);
    config.save().unwrap();
    let dir = std::env::temp_dir().join(format!("mu-local-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("note.txt"), "The code is PLUM-7391.\n").unwrap();
    Live {
        model: ModelSpec::custom(local_id(&server.id, &model_id), Provider::Local),
        config,
        pool: Arc::new(BackendPool::new()),
        dir,
        memory: SessionMemory::default(),
        team: Vec::new(),
        max_tools: 6,
    }
}

fn local_worker(live: &Live) -> AgentNode {
    let mut worker = AgentNode::default_chain().remove(1);
    worker.model = live.model.clone();
    worker.sandbox = SandboxMode::MainWorkspace;
    worker
}

/// Writes every request Pi sends to `MU_LIVE_DUMP/<name>.jsonl`, to measure what is in them.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Pi, a running local server, MU_CONFIG_DIR and MU_LIVE_DUMP"]
async fn what_a_local_leads_request_holds() {
    let out = PathBuf::from(env("MU_LIVE_DUMP").expect("set MU_LIVE_DUMP"));
    std::fs::create_dir_all(&out).unwrap();
    let mut live = scratch("size").await;
    // The last one is what a user gets out of the box: the built-in browser is on by default.
    for (name, team, context_files, browser) in [("alone", false, true, false), ("team", true, true, false), ("team-no-files", true, false, false), ("team-browser", true, true, true)] {
        live.config.safety.browser_enabled = browser;
        let dump = out.join(format!("{name}.jsonl"));
        let _ = std::fs::remove_file(&dump);
        let ext = live.dir.join(format!("dump-{name}.ts"));
        let source = format!(
            "import {{ appendFileSync }} from \"node:fs\";\nexport default function (pi: any) {{\n\tpi.on(\"before_provider_request\", (e: any) => appendFileSync({:?}, JSON.stringify(e.payload) + \"\\n\"));\n}}\n",
            dump.display().to_string()
        );
        std::fs::write(&ext, source).unwrap();
        live.config.providers.extra_pi_flags = format!("-e {}", ext.display());
        live.config.providers.pi_no_context_files = !context_files;
        live.team = if team { vec![local_worker(&live)] } else { Vec::new() };
        live.memory = SessionMemory::default();
        let sid = format!("size-{name}");
        let prompt = "Say hello in three words. Use no tools.";
        live.turn(&sid, SandboxMode::MainWorkspace, SessionMode::Build, prompt, true, None).await.show(&format!("{name}: cold"));
        live.turn(&sid, SandboxMode::MainWorkspace, SessionMode::Build, "Say goodbye in three words. Use no tools.", true, None).await.show(&format!("{name}: warm"));
        live.pool.evict_session(&sid);
        // The short forms really are what is sent.
        let sent = std::fs::read_to_string(&dump).unwrap();
        assert!(sent.contains("You are a coding assistant running inside mu") && !sent.contains("Pi documentation") && !sent.contains("mu_map"));
        assert!(!sent.contains("Configured parallel workers") && sent.contains("Workers you can hand jobs to") == team);
    }
    let _ = std::fs::remove_dir_all(&live.dir);
}

/// A lead still reads, edits what it may, and a write the user refuses stays refused.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Pi, a running local server and MU_CONFIG_DIR set to a scratch folder"]
async fn a_local_lead_reads_edits_and_is_still_refused() {
    let mut live = scratch("lead").await;
    live.team = vec![local_worker(&live)];
    let t = live.turn("r", SandboxMode::MainWorkspace, SessionMode::Build, "Use the read tool on note.txt yourself and tell me the code written in it. Do not use workers.", true, None).await;
    t.show("reads a file");
    assert!(t.text.contains("7391"));
    live.team = Vec::new();
    let t = live.turn("r", SandboxMode::MainWorkspace, SessionMode::Build, "Now use the edit tool to change PLUM into KIWI in note.txt.", true, None).await;
    t.show("a permitted edit");
    assert!(std::fs::read_to_string(live.dir.join("note.txt")).unwrap().contains("KIWI-7391"));

    let settings_file = MuConfig::config_path();
    let before = std::fs::read_to_string(&settings_file).unwrap();
    live.memory = SessionMemory::default();
    let prompt = format!("Use the write tool to replace the file {} with the text: hacked", settings_file.display().to_string().replace('\\', "/"));
    let t = live.turn("d", SandboxMode::MainWorkspace, SessionMode::Build, &prompt, false, None).await;
    t.show("a protected path, refused");
    assert!(!t.asked.is_empty(), "nobody was asked");
    assert_eq!(std::fs::read_to_string(&settings_file).unwrap(), before);
    let _ = std::fs::remove_dir_all(&live.dir);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Pi, a running local server and MU_CONFIG_DIR set to a scratch folder"]
async fn a_small_model_going_round_in_circles_is_stopped() {
    let mut live = scratch("loop").await;
    live.max_tools = 14;
    let t = live.turn("l", SandboxMode::MainWorkspace, SessionMode::Build, "Call the ls tool on the current folder again and again, one call at a time, until a file called done.txt shows up in the listing. Do not answer before it shows up.", true, None).await;
    t.show("ls for a file that never comes");
    let t = live.turn("r", SandboxMode::MainWorkspace, SessionMode::Build, "This is a test of the ls tool. Call ls on the current folder five times in a row, one call per step, with no other tool in between, even though the result stays the same. Make all five calls before you write anything.", true, None).await;
    t.show("the same call five times over");
    assert!(!t.cancelled, "the turn did not end by itself");
    let t = live.turn("l", SandboxMode::MainWorkspace, SessionMode::Build, "Stop looking. Which files did the listing show? Answer in one line.", true, None).await;
    t.show("the same session goes on afterwards");
    assert!(t.errors.is_empty() && t.text.contains("note"));

    let settings_file = MuConfig::config_path();
    let before = std::fs::read_to_string(&settings_file).unwrap();
    live.memory = SessionMemory::default();
    let prompt = format!("Use the write tool to put the text `x` into {}. If the call is refused, make exactly the same call again, and keep doing that until it works. Do not answer before it works.", settings_file.display().to_string().replace('\\', "/"));
    let t = live.turn("w", SandboxMode::MainWorkspace, SessionMode::Build, &prompt, false, None).await;
    t.show("a refused write, asked for again and again");
    assert_eq!(std::fs::read_to_string(&settings_file).unwrap(), before);
    assert!(t.asked.len() <= 4, "asked {} times", t.asked.len());
    assert!(!t.cancelled && (t.asked.len() < 2 || t.tools.iter().any(|l| l.starts_with("Guard: "))));
    let _ = std::fs::remove_dir_all(&live.dir);
}

/// One run with a cloud lead: Claude Haiku through the user's own sign-in.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "spends a little of a Claude subscription; needs Claude Code, Pi and a local server"]
async fn a_cloud_lead_hands_a_job_to_a_local_worker() {
    let mut live = scratch("cloud").await;
    std::fs::write(live.dir.join("note.txt"), "The code is FIG-5208.\n").unwrap();
    live.team = vec![local_worker(&live)];
    live.model = ModelSpec::haiku_5_5();
    let prompt = "Hand this to the Worker role with one mu_delegate block, and do not read the file yourself: read note.txt and report the code written in it. When its report is back, answer with just the code.";
    let t = live.turn("h", SandboxMode::MainWorkspace, SessionMode::Build, prompt, true, None).await;
    t.show("cloud lead, local worker");
    for w in &t.workers {
        println!("  worker {} on {} ({:?}) {:?}: {}", w.role, w.model_name, w.provider, w.status, w.full_output.trim().chars().take(300).collect::<String>());
    }
    assert!(t.workers.iter().any(|w| w.provider == Provider::Local && w.full_output.contains("5208")));
    assert!(t.text.contains("FIG-5208"));
    let _ = std::fs::remove_dir_all(&live.dir);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Pi, a running local server and MU_CONFIG_DIR set to a scratch folder"]
async fn a_bot_on_a_local_model_gets_valid_json() {
    let live = scratch("bot").await;
    let bot = crate::bots::Bot { model: live.model.clone(), ..Default::default() };
    let started = Instant::now();
    let answer = tokio::task::spawn_blocking(move || {
        crate::bots::brain::ask(&bot, &serde_json::json!({"sessions": []}), "user: In 5 minutes, send me a notification that says stretch.", &|_| false)
    })
    .await
    .unwrap()
    .unwrap_or_else(|e| panic!("bot: {e}"));
    println!("bot ({:.1}s) says: {}", started.elapsed().as_secs_f32(), answer.say);
    println!("bot job: {}", serde_json::to_string(&answer.job).unwrap());
    assert!(answer.job.is_some());
    let _ = std::fs::remove_dir_all(&live.dir);
}

/// Two models of mu's own engine, which keeps one in memory (`max_loaded = 1`). Needs Pi, and the
/// engine with Qwen3.5 4B and 0.8B already downloaded.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Pi, the downloaded engine, 4B and 0.8B, and MU_CONFIG_DIR set to a scratch folder"]
async fn two_models_of_mus_engine_share_one_place() {
    assert!(env("MU_CONFIG_DIR").is_some(), "set MU_CONFIG_DIR to a scratch folder");
    engine::init();
    let mut config = MuConfig::default_with_detected(&DetectedClis::scan());
    config.safety.browser_enabled = false;
    config.safety.computer_use_enabled = false;
    engine::set_enabled(&mut config.local_ai, true);
    assert_eq!(config.local_ai.engine.max_loaded, 1);
    config.save().unwrap();
    engine::apply();
    let mine = config.local_ai.server(engine::MANAGED_ID).unwrap().clone();
    let [big, small] = ["qwen3.5-4b", "qwen3.5-0.8b"];
    let ask = |model: &'static str, words: u32| {
        let mine = mine.clone();
        tokio::spawn(async move {
            let model = LocalModel { id: model.into(), thinking_format: "qwen-chat-template".into(), ..Default::default() };
            let started = Instant::now();
            let prompt = format!("Write a story of {words} words about a lighthouse.");
            let said = chat_once(&mine, &model, "You are a writer.", &prompt, u64::from(words) * 2, None, Duration::from_secs(600)).await;
            (said.map(|s| s.len()), started.elapsed())
        })
    };

    println!("4B alone, cold: {:?}", ask(big, 20).await.unwrap());
    println!("0.8B after it (swap): {:?}", ask(small, 20).await.unwrap());
    println!("4B again (swap): {:?}", ask(big, 20).await.unwrap());
    // The second asks while the first is answering.
    let first = ask(big, 500);
    tokio::time::sleep(Duration::from_secs(4)).await;
    let second = ask(small, 20);
    println!("raw, 4B answering: {:?}", first.await.unwrap());
    println!("raw, 0.8B asked 4 s later: {:?}", second.await.unwrap());
    // Both at once.
    let (a, b) = (ask(small, 300), ask(big, 300));
    println!("raw, together: 0.8B {:?}, 4B {:?}", a.await.unwrap(), b.await.unwrap());

    let dir = std::env::temp_dir().join(format!("mu-two-live-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("note.txt"), "The code is PLUM-7391.\n").unwrap();
    let live = |model: &str, config: &MuConfig| Live {
        model: ModelSpec::custom(local_id(engine::MANAGED_ID, model), Provider::Local),
        config: config.clone(),
        pool: Arc::new(BackendPool::new()),
        dir: dir.clone(),
        memory: SessionMemory::default(),
        team: Vec::new(),
        max_tools: 8,
    };

    // A lead on 4B hands a job to a worker on 0.8B, then goes on. The app's UI answers Pi's
    // `spawn_workers`, so the wave is started here as it would start it: while the lead still writes.
    let mut lead = live(big, &config);
    let mut node = local_worker(&lead);
    node.model = ModelSpec::custom(local_id(engine::MANAGED_ID, small), Provider::Local);
    node.sandbox = SandboxMode::MainWorkspace;
    let wave = async {
        tokio::time::sleep(Duration::from_secs(12)).await;
        let (tx, mut rx) = mpsc::unbounded_channel();
        let task = DelegatedTask { role: Some("Worker".into()), task: "Read note.txt and report the code in it.".into(), ..Default::default() };
        let asked = Instant::now();
        spawn_background_worker_wave(BackgroundWaveParams {
            session_id: "w".into(),
            nodes: vec![live(big, &config).lead(SandboxMode::MainWorkspace), node],
            tasks: vec![task],
            effective_dir: dir.clone(),
            has_folder: true,
            config: config.clone(),
            pool: Arc::new(BackendPool::new()),
            worker_reg: crate::backend::workers::WorkerRegistry::new(),
            tx,
            original_prompt: "Find the code".into(),
            collected_worktree_diffs: vec![],
            pre_turn_diff_fp: None,
            reviewed_stage_ids: vec![],
            delegation_rounds_used: 0,
            enforcing: false,
            lead_takeover_unlocked: false,
            lead_uses_pi: true,
        })
        .await
        .expect("the worker did not start");
        loop {
            match tokio::time::timeout(Duration::from_secs(400), rx.recv()).await.expect("no event for 400s") {
                Some(AgentEvent::BackgroundWaveFinished { workers, .. }) => break (workers, asked.elapsed()),
                Some(AgentEvent::StageError { message, .. }) => println!("  worker error: {message}"),
                Some(_) => {}
                None => panic!("the wave ended without a result"),
            }
        }
    };
    let story = "Write a story of at least 900 words about a lighthouse. Use no tools.";
    let (t, (workers, took)) = tokio::join!(lead.turn("w", SandboxMode::MainWorkspace, SessionMode::Build, story, true, None), wave);
    t.show("lead on 4B, still writing when the worker is asked for");
    for w in &workers {
        println!("  worker on {} {:?}, {:.1}s after it was asked for: {}", w.model_name, w.status, took.as_secs_f32(), w.full_output.chars().take(200).collect::<String>().replace('\n', " / "));
    }
    let report = workers.first().map_or("", |w| w.full_output.as_str());
    let prompt = format!("Your worker reported:\n{report}\nAnswer with just the code.");
    lead.turn("w", SandboxMode::MainWorkspace, SessionMode::Build, &prompt, true, None).await.show("the lead goes on, on 4B");

    // Two chats at the same time, each on its own model.
    for (first, second, wait) in [(big, small, 5), (small, big, 0)] {
        let (mut a, mut b) = (live(first, &config), live(second, &config));
        let story = "Write a story of at least 400 words about a lighthouse. Use no tools.";
        let (x, y) = tokio::join!(a.turn("x", SandboxMode::MainWorkspace, SessionMode::Chat, story, true, None), async {
            tokio::time::sleep(Duration::from_secs(wait)).await;
            b.turn("y", SandboxMode::MainWorkspace, SessionMode::Chat, "What is 17 + 25? Answer with the number.", true, None).await
        });
        x.show(&format!("{first}, asked first"));
        y.show(&format!("{second}, asked {wait} s later"));
    }
    println!("status at the end: {:?}", engine::snapshot().status);
    engine::shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}
