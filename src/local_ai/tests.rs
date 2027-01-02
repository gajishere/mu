use super::*;
use crate::config::{DetectedClis, HarnessEngine, MuConfig};
use crate::model::{AgentNode, SandboxMode, is_local_id, local_id};

fn server(id: &str, kind: LocalServerKind, url: &str, models: &[&str]) -> LocalServer {
    LocalServer {
        id: id.into(),
        name: id.into(),
        kind,
        base_url: url.into(),
        enabled: true,
        models: models.iter().map(|m| LocalModel { id: (*m).into(), ..Default::default() }).collect(),
        ..Default::default()
    }
}

fn node(id: &str) -> AgentNode {
    let mut node = AgentNode::new_subagent();
    node.model = ModelSpec::custom(id.into(), Provider::Local);
    node
}

#[test]
fn local_ids_keep_their_slashes_and_never_become_cloud_models() {
    assert_eq!(split_local_id("local/ollama/gpt-oss:20b"), Some(("ollama", "gpt-oss:20b")));
    assert_eq!(split_local_id("local/box/org/name:q4"), Some(("box", "org/name:q4")));
    assert_eq!(local_id("box", "org/name:q4"), "local/box/org/name:q4");
    for bad in ["local/", "local/x", "local//m", "local/x/", "locals/x/m", "gpt-6-sol"] {
        assert_eq!(split_local_id(bad), None, "{bad}");
    }
    for id in ["local/ollama/gpt-oss:20b", "local/x/claude-like", "LOCAL/x/gemini", "local/x/grok-1", "local/"] {
        assert!(is_local_id(id), "{id}");
        assert_eq!(Provider::infer_from_model_id(id), Some(Provider::Local), "{id}");
        for fallback in Provider::all() {
            assert_eq!(ModelSpec::infer_provider(id, fallback), Provider::Local, "{id}");
        }
    }
    assert!(!is_local_id("é"));
    let model = ModelSpec::custom("local/ollama/gpt-oss:20b".into(), Provider::Local);
    assert_eq!(model.effective_pi_model(), "gpt-oss:20b");
    assert_eq!(model.full_id(), "local/ollama/gpt-oss:20b");
    assert_eq!(model.cli_model_id, "local/ollama/gpt-oss:20b");
}

#[test]
fn an_old_config_loads_unchanged_and_a_new_one_round_trips() {
    let old: MuConfig = toml::from_str("setup_pending = false\n[providers]\nclaude_bin = \"claude\"\n").unwrap();
    assert_eq!(old.local_ai, LocalAiSettings::default());
    assert_eq!(old.local_ai.mode, AiMode::Cloud);
    let mut cfg = MuConfig::default_with_detected(&DetectedClis::scan());
    let mut s = server("ollama", LocalServerKind::Ollama, "http://127.0.0.1:11434", &["gpt-oss:20b"]);
    s.has_key = true;
    s.models[0].tools = Some(false);
    cfg.local_ai = LocalAiSettings { mode: AiMode::Hybrid, servers: vec![s], ..Default::default() };
    let back: MuConfig = toml::from_str(&toml::to_string_pretty(&cfg).unwrap()).unwrap();
    assert_eq!(back.local_ai, cfg.local_ai);
    assert_eq!(slug("My Ollama!", &[]), "my-ollama");
    assert_eq!(slug("ollama", &cfg.local_ai.servers), "ollama-2");
}

