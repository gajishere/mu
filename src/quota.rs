use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::backend::{build_cli_command, gemini, kill_process_tree};
use crate::config::MuConfig;
use crate::model::Provider;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct QuotaWindow {
    /// Percentage of the quota window consumed (0.0 ..= 100.0).
    pub used_pct: f32,
    /// Optional Unix timestamp (seconds) when this quota window resets.
    #[serde(default)]
    pub resets_at_unix: Option<i64>,
}

impl QuotaWindow {
    /// True once the window's reset time has passed: the stored percentage describes a window
    /// that no longer exists, so it must not be shown as current usage.
    pub fn is_expired_at(&self, now_unix: i64) -> bool {
        self.resets_at_unix.is_some_and(|ts| ts > 0 && ts <= now_unix)
    }

    /// This window, unless its reset time has passed.
    pub fn unexpired(&self) -> Option<&QuotaWindow> {
        (!self.is_expired_at(chrono::Utc::now().timestamp())).then_some(self)
    }

    /// When the allowance runs out if it keeps being used as fast as so far in this window, as a
    /// Unix time. `None` when it lasts until the reset, or when it is too early to tell.
    pub fn runs_out_at(&self, window_secs: i64, now_unix: i64) -> Option<i64> {
        let reset = self.resets_at_unix?;
        let gone = window_secs - (reset - now_unix);
        // A tenth of the window has to be over: one big task right after a reset says nothing.
        if reset <= now_unix || gone < window_secs / 10 || self.used_pct < 10. || self.used_pct >= 100. {
            return None;
        }
        let left = (gone as f64 * (100. - self.used_pct as f64) / self.used_pct as f64) as i64;
        // Running out just before the reset is not worth a warning.
        (now_unix + left < reset - window_secs / 20).then_some(now_unix + left)
    }

