//! Talking to a local server: which kind it is, which models it has, and small one-off requests.
//! Through curl, with the address, key and body handed over on stdin, so none is on a command line.

use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use super::{Endpoint, LocalAiSettings, LocalModel, LocalServer, LocalServerKind, base_url, check_key_transport, endpoint, engine, is_private_network, mode};
use crate::model::ModelSpec;

/// Where servers listen unless told otherwise.
#[allow(dead_code)] // for the settings screen's auto-detect
pub const DEFAULT_ADDRESSES: [(&str, LocalServerKind); 5] = [
    ("http://127.0.0.1:11434", LocalServerKind::Ollama),
    ("http://127.0.0.1:1234", LocalServerKind::LmStudio),
    ("http://127.0.0.1:8080", LocalServerKind::LlamaCpp),
    ("http://127.0.0.1:9931", LocalServerKind::LlamaCpp),
    ("http://127.0.0.1:8000", LocalServerKind::Vllm),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerError {
    NotRunning,
    WrongAddress(String),
    KeyRefused,
    NotAiServer,
    TimedOut,
    /// The server answered a request with an error of its own.
    Refused(u16, String),
}

impl std::fmt::Display for ServerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotRunning => f.write_str("No server is running at this address"),
            Self::WrongAddress(why) => f.write_str(why),
            Self::KeyRefused => f.write_str("The server refused the key"),
            Self::NotAiServer => f.write_str("Something answers there, but it is not an AI server"),
            Self::TimedOut => f.write_str("The server did not answer in time"),
            Self::Refused(status, why) => write!(f, "The server answered {status}: {why}"),
        }
    }
}