#[test]
fn addresses_are_checked_and_normalised() {
    assert_eq!(base_url(" http://127.0.0.1:8080/v1/ "), Ok("http://127.0.0.1:8080".into()));
    assert_eq!(base_url("HTTPS://host.example/openai/v1"), Ok("https://host.example/openai".into()));
    assert_eq!(base_url("http://[::1]:11434/"), Ok("http://[::1]:11434".into()));
    for bad in ["", "127.0.0.1:8080", "ftp://x", "file:///c", "http://user:pw@host", "http://127.0.0.1@evil.com", "http://", "http://a b", "http://h:0", "http://h:99999", "http://h/v1?key=1", "http://-x"] {
        assert!(base_url(bad).is_err(), "{bad}");
    }
    for url in ["http://localhost:1234", "http://LOCALHOST", "http://127.0.0.1:1", "http://127.9.9.9", "http://[::1]:5"] {
        assert!(is_loopback(url) && is_private_network(url), "{url}");
    }
    for url in ["http://10.1.2.3", "http://192.168.0.9:8000", "http://172.16.0.1", "http://172.31.255.255", "http://[fd00::1]"] {
        assert!(!is_loopback(url) && is_private_network(url), "{url}");
    }
    for url in ["http://127.0.0.1.evil.com", "http://127.0.0.1@evil.com", "http://localhost.evil.com", "http://172.32.0.1", "http://192.169.0.1", "http://8.8.8.8", "http://example.com/?x=http://127.0.0.1", "http://mybox"] {
        assert!(!is_loopback(url) && !is_private_network(url), "{url}");
    }
    assert!(check_key_transport("http://8.8.8.8", true).is_err());
    assert!(check_key_transport("http://8.8.8.8", false).is_ok());
    assert!(check_key_transport("https://example.com", true).is_ok());
    assert!(check_key_transport("http://192.168.1.4:8080", true).is_ok());
}

#[test]
fn llama_cpp_single_and_router_and_vllm_and_generic_lists() {
    let router = json!({"data": [
        {"id": "test/qwen:4B", "owned_by": "llamacpp", "context_length": 32768,
         "status": {"value": "unloaded", "args": ["llama-server.exe", "--ctx-size", "32768", "--model", "q.gguf"]},
         "architecture": {"input_modalities": ["text", "image"]}},
        {"id": "nomic", "owned_by": "llamacpp", "status": {"args": ["llama-server.exe", "--embeddings"]}},
        {"id": "gemma", "owned_by": "llamacpp", "status": {"args": ["x", "--ctx-size", "8192"]}}]});
    let (kind, models) = parse_openai_models(&router, Some(&json!({"role": "router", "default_generation_settings": {"n_ctx": 0}})));
    assert_eq!(kind, LocalServerKind::LlamaCpp);
    assert_eq!(models.len(), 2);
    assert_eq!((models[0].id.as_str(), models[0].context_window, models[0].vision, models[0].reasoning), ("test/qwen:4B", 32768, true, true));
    assert_eq!(models[0].thinking_format, "qwen-chat-template");
    assert_eq!((models[1].context_window, models[1].reasoning), (8192, false));

    let single = json!({"object": "list", "data": [{"id": "Qwen3.5-4B.gguf", "owned_by": "llamacpp", "meta": {"n_ctx_train": 262144}}]});
    let props = json!({"default_generation_settings": {"n_ctx": 16384}, "modalities": {"vision": true}});
    let (_, models) = parse_openai_models(&single, Some(&props));
    assert_eq!((models[0].context_window, models[0].vision), (16384, true));

    let vllm = json!({"data": [{"id": "meta-llama/Llama-3.3-70B", "owned_by": "vllm", "max_model_len": 131072}]});
    let (kind, models) = parse_openai_models(&vllm, None);
    assert_eq!((kind, models[0].context_window), (LocalServerKind::Vllm, 131072));

    let generic = json!({"data": [{"id": "some-model"}, {"id": "text-embedding-3"}]});
    let (kind, models) = parse_openai_models(&generic, None);
    assert_eq!((kind, models.len(), models[0].context_window), (LocalServerKind::OpenAiCompatible, 1, 0));
}