    pub fn reset_countdown(&self) -> Option<String> {
        let ts = self.resets_at_unix?;
        if ts <= 0 {
            return None;
        }
        let now = chrono::Utc::now().timestamp();
        let diff = ts - now;
        if diff <= 0 {
            return Some("now".into());
        }
        let mins = diff / 60;
        let hours = mins / 60;
        let days = hours / 24;
        if days > 0 {
            let rem_h = hours % 24;
            if rem_h > 0 {
                Some(format!("{days}d {rem_h}h"))
            } else {
                Some(format!("{days}d"))
            }
        } else if hours > 0 {
            let rem_m = mins % 60;
            if rem_m > 0 {
                Some(format!("{hours}h {rem_m}m"))
            } else {
                Some(format!("{hours}h"))
            }
        } else {
            Some(format!("{}m", mins.max(1)))
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ProviderQuota {
    #[serde(default)]
    pub five_hour: Option<QuotaWindow>,
    #[serde(default)]
    pub weekly: Option<QuotaWindow>,
    /// Grok (some plans) and OpenCode Go count by the month.
    #[serde(default)]
    pub monthly: Option<QuotaWindow>,
    #[serde(default)]
    pub plan_label: Option<String>,
    #[serde(default)]
    pub updated_at_unix: i64,
}

/// The single list of metered providers in display order, shared by the desktop usage card,
/// pace alerts, and the phone's `quotas.list` snapshot field.
pub const METERED_PROVIDERS: &[(Provider, &str)] = &[
    (Provider::Anthropic, "Claude"),
    (Provider::OpenAI, "Codex"),
    (Provider::Google, "Gemini"),
    (Provider::XAi, "Grok"),
    (Provider::OpenCode, "OpenCode"),
];

pub const GEMINI_ULTRA_NOTE: &str =
    "Google AI Ultra via Pi: separate monthly allowance (no meter yet)";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderQuotas {
    pub anthropic: Option<ProviderQuota>,
    pub openai: Option<ProviderQuota>,
    pub google: Option<ProviderQuota>,
    pub xai: Option<ProviderQuota>,
    pub opencode: Option<ProviderQuota>,
}

/// A limit that, at the current pace, is used up before it resets.
#[derive(Debug, Clone, PartialEq)]
pub struct PaceAlert {
    /// "5-hour", "weekly" or "monthly".
    pub limit: &'static str,
    pub runs_out: String,
    pub resets: String,
}

/// "14:00" today, "Thu 14:00" this week, "9 Jan" later.
pub fn clock_label(at: chrono::DateTime<chrono::Local>, now: chrono::DateTime<chrono::Local>) -> String {
    let days = (at.date_naive() - now.date_naive()).num_days();
    at.format(match days {
        0 => "%H:%M",
        1..=6 => "%a %H:%M",
        _ => "%-d %b",
    })
    .to_string()
}

/// The alert's one line when closed: what is about to run out.
pub fn pace_headline(alerts: &[(&str, PaceAlert)]) -> String {
    match alerts {
        // Only the day in "Sat 03:12": the row is narrow and the time is one click away.
        [(name, a)] => match a.runs_out.split_once(' ').filter(|(_, time)| time.contains(':')) {
            Some((day, _)) => format!("{name} may run out {day}"),
            None => format!("{name} may run out {}{}", if a.runs_out.contains(':') { "at " } else { "" }, a.runs_out),
        },
        [(a, _), (b, _)] => format!("{a} and {b} may run out early"),
        _ => format!("{} limits may run out early", alerts.len()),
    }
}

/// Whether an agent's error says the plan's allowance is used up. A short "too many requests" or an
/// empty credit balance is something else.
pub fn is_usage_limit(message: &str) -> bool {
    let m = message.to_ascii_lowercase();
    (m.contains("usage limit") || (m.contains("limit") && ["hit your", "limit reached", "reached your"].iter().any(|w| m.contains(w))))
        && !["credit balance", "context", "spend"].iter().any(|w| m.contains(w))
}

/// The time in "resets 3am", "resets 3:30pm" or "try again at 3:14 PM": the next time the clock
/// shows it. `None` when the message names a date or no time at all.
fn reset_in_message(message: &str, now: chrono::DateTime<chrono::Local>) -> Option<i64> {
    let m = message.to_ascii_lowercase();
    let rest = ["resets at ", "resets ", "try again at "].iter().find_map(|w| m.split_once(w).map(|(_, r)| r))?;
    let end = rest.find(['a', 'p']).filter(|i| rest[i + 1..].starts_with('m'))?;
    let (h, min) = rest[..end].trim().split_once(':').unwrap_or((rest[..end].trim(), "0"));
    let (h, min): (u32, u32) = (h.parse().ok().filter(|h| (1..=12).contains(h))?, min.parse().ok()?);
    let time = chrono::NaiveTime::from_hms_opt(h % 12 + if rest[end..].starts_with('p') { 12 } else { 0 }, min, 0)?;
    let day = now.date_naive() + chrono::Days::new(u64::from(time <= now.time()));
    Some(day.and_time(time).and_local_timezone(chrono::Local).earliest()?.timestamp())
}

/// When work can go on after this usage-limit message: the time it names, else the last reset
/// among the provider's used-up limits.
pub fn limit_resets_at(message: &str, quota: Option<&ProviderQuota>, now: chrono::DateTime<chrono::Local>) -> Option<i64> {
    reset_in_message(message, now).or_else(|| {
        let q = quota?;
        [&q.five_hour, &q.weekly, &q.monthly]
            .into_iter()
            .flatten()
            .filter(|w| w.used_pct >= 98.)
            .filter_map(|w| w.resets_at_unix)
            .filter(|at| *at > now.timestamp())
            .max()
    })
}

impl ProviderQuota {
    /// The limit that runs out first, if one does before its reset.
    pub fn pace_alert(&self, now: chrono::DateTime<chrono::Local>) -> Option<PaceAlert> {
        const HOUR: i64 = 3600;
        let now_unix = now.timestamp();
        // The percentage belongs to the moment it was read, which can be a while ago.
        let read_at = if self.updated_at_unix > 0 { self.updated_at_unix.min(now_unix) } else { now_unix };
        let (at, limit, reset) = [
            (self.five_hour.as_ref(), 5 * HOUR, "5-hour"),
            (self.weekly.as_ref(), 7 * 24 * HOUR, "weekly"),
            (self.monthly.as_ref(), 30 * 24 * HOUR, "monthly"),
        ]
        .into_iter()
        .filter_map(|(w, secs, name)| {
            let w = w?.unexpired()?;
            Some((w.runs_out_at(secs, read_at)?, name, w.resets_at_unix?))
        })
        .filter(|(at, ..)| *at > now_unix)
        .min()?;
        let label = |unix| Some(clock_label(chrono::DateTime::from_timestamp(unix, 0)?.with_timezone(&chrono::Local), now));
        Some(PaceAlert { limit, runs_out: label(at)?, resets: label(reset)? })
    }
}

impl ProviderQuotas {
    pub fn cache_path() -> PathBuf {
        MuConfig::config_dir().join("provider_quotas.json")
    }

    pub fn load() -> Self {
        let path = Self::cache_path();
        if let Ok(raw) = std::fs::read_to_string(path) {
            if let Ok(parsed) = serde_json::from_str::<Self>(&raw) {
                return parsed;
            }
        }
        Self::default()
    }

    pub fn save(&self) {
        if let Ok(raw) = serde_json::to_string_pretty(self) {
            let _ = crate::storage::atomic_write(&Self::cache_path(), raw);
        }
    }

    pub fn get(&self, provider: Provider) -> Option<&ProviderQuota> {
        match provider {
            Provider::Anthropic => self.anthropic.as_ref(),
            Provider::OpenAI => self.openai.as_ref(),
            Provider::Google => self.google.as_ref(),
            Provider::XAi => self.xai.as_ref(),
            Provider::OpenCode => self.opencode.as_ref(),
            // The user's own hardware has no plan to run out of.
            Provider::Local => None,
        }
    }

    /// Whether `provider` should appear in usage views (desktop card and phone `quotas.list`).
    /// Grok only shows when its plan has a meter; OpenCode only while a window is unexpired.
    pub fn is_visible_in_usage(&self, provider: Provider) -> bool {
        let q = self.get(provider);
        match provider {
            Provider::XAi => q.is_some_and(|q| q.weekly.is_some() || q.monthly.is_some()),
            Provider::OpenCode => q.is_some_and(|q| {
                q.five_hour.as_ref().and_then(QuotaWindow::unexpired).is_some()
                    || q.weekly.as_ref().and_then(QuotaWindow::unexpired).is_some()
                    || q.monthly.as_ref().and_then(QuotaWindow::unexpired).is_some()
            }),
            _ => true,
        }
    }

    /// Takes a provider's news without forgetting its plan (Claude's limit events name none),
    /// or, when the news is only the plan (no limits, no time), its limits.
    pub fn set(&mut self, provider: Provider, mut quota: ProviderQuota) {
        if let Some(old) = self.get(provider) {
            if quota.updated_at_unix == 0 && quota.five_hour.is_none() && quota.weekly.is_none() && quota.monthly.is_none() {
                quota = ProviderQuota { plan_label: quota.plan_label, ..old.clone() };
            }
            quota.plan_label = quota.plan_label.or_else(|| old.plan_label.clone());
        }
        match provider {
            Provider::Anthropic => self.anthropic = Some(quota),
            Provider::OpenAI => self.openai = Some(quota),
            Provider::Google => self.google = Some(quota),
            Provider::XAi => self.xai = Some(quota),
            Provider::OpenCode => self.opencode = Some(quota),
            Provider::Local => {}
        }
    }
}

/// "max" + "max_5x" from `claude auth status` as "Max 5x". Only these two fields are read: the
/// same output names the user's email and organisation, which stay unread.
fn parse_claude_plan(stdout: &str) -> Option<String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Status {
        subscription_type: Option<String>,
        plan_tier: Option<String>,
    }
    let status: Status = serde_json::from_str(stdout.trim()).ok()?;
    let plan = status.subscription_type.filter(|s| !s.is_empty())?;
    let size = status.plan_tier.as_deref().and_then(|t| t.strip_prefix(plan.as_str())?.strip_prefix('_'));
    let mut label = plan.clone();
    if let Some(first) = label.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    Some(match size {
        Some(size) => format!("{label} {size}"),
        None => label,
    })
}

/// Claude's plan, from `claude auth status` (zero tokens spent). A quota with only the plan.
async fn fetch_claude_plan(claude_bin: &str) -> Option<ProviderQuota> {
    async fn says(bin: &str, args: &[&str]) -> Option<String> {
        let mut cmd = build_cli_command(bin);
        cmd.args(args).stdin(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
        let out = tokio::time::timeout(Duration::from_secs(8), cmd.output()).await.ok()?.ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    }
    let bin = claude_bin.trim();
    // An older Claude Code would take `auth status` for a prompt.
    if bin.is_empty() || !says(bin, &["auth", "--help"]).await?.contains("Show authentication status") {
        return None;
    }
    let plan_label = Some(parse_claude_plan(&says(bin, &["auth", "status"]).await?)?);
    Some(ProviderQuota { plan_label, ..Default::default() })
}

/// A plan hardly ever changes: ask once per start, then once a day.
fn claude_plan_is_due() -> bool {
    static ASKED: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    let mut asked = ASKED.lock().unwrap_or_else(|e| e.into_inner());
    let due = asked.is_none_or(|t| t.elapsed() >= Duration::from_secs(24 * 3600));
    if due {
        *asked = Some(std::time::Instant::now());
    }
    due
}

/// Parses `agy usage` TSV output for Gemini Models 5-hour and weekly quota windows.
pub fn parse_agy_usage_output(stdout: &str) -> Option<ProviderQuota> {
    let mut five_hour: Option<QuotaWindow> = None;
    let mut weekly: Option<QuotaWindow> = None;

    for line in stdout.lines() {
        let cols: Vec<&str> = line.split('\t').map(|s| s.trim()).collect();
        if cols.len() < 3 {
            continue;
        }
        let group = cols[0].to_ascii_lowercase();
        if !group.contains("gemini") {
            continue;
        }
        let label = cols[1].to_ascii_lowercase();
        let pct_raw = cols[2].trim_end_matches('%').trim();
        let Ok(val) = pct_raw.parse::<f32>() else {
            continue;
        };
        let used_pct = if label.contains("remaining") {
            (100.0 - val).clamp(0.0, 100.0)
        } else {
            val.clamp(0.0, 100.0)
        };
        let resets_at_unix = cols
            .get(3)
            .and_then(|ts| chrono::DateTime::parse_from_rfc3339(ts).ok())
            .map(|dt| dt.timestamp())
            .filter(|&ts| ts > 86_400);

        let win = QuotaWindow {
            used_pct,
            resets_at_unix,
        };
        if label.contains("five hour") || label.contains("5 hour") || label.contains("5h") {
            five_hour = Some(win);
        } else if label.contains("weekly") || label.contains("7 day") || label.contains("seven day")
        {
            weekly = Some(win);
        }
    }

    if five_hour.is_none() && weekly.is_none() {
        return None;
    }

    Some(ProviderQuota {
        five_hour,
        weekly,
        monthly: None,
        plan_label: None,
        updated_at_unix: chrono::Utc::now().timestamp(),
    })
}

/// Parses Codex `app-server` `account/rateLimits/read` JSON-RPC result into 5-hour + weekly quotas.
pub fn parse_codex_rate_limits(val: &Value) -> Option<ProviderQuota> {
    let rl = val
        .pointer("/result/rateLimits")
        .or_else(|| val.get("rateLimits"))?;

    let parse_win = |ptr: &str| -> Option<QuotaWindow> {
        let w = rl.pointer(ptr)?;
        let used_pct = w.get("usedPercent")?.as_f64()? as f32;
        let resets_at_unix = w.get("resetsAt").and_then(|v| v.as_i64()).filter(|&t| t > 0);
        Some(QuotaWindow {
            used_pct: used_pct.clamp(0.0, 100.0),
            resets_at_unix,
        })
    };

    let five_hour = parse_win("/primary");
    let weekly = parse_win("/secondary");
    if five_hour.is_none() && weekly.is_none() {
        return None;
    }

    let plan_label = rl
        .get("planType")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(String::from);

    Some(ProviderQuota {
        five_hour,
        weekly,
        monthly: None,
        plan_label,
        updated_at_unix: chrono::Utc::now().timestamp(),
    })
}

/// Parses official `claude` CLI `rate_limit_event` stream-json objects into 5-hour + weekly quotas.
pub fn parse_claude_rate_limit_event(val: &Value) -> Option<ProviderQuota> {
    if val.get("type").and_then(|v| v.as_str()) != Some("rate_limit_event") {
        return None;
    }
    let info = val.get("rate_limit_info")?;

    let parse_unified = |key: &str| -> Option<QuotaWindow> {
        let w = info.pointer(&format!("/unifiedWindows/{key}"))?;
        let util = w.get("utilization")?.as_f64()? as f32;
        let used_pct = if util <= 1.0 { util * 100.0 } else { util };
        let resets_at_unix = w.get("resetsAt").and_then(|v| v.as_i64()).filter(|&t| t > 0);
        Some(QuotaWindow {
            used_pct: used_pct.clamp(0.0, 100.0),
            resets_at_unix,
        })
    };

    let mut five_hour = parse_unified("five_hour");
    let mut weekly = parse_unified("seven_day");

    // Fallback when only top-level `rateLimitType` + `utilization` are emitted
    if five_hour.is_none() && weekly.is_none() {
        if let Some(util) = info.get("utilization").and_then(|v| v.as_f64()) {
            let u = util as f32;
            let used_pct = if u <= 1.0 { u * 100.0 } else { u }.clamp(0.0, 100.0);
            let resets_at_unix = info
                .get("resetsAt")
                .and_then(|v| v.as_i64())
                .filter(|&t| t > 0);
            let win = QuotaWindow {
                used_pct,
                resets_at_unix,
            };
            match info.get("rateLimitType").and_then(|v| v.as_str()) {
                Some("seven_day") => weekly = Some(win),
                _ => five_hour = Some(win),
            }
        }
    }

    if five_hour.is_none() && weekly.is_none() {
        return None;
    }

    Some(ProviderQuota {
        five_hour,
        weekly,
        monthly: None,
        plan_label: None,
        updated_at_unix: chrono::Utc::now().timestamp(),
    })
}

/// Fetches Google Gemini 4 quota via official `agy usage` (zero tokens spent).
pub async fn fetch_agy_quota(gemini_bin: &str) -> Option<ProviderQuota> {
    let bin = gemini_bin.trim();
    if !gemini::is_agy_binary(bin) {
        return None;
    }
    let mut cmd = build_cli_command(bin);
    cmd.arg("usage")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let output = tokio::time::timeout(Duration::from_secs(6), cmd.output())
        .await
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_agy_usage_output(&stdout)
}

/// Fetches OpenAI Codex quota via official `codex app-server` `account/rateLimits/read` (zero tokens spent).
pub async fn fetch_codex_quota(codex_bin: &str) -> Option<ProviderQuota> {
    let bin = codex_bin.trim();
    if bin.is_empty() {
        return None;
    }
    let mut cmd = build_cli_command(bin);
    cmd.arg("app-server")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    let mut child = cmd.spawn().ok()?;
    let mut stdin = child.stdin.take()?;
    let stdout = child.stdout.take()?;

    let init_line = format!(
        "{}\n",
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "clientInfo": { "name": "mu", "version": "0.1" } }
        })
    );
    if stdin.write_all(init_line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
        kill_process_tree(&mut child).await;
        return None;
    }

