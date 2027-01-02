//! Local only, proven with stand-in CLIs that write down that they were started. Every "nothing
//! ran" below has the same call in Cloud mode beside it, where the marker does appear.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, watch};

use super::*;
use crate::backend::{AgentEvent, StageInvocation, orchestrator, run_stage_via_cli};
use crate::config::{HarnessEngine, MuConfig};
use crate::model::{AgentNode, AgentRoleKind, ModelSpec, ResearchAngle, SandboxMode, SessionMemory, SessionMode, local_id};

/// A folder with one stand-in per CLI mu can start, and a config that points at them.
struct Fakes {
    dir: PathBuf,
    config: MuConfig,
}

impl Fakes {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("mu-mode-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        // Written like an npm shim, which mu runs as `node script.js`: any argument gets through.
        let fake = |name: &str| {
            let marker = serde_json::to_string(&dir.join("ran.txt")).unwrap();
            let script = dir.join(format!("{name}.js"));
            std::fs::write(&script, format!("#!/usr/bin/env node\nrequire('fs').appendFileSync({marker}, '{name}\\n');\nprocess.exit(1);\n")).unwrap();
            if cfg!(windows) {
                let shim = dir.join(format!("{name}.cmd"));
                std::fs::write(&shim, format!("@node \"%~dp0\\{name}.js\" %*\r\n")).unwrap();
                return shim.to_string_lossy().into_owned();
            }
            #[cfg(unix)]
            std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
            // A link without `.js`, so a file name means the same CLI everywhere.
            let link = dir.join(name);
            #[cfg(unix)]
            std::os::unix::fs::symlink(&script, &link).unwrap();
            link.to_string_lossy().into_owned()
        };
        let mut config = MuConfig::default_with_detected(&crate::config::DetectedClis::scan());
        let p = &mut config.providers;
        p.claude_bin = fake("claude");
        p.codex_bin = fake("codex");
        p.gemini_bin = fake("agy");
        p.grok_bin = fake("grok");
        p.pi_bin = fake("pi");
        config.local_ai.servers = vec![server("here", "http://127.0.0.1:1"), server("far", "http://example.com:8080")];
        Self { dir, config }
    }

    /// Which stand-ins ran since the last look.
    fn ran(&self) -> String {
        let marker = self.dir.join("ran.txt");
        let ran = std::fs::read_to_string(&marker).unwrap_or_default();
        let _ = std::fs::remove_file(marker);
        ran
    }
}