/// A value inside quotes in a curl config file.
pub(super) fn quoted(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// curl and the config it is to read on stdin.
fn curl(at: &Endpoint, path: &str, body: Option<&Value>, timeout: Duration) -> Result<(tokio::process::Command, String), ServerError> {
    mode::address("that server", &at.url).map_err(ServerError::WrongAddress)?;
    let mut config = format!("url = {}\n", quoted(&format!("{}{path}", at.url)));
    if let Some(key) = &at.key {
        config.push_str(&format!("header = {}\n", quoted(&format!("Authorization: Bearer {key}"))));
    }
    if let Some(body) = body {
        config.push_str("header = \"Content-Type: application/json\"\n");
        config.push_str(&format!("data-raw = {}\n", quoted(&body.to_string())));
    }
    let mut cmd = crate::backend::build_cli_command("curl");
    // Offline, the destination is on this PC or the user's network: a proxy could only carry it out.
    if mode::offline() {
        cmd.args(["--noproxy", "*"]);
    }
    // `-q` first: no user config. No redirects, so a key goes only where it was meant to.
    cmd.args(["-q", "-sS", "-g", "--proto", "=http,https", "--connect-timeout", "5"])
        .args(["-m", &timeout.as_secs().max(1).to_string(), "-w", "\n%{http_code}", "-K", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if is_private_network(&at.url) {
        cmd.args(["--noproxy", "*"]);
    }
    Ok((cmd, config))
}

/// One request; the HTTP status and the body.
async fn request(at: &Endpoint, path: &str, body: Option<&Value>, timeout: Duration) -> Result<(u16, String), ServerError> {
    let (mut cmd, config) = curl(at, path, body, timeout)?;
    let missing = |_| ServerError::WrongAddress("curl is missing on this computer".into());
    let mut child = cmd.spawn().map_err(missing)?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(config.as_bytes()).await.map_err(missing)?;
    }
    let out = child.wait_with_output().await.map_err(missing)?;
    match out.status.code() {
        Some(0) => {}
        Some(7) => return Err(ServerError::NotRunning),
        Some(6) => return Err(ServerError::WrongAddress("No computer of that name was found".into())),
        Some(28) => return Err(ServerError::TimedOut),
        Some(35 | 60) => return Err(ServerError::WrongAddress("A secure connection to that address failed".into())),
        _ => return Err(ServerError::NotAiServer),
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let (body, status) = text.rsplit_once('\n').ok_or(ServerError::NotAiServer)?;
    Ok((status.trim().parse().map_err(|_| ServerError::NotAiServer)?, body.to_string()))
}

/// The JSON a GET or POST answers with, or `None` when the server has no such address.
async fn json_at(at: &Endpoint, path: &str, body: Option<&Value>, timeout: Duration) -> Result<Option<Value>, ServerError> {
    let (status, text) = request(at, path, body, timeout).await?;
    match status {
        401 | 403 => Err(ServerError::KeyRefused),
        200..=299 => Ok(serde_json::from_str(&text).ok()),
        _ => Ok(None),
    }
}

// --- Parsers ------------------------------------------------------------------------------------

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

fn number(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or(0)
}

fn has(v: &Value, key: &str, word: &str) -> bool {
    v.get(key).and_then(Value::as_array).is_some_and(|a| a.iter().any(|x| x.as_str() == Some(word)))
}

fn embedding_name(id: &str) -> bool {
    let id = id.to_ascii_lowercase();
    id.contains("embed") || id.contains("rerank")
}

/// Whether the name says its chat template takes `enable_thinking`: Qwen's, and Nemotron Bolt's.
pub(super) fn template_switch(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.contains("qwen") || (name.contains("nemotron") && name.contains("bolt"))
}

/// A model with what its name alone tells.
fn named(id: &str, kind: LocalServerKind) -> LocalModel {
    let mut model = LocalModel { id: id.to_string(), name: id.to_string(), ..Default::default() };
    // The chat template has the switch; llama.cpp and vLLM pass it through.
    if matches!(kind, LocalServerKind::Managed | LocalServerKind::LlamaCpp | LocalServerKind::Vllm)
        && template_switch(id)
    {
        model.reasoning = true;
        model.thinking_format = "qwen-chat-template".into();
    }
    model
}

/// `/v1/models` of llama.cpp (one model or a router), vLLM or anything else, and llama.cpp's
/// `/props` when it serves one model.
pub fn parse_openai_models(models: &Value, props: Option<&Value>) -> (LocalServerKind, Vec<LocalModel>) {
    let list = models.get("data").and_then(Value::as_array).cloned().unwrap_or_default();
    let owner = |name: &str| list.iter().any(|m| text(m, "owned_by") == name);
    let kind = if owner("llamacpp") {
        LocalServerKind::LlamaCpp
    } else if owner("vllm") {
        LocalServerKind::Vllm
    } else {
        LocalServerKind::OpenAiCompatible
    };
    // In router mode `/props` describes no model.
    let props = props.filter(|p| text(p, "role") != "router");
    let out = list
        .iter()
        .filter_map(|m| {
            let id = text(m, "id");
            let args = m.pointer("/status/args").and_then(Value::as_array);
            let arg = |name: &str| {
                args.and_then(|a| a.iter().position(|x| x.as_str() == Some(name)).and_then(|i| a.get(i + 1)))
                    .and_then(Value::as_str)
            };
            let embeds = args.is_some_and(|a| a.iter().any(|x| matches!(x.as_str(), Some("--embedding" | "--embeddings" | "--reranking"))));
            if id.is_empty() || embeds || embedding_name(id) {
                return None;
            }
            let mut model = named(id, kind);
            let meta = m.get("meta").cloned().unwrap_or_default();
            model.context_window = [
                number(m, "max_model_len"),
                number(m, "context_length"),
                arg("--ctx-size").and_then(|v| v.parse().ok()).unwrap_or(0),
                props.and_then(|p| p.pointer("/default_generation_settings/n_ctx")).and_then(Value::as_u64).unwrap_or(0),
                number(&meta, "n_ctx"),
                number(m, "context_window"),
            ]
            .into_iter()
            .find(|n| *n > 0)
            .unwrap_or(0);
            model.vision = m.pointer("/architecture/input_modalities").and_then(Value::as_array).is_some_and(|a| a.iter().any(|x| x.as_str() == Some("image")))
                || props.and_then(|p| p.pointer("/modalities/vision")).and_then(Value::as_bool) == Some(true);
            Some(model)
        })
        .collect();
    (kind, out)
}

/// The smallest window a lead or a worker can work in.
pub const AGENT_WINDOW: u64 = 16_384;
/// Assumed when Ollama or LM Studio don't say what they load a model with: it is far less than the
/// model could take, and what doesn't fit is cut off without a word.
const ASSUMED_WINDOW: u64 = 4096;

/// The window Ollama's `/api/ps` reports for a loaded model; 0 when it isn't loaded.
pub fn parse_ollama_loaded(ps: &Value, id: &str) -> u64 {
    let latest = format!("{id}:latest");
    ps.get("models")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|m| [text(m, "name"), text(m, "model")].iter().any(|n| *n == id || *n == latest))
        .map_or(0, |m| number(m, "context_length"))
}

/// One model from Ollama's `/api/tags` entry, its `/api/show` and `/api/ps`. `None` for an
/// embedding model.
pub fn parse_ollama_model(tag: &Value, show: &Value, ps: &Value) -> Option<LocalModel> {
    let id = Some(text(tag, "name")).filter(|n| !n.is_empty()).unwrap_or_else(|| text(tag, "model"));
    let capable = |word| has(show, "capabilities", word);
    let told = show.get("capabilities").and_then(Value::as_array).is_some();
    if id.is_empty() || (told && !capable("completion")) || (!told && embedding_name(id)) {
        return None;
    }
    let mut model = named(id, LocalServerKind::Ollama);
    // `num_ctx` in the Modelfile is what it loads with, `context_length` in `/api/show` only what
    // it could take.
    let set = text(show, "parameters")
        .lines()
        .find_map(|l| l.trim().strip_prefix("num_ctx"))
        .and_then(|v| v.trim().parse().ok());
    let could = show
        .get("model_info")
        .and_then(Value::as_object)
        .and_then(|info| info.iter().find(|(k, _)| k.ends_with(".context_length")))
        .and_then(|(_, v)| v.as_u64());
    model.tools = told.then(|| capable("tools"));
    model.vision = capable("vision");
    if capable("thinking") {
        model.reasoning = true;
        model.thinking_format = "openai".into();
    }
    model.remote = [tag, show].iter().any(|v| !text(v, "remote_host").is_empty() || !text(v, "remote_model").is_empty());
    model.remote = mode::forwarded(&model);
    // Ollama runs its cloud models with all they can take.
    let loaded = Some(parse_ollama_loaded(ps, id)).filter(|n| *n > 0);
    model.context_window = set.or(loaded).or(could.filter(|_| model.remote)).unwrap_or(ASSUMED_WINDOW);
    Some(model)
}

/// LM Studio's `/api/v0/models`.
pub fn parse_lmstudio_models(v: &Value) -> Vec<LocalModel> {
    let list = v.get("data").and_then(Value::as_array).cloned().unwrap_or_default();
    list.iter()
        .filter(|m| !text(m, "id").is_empty() && !text(m, "type").starts_with("embedding"))
        .map(|m| {
            let mut model = named(text(m, "id"), LocalServerKind::LmStudio);
            // `max_context_length` is what it could take, not what it loads with.
            let loaded = number(m, "loaded_context_length");
            model.context_window = if loaded > 0 { loaded } else { ASSUMED_WINDOW };
            model.vision = text(m, "type") == "vlm";
            model.tools = m.get("capabilities").and_then(Value::as_array).map(|_| has(m, "capabilities", "tool_use"));
            model
        })
        .collect()
}

// --- Discovery --------------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Probe {
    #[allow(dead_code)] // for the settings screen
    pub kind: LocalServerKind,
    pub models: Vec<LocalModel>,
}

/// Connects, finds out what kind of server it is, and lists its models. `key` is the one to try,
/// which may not be saved yet. mu's own server is not asked: its engine knows, running or not,
/// and looking must not start it.
pub async fn probe(server: &LocalServer, key: Option<&str>) -> Result<Probe, ServerError> {
    if server.kind == LocalServerKind::Managed {
        let models = tokio::task::spawn_blocking(engine::listed).await.unwrap_or_default();
        return Ok(Probe { kind: LocalServerKind::Managed, models });
    }
    let url = base_url(&server.base_url).map_err(ServerError::WrongAddress)?;
    let key = key.map(str::to_string).filter(|k| !k.is_empty());
    check_key_transport(&url, key.is_some()).map_err(ServerError::WrongAddress)?;
    let at = Endpoint { url, key };
    let short = Duration::from_secs(10);

    // llama.cpp copies some of Ollama's addresses, but not this one.
    if json_at(&at, "/api/version", None, short).await?.is_some_and(|v| v.get("version").is_some())
        && let Some(tags) = json_at(&at, "/api/tags", None, short).await?
        && let Some(tags) = tags.get("models").and_then(Value::as_array)
    {
        let ps = json_at(&at, "/api/ps", None, short).await?.unwrap_or_default();
        let mut models = Vec::new();
        for tag in tags {
            let body = json!({"model": text(tag, "name")});
            let show = json_at(&at, "/api/show", Some(&body), short).await?.unwrap_or_default();
            models.extend(parse_ollama_model(tag, &show, &ps));
        }
        return Ok(Probe { kind: LocalServerKind::Ollama, models });
    }
    if let Some(v) = json_at(&at, "/api/v0/models", None, short).await?
        && v.get("data").and_then(Value::as_array).is_some_and(|a| a.iter().any(|m| m.get("type").is_some()))
    {
        return Ok(Probe { kind: LocalServerKind::LmStudio, models: parse_lmstudio_models(&v) });
    }

    let (status, body) = request(&at, "/v1/models", None, short).await?;
    match status {
        401 | 403 => return Err(ServerError::KeyRefused),
        404 => return Err(ServerError::WrongAddress("The server has no model list at this address".into())),
        200..=299 => {}
        status => return Err(ServerError::Refused(status, error_text(&body))),
    }
    let list: Value = serde_json::from_str(&body).map_err(|_| ServerError::NotAiServer)?;
    if list.get("data").and_then(Value::as_array).is_none() {
        return Err(ServerError::NotAiServer);
    }
    // llama.cpp answers `/v1/models` without a key on some builds, but not `/props`.
    let props = json_at(&at, "/props", None, short).await?;
    let (kind, models) = parse_openai_models(&list, props.as_ref());
    Ok(Probe { kind, models })
}

// --- The window for agent work ----------------------------------------------------------------

/// What Ollama or LM Studio have the model loaded with right now; 0 when it isn't loaded.
async fn loaded_window(at: &Endpoint, kind: LocalServerKind, id: &str) -> u64 {
    let path = if kind == LocalServerKind::Ollama { "/api/ps" } else { "/api/v0/models" };
    let Ok(Some(v)) = json_at(at, path, None, Duration::from_secs(10)).await else { return 0 };
    if kind == LocalServerKind::Ollama {
        return parse_ollama_loaded(&v, id);
    }
    v.get("data")
        .and_then(Value::as_array)
        .and_then(|list| list.iter().find(|m| text(m, "id") == id))
        .map_or(0, |m| number(m, "loaded_context_length"))
}

/// `short` of memory: mu's own engine had to load the model with less than it was asked for.
pub(super) fn too_small(server: &LocalServer, model: &LocalModel, short: bool) -> String {
    if server.kind == LocalServerKind::Managed {
        let (id, got) = (&model.id, model.context_window);
        return if short {
            format!(
                "There wasn't enough free memory for {id}: it only fits with a window of {got} tokens, and working as lead or worker needs at least {AGENT_WINDOW}. Close other programs, or pick a smaller model."
            )
        } else {
            format!("{id} has a window of only {got} tokens on this PC, and working as lead or worker needs at least {AGENT_WINDOW}. Pick another model.")
        };
    }
    let how = match server.kind {
        LocalServerKind::Ollama => {
            "In Ollama, raise Context length in the app's settings to 32k, or start it with `OLLAMA_CONTEXT_LENGTH=32768 ollama serve` (a `num_ctx` set on the model itself wins over both). Then try again."
        }
        LocalServerKind::LmStudio => "In LM Studio, load the model with a context length of 32768. Then try again.",
        _ => "Start the server with a bigger context size (llama.cpp: `-c 32768`), then refresh the model list in Settings.",
    };
    format!(
        "{} gets a window of only {} tokens on {}. Working as lead or worker needs at least {AGENT_WINDOW}: anything beyond the window is cut off, and the answers turn into nonsense. {how}",
        model.id, model.context_window, server.name
    )
}

/// Settles the window a lead or worker really gets, and refuses one too small for agent work.
/// Ollama and LM Studio decide it when they load a model, so one that looks too small is loaded
/// first and asked again: the user may have raised the setting since. What they say is written
/// into `settings`, which is what Pi is then told.
pub async fn fit_window(settings: &mut LocalAiSettings, model: &ModelSpec) -> Result<(), String> {
    let Some((server, mut found)) = settings.resolve(model.full_id()).map(|(s, m)| (s.clone(), m)) else { return Ok(()) };
    if matches!(server.kind, LocalServerKind::Ollama | LocalServerKind::LmStudio) && !mode::forwarded(&found) {
        // Without an address the run fails anyway, and says why.
        let Ok(at) = endpoint(&server) else { return Ok(()) };
        let mut loaded = loaded_window(&at, server.kind, &found.id).await;
        if loaded == 0 && found.context_window < AGENT_WINDOW {
            // Ollama loads on a request without a prompt, LM Studio on the first answer asked for.
            let (path, body) = match server.kind {
                LocalServerKind::Ollama => ("/api/generate", json!({"model": found.id, "stream": false})),
                _ => ("/v1/chat/completions", json!({"model": found.id, "messages": [{"role": "user", "content": "hi"}], "max_tokens": 1})),
            };
            let _ = request(&at, path, Some(&body), Duration::from_secs(180)).await;
            loaded = loaded_window(&at, server.kind, &found.id).await;
        }
        if loaded > 0 {
            found.context_window = loaded;
        } else if found.context_window == 0 {
            found.context_window = ASSUMED_WINDOW;
        }
        if let Some(s) = settings.servers.iter_mut().find(|s| s.id == server.id) {
            s.models.retain(|m| m.id != found.id);
            s.models.push(found.clone());
        }
    }
    // 0: the server didn't say.
    if found.context_window == 0 || found.context_window >= AGENT_WINDOW {
        return Ok(());
    }
    Err(too_small(&server, &found, server.kind == LocalServerKind::Managed && engine::short_of_memory(&found.id)))
}

// --- One-off requests -------------------------------------------------------------------------

fn error_text(body: &str) -> String {
    let v: Value = serde_json::from_str(body).unwrap_or_default();
    let said = v.pointer("/error/message").or_else(|| v.get("error")).or_else(|| v.get("message")).and_then(Value::as_str);
    crate::secrets::redact(&said.unwrap_or(body).chars().take(300).collect::<String>()).into_owned()
}

fn chat_body(model: &LocalModel, messages: Value, max_tokens: u64) -> Value {
    let mut body = json!({"model": model.id, "messages": messages, "max_tokens": max_tokens, "temperature": 0, "stream": false});
    // Thinking off: these are small jobs.
    match model.thinking_format.as_str() {
        "qwen-chat-template" | "chat-template" => body["chat_template_kwargs"] = json!({"enable_thinking": false}),
        "qwen" => body["enable_thinking"] = json!(false),
        "openai" => body["reasoning_effort"] = json!("none"),
        _ => {}
    }
    body
}

async fn chat(server: &LocalServer, body: Value, timeout: Duration) -> Result<Value, ServerError> {
    // mu's own engine is started for it; that wait is not part of the request's time.
    let _using = match server.kind {
        LocalServerKind::Managed => Some(engine::ready(text(&body, "model")).await.map_err(ServerError::WrongAddress)?),
        _ => None,
    };
    let at = endpoint(server).map_err(ServerError::WrongAddress)?;
    let (status, text) = request(&at, "/v1/chat/completions", Some(&body), timeout).await?;
    match status {
        401 | 403 => Err(ServerError::KeyRefused),
        200..=299 => serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v.pointer("/choices/0/message").cloned())
            .ok_or(ServerError::NotAiServer),
        status => Err(ServerError::Refused(status, error_text(&text))),
    }
}