    let mut lines = BufReader::new(stdout).lines();
    let result = tokio::time::timeout(Duration::from_secs(6), async {
        while let Ok(Some(line)) = lines.next_line().await {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            match val.get("id").and_then(|v| v.as_u64()) {
                Some(1) => {
                    let initialized = format!(
                        "{}\n",
                        json!({"jsonrpc": "2.0", "method": "initialized", "params": {}})
                    );
                    let read_req = format!(
                        "{}\n",
                        json!({"jsonrpc": "2.0", "id": 2, "method": "account/rateLimits/read", "params": {}})
                    );
                    let _ = stdin.write_all(initialized.as_bytes()).await;
                    let _ = stdin.write_all(read_req.as_bytes()).await;
                    let _ = stdin.flush().await;
                }
                Some(2) => {
                    return parse_codex_rate_limits(&val);
                }
                _ => {}
            }
        }
        None
    })
    .await
    .ok()
    .flatten();

    drop(stdin);
    kill_process_tree(&mut child).await;
    result
}

/// Parses Grok's `x.ai/billing` reply: one window, by the week or the month depending on the plan.
pub fn parse_grok_billing(val: &Value) -> Option<ProviderQuota> {
    let result = val.get("result")?;
    let config = result.get("config")?;
    let period = config.get("currentPeriod")?;
    let resets_at_unix = period
        .get("end")
        .and_then(|v| v.as_str())
        .and_then(|ts| chrono::DateTime::parse_from_rfc3339(ts).ok())
        .map(|dt| dt.timestamp())?;
    // The free plan names a week but has no percentage: its real limit is tokens per model over a
    // rolling 24 hours, which Grok only tells once it is reached. No number means no window here.
    let window = config.get("creditUsagePercent").and_then(|v| v.as_f64()).map(|pct| QuotaWindow {
        used_pct: (pct as f32).clamp(0.0, 100.0),
        resets_at_unix: Some(resets_at_unix),
    });
    let (weekly, monthly) = match period.get("type").and_then(|v| v.as_str())? {
        "USAGE_PERIOD_TYPE_WEEKLY" => (window, None),
        "USAGE_PERIOD_TYPE_MONTHLY" => (None, window),
        _ => return None,
    };
    Some(ProviderQuota {
        five_hour: None,
        weekly,
        monthly,
        plan_label: result
            .get("subscription_tier")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(String::from),
        updated_at_unix: chrono::Utc::now().timestamp(),
    })
}