impl Drop for Fakes {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn server(id: &str, url: &str) -> LocalServer {
    let model = |id: &str, remote| LocalModel { id: id.into(), remote, ..Default::default() };
    LocalServer {
        id: id.into(),
        name: id.into(),
        base_url: url.into(),
        enabled: true,
        models: vec![model("qwen", false), model("gpt-oss:120b-cloud", false), model("kimi", true)],
        ..Default::default()
    }
}

fn spec(provider: Provider, id: &str) -> ModelSpec {
    ModelSpec { display_name: format!("Test {id}"), cli_model_id: id.into(), pi_model_id: id.into(), provider }
}

fn local_spec(server: &str, model: &str) -> ModelSpec {
    spec(Provider::Local, &local_id(server, model))
}

const CLOUD: [(Provider, &str); 5] = [
    (Provider::Anthropic, "claude-sonnet-5-5"),
    (Provider::OpenAI, "gpt-6.3-astra"),
    (Provider::Google, "gemini-4-hydrogen"),
    (Provider::XAi, "grok-code"),
    (Provider::OpenCode, "opencode-go/deepseek-v4.1-flash"),
];

fn node(kind: AgentRoleKind, model: ModelSpec) -> AgentNode {
    let mut node = AgentNode::new_subagent();
    node.kind = kind;
    node.role = format!("{kind:?}");
    node.model = model;
    // Not a worktree of its own: such a Lead has no warm process.
    node.sandbox = SandboxMode::ReadOnly;
    node
}

#[test]
fn only_this_pc_and_this_network_are_allowed_in_local_only() {
    let fakes = Fakes::new();
    let settings = &fakes.config.local_ai;
    let asked = |m: &ModelSpec| super::model(m, settings);
    let everything = [spec(Provider::Anthropic, "claude-opus-5"), local_spec("far", "qwen"), local_spec("here", "kimi")];
    for mode in [AiMode::Cloud, AiMode::Hybrid] {
        let _mode = TestMode::set(mode);
        assert!(everything.iter().all(|m| asked(m).is_ok()), "{mode:?}");
        assert!(address("x", "http://example.com").is_ok() && cloud("x").is_ok());
    }

    let _mode = TestMode::set(AiMode::LocalOnly);
    assert!(asked(&local_spec("here", "qwen")).is_ok());
    for (provider, id) in CLOUD {
        let why = asked(&spec(provider, id)).unwrap_err();
        assert!(why.starts_with(ON) && why.ends_with("was not contacted."), "{why}");
    }
    // Ollama's cloud models, by the flag and by the name.
    for model in ["kimi", "gpt-oss:120b-cloud", "typed-by-hand:cloud"] {
        let why = asked(&local_spec("here", model)).unwrap_err();
        assert!(why.contains("somebody's cloud"), "{why}");
    }
    assert!(asked(&local_spec("far", "qwen")).unwrap_err().contains("IP address"));
    assert!(asked(&local_spec("nowhere", "qwen")).unwrap_err().contains("no server"));
    for url in ["http://127.0.0.1:8080", "http://localhost:1", "http://192.168.1.20:11434", "http://10.0.0.2", "http://[::1]:80", "http://[fd00::1]:80"] {
        assert!(address("x", url).is_ok(), "{url}");
    }
    for url in ["http://8.8.8.8", "https://172.32.0.1", "http://[2001:db8::1]:80", "http://127.0.0.1@8.8.8.8"] {
        assert!(address("x", url).unwrap_err().contains("public internet address"), "{url}");
    }
    for url in ["http://mybox:11434", "http://localhost.example.com", "https://api.openai.com"] {
        assert!(address("x", url).unwrap_err().contains("IP address"), "{url}");
    }
    let mut managed = server("mine", "");
    managed.kind = LocalServerKind::Managed;
    assert!(local(&managed, &managed.models[0]).is_ok());
}

#[test]
fn pi_is_only_told_about_local_models_in_local_only() {
    let mut fakes = Fakes::new();
    fakes.config.local_ai.servers.push(server("lan", "http://192.168.1.9:11434"));
    let settings = &fakes.config.local_ai;
    let env = |mode, model: &ModelSpec| {
        let _mode = TestMode::set(mode);
        super::super::pi_env(settings, model).map(|e| e.into_iter().collect::<std::collections::HashMap<_, _>>())
    };
    let all = env(AiMode::Cloud, &local_spec("here", "qwen")).unwrap();
    for word in ["example.com", "kimi", "gpt-oss"] {
        assert!(all["MU_LOCAL_PROVIDERS"].contains(word), "{word}");
    }
    assert!(!all.contains_key("NO_PROXY"));

    let mine = env(AiMode::LocalOnly, &local_spec("here", "qwen")).unwrap();
    for word in ["example.com", "kimi", "gpt-oss", "mu-local-far"] {
        assert!(!mine["MU_LOCAL_PROVIDERS"].contains(word), "{word}");
    }
    assert!(mine["MU_LOCAL_PROVIDERS"].contains("192.168.1.9"));
    assert!(mine["NO_PROXY"].starts_with("127.0.0.1,192.168.1.9"));
    assert!(env(AiMode::LocalOnly, &local_spec("far", "qwen")).is_err());
    assert!(env(AiMode::LocalOnly, &local_spec("here", "kimi")).is_err());
}

#[tokio::test]
async fn a_remote_model_and_a_public_address_are_not_asked() {
    let _mode = TestMode::set(AiMode::LocalOnly);
    let limit = Duration::from_secs(5);
    let far = server("far", "http://example.com:8080");
    let why = crate::local_ai::chat_once(&far, &far.models[0], "s", "u", 5, None, limit).await.unwrap_err();
    assert!(why.to_string().contains("IP address"), "{why}");
    let why = crate::local_ai::probe(&far, None).await.unwrap_err();
    assert!(why.to_string().contains("IP address"), "{why}");
    let here = server("here", "http://127.0.0.1:1");
    let why = crate::local_ai::chat_once(&here, &here.models[2], "s", "u", 5, None, limit).await.unwrap_err();
    assert!(why.to_string().contains("somebody's cloud"), "{why}");
}

/// One stage as the orchestrator would start it.
fn invocation<'a>(fakes: &'a Fakes, node: &'a AgentNode, tx: mpsc::UnboundedSender<crate::backend::AgentEvent>, cancel_rx: watch::Receiver<bool>) -> StageInvocation<'a> {
    StageInvocation {
        session_id: "mode-test",
        node,
        downstream_nodes: &[],
        prompt: "hello",
        images: &[],
        working_dir: &fakes.dir,
        config: &fakes.config,
        memory: None,
        pool: None,
        worktree_already_provisioned: true,
        lead_delegates: false,
        lead_duties: None,
        recent_recap: None,
        tx,
        approval_rx: None,
        rpc_cmd_rx: None,
        workers: None,
        pre_turn_gate: None,
        cancel_rx,
    }
}

/// Runs one stage; how it ended.
async fn stage(fakes: &Fakes, node: &AgentNode) -> Result<(), String> {
    let (tx, _rx) = mpsc::unbounded_channel();
    let (_cancel, cancel_rx) = watch::channel(false);
    let run = run_stage_via_cli(invocation(fakes, node, tx, cancel_rx));
    tokio::time::timeout(Duration::from_secs(60), run).await.expect("the stand-in ends at once").map(|_| ()).map_err(|e| e.to_string())
}

#[tokio::test]
async fn no_stage_starts_a_process_for_a_cloud_model_in_local_only() {
    let mut fakes = Fakes::new();
    for engine in [HarnessEngine::PiTokenEfficient, HarnessEngine::NativeClis] {
        fakes.config.providers.engine = engine;
        // The run's copy of the config is older than the switch: the setting itself decides.
        fakes.config.local_ai.mode = AiMode::Cloud;
        for (provider, id) in CLOUD {
            for kind in [AgentRoleKind::Lead, AgentRoleKind::Worker, AgentRoleKind::Reviewer] {
                let node = node(kind, spec(provider, id));
                let what = format!("{engine:?} {provider:?} {kind:?}");
                {
                    let _mode = TestMode::set(AiMode::LocalOnly);
                    let why = stage(&fakes, &node).await.unwrap_err();
                    assert!(why.contains("Local only is on"), "{what}: {why}");
                    assert_eq!(fakes.ran(), "", "{what}");
                }
                let _ = stage(&fakes, &node).await;
                assert_ne!(fakes.ran(), "", "{what}: Cloud must still start it");
            }
        }
    }
}

#[tokio::test]
async fn a_local_model_still_runs_and_a_cloud_forwarding_one_does_not() {
    let fakes = Fakes::new();
    let _mode = TestMode::set(AiMode::LocalOnly);
    let _ = stage(&fakes, &node(AgentRoleKind::Lead, local_spec("here", "qwen"))).await;
    let ran = fakes.ran();
    assert!(ran.contains("pi"), "{ran:?}");
    for model in [local_spec("here", "kimi"), local_spec("far", "qwen")] {
        assert!(stage(&fakes, &node(AgentRoleKind::Worker, model)).await.is_err());
        assert_eq!(fakes.ran(), "");
    }
}

#[tokio::test]
async fn extra_pi_flags_cannot_swap_the_local_model() {
    let mut fakes = Fakes::new();
    fakes.config.providers.extra_pi_flags = "--model anthropic/claude-opus-5".into();
    let _mode = TestMode::set(AiMode::LocalOnly);
    let why = stage(&fakes, &node(AgentRoleKind::Lead, local_spec("here", "qwen"))).await.unwrap_err();
    assert!(why.contains("extra Pi flags"), "{why}");
    assert_eq!(fakes.ran(), "");
}

#[test]
fn a_local_pi_run_has_no_codemode_in_local_only() {
    let args = |mode, model, flags: &str| {
        let _mode = TestMode::set(mode);
        crate::backend::pi::build_pi_args(&node(AgentRoleKind::Lead, model), None, None, None, false, flags, "p")
    };
    let local = || local_spec("here", "qwen");
    assert!(!args(AiMode::Cloud, local(), "").join(" ").contains("codemode"));
    assert!(!args(AiMode::LocalOnly, spec(Provider::OpenAI, "gpt"), "").join(" ").contains("codemode"));
    // `grep` and `find` follow on a PC without `rg` or `fd`.
    assert!(args(AiMode::LocalOnly, local(), "").join(" ").contains("--exclude-tools codemode"));
    // The user's own exclusions stay.
    assert!(args(AiMode::LocalOnly, local(), "--exclude-tools bash").join(" ").contains("--exclude-tools bash,codemode"));
}

#[tokio::test]
async fn a_warm_up_starts_no_claude_in_local_only() {
    let fakes = Fakes::new();
    let warm = || async {
        let (tx, _rx) = mpsc::unbounded_channel();
        let lead = node(AgentRoleKind::Lead, spec(Provider::Anthropic, "claude-sonnet-5-5"));
        let pool = Arc::new(crate::backend::pool::BackendPool::new());
        let warm = orchestrator::warm_lead(
            "warm".into(), vec![lead], SessionMode::Build, fakes.dir.clone(), fakes.config.clone(), SessionMemory::default(), pool, tx,
        );
        tokio::time::timeout(Duration::from_secs(60), warm).await.unwrap();
        // The stand-in writes its line after the spawn, which is all a warm-up waits for.
        for _ in 0..100 {
            if fakes.dir.join("ran.txt").exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        fakes.ran()
    };
    {
        let _mode = TestMode::set(AiMode::LocalOnly);
        assert_eq!(warm().await, "");
    }
    let ran = warm().await;
    assert!(ran.contains("claude"), "{ran:?}");
}

/// A whole run, as the composer, a scheduled automation, the phone and a bot's `ask` start it.
async fn chain(fakes: &Fakes, nodes: Vec<AgentNode>, mode: SessionMode) -> String {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (_cancel, cancel_rx) = watch::channel(false);
    let (_approve, approvals) = mpsc::unbounded_channel();
    let (_cmd, commands) = mpsc::unbounded_channel();
    let run = orchestrator::run_chain(
        "mode-run".into(),
        1,
        nodes,
        "check the news".into(),
        Vec::new(),
        mode,
        // What an unattended research job does: straight to the researchers.
        crate::model::ResearchStep::Run(vec![ResearchAngle { title: "news".into(), task: "look it up".into(), role: None }]),
        Default::default(),
        fakes.dir.clone(),
        fakes.config.clone(),
        SessionMemory::default(),
        None,
        String::new(),
        None,
        None,
        None,
        Arc::new(crate::backend::pool::BackendPool::new()),
        None,
        None,
        tx,
        crate::backend::ApprovalInbox::new(approvals),
        Arc::new(tokio::sync::Mutex::new(commands)),
        cancel_rx,
    );
    tokio::time::timeout(Duration::from_secs(120), run).await.expect("the run ends");
    let mut errors = String::new();
    let mut completed = false;
    while let Ok(event) = rx.try_recv() {
        match event {
            AgentEvent::StageError { message, .. } => errors = errors + &message + "\n",
            AgentEvent::RunCompleted { .. } => completed = true,
            _ => {}
        }
    }
    assert!(completed);
    errors
}

#[tokio::test]
async fn a_run_is_refused_whole_before_anything_starts() {
    let fakes = Fakes::new();
    let cloud_lead = || vec![node(AgentRoleKind::Lead, spec(Provider::Anthropic, "claude-sonnet-5-5"))];
    let cloud_worker = || {
        vec![
            node(AgentRoleKind::Lead, local_spec("here", "qwen")),
            node(AgentRoleKind::Worker, spec(Provider::OpenAI, "gpt-6.3-astra")),
        ]
    };
    for (nodes, mode) in [(cloud_lead(), SessionMode::Build), (cloud_lead(), SessionMode::Research), (cloud_worker(), SessionMode::Build)] {
        {
            let _mode = TestMode::set(AiMode::LocalOnly);
            let errors = chain(&fakes, nodes.clone(), mode).await;
            assert!(errors.contains("Local only is on"), "{mode:?}: {errors}");
            assert_eq!(fakes.ran(), "", "{mode:?}");
        }
        let errors = chain(&fakes, nodes, mode).await;
        assert_ne!(fakes.ran(), "", "{mode:?}: Cloud must still start it: {errors}");
    }
}

#[tokio::test]
async fn no_title_is_asked_of_a_cloud_model() {
    let fakes = Fakes::new();
    let lead = spec(Provider::Anthropic, "claude-sonnet-5-5");
    let title = || orchestrator::generate_ai_session_title("please fix the login redirect that sends people back to the start page", &fakes.config, false, Some(&lead));
    {
        let _mode = TestMode::set(AiMode::LocalOnly);
        assert!(!title().await.is_empty());
        assert_eq!(fakes.ran(), "");
    }
    title().await;
    let ran = fakes.ran();
    assert!(ran.contains("pi"), "{ran:?}");
}

#[test]
fn a_bot_asks_no_cloud_model() {
    let fakes = Fakes::new();
    let mut bot = crate::bots::Bot::default();
    let schema = serde_json::json!({});
    for (provider, id) in CLOUD {
        bot.model = spec(provider, id);
        let ask = || crate::bots::brain::call_with(&fakes.config, &bot, "s", &schema, "i");
        {
            let _mode = TestMode::set(AiMode::LocalOnly);
            assert!(ask().unwrap_err().contains("Local only is on"));
            assert_eq!(fakes.ran(), "", "{provider:?}");
        }
        let _ = ask();
        assert_ne!(fakes.ran(), "", "{provider:?}");
    }
}

#[test]
fn a_bot_cannot_use_mus_own_engine_and_nothing_starts() {
    let mut fakes = Fakes::new();
    let mut bot = crate::bots::Bot::default();
    bot.model = local_spec("mu", "qwen3.5-4b");
    let ask = |fakes: &Fakes, bot: &crate::bots::Bot| crate::bots::brain::call_with(&fakes.config, bot, "s", &serde_json::json!({}), "i").unwrap_err();
    assert!(ask(&fakes, &bot).contains("can't use models on this PC yet"));
    assert_eq!(fakes.ran(), "");
    // A server of the user's own that happens to be called `mu` is used as any other.
    fakes.config.local_ai.servers.push(server("mu", "http://127.0.0.1:1"));
    bot.model = local_spec("mu", "qwen");
    let _ = crate::bots::brain::call_with(&fakes.config, &bot, "s", &serde_json::json!({}), "i");
    assert!(fakes.ran().contains("pi"));
}

/// An Ollama that answers at once and then never finishes loading.
fn stuck_ollama() -> (String, std::sync::mpsc::Receiver<()>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (loading, asked) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for mut stream in listener.incoming().flatten() {
            let mut request = [0u8; 4096];
            let n = stream.read(&mut request).unwrap_or(0);
            if String::from_utf8_lossy(&request[..n]).starts_with("GET /api/ps") {
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 13\r\nConnection: close\r\n\r\n{\"models\":[]}");
            } else {
                held.push(stream);
                let _ = loading.send(());
            }
        }
    });
    (url, asked)
}