/// One answer from a local model, for small background jobs. With `json_schema` the answer is
/// held to that shape where the server can.
pub async fn chat_once(
    server: &LocalServer,
    model: &LocalModel,
    system: &str,
    user: &str,
    max_tokens: u64,
    json_schema: Option<&Value>,
    timeout: Duration,
) -> Result<String, ServerError> {
    mode::local(server, model).map_err(ServerError::WrongAddress)?;
    let messages = json!([{"role": "system", "content": system}, {"role": "user", "content": user}]);
    let mut body = chat_body(model, messages, max_tokens);
    if let Some(schema) = json_schema {
        body["response_format"] = json!({"type": "json_schema", "json_schema": {"name": "answer", "strict": true, "schema": schema}});
    }
    let message = chat(server, body, timeout).await?;
    Ok(text(&message, "content").trim().to_string())
}

/// A chat answered piece by piece, thinking off. `on` gets each piece; `false` ends it early.
pub async fn chat_stream(
    server: &LocalServer,
    model: &LocalModel,
    messages: Value,
    max_tokens: u64,
    timeout: Duration,
    mut on: impl FnMut(&str) -> bool,
) -> Result<String, ServerError> {
    mode::local(server, model).map_err(ServerError::WrongAddress)?;
    let mut body = chat_body(model, messages, max_tokens);
    body["stream"] = json!(true);
    let _using = match server.kind {
        LocalServerKind::Managed => Some(engine::ready(&model.id).await.map_err(ServerError::WrongAddress)?),
        _ => None,
    };
    let at = endpoint(server).map_err(ServerError::WrongAddress)?;
    let (mut cmd, config) = curl(&at, "/v1/chat/completions", Some(&body), timeout)?;
    // Dropped (the caller gave up) means stopped. `-N`: no buffering.
    cmd.arg("-N").kill_on_drop(true);
    let missing = |_| ServerError::WrongAddress("curl is missing on this computer".into());
    let mut child = cmd.spawn().map_err(missing)?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(config.as_bytes()).await.map_err(missing)?;
    }
    let mut lines = BufReader::new(child.stdout.take().ok_or(ServerError::NotAiServer)?).lines();
    let (mut all, mut other, mut done) = (String::new(), String::new(), false);
    while let Some(line) = lines.next_line().await.map_err(|_| ServerError::NotAiServer)? {
        let Some(data) = line.strip_prefix("data:").map(str::trim) else {
            // The error body and the status curl adds.
            other.push_str(&line);
            other.push('\n');
            continue;
        };
        if data == "[DONE]" {
            done = true;
            continue;
        }
        let v: Value = serde_json::from_str(data).unwrap_or_default();
        if let Some(piece) = v.pointer("/choices/0/delta/content").and_then(Value::as_str).filter(|p| !p.is_empty()) {
            all.push_str(piece);
            if !on(piece) {
                return Ok(all);
            }
        }
    }
    let status = child.wait().await.map_err(missing)?;
    match status.code() {
        Some(0) => {}
        Some(7) => return Err(ServerError::NotRunning),
        Some(28) => return Err(ServerError::TimedOut),
        _ => return Err(ServerError::NotAiServer),
    }
    let (said, code) = other.trim_end().rsplit_once('\n').unwrap_or(("", other.trim()));
    match code.trim().parse::<u16>() {
        Ok(200..=299) if done || !all.is_empty() => Ok(all),
        Ok(401 | 403) => Err(ServerError::KeyRefused),
        Ok(code @ 300..) => Err(ServerError::Refused(code, error_text(said))),
        _ => Err(ServerError::NotAiServer),
    }
}