/// Fetches the Grok plan's usage from `grok agent stdio` (zero tokens spent). `grok usage` only
/// works through Grok's background service, so this asks what its own `/usage` screen asks.
pub async fn fetch_grok_quota(providers: &crate::config::ProviderSettings) -> Option<ProviderQuota> {
    if providers.grok_bin.trim().is_empty() {
        return None;
    }
    let mut cmd = crate::backend::grok::command(providers);
    cmd.args(["agent", "stdio"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().ok()?;
    let mut stdin = child.stdin.take()?;
    let mut lines = BufReader::new(child.stdout.take()?).lines();
    let ask = format!(
        "{}\n{}\n",
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": 1, "clientCapabilities": {}}}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "_x.ai/billing", "params": {}})
    );
    let result = tokio::time::timeout(Duration::from_secs(10), async {
        stdin.write_all(ask.as_bytes()).await.ok()?;
        stdin.flush().await.ok()?;
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(val) = serde_json::from_str::<Value>(line.trim()) else {
                continue;
            };
            if val.get("id").and_then(|v| v.as_u64()) == Some(2) {
                return parse_grok_billing(&val);
            }
        }
        None
    })
    .await
    .ok()
    .flatten();
    drop(stdin);
    kill_process_tree(&mut child).await;
    result
}

/// Parses OpenCode Go's `/inference/go/v1/usage` reply into 5-hour (`rolling`), weekly, and
/// monthly quota windows.
pub fn parse_opencode_usage(val: &Value) -> Option<ProviderQuota> {
    let usage = val.get("usage")?;
    let parse_win = |key: &str| -> Option<QuotaWindow> {
        let w = usage.get(key)?;
        let used_pct = (w.get("percent")?.as_f64()? as f32).clamp(0.0, 100.0);
        let resets_at_unix = w
            .get("resetsAt")
            .and_then(|v| v.as_str())
            .and_then(|ts| chrono::DateTime::parse_from_rfc3339(ts).ok())
            .map(|dt| dt.timestamp())
            .filter(|&t| t > 0);
        Some(QuotaWindow { used_pct, resets_at_unix })
    };
    let five_hour = parse_win("rolling");
    let weekly = parse_win("weekly");
    let monthly = parse_win("monthly");
    if five_hour.is_none() && weekly.is_none() && monthly.is_none() {
        return None;
    }
    Some(ProviderQuota {
        five_hour,
        weekly,
        monthly,
        plan_label: Some("Go".into()),
        updated_at_unix: chrono::Utc::now().timestamp(),
    })
}

/// Rejects empty values and Pi's `!cmd` / `$VAR` templates so they are never executed or sent.
fn clean_opencode_key(raw: &str) -> Option<String> {
    let k = raw.trim();
    if k.is_empty() || k.starts_with('!') || k.contains('$') {
        return None;
    }
    Some(k.to_string())
}

/// Extracts the `opencode-go` API key from Pi's `auth.json` contents.
fn parse_opencode_auth_key(raw: &str) -> Option<String> {
    let val: Value = serde_json::from_str(raw).ok()?;
    let entry = val.get("opencode-go")?;
    if entry.get("type").and_then(Value::as_str) != Some("api_key") {
        return None;
    }
    clean_opencode_key(entry.get("key").and_then(Value::as_str)?)
}

/// Reads the OpenCode Go API key from Pi's `auth.json`, falling back to `OPENCODE_API_KEY`.
fn read_opencode_api_key() -> Option<String> {
    let path = crate::backend::pi::pi_agent_dir().join("auth.json");
    if let Ok(raw) = std::fs::read_to_string(path) {
        if let Some(key) = parse_opencode_auth_key(&raw) {
            return Some(key);
        }
    }
    std::env::var("OPENCODE_API_KEY").ok().and_then(|v| clean_opencode_key(&v))
}

/// Fetches OpenCode Go's usage windows via system `curl` (zero tokens spent).
async fn fetch_opencode_quota() -> Option<ProviderQuota> {
    if cfg!(test) {
        return None;
    }
    let key = read_opencode_api_key()?;
    let config = format!(
        "url = {}\nheader = {}\nuser-agent = {}\n",
        crate::local_ai::quoted("https://opencode.ai/inference/go/v1/usage"),
        crate::local_ai::quoted(&format!("Authorization: Bearer {key}")),
        crate::local_ai::quoted("mu-desktop"),
    );
    let mut cmd = build_cli_command("curl");
    // `-q` first: no user config. No redirects, and the key stays on stdin (`-K -`).
    cmd.args(["-q", "-sS", "--fail", "--proto", "=https", "--connect-timeout", "5", "-m", "10", "-K", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = cmd.spawn().ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(config.as_bytes()).await.ok()?;
    }
    let out = tokio::time::timeout(Duration::from_secs(12), child.wait_with_output())
        .await
        .ok()?
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let val: Value = serde_json::from_slice(&out.stdout).ok()?;
    parse_opencode_usage(&val)
}

/// Refreshes the quotas that cost no tokens to read (Gemini, Codex, Grok, OpenCode Go, and
/// Claude's plan) at the same time.
/// A provider that did not answer is left out, so the caller keeps what it had.
pub async fn refresh_cli_quotas(config: &MuConfig) -> Vec<(Provider, ProviderQuota)> {
    // Each of these goes online to its provider. The caller keeps what it had.
    if crate::local_ai::mode::local_only() {
        return Vec::new();
    }
    // On the Pi / Google AI Ultra route the agy numbers do not describe the plan in use; skip the
    // fetch (the caller keeps whatever it cached).
    let google = async {
        if config.providers.gemini_on_ultra() {
            None
        } else {
            fetch_agy_quota(&config.providers.gemini_bin).await
        }
    };
    let claude = async {
        if claude_plan_is_due() {
            fetch_claude_plan(&config.providers.claude_bin).await
        } else {
            None
        }
    };
    let (google, openai, xai, anthropic, opencode) = tokio::join!(
        google,
        fetch_codex_quota(&config.providers.codex_bin),
        fetch_grok_quota(&config.providers),
        claude,
        fetch_opencode_quota()
    );
    [
        (Provider::Google, google),
        (Provider::OpenAI, openai),
        (Provider::XAi, xai),
        (Provider::Anthropic, anthropic),
        (Provider::OpenCode, opencode),
    ]
    .into_iter()
    .filter_map(|(p, q)| Some((p, q?)))
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_used_up_limit_says_when_it_comes_back() {
        for m in ["You've hit your limit · resets 3am", "You've hit your session limit · resets 3pm", "You've hit your usage limit. Upgrade to Pro", "Claude AI usage limit reached"] {
            assert!(is_usage_limit(m), "{m}");
        }
        for m in ["API rate limit exceeded", "Credit balance is too low", "context limit reached", "exited with 1", "You've hit your monthly spend limit"] {
            assert!(!is_usage_limit(m), "{m}");
        }
        use chrono::TimeZone as _;
        let now = chrono::Local.with_ymd_and_hms(2026, 6, 10, 14, 30, 0).unwrap();
        let at = |d, h, m| Some(chrono::Local.with_ymd_and_hms(2026, 6, d, h, m, 0).unwrap().timestamp());
        assert_eq!(limit_resets_at("hit your limit · resets 3am (Asia/Tokyo)", None, now), at(11, 3, 0));
        assert_eq!(limit_resets_at("usage limit. Try again at 3:14 PM.", None, now), at(10, 15, 14));
        assert_eq!(limit_resets_at("resets 12am", None, now), at(11, 0, 0));
        let win = |used_pct, resets_at_unix| Some(QuotaWindow { used_pct, resets_at_unix });
        let mut q = ProviderQuota { five_hour: win(100., at(10, 16, 0)), weekly: win(60., at(14, 9, 0)), monthly: None, plan_label: None, updated_at_unix: 0 };
        // A date in the message is left to the provider's own numbers.
        assert_eq!(limit_resets_at("hit your limit · resets Jun 14, 9am", Some(&q), now), at(10, 16, 0));
        q.weekly = win(100., at(14, 9, 0));
        assert_eq!(limit_resets_at("usage limit", Some(&q), now), at(14, 9, 0));
        assert_eq!(limit_resets_at("usage limit", None, now), None);
    }
    use serde_json::json;

    #[test]
    fn warns_only_when_the_allowance_ends_before_its_reset() {
        let (week, day) = (7 * 86400, 86400);
        let win = |used_pct: f32, days_left: i64| QuotaWindow { used_pct, resets_at_unix: Some(1_000_000_000 + days_left * day) };
        let out = |w: QuotaWindow| w.runs_out_at(week, 1_000_000_000).map(|t| (t - 1_000_000_000) / day);
        // 60% in three days: the last 40% goes in two, and the reset is four away.
        assert_eq!(out(win(60., 4)), Some(2));
        assert_eq!(out(win(40., 4)), None, "lasts until the reset");
        assert_eq!(out(win(30., 7)), None, "just reset: too early to tell");
        assert_eq!(out(win(100., 4)), None, "already used up");
        assert_eq!(out(win(9., 6)), None, "hardly used");

        let now = chrono::Local::now();
        let q = |used_pct| ProviderQuota {
            weekly: Some(QuotaWindow { used_pct, resets_at_unix: Some(now.timestamp() + 4 * day) }),
            updated_at_unix: now.timestamp(),
            ..Default::default()
        };
        let day_name = |days| (now + chrono::Duration::days(days)).format("%a %H:%M").to_string();
        let alert = q(60.).pace_alert(now).unwrap();
        assert_eq!(alert, PaceAlert { limit: "weekly", runs_out: day_name(2), resets: day_name(4) });
        assert_eq!(q(20.).pace_alert(now), None);
        assert_eq!(pace_headline(&[("Claude", alert.clone())]), format!("Claude may run out {}", day_name(2).split(' ').next().unwrap()));
        assert_eq!(pace_headline(&[("Claude", alert.clone()), ("Codex", alert.clone())]), "Claude and Codex may run out early");
        let today = PaceAlert { runs_out: "14:00".into(), ..alert };
        assert_eq!(pace_headline(&[("Grok", today)]), "Grok may run out at 14:00");
    }

    #[test]
    fn parses_agy_usage_five_hour_and_weekly_remaining() {
        let sample = "\
Gemini Models\tWeekly Limit Remaining\t62%\t2026-12-13T03:57:12Z
Gemini Models\tFive Hour Limit Remaining\t72%\t2026-12-07T08:10:37Z
Claude and GPT models\tWeekly Limit Remaining\t100%\t1970-01-01T00:00:00Z
";
        let q = parse_agy_usage_output(sample).expect("parsed agy quota");
        assert_eq!(q.five_hour.as_ref().unwrap().used_pct.round(), 28.0);
        assert_eq!(q.weekly.as_ref().unwrap().used_pct.round(), 38.0);
        assert!(q.five_hour.as_ref().unwrap().resets_at_unix.is_some());
        assert!(q.weekly.as_ref().unwrap().resets_at_unix.is_some());
    }

    #[test]
    fn parses_codex_app_server_rate_limits() {
        let payload = json!({
            "id": 2,
            "result": {
                "rateLimits": {
                    "primary": { "usedPercent": 15, "windowDurationMins": 300, "resetsAt": 1796644572 },
                    "secondary": { "usedPercent": 42, "windowDurationMins": 10080, "resetsAt": 1796889723 },
                    "planType": "plus"
                }
            }
        });
        let q = parse_codex_rate_limits(&payload).expect("parsed codex quota");
        assert_eq!(q.five_hour.as_ref().unwrap().used_pct, 15.0);
        assert_eq!(q.weekly.as_ref().unwrap().used_pct, 42.0);
        assert_eq!(q.plan_label.as_deref(), Some("plus"));
    }

    #[test]
    fn parses_grok_billing_by_week_and_by_month() {
        let reply = |kind: &str, pct: Value| {
            parse_grok_billing(&json!({"id": 2, "result": {
                "config": {
                    "creditUsagePercent": pct,
                    "currentPeriod": {"type": kind, "end": "2026-12-25T08:28:06.708605+00:00"}
                },
                "subscription_tier": "Free"
            }}))
        };
        let q = reply("USAGE_PERIOD_TYPE_WEEKLY", Value::Null).expect("free plan");
        assert!(q.weekly.is_none() && q.monthly.is_none());
        assert_eq!(q.plan_label.as_deref(), Some("Free"));
        let week = reply("USAGE_PERIOD_TYPE_WEEKLY", json!(12)).unwrap().weekly.unwrap();
        assert_eq!((week.used_pct, week.resets_at_unix), (12.0, Some(1798187286)));
        let q = reply("USAGE_PERIOD_TYPE_MONTHLY", json!(37.5)).expect("month");
        assert_eq!(q.monthly.unwrap().used_pct, 37.5);
        assert!(q.weekly.is_none());
        assert!(reply("SOMETHING_NEW", json!(1)).is_none());
        assert!(parse_grok_billing(&json!({"id": 2, "error": {"message": "not signed in"}})).is_none());
    }

    #[test]
    fn window_past_its_reset_time_is_not_current() {
        let w = |resets_at_unix| QuotaWindow { used_pct: 70.0, resets_at_unix };
        assert!(w(Some(100)).is_expired_at(100));
        assert!(w(Some(100)).is_expired_at(101));
        assert!(!w(Some(100)).is_expired_at(99));
        assert!(!w(None).is_expired_at(i64::MAX));
        assert!(!w(Some(0)).is_expired_at(1_000));
        assert!(w(Some(1)).unexpired().is_none());
        assert!(w(Some(i64::MAX)).unexpired().is_some());
        assert!(w(None).unexpired().is_some());
    }

    #[test]
    fn claude_plan_keeps_limits_and_limits_keep_the_plan() {
        let status = r#"{"email":"a@b.c","orgName":"x","subscriptionType":"max","planTier":"max_5x"}"#;
        assert_eq!(parse_claude_plan(status).as_deref(), Some("Max 5x"));
        assert_eq!(parse_claude_plan(r#"{"subscriptionType":"pro","planTier":null}"#).as_deref(), Some("Pro"));
        assert_eq!(parse_claude_plan(r#"{"loggedIn":false}"#), None);
        assert_eq!(parse_claude_plan("Login"), None);
        assert_eq!(parse_claude_plan(r#"{"subscriptionType":"équipe"}"#).as_deref(), Some("équipe"));

        let window = Some(QuotaWindow { used_pct: 40.0, resets_at_unix: None });
        let limits = ProviderQuota { five_hour: window.clone(), updated_at_unix: 5, ..Default::default() };
        let plan = |label: Option<&str>| ProviderQuota { plan_label: label.map(String::from), ..Default::default() };
        let mut all = ProviderQuotas::default();
        all.set(Provider::Anthropic, limits.clone());
        all.set(Provider::Anthropic, plan(Some("Max")));
        all.set(Provider::Anthropic, plan(None));
        let now = all.anthropic.clone().unwrap();
        assert_eq!((now.five_hour, now.plan_label.as_deref(), now.updated_at_unix), (window, Some("Max"), 5));
        all.set(Provider::Anthropic, limits);
        assert_eq!(all.anthropic.unwrap().plan_label.as_deref(), Some("Max"));
    }

    #[test]
    fn parses_claude_rate_limit_event_unified_windows() {
        let payload = json!({
            "type": "rate_limit_event",
            "rate_limit_info": {
                "status": "allowed",
                "resetsAt": 1796639400,
                "rateLimitType": "five_hour",
                "unifiedWindows": {
                    "five_hour": { "utilization": 0.06, "resetsAt": 1796639400, "status": "allowed" },
                    "seven_day": { "utilization": 0.21, "resetsAt": 1797224400, "status": "allowed" }
                }
            }
        });
        let q = parse_claude_rate_limit_event(&payload).expect("parsed claude quota");
        assert_eq!(q.five_hour.as_ref().unwrap().used_pct.round(), 6.0);
        assert_eq!(q.weekly.as_ref().unwrap().used_pct.round(), 21.0);
    }

    #[test]
    fn parses_opencode_usage_windows_and_errors() {
        let payload = json!({
            "usage": {
                "rolling": {"status": "ok", "percent": 12.5, "resetsAt": "2027-01-02T17:37:15.000Z"},
                "weekly": {"status": "ok", "percent": 45, "resetsAt": "2027-01-04T00:00:00.000Z"},
                "monthly": {"status": "ok", "percent": 120, "resetsAt": "2027-02-02T12:25:37.000Z"}
            }
        });
        let q = parse_opencode_usage(&payload).expect("parsed opencode usage");
        assert_eq!(q.plan_label.as_deref(), Some("Go"));
        assert!(q.updated_at_unix > 0);
        assert_eq!(q.five_hour.as_ref().unwrap().used_pct, 12.5);
        assert_eq!(
            q.five_hour.as_ref().unwrap().resets_at_unix,
            Some(chrono::DateTime::parse_from_rfc3339("2027-01-02T17:37:15.000Z").unwrap().timestamp())
        );
        assert_eq!(q.weekly.as_ref().unwrap().used_pct, 45.0);
        assert_eq!(
            q.weekly.as_ref().unwrap().resets_at_unix,
            Some(chrono::DateTime::parse_from_rfc3339("2027-01-04T00:00:00.000Z").unwrap().timestamp())
        );
        assert_eq!(q.monthly.as_ref().unwrap().used_pct, 100.0);
        assert_eq!(
            q.monthly.as_ref().unwrap().resets_at_unix,
            Some(chrono::DateTime::parse_from_rfc3339("2027-02-02T12:25:37.000Z").unwrap().timestamp())
        );

        let partial = json!({
            "usage": {
                "rolling": {"status": "ok", "percent": 30, "resetsAt": "2027-01-02T17:37:15.000Z"},
                "monthly": {"status": "ok", "percent": 50, "resetsAt": "2027-02-02T12:25:37.000Z"}
            }
        });
        let q2 = parse_opencode_usage(&partial).expect("partial usage");
        assert_eq!(q2.five_hour.as_ref().unwrap().used_pct, 30.0);
        assert!(q2.weekly.is_none());
        assert_eq!(q2.monthly.as_ref().unwrap().used_pct, 50.0);

        assert!(parse_opencode_usage(&json!({"error": {}})).is_none());
        assert!(parse_opencode_usage(&json!({"usage": {}})).is_none());
    }

    #[test]
    fn opencode_quotas_stay_separate_and_old_cache_still_loads() {
        let old: ProviderQuotas = serde_json::from_str(r#"{"anthropic":null,"openai":null,"google":null,"xai":null}"#).unwrap();
        assert!(old.opencode.is_none());

        let mut all = ProviderQuotas::default();
        let oc = ProviderQuota {
            five_hour: Some(QuotaWindow { used_pct: 25.0, resets_at_unix: Some(1_900_000_000) }),
            plan_label: Some("Go".into()),
            updated_at_unix: 10,
            ..Default::default()
        };
        let claude = ProviderQuota {
            five_hour: Some(QuotaWindow { used_pct: 80.0, resets_at_unix: Some(1_900_000_500) }),
            plan_label: Some("Max".into()),
            updated_at_unix: 20,
            ..Default::default()
        };
        all.set(Provider::OpenCode, oc.clone());
        all.set(Provider::Anthropic, claude.clone());
        assert_eq!(all.get(Provider::OpenCode), Some(&oc));
        assert_eq!(all.get(Provider::Anthropic), Some(&claude));
        assert!(all.get(Provider::OpenAI).is_none());
        assert!(all.get(Provider::Local).is_none());
    }

    #[test]
    fn opencode_auth_key_reader_validates_type_and_rejects_templates() {
        assert_eq!(
            parse_opencode_auth_key(r#"{"opencode-go":{"type":"api_key","key":"  sk-test-123  "}}"#).as_deref(),
            Some("sk-test-123")
        );
        assert_eq!(parse_opencode_auth_key(r#"{"opencode-go":{"type":"oauth","key":"sk-test-123"}}"#), None);
        assert_eq!(parse_opencode_auth_key(r#"{"opencode-go":{"type":"api_key","key":"   "}}"#), None);
        assert_eq!(parse_opencode_auth_key(r#"{"opencode-go":{"type":"api_key","key":"!echo secret"}}"#), None);
        assert_eq!(parse_opencode_auth_key(r#"{"opencode-go":{"type":"api_key","key":"$OPENCODE_API_KEY"}}"#), None);
        assert_eq!(parse_opencode_auth_key(r#"{"opencode-go":{"type":"api_key","key":"prefix-$VAR"}}"#), None);
    }

    #[test]
    fn opencode_five_hour_limit_resets_at_uses_window_reset() {
        use chrono::TimeZone as _;
        let now = chrono::Local.with_ymd_and_hms(2027, 1, 2, 14, 0, 0).unwrap();
        let reset = chrono::Local.with_ymd_and_hms(2027, 1, 2, 17, 0, 0).unwrap().timestamp();
        let q = ProviderQuota {
            five_hour: Some(QuotaWindow { used_pct: 100.0, resets_at_unix: Some(reset) }),
            weekly: Some(QuotaWindow { used_pct: 20.0, resets_at_unix: Some(reset + 86_400) }),
            monthly: Some(QuotaWindow { used_pct: 10.0, resets_at_unix: Some(reset + 10 * 86_400) }),
            plan_label: Some("Go".into()),
            updated_at_unix: now.timestamp(),
        };
        assert_eq!(
            limit_resets_at("5-hour usage limit reached. Resets in 3 hours.", Some(&q), now),
            Some(reset)
        );
    }
}
