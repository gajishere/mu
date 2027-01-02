//! What the "Local only" setting means, decided here and nowhere else.
//!
//! In Local only, mu contacts no AI model outside this PC or the user's own network, and nothing
//! falls back to a cloud one: whatever would have asked is refused before anything is sent.
//!
//! It is about AI models only. By itself it does NOT take this PC offline: web pages, git,
//! downloads and the shell commands an agent runs still go where they go. Whatever describes the
//! setting to the user must say so. Nor can it hold back what the user installed into a CLI
//! themselves (a Pi extension, an MCP server): those run with the user's own rights.
//!
//! "Offline" (`offline`) is the switch that belongs to it: mu itself then reaches this PC and the
//! user's own AI servers only, every place of its own that would go further asks `internet` first,
//! agents get no web tools and a proxy that leads nowhere, and the permission layer refuses commands
//! that clearly need the internet. Only the user switches it, in Settings at the PC.
//!
//! What it can NOT do: mu has no firewall rights, so a program an agent starts can still get around
//! it (its own sockets, ignoring the proxy, a script that fetches). Windows PowerShell 5 and older
//! Node versions, for example, ignore the proxy. Nor does it end what was already
//! running when it was switched on. The setting's line must keep saying so.
//!
//! The one thing of mu's own it does hold back is the web search of local models, which sends words
//! to a search service: in Local only that is off until the user turns it on (`web_search`).
//!
//! The mode is read at the moment something is about to start, never from a run's copy of the
//! config, so switching also stops queued work, later workers and scheduled jobs.

use std::net::IpAddr;

use super::{AiMode, LocalAiSettings, LocalModel, LocalServer, LocalServerKind, is_private_network, url_host};
use crate::model::{ModelSpec, Provider};

#[cfg(test)]
thread_local! {
    /// The mode of one test, so a test in Local only can't refuse the tests running beside it.
    static TEST: std::cell::Cell<Option<AiMode>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
thread_local! {
    static TEST_OFFLINE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
pub struct TestMode(Option<AiMode>, bool);

#[cfg(test)]
impl TestMode {
    pub fn set(mode: AiMode) -> Self {
        Self(TEST.replace(Some(mode)), TEST_OFFLINE.replace(false))
    }

    /// Local only with Offline on.
    pub fn offline() -> Self {
        Self(TEST.replace(Some(AiMode::LocalOnly)), TEST_OFFLINE.replace(true))
    }
}

#[cfg(test)]
impl Drop for TestMode {
    fn drop(&mut self) {
        TEST.set(self.0);
        TEST_OFFLINE.set(self.1);
    }
}

pub fn current() -> AiMode {
    #[cfg(test)]
    if let Some(mode) = TEST.get() {
        return mode;
    }
    super::SETTINGS.read().unwrap_or_else(|e| e.into_inner()).mode
}

pub fn local_only() -> bool {
    current() == AiMode::LocalOnly
}

/// Whether Offline is on right now: its switch is, and Local only is chosen. Everything asks this.
pub fn offline() -> bool {
    #[cfg(test)]
    if TEST.get().is_some() {
        return local_only() && TEST_OFFLINE.get();
    }
    local_only() && super::SETTINGS.read().unwrap_or_else(|e| e.into_inner()).offline
}

/// How every Offline refusal begins.
pub const OFFLINE: &str = "Offline is on.";

/// For what would leave this PC and the user's own AI servers. `what` names it to the user. What
/// mu does by itself skips silently instead of showing this.
pub fn internet(what: &str) -> Result<(), String> {
    if !offline() {
        return Ok(());
    }
    Err(format!("{OFFLINE} {what} was not contacted."))
}

/// Whether a local model may search the web and read pages right now. Everything asks this.
pub fn web_search() -> bool {
    if offline() {
        return false;
    }
    let mode = current();
    web_search_in(mode, &super::SETTINGS.read().unwrap_or_else(|e| e.into_inner()))
}

fn web_search_in(mode: AiMode, settings: &LocalAiSettings) -> bool {
    if mode == AiMode::LocalOnly { settings.web_search_local_only } else { settings.web_search }
}

/// How every refusal below begins.
pub const ON: &str = "Local only is on.";

/// For what can only reach a provider: its CLI, or a request to it. `who` names it to the user.
pub fn cloud(who: &str) -> Result<(), String> {
    if !local_only() {
        return Ok(());
    }
    Err(format!("{ON} {who} was not contacted."))
}

/// For a model mu is about to ask. `settings` says which server a local one is on.
pub fn model(model: &ModelSpec, settings: &LocalAiSettings) -> Result<(), String> {
    if !local_only() {
        return Ok(());
    }
    if model.provider != Provider::Local {
        return cloud(&model.display_name);
    }
    match settings.resolve(model.full_id()) {
        Some((server, found)) => local(server, &found),
        None => Err(format!(
            "{ON} {} is on no server in Settings, so nothing was sent.",
            model.display_name
        )),
    }
}

/// For a model of a local server: the server must be here, and must not pass it on to a cloud.
pub fn local(server: &LocalServer, model: &LocalModel) -> Result<(), String> {
    if !local_only() {
        return Ok(());
    }
    if forwarded(model) {
        return Err(format!(
            "{ON} {} on {} runs in somebody's cloud, so nothing was sent.",
            model.id, server.name
        ));
    }
    // mu's own server listens on this PC, wherever the saved address points.
    if server.kind == LocalServerKind::Managed {
        return Ok(());
    }
    address(&server.name, &server.base_url)
}

/// The server passes this model on to somebody's cloud.
pub fn forwarded(model: &LocalModel) -> bool {
    // By name too (Ollama's tags): a model typed by hand, or not listed since mu started, carries
    // no flag.
    let id = model.id.to_ascii_lowercase();
    model.remote || id.ends_with("-cloud") || id.ends_with(":cloud")
}

/// Whether asking `model` leaves this PC and the user's network, whatever the mode is.
pub fn is_cloud(server: &LocalServer, model: &LocalModel) -> bool {
    // mu's own server listens on this PC, wherever the saved address points.
    forwarded(model) || (server.kind != LocalServerKind::Managed && !is_private_network(&server.base_url))
}

/// For an address a request is about to go to.
pub fn address(server: &str, url: &str) -> Result<(), String> {
    if !local_only() || is_private_network(url) {
        return Ok(());
    }
    Err(match url_host(url).filter(|h| h.parse::<IpAddr>().is_err()) {
        Some(name) => format!(
            "{ON} Nothing was sent to {server}: enter the IP address of {name} in Settings."
        ),
        None => format!(
            "{ON} {server} has a public internet address, so nothing was sent."
        ),
    })
}

#[cfg(test)]
mod tests;