#[derive(Debug, Clone, Copy)]
#[allow(dead_code)] // for the settings screen
pub struct ToolCheck {
    /// The model called the tool it was told to.
    pub tools: bool,
    /// It kept to a JSON schema; `None` when that couldn't be tried.
    pub json_schema: Option<bool>,
}

/// Asks the model to call a dummy tool, for real. The caller stores `tools` on the model.
#[allow(dead_code)] // for the settings screen
pub async fn check_tools(server: &LocalServer, model: &LocalModel) -> Result<ToolCheck, ServerError> {
    mode::local(server, model).map_err(ServerError::WrongAddress)?;
    let timeout = Duration::from_secs(180);
    let mut body = chat_body(model, json!([{"role": "user", "content": "Call the ping tool now, with the text \"ok\"."}]), 512);
    body["tools"] = json!([{"type": "function", "function": {
        "name": "ping",
        "description": "Sends a ping.",
        "parameters": {"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]},
    }}]);
    let tools = match chat(server, body, timeout).await {
        Ok(message) => message.pointer("/tool_calls/0/function/name").and_then(Value::as_str) == Some("ping"),
        // Servers refuse the request outright for a model without tool support.
        Err(ServerError::Refused(_, why)) if why.to_ascii_lowercase().contains("tool") => false,
        Err(e) => return Err(e),
    };
    let schema = json!({"type": "object", "properties": {"ok": {"type": "boolean"}}, "required": ["ok"], "additionalProperties": false});
    let json_schema = chat_once(server, model, "Answer in JSON.", "Is water wet?", 128, Some(&schema), timeout)
        .await
        .ok()
        .map(|a| serde_json::from_str::<Value>(&a).is_ok_and(|v| v.get("ok").is_some_and(Value::is_boolean)));
    Ok(ToolCheck { tools, json_schema })
}