#[test]
fn ollama_says_what_a_model_can_do_and_where_it_runs() {
    let tag = json!({"name": "qwen3:8b", "model": "qwen3:8b", "size": 5200000000u64});
    let show = json!({"capabilities": ["completion", "tools", "thinking"], "parameters": "temperature 0.6\nnum_ctx                        16384\n",
        "model_info": {"general.architecture": "qwen3", "qwen3.context_length": 40960}});
    let m = parse_ollama_model(&tag, &show, &json!({})).unwrap();
    assert_eq!((m.context_window, m.tools, m.vision, m.reasoning, m.remote), (16384, Some(true), false, true, false));
    assert_eq!(m.thinking_format, "openai");
    let show = json!({"capabilities": ["completion", "vision"], "model_info": {"llama.context_length": 8192}});
    let m = parse_ollama_model(&json!({"name": "llava"}), &show, &json!({})).unwrap();
    // What it could take says nothing about what Ollama loads it with.
    assert_eq!((m.context_window, m.tools, m.vision), (4096, Some(false), true));
    let ps = json!({"models": [{"name": "llava:latest", "model": "llava:latest", "size_vram": 5137025024u64, "context_length": 32768}]});
    assert_eq!(parse_ollama_model(&json!({"name": "llava:latest"}), &show, &ps).unwrap().context_window, 32768);
    assert_eq!((parse_ollama_loaded(&ps, "llava"), parse_ollama_loaded(&ps, "llava:13b")), (32768, 0));
    // `num_ctx` set on the model comes first.
    let set = json!({"parameters": "num_ctx 8192", "capabilities": ["completion"]});
    assert_eq!(parse_ollama_model(&json!({"name": "llava"}), &set, &ps).unwrap().context_window, 8192);
    // Ollama's own cloud runs a model with all it can take.
    let cloud = parse_ollama_model(&json!({"name": "kimi:cloud"}), &show, &json!({})).unwrap();
    assert_eq!(cloud.context_window, 8192);
    assert!(parse_ollama_model(&json!({"name": "nomic-embed-text"}), &json!({"capabilities": ["embedding"]}), &json!({})).is_none());
    assert!(parse_ollama_model(&json!({"name": "nomic-embed-text"}), &json!({}), &json!({})).is_none());
    for (tag, show) in [
        (json!({"name": "gpt-oss:120b-cloud"}), json!({})),
        (json!({"name": "kimi-k2:cloud"}), json!({})),
        (json!({"name": "big", "remote_host": "https://ollama.com", "remote_model": "big"}), json!({})),
        (json!({"name": "alias"}), json!({"remote_model": "x", "capabilities": ["completion"]})),
    ] {
        assert!(parse_ollama_model(&tag, &show, &json!({})).unwrap().remote, "{tag}");
    }
}

#[test]
fn lm_studio_list() {
    let v = json!({"object": "list", "data": [
        {"id": "qwen2-vl-7b", "type": "vlm", "state": "not-loaded", "max_context_length": 32768},
        {"id": "llama-3.2-3b", "type": "llm", "state": "loaded", "max_context_length": 131072, "loaded_context_length": 4096, "capabilities": ["tool_use"]},
        {"id": "text-embedding-nomic", "type": "embeddings", "max_context_length": 2048}]});
    let m = parse_lmstudio_models(&v);
    assert_eq!(m.len(), 2);
    assert_eq!((m[0].context_window, m[0].vision, m[0].tools), (4096, true, None));
    assert_eq!((m[1].context_window, m[1].tools), (4096, Some(true)));
}