#[tokio::test]
async fn stop_ends_the_wait_for_ollama_to_load_a_model() {
    let mut fakes = Fakes::new();
    let (url, asked) = stuck_ollama();
    let mut ollama = server("slow", &url);
    ollama.kind = LocalServerKind::Ollama;
    fakes.config.local_ai.servers.push(ollama);
    let (tx, _rx) = mpsc::unbounded_channel();
    let (cancel, cancel_rx) = watch::channel(false);
    // A worker in a worktree of its own: not a chat, so its window is settled first.
    let lead = node(AgentRoleKind::Worker, local_spec("slow", "qwen"));
    let stopper = tokio::task::spawn_blocking(move || {
        asked.recv_timeout(Duration::from_secs(30)).unwrap();
        let begun = std::time::Instant::now();
        let _ = cancel.send(true);
        (begun, cancel)
    });
    let run = run_stage_via_cli(invocation(&fakes, &lead, tx, cancel_rx));
    tokio::time::timeout(Duration::from_secs(60), run).await.unwrap().unwrap();
    let (begun, _cancel) = stopper.await.unwrap();
    assert!(begun.elapsed() < Duration::from_secs(5), "{:?}", begun.elapsed());
    assert_eq!(fakes.ran(), "", "Pi must not start after Stop");
}

