//! Local AI models: servers on this PC or this network that speak the OpenAI API (mu's own
//! llama.cpp, Ollama, LM Studio, vLLM). Their models run through Pi, whichever engine is chosen,
//! and are named `local/<server id>/<the model's id as the server calls it>`.

pub mod engine;
pub mod mode;
mod server;
pub mod web;

pub use server::*;

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{LazyLock, OnceLock, RwLock};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::MuConfig;
use crate::model::{ModelSpec, Provider, split_local_id};

/// The window assumed for a model that doesn't say.
pub const DEFAULT_WINDOW: u64 = 32_768;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AiMode {
    #[default]
    Cloud,
    Hybrid,
    LocalOnly,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LocalServerKind {
    /// A llama.cpp server mu starts itself.
    Managed,
    LlamaCpp,
    Ollama,
    LmStudio,
    Vllm,
    #[default]
    OpenAiCompatible,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalModel {
    /// The id as the server calls it; may contain slashes and colons.
    pub id: String,
    pub name: String,
    /// 0 = unknown.
    pub context_window: u64,
    pub max_tokens: u64,
    /// `None` = not tested.
    pub tools: Option<bool>,
    pub vision: bool,
    pub reasoning: bool,
    /// How thinking is switched, as Pi's `compat.thinkingFormat` names it; empty = it can't be.
    pub thinking_format: String,
    /// Registered by hand.
    pub manual: bool,
    /// The server forwards it to somebody's cloud.
    pub remote: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalServer {
    /// Unique short name used in model ids: letters, numbers and `-`.
    pub id: String,
    pub name: String,
    pub kind: LocalServerKind,
    pub base_url: String,
    /// The key itself is in `local-ai-keys.json`, encrypted.
    pub has_key: bool,
    pub enabled: bool,
    pub models: Vec<LocalModel>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalAiSettings {
    /// What it means, and where it is enforced: `mode.rs`.
    pub mode: AiMode,
    pub servers: Vec<LocalServer>,
    /// mu's own engine.
    pub engine: crate::local_runtime::RuntimeSettings,
    /// Local models may search the web outside Local only. Ask `mode::web_search`, not this.
    pub web_search: bool,
    /// The same in Local only, where it is off until the user turns it on.
    pub web_search_local_only: bool,
    /// No internet for mu and its agents; counts in Local only. Ask `mode::offline`, not this.
    pub offline: bool,
}

impl Default for LocalAiSettings {
    fn default() -> Self {
        Self { mode: AiMode::default(), servers: Vec::new(), engine: Default::default(), web_search: true, web_search_local_only: false, offline: false }
    }
}

impl LocalServer {
    pub fn shown_name(&self) -> &str {
        if self.name.is_empty() { &self.id } else { &self.name }
    }
}

impl LocalAiSettings {
    pub fn server(&self, id: &str) -> Option<&LocalServer> {
        self.servers.iter().find(|s| s.id == id)
    }

    /// Lists mu's own server while its engine is on, and only then. Its models are not stored:
    /// the engine tells them (`engine::publish_models`).
    pub fn sync_managed(&mut self) {
        self.servers.retain(|s| s.kind != LocalServerKind::Managed);
        // ponytail: a server of the user's already called `mu` keeps the id, and ours stays out.
        if self.engine.enabled && self.server(engine::MANAGED_ID).is_none() {
            self.servers.push(LocalServer {
                id: engine::MANAGED_ID.into(),
                name: "This PC".into(),
                kind: LocalServerKind::Managed,
                enabled: true,
                ..Default::default()
            });
        }
    }

    /// The server and model a `local/…` id names. A model the server was never asked about is
    /// answered with defaults: the id may have been typed by hand.
    pub fn resolve(&self, full_id: &str) -> Option<(&LocalServer, LocalModel)> {
        let (server_id, model_id) = split_local_id(full_id)?;
        let server = self.server(server_id)?;
        let model = models_of(server)
            .into_iter()
            .find(|m| m.id == model_id)
            .unwrap_or_else(|| LocalModel { id: model_id.to_string(), ..Default::default() });
        Some((server, model))
    }
}

/// A server id from a name: `My Ollama` → `my-ollama`, numbered until it is not in `taken`.
#[allow(dead_code)] // for the settings screen
pub fn slug(name: &str, taken: &[LocalServer]) -> String {
    let words: Vec<String> = name
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect();
    let base = if words.is_empty() { "server".into() } else { words.join("-") };
    let mut id = base.clone();
    let mut n = 2;
    while taken.iter().any(|s| s.id == id) {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

// --- What is known right now -----------------------------------------------------------------

/// The saved settings, for code that has no config at hand (a model's window, the catalog).
static SETTINGS: LazyLock<RwLock<LocalAiSettings>> = LazyLock::new(Default::default);
/// Server id -> what it offered when last asked. Kept only while mu runs.
static FOUND: LazyLock<RwLock<HashMap<String, Vec<LocalModel>>>> = LazyLock::new(Default::default);

/// Called whenever the config is loaded or saved.
pub fn publish(settings: &LocalAiSettings) {
    let mut settings = settings.clone();
    // A hand-made list of servers must not leave mu's own out, or keep it while it is off.
    if settings.engine.enabled || settings.servers.iter().any(|s| s.kind == LocalServerKind::Managed) {
        settings.sync_managed();
    }
    *SETTINGS.write().unwrap_or_else(|e| e.into_inner()) = settings;
}

pub fn snapshot() -> LocalAiSettings {
    SETTINGS.read().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn set_found(server_id: &str, models: Vec<LocalModel>) {
    FOUND.write().unwrap_or_else(|e| e.into_inner()).insert(server_id.to_string(), models);
}

/// The configured models of a server, then what it offered beyond those.
pub fn models_of(server: &LocalServer) -> Vec<LocalModel> {
    let mut models = server.models.clone();
    if let Some(found) = FOUND.read().unwrap_or_else(|e| e.into_inner()).get(&server.id) {
        models.extend(found.iter().filter(|f| !server.models.iter().any(|m| m.id == f.id)).cloned());
    }
    models
}

/// The picker's rows for the enabled servers. A model that another of them has too is followed
/// by the name of its server, unless that is mu's own.
pub fn catalog_models(settings: &LocalAiSettings) -> Vec<ModelSpec> {
    let name_of = |m: &LocalModel| if m.name.is_empty() { m.id.clone() } else { m.name.clone() };
    // `Qwen3.5 0.8B` here and `qwen3.5:0.8b` in Ollama are the same model.
    let plain = |name: &str| name.trim_end_matches(":latest").chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase();
    let mut servers: Vec<_> = settings.servers.iter().filter(|s| s.enabled).map(|s| (s, models_of(s))).collect();
    // mu's own first.
    servers.sort_by_key(|(s, _)| s.kind != LocalServerKind::Managed);
    let mut owners: HashMap<String, HashSet<&str>> = HashMap::new();
    for (server, models) in &servers {
        for model in models {
            owners.entry(plain(&name_of(model))).or_default().insert(&server.id);
        }
    }
    let mut out = Vec::new();
    for (server, models) in &servers {
        for model in models {
            let id = crate::model::local_id(&server.id, &model.id);
            let mut name = name_of(model);
            if server.kind != LocalServerKind::Managed && owners[&plain(&name)].len() > 1 {
                name = format!("{name} ({})", server.shown_name());
            }
            out.push(ModelSpec { display_name: name, cli_model_id: id.clone(), pi_model_id: id, provider: Provider::Local });
        }
    }
    out
}

pub fn context_window(full_id: &str) -> u64 {
    snapshot().resolve(full_id).map(|(_, m)| m.context_window).filter(|w| *w > 0).unwrap_or(DEFAULT_WINDOW)
}

// --- Addresses and keys ------------------------------------------------------------------------

/// `http://host:port[/path]` without a trailing slash or `/v1`, or why the address can't be used.
pub fn base_url(raw: &str) -> Result<String, String> {
    let url = raw.trim();
    if url.is_empty() || url.contains(['\\', '?', '#']) || url.chars().any(|c| c.is_whitespace() || c.is_control() || c == '"') {
        return Err("Use an address like http://127.0.0.1:8080".into());
    }
    let (scheme, rest) = url.split_once("://").ok_or("The address must start with http:// or https://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err("The address must start with http:// or https://".into());
    }
    let (authority, path) = rest.split_once('/').map_or((rest, ""), |(a, p)| (a, p));
    if authority.contains('@') {
        return Err("Leave user names and passwords out of the address. Use the key box".into());
    }
    if host(authority).is_none() {
        return Err("Use an address like http://127.0.0.1:8080".into());
    }
    let mut path = path.trim_end_matches('/');
    if path == "v1" {
        path = "";
    } else if let Some(before) = path.strip_suffix("/v1") {
        path = before;
    }
    let slash = if path.is_empty() { "" } else { "/" };
    Ok(format!("{scheme}://{authority}{slash}{path}"))
}

/// The host of `host[:port]`, without IPv6 brackets.
fn host(authority: &str) -> Option<&str> {
    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        host.parse::<std::net::Ipv6Addr>().ok()?;
        (host, if after.is_empty() { None } else { Some(after.strip_prefix(':')?) })
    } else {
        let (host, port) = authority.split_once(':').map_or((authority, None), |(h, p)| (h, Some(p)));
        if !host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_')) {
            return None;
        }
        (host, port)
    };
    let port_ok = port.is_none_or(|p| p.parse::<u16>().is_ok_and(|p| p > 0));
    (!host.is_empty() && !host.starts_with('-') && port_ok).then_some(host)
}

fn url_host(url: &str) -> Option<&str> {
    let rest = url.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    // `127.0.0.1@evil.com` is evil.com.
    host(authority.rsplit('@').next()?)
}

/// This computer. Only `localhost` and written-out loopback addresses count.
pub fn is_loopback(url: &str) -> bool {
    url_host(url).is_some_and(|h| h.eq_ignore_ascii_case("localhost") || h.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback()))
}

/// This computer or an address that can't be reached from the internet.
pub fn is_private_network(url: &str) -> bool {
    is_loopback(url)
        || url_host(url).and_then(|h| h.parse::<IpAddr>().ok()).is_some_and(|ip| match ip {
            IpAddr::V4(v4) => v4.is_private() || v4.is_link_local(),
            IpAddr::V6(v6) => v6.is_unique_local() || v6.is_unicast_link_local(),
        })
}

/// A key must never cross the internet unencrypted.
fn check_key_transport(url: &str, has_key: bool) -> Result<(), String> {
    if has_key && url.starts_with("http://") && !is_private_network(url) {
        return Err("A key can only be sent over https, or over http to this PC or your own network".into());
    }
    Ok(())
}

fn keys_path() -> PathBuf {
    MuConfig::config_dir().join("local-ai-keys.json")
}

fn sealed_keys() -> HashMap<String, String> {
    std::fs::read(keys_path()).ok().and_then(|raw| serde_json::from_slice(&raw).ok()).unwrap_or_default()
}

/// The saved key of a server.
pub fn key(server_id: &str) -> Option<String> {
    let key = crate::secrets::unprotect(sealed_keys().get(server_id)?)?;
    crate::secrets::also_hide(&key);
    Some(key)
}

/// Saves a server's key, or forgets it with `None` or an empty one.
#[allow(dead_code)] // for the settings screen
pub fn set_key(server_id: &str, key: Option<&str>) -> Result<(), String> {
    let mut keys = sealed_keys();
    match key.map(str::trim).filter(|k| !k.is_empty()) {
        Some(key) => {
            if key.chars().any(char::is_control) {
                return Err("That key has a character no server accepts".into());
            }
            let sealed = crate::secrets::protect(key).ok_or("This computer could not encrypt the key, so it was not kept")?;
            crate::secrets::also_hide(key);
            keys.insert(server_id.to_string(), sealed);
        }
        None => {
            keys.remove(server_id);
        }
    }
    let raw = serde_json::to_vec_pretty(&keys).map_err(|e| e.to_string())?;
    let _ = std::fs::create_dir_all(MuConfig::config_dir());
    crate::storage::atomic_write(&keys_path(), raw).map_err(|e| format!("The key could not be saved: {e}"))
}

/// Where to talk to a server: the address without `/v1`, and the key.
#[derive(Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub url: String,
    pub key: Option<String>,
}

/// Wired up by whatever runs mu's own server: its address and key.
pub type ManagedEndpoint = fn(&LocalServer) -> Result<(String, Option<String>), String>;
pub static MANAGED_ENDPOINT: OnceLock<ManagedEndpoint> = OnceLock::new();

pub fn endpoint(server: &LocalServer) -> Result<Endpoint, String> {
    let (url, key) = if server.kind == LocalServerKind::Managed {
        MANAGED_ENDPOINT.get().ok_or("Local AI isn't running")?(server)?
    } else if server.has_key {
        let key = key(&server.id).ok_or_else(|| format!("The key for {} could not be read. Enter it again in Settings", server.name))?;
        (server.base_url.clone(), Some(key))
    } else {
        (server.base_url.clone(), None)
    };
    let url = base_url(&url)?;
    check_key_transport(&url, key.is_some())?;
    Ok(Endpoint { url, key })
}

// --- Pi ------------------------------------------------------------------------------------

/// The provider name Pi knows a server by.
pub fn pi_provider_id(server_id: &str) -> String {
    format!("mu-local-{server_id}")
}

fn pi_model(server: &LocalServer, model: &LocalModel) -> Value {
    let window = if model.context_window > 0 { model.context_window } else { DEFAULT_WINDOW };
    let max = if model.max_tokens > 0 { model.max_tokens } else { (window / 4).min(8192) };
    let effort = model.thinking_format == "openai";
    let mut compat = json!({
        "supportsDeveloperRole": false,
        "supportsReasoningEffort": effort,
        "supportsStore": false,
        "maxTokensField": "max_tokens",
    });
    if !model.thinking_format.is_empty() {
        compat["thinkingFormat"] = json!(model.thinking_format);
    }
    let mut out = json!({
        "id": model.id,
        "name": if model.name.is_empty() { &model.id } else { &model.name },
        "reasoning": model.reasoning,
        "input": if model.vision { json!(["text", "image"]) } else { json!(["text"]) },
        "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0},
        "contextWindow": window,
        "maxTokens": max,
        "compat": compat,
    });
    // Ollama knows no effort above "high".
    if effort && server.kind == LocalServerKind::Ollama {
        out["thinkingLevelMap"] = json!({"minimal": "low", "xhigh": "high", "max": "high"});
    }
    out
}

/// The variables a Pi process needs to run `model` (see `assets/mu-local-provider.ts`): every
/// enabled server as a provider, each key in a variable of its own. The extension takes them out
/// of the environment before the model can start a command.
pub fn pi_env(settings: &LocalAiSettings, model: &ModelSpec) -> Result<Vec<(String, String)>, String> {
    let (wanted, asked) = settings.resolve(model.full_id()).ok_or_else(|| {
        if split_local_id(model.full_id()).is_some_and(|(server, _)| server == engine::MANAGED_ID) && !settings.engine.enabled {
            return "Local AI on this PC is switched off in Settings. Turn it on, or pick another model".into();
        }
        format!("The local model {} belongs to no server in Settings. Pick another model", model.display_name)
    })?;
    if !wanted.enabled {
        return Err(format!("The local server {} is switched off in Settings", wanted.name));
    }
    mode::local(wanted, &asked)?;
    let mut env = Vec::new();
    let mut providers = Vec::new();
    let mut direct = Vec::new();
    for server in settings.servers.iter().filter(|s| s.enabled) {
        // In Local only, Pi is not even told about a model it may not ask.
        let mut models = models_of(server);
        let listed = models.len();
        models.retain(|m| mode::local(server, m).is_ok());
        if models.is_empty() && listed > 0 && server.id != wanted.id {
            continue;
        }
        let endpoint = match endpoint(server) {
            Ok(e) => e,
            Err(why) if server.id == wanted.id => return Err(why),
            Err(_) => continue,
        };
        direct.extend(url_host(&endpoint.url).map(str::to_string));
        if server.id == wanted.id && !models.iter().any(|m| m.id == asked.id) {
            models.push(asked.clone());
        }
        let key_env = endpoint.key.map(|key| {
            let name = format!("MU_LOCAL_KEY_{}", env.len());
            env.push((name.clone(), key));
            name
        });
        providers.push(json!({
            "id": pi_provider_id(&server.id),
            "name": server.name,
            "baseUrl": format!("{}/v1", endpoint.url),
            "keyEnv": key_env,
            "models": models.iter().map(|m| pi_model(server, m)).collect::<Vec<_>>(),
        }));
    }
    env.push(("MU_LOCAL_PROVIDERS".into(), json!(providers).to_string()));
    // Part of a warm process's key, so one started with the tools is not reused without them.
    if mode::web_search() {
        env.push(("MU_LOCAL_WEB".into(), "1".into()));
    }
    // In Local only, Pi fetches nothing: no catalogs, update checks, packages, `rg` or `fd`.
    // Otherwise it may fetch what it needs to work, and only skips looking for a newer Pi.
    let quiet = if mode::local_only() { "PI_OFFLINE" } else { "PI_SKIP_VERSION_CHECK" };
    env.push((quiet.into(), "1".into()));
    // A proxy set on this PC must not carry a local request outside.
    if mode::offline() {
        direct.retain(|h| is_private_network(&format!("http://{}", bracketed(h))));
        env.extend(offline_env(&direct));
    } else if mode::local_only() {
        direct.extend(std::env::var("NO_PROXY").ok());
        env.push(("NO_PROXY".into(), direct.join(",")));
    }
    Ok(env)
}

/// A proxy that answers nobody: the discard port of this PC.
pub const DEAD_PROXY: &str = "http://127.0.0.1:9";

fn bracketed(host: &str) -> String {
    if host.contains(':') { format!("[{host}]") } else { host.to_string() }
}

/// What a program an agent starts gets while Offline is on, so ordinary tools fail quickly: every
/// request goes to a dead proxy, except to this PC and the user's own AI servers (`own`).
pub fn offline_env(own: &[String]) -> Vec<(String, String)> {
    let mut direct = vec!["localhost".to_string(), "127.0.0.1".into(), "::1".into()];
    for host in own {
        if !direct.contains(host) {
            direct.push(host.clone());
        }
    }
    // Node's `fetch` only matches an IPv6 host in brackets; its `http` and other tools only without.
    let six: Vec<String> = direct.iter().filter(|h| h.contains(':')).map(|h| bracketed(h)).collect();
    direct.extend(six);
    let direct = direct.join(",");
    // Node ignores the proxy variables below without this.
    let mut env = vec![("MU_OFFLINE".to_string(), "1".to_string()), ("NODE_USE_ENV_PROXY".into(), "1".into())];
    // Both spellings: tools differ, and only Windows reads them as one.
    for name in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
        env.push((name.into(), DEAD_PROXY.into()));
        env.push((name.to_ascii_lowercase(), DEAD_PROXY.into()));
    }
    env.push(("NO_PROXY".into(), direct.clone()));
    env.push(("no_proxy".into(), direct));
    env
}

/// The hosts of the user's AI servers on this PC or their own network.
pub fn own_hosts(settings: &LocalAiSettings) -> Vec<String> {
    settings.servers.iter().filter(|s| s.enabled && is_private_network(&s.base_url)).filter_map(|s| url_host(&s.base_url).map(str::to_string)).collect()
}

/// A run's error in plain words, when it is one a local server causes.
pub fn explain_error(raw: &str, server: &str, url: &str, model: &str, window: u64) -> String {
    let low = raw.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| low.contains(w));
    if has(&["econnrefused", "fetch failed", "connection error", "enotfound", "ehostunreach", "econnreset", "socket hang up", "other side closed"]) {
        format!("Can't reach the local server {server} at {url}. Check that it is running, then try again.")
    } else if has(&["exceeds the available context", "context size", "context length", "context_length", "maximum context", "too many tokens", "prompt is too long"]) {
        format!("This conversation no longer fits in {model}'s context window ({window} tokens). Start a new session, or pick a model with a bigger window.")
    } else if has(&["model"]) && has(&["not found", "does not exist", "no such model", "not loaded"]) {
        format!("The local server {server} has no model called {model}. Refresh the model list, or pick another model.")
    } else if has(&["401", "invalid api key", "unauthorized"]) {
        format!("The local server {server} refused the key. Enter it again in Settings.")
    } else {
        raw.to_string()
    }
}

#[cfg(test)]
mod live;
#[cfg(test)]
mod tests;