#[test]
fn pi_gets_a_provider_per_enabled_server_and_keys_only_in_variables() {
    let mut off = server("off", LocalServerKind::LlamaCpp, "http://127.0.0.1:1", &["m"]);
    off.enabled = false;
    let mut managed = server("mine", LocalServerKind::Managed, "", &["m"]);
    managed.name = "Mine".into();
    let mut ollama = server("ollama", LocalServerKind::Ollama, "http://127.0.0.1:11434/v1", &["gpt-oss:20b"]);
    ollama.models[0].context_window = 8192;
    ollama.models[0].thinking_format = "openai".into();
    let settings = LocalAiSettings { servers: vec![off, managed, ollama], ..Default::default() };

    let model = ModelSpec::custom("local/ollama/typed/by:hand".into(), Provider::Local);
    let env = pi_env(&settings, &model).unwrap();
    // Only Local only keeps Pi from fetching what it needs; else it just skips its update check.
    assert!(env.contains(&("PI_SKIP_VERSION_CHECK".into(), "1".into())) && !env.iter().any(|(n, _)| n == "PI_OFFLINE"));
    {
        let _mode = mode::TestMode::set(AiMode::LocalOnly);
        let only = pi_env(&settings, &model).unwrap();
        assert!(only.contains(&("PI_OFFLINE".into(), "1".into())));
    }
    let json: Value = serde_json::from_str(&env.iter().find(|(n, _)| n == "MU_LOCAL_PROVIDERS").unwrap().1).unwrap();
    // The off server is left out, and so is mu's own while nothing runs it.
    assert_eq!(json.as_array().unwrap().len(), 1);
    let p = &json[0];
    assert_eq!((p["id"].as_str(), p["baseUrl"].as_str()), (Some("mu-local-ollama"), Some("http://127.0.0.1:11434/v1")));
    assert!(p["keyEnv"].is_null());
    let first = &p["models"][0];
    assert_eq!((first["id"].as_str(), first["contextWindow"].as_u64(), first["maxTokens"].as_u64()), (Some("gpt-oss:20b"), Some(8192), Some(2048)));
    assert_eq!(first["compat"]["supportsReasoningEffort"], true);
    assert_eq!(first["compat"]["maxTokensField"], "max_tokens");
    assert_eq!(first["thinkingLevelMap"]["max"], "high");
    assert_eq!(p["models"][1]["id"], "typed/by:hand");
    assert_eq!(p["models"][1]["contextWindow"], DEFAULT_WINDOW);

    let err = pi_env(&settings, &ModelSpec::custom("local/mine/m".into(), Provider::Local)).unwrap_err();
    assert_eq!(err, "Local AI isn't running");
    assert!(pi_env(&settings, &ModelSpec::custom("local/off/m".into(), Provider::Local)).unwrap_err().contains("switched off"));
    assert!(pi_env(&settings, &ModelSpec::custom("local/nope/m".into(), Provider::Local)).is_err());
}

#[test]
fn a_saved_key_reaches_pi_in_a_variable_and_is_hidden_from_text() {
    if !crate::secrets::CAN_KEEP {
        return;
    }
    let sealed = crate::secrets::protect("sk-local-unit-123").unwrap();
    assert!(!sealed.contains("sk-local"));
    assert_eq!(crate::secrets::unprotect(&sealed).as_deref(), Some("sk-local-unit-123"));
    crate::secrets::also_hide("sk-local-unit-123");
    assert_eq!(crate::secrets::redact("key sk-local-unit-123 refused"), "key [API_KEY] refused");
}

#[test]
fn pi_arguments_for_lead_read_only_worker_and_chat() {
    let ext = std::path::Path::new("C:/mu/extensions/mu-bridge.ts");
    let build = |node: &AgentNode| {
        crate::backend::pi::build_pi_args(node, None, None, Some(ext), true, "", "mu-local-box")
    };
    let extensions = |args: &[String]| -> Vec<String> {
        args.windows(2).filter(|w| w[0] == "-e").map(|w| w[1].replace('\\', "/")).collect()
    };
    let mut lead = node("local/box/org/m:q4");
    lead.sandbox = SandboxMode::GitWorktree;
    let args = build(&lead);
    assert!(args.windows(2).any(|w| w[0] == "--model" && w[1] == "org/m:q4"));
    assert!(args.windows(2).any(|w| w[0] == "--provider" && w[1] == "mu-local-box"));
    assert_eq!(extensions(&args), ["C:/mu/extensions/mu-local-provider.ts", "C:/mu/extensions/mu-bridge.ts"]);
    lead.sandbox = SandboxMode::ReadOnly;
    let args = build(&lead);
    assert!(args.windows(2).any(|w| w[0] == "--tools" && w[1] == "read,grep,find,ls,web_search,web_fetch"));
    assert_eq!(extensions(&args).len(), 2);
    lead.chat = true;
    let args = build(&lead);
    assert!(args.iter().any(|a| a == "--no-extensions" || a == "--no-tools"));
    assert_eq!(extensions(&args), ["C:/mu/extensions/mu-local-provider.ts"]);
    let thinking = |node: &AgentNode| build(node).windows(2).find(|w| w[0] == "--thinking").map(|w| w[1].clone()).unwrap();
    lead.effort = crate::model::EffortLevel::Low;
    assert_eq!(thinking(&lead), "off");
    lead.effort = crate::model::EffortLevel::High;
    assert_eq!(thinking(&lead), "high");
    // A cloud stage never gets the local extension.
    let cloud = AgentNode::new_subagent();
    assert_eq!(extensions(&build(&cloud)), ["C:/mu/extensions/mu-bridge.ts"]);
}