#[tokio::test]
async fn no_picture_style_or_quota_goes_to_a_provider() {
    let fakes = Fakes::new();
    let providers = || fakes.config.providers.clone();
    let order = || crate::pictures::order(&serde_json::json!({"prompt": "a cat", "with": "gpt"}), None).unwrap();
    let style = || crate::ui::theme::ai::ask(crate::ui::theme::ai::Stylist::Claude, "warm".into(), Default::default(), None, providers());
    let grok = || crate::backend::grok::x_search("what is new".into(), providers());
    {
        let _mode = TestMode::set(AiMode::LocalOnly);
        assert!(crate::pictures::make(order(), providers()).await.unwrap_err().contains("Local only is on"));
        assert!(style().await.unwrap_err().contains("Local only is on"));
        assert!(grok().await.is_err());
        assert!(crate::quota::refresh_cli_quotas(&fakes.config).await.is_empty());
        let saved = crate::provider_catalog::ProviderCatalogState::default();
        let refreshed = crate::provider_catalog::refresh_provider_catalog(&fakes.config.providers, &saved).await;
        assert!(crate::provider_catalog::grok_models(&fakes.config.providers).await.is_err());
        assert_eq!(refreshed.models.iter().filter(|m| m.provider != Provider::Local).count(), saved.models.iter().filter(|m| m.provider != Provider::Local).count());
        assert_eq!(fakes.ran(), "");
    }
    let _ = crate::pictures::make(order(), providers()).await;
    assert!(fakes.ran().contains("codex"), "pictures");
    let _ = style().await;
    assert!(fakes.ran().contains("claude"));
    let _ = grok().await;
    assert!(fakes.ran().contains("grok"));
    crate::quota::refresh_cli_quotas(&fakes.config).await;
    assert!(fakes.ran().contains("codex"));
    crate::provider_catalog::refresh_provider_catalog(&fakes.config.providers, &Default::default()).await;
    let ran = fakes.ran();
    assert!(ran.contains("pi"), "{ran:?}");
}