#[test]
fn local_always_runs_through_pi() {
    let mut cfg = MuConfig::default_with_detected(&DetectedClis::scan());
    for engine in [HarnessEngine::PiTokenEfficient, HarnessEngine::NativeClis] {
        cfg.providers.engine = engine;
        let lead = node("local/box/claude-like");
        assert!(crate::backend::uses_pi_extension(&lead, &cfg));
        assert_eq!(crate::backend::handoff::resolve_lead_backend(&lead, &cfg), crate::model::LeadBackend::Pi);
        let bridge = crate::backend::pi::build_bridge_config("s", std::path::Path::new("C:/p"), &[node("local/box/org/w")], &cfg);
        assert_eq!((bridge.workers[0].provider.as_str(), bridge.workers[0].model.as_str()), ("mu-local-box", "org/w"));
    }
}

#[test]
fn errors_are_said_plainly() {
    let say = |raw| explain_error(raw, "Box", "http://127.0.0.1:1", "m", 4096);
    assert!(say("fetch failed: ECONNREFUSED").contains("Can't reach the local server Box at http://127.0.0.1:1"));
    assert!(say("400 the request exceeds the available context size").contains("4096 tokens"));
    assert!(say("404 model 'm' not found").contains("has no model called m"));
    assert!(say("401 Invalid API Key").contains("refused the key"));
    assert_eq!(say("something else"), "something else");
}

#[test]
fn the_picker_lists_enabled_servers_and_a_typed_name_stays_local() {
    use crate::ui::agent_setup::{ModelPickerEntry, ModelProviderFilter, filter_agent_setup_models};
    let settings = LocalAiSettings { servers: vec![server("box", LocalServerKind::LlamaCpp, "http://127.0.0.1:1", &["org/m:q4"])], ..Default::default() };
    let catalog = catalog_models(&settings);
    assert_eq!((catalog[0].cli_model_id.as_str(), catalog[0].display_name.as_str()), ("local/box/org/m:q4", "org/m:q4"));
    let found = filter_agent_setup_models(&catalog, ModelProviderFilter::Only(Provider::Local), "claude-x", "", false, Provider::Anthropic);
    assert_eq!(found.entries, [ModelPickerEntry::CustomId { id: "local/box/claude-x".into(), provider: Provider::Local }]);
    // With no server to put it on, nothing is offered rather than a cloud model.
    let found = filter_agent_setup_models(&[], ModelProviderFilter::Only(Provider::Local), "claude-x", "", false, Provider::Anthropic);
    assert!(found.entries.is_empty());
}