#[test]
fn the_web_switch_of_the_mode_decides_and_the_gate_reads_it_at_once() {
    use crate::backend::policy::{Decision, HostEnv, PolicyEnv, decide_wire, parse_policy_request};
    let with = |web_search, web_search_local_only| LocalAiSettings { web_search, web_search_local_only, ..Default::default() };
    for mode in [AiMode::Cloud, AiMode::Hybrid, AiMode::LocalOnly] {
        for (outside, local) in [(false, false), (false, true), (true, false), (true, true)] {
            assert_eq!(web_search_in(mode, &with(outside, local)), if mode == AiMode::LocalOnly { local } else { outside }, "{mode:?}");
        }
    }
    // The strictest stage there is: read-only, approval wanted, nothing auto-approved.
    let host = HostEnv::from_process();
    let env = PolicyEnv {
        bypass: false,
        require_shell_approval: true,
        auto_approve_readonly: false,
        sandbox: crate::model::SandboxMode::ReadOnly,
        protected_globs: &[],
        builtin_protected: &[],
        cwd: None,
        host: &host,
    };
    let ask = |mode| {
        let _mode = TestMode::set(mode);
        decide_wire(&env, &parse_policy_request("mu:policy", r#"{"v":1,"tool":"local_web","command":"https://example.com"}"#).unwrap())
    };
    assert_eq!(ask(AiMode::Cloud), Decision::Allow);
    assert!(matches!(ask(AiMode::LocalOnly), Decision::Deny { .. }));
    assert!(parse_policy_request("mu:policy", r#"{"v":1,"tool":"local_web","command":" "}"#).is_none());
}

#[test]
fn offline_counts_only_in_local_only_and_is_off_in_old_configs() {
    let old: LocalAiSettings = serde_json::from_value(serde_json::json!({"mode": "LocalOnly"})).unwrap();
    assert!(!old.offline);
    assert!(!LocalAiSettings::default().offline);
    {
        let _mode = TestMode::set(AiMode::LocalOnly);
        assert!(!offline() && internet("GitHub").is_ok());
    }
    let _offline = TestMode::offline();
    assert!(offline());
    assert!(!web_search());
    assert_eq!(internet("GitHub").unwrap_err(), "Offline is on. GitHub was not contacted.");
    // Left Local only: the switch may stay stored, and does nothing.
    TEST.set(Some(AiMode::Hybrid));
    assert!(!offline() && internet("GitHub").is_ok());
}

#[tokio::test]
async fn mus_own_ways_out_refuse_offline() {
    let fakes = Fakes::new();
    let providers = fakes.config.providers.clone();
    let _offline = TestMode::offline();
    let refused = |e: String| assert!(e.starts_with("Offline is on. "), "{e}");
    let nowhere = std::env::temp_dir().join("mu-offline-no-repo");
    refused(crate::git::push_current_branch(&nowhere).unwrap_err().to_string());
    refused(crate::git::create_pull_request(&nowhere, "t").unwrap_err().to_string());
    refused(crate::backend::computer_use::install_driver().unwrap_err().to_string());
    for kind in [crate::provider_catalog::CliToolKind::Claude, crate::provider_catalog::CliToolKind::Grok] {
        refused(crate::provider_catalog::run_user_triggered_cli_install(kind).await.unwrap_err().to_string());
        refused(crate::provider_catalog::run_user_triggered_cli_update(kind, &providers).await.unwrap_err().to_string());
        assert_eq!(crate::provider_catalog::signed_in(kind, &providers).await, None);
    }
    assert!(crate::local_ai::web::search("rust").await.is_err());
    let checked = crate::backend::link_check::check_links(vec!["https://example.com/".into()]).await;
    assert_eq!(checked[0].note, "Not checked, Offline is on");
    assert!(!crate::remote::may_run(true));
    assert_eq!(fakes.ran(), "");
    // The built-in browser's worker refuses before it opens one.
    let browser = crate::automation::BrowserController::new();
    let got = browser.send_action("offline-test", serde_json::json!({"action": "open", "url": "https://example.com"})).await;
    let said = match got {
        Ok(page) => format!("{page:?}"),
        Err(e) => e.to_string(),
    };
    browser.close().await;
    assert!(said.contains("Offline is on. example.com was not contacted."), "{said}");
}

#[test]
fn pi_gets_a_dead_proxy_offline_and_mu_keeps_its_own_way_to_the_engine() {
    let settings = LocalAiSettings {
        servers: vec![server("here", "http://127.0.0.1:1"), server("lan", "http://192.168.1.5:11434"), server("six", "http://[fd00::5]:11434")],
        ..Default::default()
    };
    let spec = ModelSpec::custom(local_id("lan", "qwen"), Provider::Local);
    let env = || crate::local_ai::pi_env(&settings, &spec).unwrap();
    let get = |env: &[(String, String)], name: &str| env.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone());
    {
        let _mode = TestMode::set(AiMode::LocalOnly);
        let env = env();
        assert_eq!((get(&env, "HTTPS_PROXY"), get(&env, "MU_OFFLINE")), (None, None));
    }
    let before = std::env::var_os("HTTPS_PROXY");
    let _offline = TestMode::offline();
    let env = env();
    for name in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "http_proxy", "https_proxy", "all_proxy"] {
        assert_eq!(get(&env, name).as_deref(), Some("http://127.0.0.1:9"), "{name}");
    }
    for name in ["NO_PROXY", "no_proxy"] {
        assert_eq!(get(&env, name).as_deref(), Some("localhost,127.0.0.1,::1,192.168.1.5,fd00::5,[::1],[fd00::5]"), "{name}");
    }
    assert_eq!((get(&env, "PI_OFFLINE").as_deref(), get(&env, "MU_OFFLINE").as_deref()), (Some("1"), Some("1")));
    assert_eq!(get(&env, "MU_LOCAL_WEB"), None);
    assert_eq!(get(&env, "NODE_USE_ENV_PROXY").as_deref(), Some("1"));
    // Only the process it is made for: mu's own environment, and so the engine's, is untouched.
    assert_eq!(std::env::var_os("HTTPS_PROXY"), before);
}