#[test]
fn a_model_is_called_by_its_name_and_only_a_second_one_names_its_server() {
    let named = |id: &str, name: &str| LocalModel { id: id.into(), name: name.into(), ..Default::default() };
    let mut mine = server("names-mu", LocalServerKind::Managed, "", &[]);
    mine.models = vec![named("qwen3.5-0.8b", "Qwen3.5 0.8B"), named("qwen3.5-4b", "Qwen3.5 4B")];
    let mut ollama = server("names-ollama", LocalServerKind::Ollama, "http://127.0.0.1:1", &["qwen3.5:0.8b", "llama3.2:3b"]);
    ollama.name = "Ollama".into();
    let names = |servers: Vec<LocalServer>| catalog_models(&LocalAiSettings { servers, ..Default::default() }).into_iter().map(|m| m.display_name).collect::<Vec<_>>();
    assert_eq!(names(vec![mine, ollama.clone()]), ["Qwen3.5 0.8B", "Qwen3.5 4B", "qwen3.5:0.8b (Ollama)", "llama3.2:3b"]);
    assert_eq!(names(vec![ollama]), ["qwen3.5:0.8b", "llama3.2:3b"]);
    // A session saved by the first mu with local models.
    let old = json!({"display_name": "Qwen3.5 0.8B (This PC)", "cli_model_id": "local/mu/qwen3.5-0.8b", "provider": "Local"});
    assert_eq!(serde_json::from_value::<ModelSpec>(old).unwrap().display_name, "Qwen3.5 0.8B");
}

#[test]
fn the_pi_extensions_behave() {
    let Ok(node) = which::which("node") else { return };
    let dir = std::env::temp_dir().join(format!("mu-pi-ext-{}", uuid::Uuid::new_v4()));
    // The few things the extensions take from Pi besides types.
    for (package, code) in [
        ("@earendil-works/pi-coding-agent", "export const SettingsManager = class {};"),
        ("typebox", "export const Type = new Proxy({}, { get: () => () => ({}) });"),
    ] {
        let package = dir.join("node_modules").join(package);
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(package.join("package.json"), r#"{"type":"module","exports":"./index.js"}"#).unwrap();
        std::fs::write(package.join("index.js"), code).unwrap();
    }
    std::fs::write(dir.join("mu-local-provider.mts"), include_str!("../../assets/mu-local-provider.ts")).unwrap();
    // Line endings follow the checkout; what Pi is sent must not.
    std::fs::write(dir.join("mu-pi-extension.mts"), include_str!("../../assets/mu-pi-extension.ts").replace('\r', "")).unwrap();
    std::fs::write(dir.join("check.mjs"), include_str!("../../tests/data/pi_extension_check.mjs")).unwrap();
    let out = std::process::Command::new(node).arg("--no-warnings").arg("check.mjs").current_dir(&dir).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

#[tokio::test]
async fn a_window_too_small_for_agent_work_is_refused_in_plain_words() {
    let mut small = server("box", LocalServerKind::LlamaCpp, "http://127.0.0.1:1", &["m"]);
    small.models[0].context_window = 8192;
    let model = ModelSpec::custom("local/box/m".into(), Provider::Local);
    let mut settings = LocalAiSettings { servers: vec![small], ..Default::default() };
    let why = fit_window(&mut settings, &model).await.unwrap_err();
    assert!(why.contains("only 8192 tokens") && why.contains("-c 32768"), "{why}");
    settings.servers[0].models[0].context_window = AGENT_WINDOW;
    assert_eq!(fit_window(&mut settings, &model).await, Ok(()));
    // Nothing known and not Ollama: not refused on a guess.
    settings.servers[0].models[0].context_window = 0;
    assert_eq!(fit_window(&mut settings, &model).await, Ok(()));
    // Ollama that can't be asked gets its own careful default.
    settings.servers[0].kind = LocalServerKind::Ollama;
    let why = fit_window(&mut settings, &model).await.unwrap_err();
    assert!(why.contains("only 4096 tokens") && why.contains("OLLAMA_CONTEXT_LENGTH"), "{why}");
    // mu's own engine has no command line to change.
    let mut own = server("mu", LocalServerKind::Managed, "", &["m"]);
    own.models[0].context_window = 8192;
    let short = super::server::too_small(&own, &own.models[0], true);
    assert!(short.contains("enough free memory") && short.contains("smaller model") && !short.contains("-c "), "{short}");
    let other = super::server::too_small(&own, &own.models[0], false);
    assert!(other.contains("Pick another model") && !other.contains("memory") && !other.contains("-c "), "{other}");
}

#[test]
fn an_old_config_gets_web_search_but_not_in_local_only() {
    let old: LocalAiSettings = toml::from_str("mode = \"Hybrid\"").unwrap();
    assert!(old.web_search && !old.web_search_local_only);
    let new = LocalAiSettings::default();
    assert!(new.web_search && !new.web_search_local_only);
    let none: LocalAiSettings = serde_json::from_str("{}").unwrap();
    assert!(none.web_search);
}

#[test]
fn a_local_stage_has_the_web_tools_only_while_the_switch_allows() {
    use crate::local_ai::mode::TestMode;
    let ext = std::path::Path::new("C:/mu/extensions/mu-bridge.ts");
    let build = |node: &AgentNode| crate::backend::pi::build_pi_args(node, None, None, Some(ext), true, "", "mu-local-box");
    let tools = |args: &[String]| args.windows(2).find(|w| w[0] == "--tools").map(|w| w[1].clone());
    let settings = LocalAiSettings { servers: vec![server("box", LocalServerKind::LlamaCpp, "http://127.0.0.1:1", &["org/m:q4"])], ..Default::default() };
    let spec = ModelSpec::custom("local/box/org/m:q4".into(), Provider::Local);
    let env = || pi_env(&settings, &spec).unwrap();
    let mut lead = node("local/box/org/m:q4");
    lead.sandbox = SandboxMode::GitWorktree;
    let mut reader = lead.clone();
    reader.sandbox = SandboxMode::ReadOnly;
    let mut chat = reader.clone();
    chat.chat = true;
    // The default: on, except in Local only.
    for (mode, on) in [(AiMode::Cloud, true), (AiMode::Hybrid, true), (AiMode::LocalOnly, false)] {
        let _mode = TestMode::set(mode);
        assert_eq!(crate::local_ai::mode::web_search(), on, "{mode:?}");
        assert_eq!(env().contains(&("MU_LOCAL_WEB".into(), "1".into())), on, "{mode:?}");
        // A lead or worker gets Pi's own tools and whatever the extensions register.
        assert_eq!(tools(&build(&lead)), None);
        let reads = tools(&build(&reader)).unwrap();
        assert!(reads.starts_with("read,grep,find,ls"), "{reads}");
        assert_eq!(reads.ends_with(",web_search,web_fetch"), on, "{mode:?}");
        let chatting = build(&chat);
        assert!(chatting.iter().any(|a| a == "--no-tools"));
        assert_eq!(tools(&chatting), on.then(|| "web_search,web_fetch".to_string()));
        let prompt = chatting.iter().position(|a| a == "--system-prompt").map(|i| chatting[i + 1].clone()).unwrap();
        assert_eq!(prompt.contains("search the web"), on, "{prompt}");
        assert_eq!(prompt.contains("You have no tools here"), !on);
        assert!(!prompt.contains("calculator"));
    }
    // A cloud chat and a cloud reader are as they were.
    let mut cloud = AgentNode::new_subagent();
    cloud.sandbox = SandboxMode::ReadOnly;
    assert_eq!(tools(&build(&cloud)).as_deref(), Some("read,grep,find,ls"));
    cloud.chat = true;
    assert_eq!(tools(&build(&cloud)), None);
}

/// The environment is part of a warm process's key (`pi::local_hash`).
#[test]
fn another_switch_or_mode_is_another_pi_process() {
    use crate::local_ai::mode::TestMode;
    let settings = LocalAiSettings { servers: vec![server("box", LocalServerKind::LlamaCpp, "http://127.0.0.1:1", &["org/m:q4"])], ..Default::default() };
    let spec = ModelSpec::custom("local/box/org/m:q4".into(), Provider::Local);
    let env = |mode| {
        let _mode = TestMode::set(mode);
        pi_env(&settings, &spec).unwrap()
    };
    assert_ne!(env(AiMode::Cloud), env(AiMode::LocalOnly));
    assert!(env(AiMode::Cloud).iter().any(|(n, _)| n == "MU_LOCAL_WEB"));
}
