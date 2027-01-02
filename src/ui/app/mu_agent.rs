//! The part of mu Agent that needs the window: the switch, status from the running state, quick
//! answers beside a run, and who leads a piece of work. Rules and model calls: `crate::mu_agent`.

use super::*;
use crate::local_ai::AiMode;
use crate::mewstro::{self, Outcome};
use crate::model::Answered;
use crate::mu_agent::{self as agent, Facts, Kind, MewstroMode, WorkerFact};
use crate::provider_catalog::CliToolKind;
use crate::router;

/// Nothing here is saved: after a restart the next message is sorted afresh.
#[derive(Default)]
pub(super) struct State {
    /// The lead mu chose for the work in hand; the user's own setup stays as it is.
    lead: HashMap<String, (ModelSpec, EffortLevel)>,
    /// What to write under the lead's answers of the work in hand.
    answer: HashMap<String, Answered>,
    /// The job Mewstro read for the run that is about to start.
    job: HashMap<String, mewstro::Job>,
    /// The user's new work message that has not been given a lead yet.
    fresh: HashMap<String, String>,
    /// A question handed over while a run went on: it waits in the queue with its reason.
    handed: HashMap<String, (String, Answered)>,
    /// The consultant or the user is deciding who takes this one.
    waiting: HashMap<String, Waiting>,
    /// The question a run is about to be started for, so the handover stops before it.
    prompt: HashMap<String, String>,
    /// The questions of quick exchanges beside a run: the run's lead has not seen those, whatever
    /// its watermark says.
    unseen: HashMap<String, Vec<String>>,
    /// What the CLIs said about being signed in, and when they were asked.
    signed_in: HashMap<&'static str, bool>,
    asked_at: Option<std::time::Instant>,
    /// Mewstro's notes as the settings show them; `None` until they are opened.
    pub(super) notes: Option<Vec<mewstro::Record>>,
    /// "Clear" was pressed once.
    pub(super) clear_sure: bool,
}

/// Who did the work when nobody chose: it follows the model's name.
const USUAL: &str = "your usual model.";
const PICKED: &str = "because you picked it.";

struct Waiting {
    agent_prompt: String,
    images: Vec<ImageAttachment>,
    checkpoint_prompt_id: Option<String>,
    message: String,
}

enum Decided {
    /// `None`: the session's own lead.
    Lead(Option<(ModelSpec, EffortLevel)>, String),
    Consult(mewstro::Consult),
    /// Why, and the models to offer.
    Ask(String, Vec<(String, Option<(ModelSpec, EffortLevel)>)>),
}

impl MuApp {
    fn mu_session(&self, sid: &str) -> Option<&Session> {
        self.sessions
            .iter()
            .find(|s| s.id == sid)
            .or_else(|| (self.draft_session.id == sid).then_some(&self.draft_session))
    }

    /// Switches mu Agent for a new or an existing session. The picker calls this and nothing else.
    pub(super) fn set_mu_agent(&mut self, sid: &str, on: bool, cx: &mut Context<Self>) {
        let session = match self.sessions.iter_mut().find(|s| s.id == sid) {
            Some(s) => s,
            None if self.draft_session.id == sid => &mut self.draft_session,
            None => return,
        };
        session.mu_agent = on;
        session.mu_agent_lead = on.then(|| session.nodes.first().map(|n| n.model.full_id().to_string())).flatten();
        self.mu.lead.remove(sid);
        self.mu.answer.remove(sid);
        self.mu.fresh.remove(sid);
        if on {
            self.refresh_signed_in(cx);
            self.mu_agent_warm(sid);
        }
        self.persist_session(sid, cx);
        cx.notify();
    }

    /// A session with mu Agent is opened or switched on: its first small answer should not have
    /// to wait for a model.
    pub(super) fn mu_agent_warm(&self, sid: &str) {
        let Some(sess) = self.mu_session(sid).filter(|s| s.mu_agent) else { return };
        // A lead on this PC is what has to be in memory next.
        let local_lead = sess.nodes.first().is_some_and(|n| n.model.provider == Provider::Local);
        if !local_lead && self.config.local_ai.engine.enabled {
            agent::warm();
        }
    }

    /// Asks the CLIs who is signed in, off the UI thread, at most every ten minutes.
    fn refresh_signed_in(&mut self, cx: &mut Context<Self>) {
        if self.mu.asked_at.is_some_and(|at| at.elapsed() < Duration::from_secs(600)) {
            return;
        }
        self.mu.asked_at = Some(std::time::Instant::now());
        let (rt, cfg) = (self.runtime.clone(), self.config.providers.clone());
        cx.spawn(async move |weak, cx| {
            for kind in [CliToolKind::Claude, CliToolKind::Codex, CliToolKind::Gemini] {
                let cfg = cfg.clone();
                let said = rt.spawn(async move { crate::provider_catalog::signed_in(kind, &cfg).await }).await.ok().flatten();
                if let Some(said) = said {
                    let _ = weak.update(cx, |this, _| this.mu.signed_in.insert(kind.label(), said));
                }
            }
        })
        .detach();
    }

    // --- A message comes in --------------------------------------------------------------------

    /// A message of the user, before it is sent, queued or steered. `true`: mu Agent took it.
    /// `plain`: nothing but text, so it may be a status or a small question.
    pub(super) fn mu_agent_intercept(&mut self, sid: &str, text: &str, plain: bool, cx: &mut Context<Self>) -> bool {
        let Some(sess) = self.mu_session(sid).filter(|s| s.mu_agent) else { return false };
        // A research message is a step of the research.
        let research = sess.mode() == SessionMode::Research;
        let recent: Vec<String> = user_messages(&sess.entries);
        let last_asks = sess.entries.iter().rev().find_map(|e| match e {
            FlightEntry::AgentTurn { body, answered, .. } if !answered.as_ref().is_some_and(|a| a.status) => Some(body.trim_end().ends_with('?')),
            _ => None,
        });
        let asked = last_asks.unwrap_or(false);
        let planned = last_asks.is_some() && sess.mode() == SessionMode::Plan;
        let worked = sess.entries.iter().rev().find_map(|e| match e {
            FlightEntry::AgentTurn { id, answered, .. } if !crate::model::is_delegated_worker_id(id) => Some(answered.as_ref().is_none_or(|a| !a.status && !a.quick)),
            _ => None,
        });
        let message = agent::Message { text, recent: &recent, asked, attached: !plain, project: sess.has_folder(), planned, worked: worked == Some(true), failed: false };
        let kind = agent::classify(&message);
        let lead = sess.nodes.first().map(|n| n.model.clone());
        // A web search, if the switch allows one now.
        let may_search = !research && crate::local_ai::mode::web_search();
        let today = agent::looks_up_at_once(&message, kind);
        let search = agent::Search {
            today,
            at_once: may_search && today,
            if_unsure: may_search && kind == Kind::Quick && agent::public_fact(&message),
            was_work: kind == Kind::Work,
        };
        let local = (kind == Kind::Quick || search.at_once)
            .then(|| agent::local_model(&self.config.local_ai, self.running_local(sid).as_deref()))
            .flatten();
        let allowed = lead.as_ref().is_none_or(|m| crate::local_ai::mode::model(m, &self.config.local_ai).is_ok());
        // With no local model to read the results, it stays work.
        let taken = if search.at_once && local.is_some() { Kind::Quick } else { kind };
        match agent::take(taken, research, local.is_some(), allowed) {
            agent::Take::Status => self.answer_status(sid, text, cx),
            agent::Take::Own => {
                let reply = match kind {
                    Kind::Who => self.mu_who(sid, text),
                    _ => agent::talk_reply(text, self.mu_session(sid).map_or(0, |s| s.entries.len())),
                };
                self.answer_own(sid, text, &reply, cx);
            }
            agent::Take::Quick => {
                if let Some((server, model)) = local {
                    self.answer_quick(sid, text, server, model, search, cx);
                }
            }
            agent::Take::Refuse => {
                self.push_mu_prompt(sid, text, None, cx);
                self.note(sid, agent::NONE_READY, cx);
            }
            agent::Take::Send if !research && !self.active_runs.contains_key(sid) && self.mu_needs_model(sid) => {
                self.push_mu_prompt(sid, text, None, cx);
                self.name_from_quick(sid, text);
                self.say_needs_model(sid, cx);
            }
            agent::Take::Send => {
                // A message for a run that is going on joins it; a new one gets its lead here.
                if !self.active_runs.contains_key(sid) {
                    self.mu.fresh.insert(sid.into(), text.into());
                }
                return false;
            }
        }
        true
    }

    /// The model of mu's own engine the session's running lead uses, if it does.
    fn running_local(&self, sid: &str) -> Option<String> {
        if !self.active_runs.contains_key(sid) {
            return None;
        }
        let lead = self.mu.lead.get(sid).map(|(m, _)| m.clone()).or_else(|| Some(self.mu_session(sid)?.nodes.first()?.model.clone()))?;
        (lead.provider == Provider::Local).then(|| lead.full_id().to_string())
    }

    fn push_mu_prompt(&mut self, sid: &str, text: &str, badge: Option<&str>, cx: &mut Context<Self>) -> String {
        let id = Uuid::new_v4().to_string();
        if let Some(sess) = self.session_by_id_mut(sid) {
            sess.entries.push(FlightEntry::Prompt {
                id: id.clone(),
                text: text.into(),
                timestamp: Local::now(),
                checkpoint: None,
                badge: badge.map(str::to_string),
            });
            sess.updated_at = Local::now();
        }
        self.persist_session(sid, cx);
        cx.notify();
        id
    }

    /// An empty turn of mu Agent's own; returns its id.
    fn push_mu_turn(&mut self, sid: &str, model: ModelSpec, answered: Answered) -> String {
        let id = format!("mu-agent-{}", Uuid::new_v4());
        if let Some(sess) = self.session_by_id_mut(sid) {
            sess.entries.push(FlightEntry::AgentTurn {
                id: id.clone(),
                role: agent::NAME.into(),
                kind: AgentRoleKind::Lead,
                model,
                effort: EffortLevel::Low,
                ultracode: false,
                worker_badge: None,
                body: String::new(),
                duration_label: String::new(),
                tokens: TokenUsage::default(),
                tokens_per_sec: None,
                tools: Vec::new(),
                streaming: true,
                thinking: true,
                thinking_ms: 0,
                thinking_started_at: Some(std::time::Instant::now()),
                thought_text: String::new(),
                details_expanded: false,
                parsed_segments: Vec::new(),
                parsed_body_len: 0,
                answered: Some(Box::new(answered)),
            });
        }
        id
    }

    /// Adds to a turn of mu Agent's own, or with `done` closes it.
    fn write_mu_turn(&mut self, sid: &str, turn: &str, text: &str, done: bool, cx: &mut Context<Self>) {
        let Some(sess) = self.session_by_id_mut(sid) else { return };
        if let Some(FlightEntry::AgentTurn { body, streaming, thinking, thinking_started_at, duration_label, .. }) = sess
            .entries
            .iter_mut()
            .rev()
            .find(|e| matches!(e, FlightEntry::AgentTurn { id, .. } if id == turn))
        {
            body.push_str(text);
            *thinking = false;
            if done {
                if let Some(at) = thinking_started_at.take() {
                    *duration_label = format!("{:.1}s", at.elapsed().as_secs_f32());
                }
                *streaming = false;
            }
        }
        if done {
            self.persist_session(sid, cx);
        }
        self.remote_tracker.mark_dirty();
        cx.notify();
    }

    fn note(&mut self, sid: &str, text: &str, cx: &mut Context<Self>) {
        if let Some(sess) = self.session_by_id_mut(sid) {
            sess.entries.push(FlightEntry::SystemNote { text: text.into(), is_error: false });
        }
        self.persist_session(sid, cx);
        cx.notify();
    }

    // --- Status ---------------------------------------------------------------------------------

    /// What mu knows about a session right now.
    pub(super) fn mu_facts(&self, sid: &str, question: &str) -> Facts {
        let mut facts = Facts::default();
        let Some(sess) = self.mu_session(sid) else { return facts };
        let log = self.activity.log(sid);
        if self.active_runs.contains_key(sid) {
            facts.running = Some(log.filter(|l| !l.is_finished()).map_or(0, |l| l.run_started_at.elapsed().as_secs()));
            facts.lead = self
                .mu
                .lead
                .get(sid)
                .map(|(m, _)| m.display_name.clone())
                .or_else(|| sess.nodes.first().map(|n| n.model.display_name.clone()))
                .unwrap_or_default();
            facts.step = log
                .and_then(|l| {
                    let lead = |t: &&crate::ui::activity::ToolRec| {
                        l.tracks.get(t.track).is_some_and(|tr| tr.role == crate::ui::activity::TrackRole::Lead)
                    };
                    l.lead_open_tool().or_else(|| l.tools.iter().rev().find(lead))
                })
                .map(|t| format!("{} {}", t.verb, t.target))
                .unwrap_or_default();
        }
        facts.waiting_for = sess
            .pending_approval
            .as_ref()
            .map(|a| format!("{} {}", a.title, a.command))
            .or_else(|| self.pending_questions.get(sid).and_then(|q| q.items.get(q.active_idx)).map(|i| i.question.clone()));
        facts.workers = sess
            .active_workers
            .iter()
            .map(|w| WorkerFact {
                role: format!("{} {}", w.role, w.index),
                task: w.task.clone(),
                state: match w.status {
                    WorkerRunStatus::Queued => "queued",
                    WorkerRunStatus::Running => "running",
                    WorkerRunStatus::Done => "done",
                    WorkerRunStatus::Failed => "failed",
                },
                step: format!("{} {}", w.activity.tool, w.activity.arg).trim().to_string(),
                secs: match w.status {
                    WorkerRunStatus::Running if w.activity.started_ms > 0 => {
                        (Local::now().timestamp_millis() as u64).saturating_sub(w.activity.started_ms) / 1000
                    }
                    _ => 0,
                },
            })
            .collect();
        facts.checklist = sess.checklist.iter().map(|c| (c.title.clone(), c.status)).collect();
        facts.queued = self.held_queue.get(sid).map_or(0, Vec::len) + self.active_runs.get(sid).map_or(0, |r| r.queued_count);
        facts.last = sess
            .active_workers
            .iter()
            .rev()
            .find(|w| matches!(w.status, WorkerRunStatus::Done | WorkerRunStatus::Failed))
            .map(|w| (format!("{} {}: {}", w.role, w.index, w.task), w.status == WorkerRunStatus::Done))
            .or_else(|| {
                sess.entries.iter().rev().find_map(|e| match e {
                    FlightEntry::SystemNote { text, is_error: true } => Some((text.clone(), false)),
                    FlightEntry::AgentTurn { id, body, streaming: false, answered, duration_label, .. }
                        if !is_delegated_worker_id(id) && !body.trim().is_empty() && !answered.as_ref().is_some_and(|a| a.status || a.quick) =>
                    {
                        let first = body.lines().find(|l| !l.trim().is_empty()).unwrap_or_default();
                        Some((first.to_string(), duration_label != "stopped"))
                    }
                    _ => None,
                })
            });
        if agent::asks_limits(question) {
            let id = agent::indonesian(question);
            for (provider, name) in [
                (Provider::Anthropic, "Claude"),
                (Provider::OpenAI, "ChatGPT"),
                (Provider::Google, "Gemini"),
                (Provider::OpenCode, "OpenCode"),
            ] {
                let quota = self.provider_quotas.get(provider);
                let used = |w: Option<&QuotaWindow>| w.and_then(QuotaWindow::unexpired).map(|w| w.used_pct);
                let (five, week, month) = (
                    used(quota.and_then(|q| q.five_hour.as_ref())),
                    used(quota.and_then(|q| q.weekly.as_ref())),
                    used(quota.and_then(|q| q.monthly.as_ref())),
                );
                let parts: Vec<String> = [
                    (five, if id { "5 jam" } else { "5-hour" }),
                    (week, if id { "mingguan" } else { "weekly" }),
                    (month, if id { "bulanan" } else { "monthly" }),
                ]
                .into_iter()
                .filter_map(|(u, window)| u.map(|u| format!("{window} {u:.0}% {}", if id { "terpakai" } else { "used" })))
                .collect();
                if !parts.is_empty() {
                    facts.limits.push(format!("{name}: {}", parts.join(", ")));
                }
            }
            if facts.limits.is_empty() {
                facts.limits.push(if id { "mu belum tahu sisa limitnya." } else { "mu doesn't know the limits right now." }.into());
            }
        }
        facts
    }

    /// Answers a status question from mu's state, with no model's words: one only repeated the
    /// facts or padded them. Nothing is sent to, stopped or queued in a run.
    fn answer_status(&mut self, sid: &str, question: &str, cx: &mut Context<Self>) {
        let facts = agent::status_text(&self.mu_facts(sid, question), agent::indonesian(question));
        self.push_mu_prompt(sid, question, Some(agent::STATUS_BADGE), cx);
        let spec = self.mu_session(sid).and_then(|s| s.nodes.first()).map(|n| n.model.clone()).unwrap_or_else(ModelSpec::gpt_6_2_sol);
        let answered = Answered { why: "Status from mu's own state.".into(), status: true, facts: facts.clone(), ..Default::default() };
        let turn = self.push_mu_turn(sid, spec, answered);
        // Markdown joins single lines; a list needs only one break.
        let body = facts.replace('\n', "\n\n").replace("\n\n- ", "\n- ");
        self.write_mu_turn(sid, &turn, &body, true, cx);
    }

    // --- mu's own words -------------------------------------------------------------------------

    /// "Who are you?", from what is set up right now.
    fn mu_who(&self, sid: &str, question: &str) -> String {
        let small = agent::local_model(&self.config.local_ai, self.running_local(sid).as_deref()).map(|(server, model)| {
            let place = self.local_where(&server.id, &model);
            (agent::model_name(&model), agent::maker(&crate::model::local_id(&server.id, &model.id)), place)
        });
        // In Local only, the local model that works in the lead's place, if there is one.
        let bigger = self.mu_stand_in(sid).map(|m| m.display_name).or_else(|| {
            let sess = self.mu_session(sid).filter(|s| lead_allowed(s, &self.config.local_ai))?;
            Some(sess.nodes.first()?.model.display_name.clone())
        });
        let small = small.as_ref().map(|(name, maker, place)| agent::Small { name, maker: *maker, place });
        agent::who_text(agent::indonesian(question), small, bigger.as_deref())
    }

    /// An answer in mu's own words, with no model asked, beside a run if one is going on.
    fn answer_own(&mut self, sid: &str, question: &str, reply: &str, cx: &mut Context<Self>) {
        self.push_mu_prompt(sid, question, Some(agent::OWN_BADGE), cx);
        let spec = self.mu_session(sid).and_then(|s| s.nodes.first()).map(|n| n.model.clone()).unwrap_or_else(ModelSpec::gpt_6_2_sol);
        let turn = self.push_mu_turn(sid, spec, Answered { status: true, ..Default::default() });
        self.name_from_quick(sid, question);
        self.write_mu_turn(sid, &turn, reply, true, cx);
    }

    /// Local only keeps the lead from the work and no local model can do it instead.
    fn mu_needs_model(&self, sid: &str) -> bool {
        let settings = &self.config.local_ai;
        settings.mode == AiMode::LocalOnly
            && self.mu_session(sid).is_some_and(|s| s.mu_agent && picked_lead(s).is_none() && !lead_allowed(s, settings))
            && self.mu_stand_in(sid).is_none()
    }

    /// Says what to get, once the PC has been looked at (off the UI thread).
    fn say_needs_model(&mut self, sid: &str, cx: &mut Context<Self>) {
        let (rt, sid) = (self.runtime.clone(), sid.to_string());
        cx.spawn(async move |weak, cx| {
            let seen = rt.spawn_blocking(crate::local_ai::engine::snapshot).await;
            let fits = seen.map(|s| s.recommendation.all).unwrap_or_default();
            let _ = weak.update(cx, |this, cx| this.note(&sid, &agent::needs_model_note(&fits), cx));
        })
        .detach();
    }

    // --- Quick ----------------------------------------------------------------------------------

    fn answer_quick(&mut self, sid: &str, question: &str, server: crate::local_ai::LocalServer, model: crate::local_ai::LocalModel, search: agent::Search, cx: &mut Context<Self>) {
        let Some(sess) = self.mu_session(sid) else { return };
        let history = agent::recent_messages(&sess.entries);
        let name = agent::model_name(&model);
        let messages = agent::chat_messages(&name, &history, question);
        let prompt_id = self.push_mu_prompt(sid, question, None, cx);
        if self.active_runs.contains_key(sid) {
            self.mu.unseen.entry(sid.into()).or_default().push(prompt_id.clone());
        }
        let answered = Answered { by: name, why: agent::quick_why(false, false), quick: true, ..Default::default() };
        let turn = self.push_mu_turn(sid, local_spec(&server.id, &model), answered);
        cx.notify();
        let (rt, sid, question) = (self.runtime.clone(), sid.to_string(), question.to_string());
        let (tx, mut rx) = mpsc::unbounded_channel::<Option<String>>();
        let asked = question.clone();
        let work = rt.spawn(async move {
            agent::answer_or_look_up(&server, &model, messages, &asked, search, |piece| {
                let _ = tx.send(piece.map(str::to_string));
            })
            .await
        });
        cx.spawn(async move |weak, cx| {
            while let Some(first) = rx.recv().await {
                let (mut back, mut piece) = (false, String::new());
                let mut next = Some(first);
                while let Some(said) = next {
                    match said {
                        Some(more) => piece.push_str(&more),
                        None => {
                            back = true;
                            piece.clear();
                        }
                    }
                    next = rx.try_recv().ok();
                }
                let wrote = weak.update(cx, |this, cx| {
                    if back {
                        this.take_back(&sid, &turn, cx);
                    }
                    if !piece.is_empty() {
                        this.write_mu_turn(&sid, &turn, &piece, false, cx);
                    }
                });
                if wrote.is_err() {
                    return;
                }
            }
            let (end, looked, stats) = work
                .await
                .unwrap_or_else(|_| (agent::Quick::HandOver("the local model stopped".into()), false, Default::default()));
            let _ = weak.update(cx, |this, cx| match end {
                agent::Quick::Answered(_) => {
                    if looked || search.today {
                        this.say_why(&sid, &turn, agent::quick_why(looked, search.today));
                    }
                    if let Some(sess) = this.session_by_id_mut(&sid) {
                        apply_mu_turn_stats(&mut sess.entries, &turn, stats);
                    }
                    this.name_from_quick(&sid, &question);
                    this.write_mu_turn(&sid, &turn, "", true, cx)
                }
                agent::Quick::HandOver(why) => this.hand_over(&sid, &turn, &prompt_id, &question, (!search.was_work).then_some(why.as_str()), cx),
            });
        })
        .detach();
    }

    /// Takes back what a turn of mu Agent's own has shown: a search answers instead.
    fn take_back(&mut self, sid: &str, turn: &str, cx: &mut Context<Self>) {
        let entry = self.session_by_id_mut(sid).and_then(|s| s.entries.iter_mut().rev().find(|e| matches!(e, FlightEntry::AgentTurn { id, .. } if id == turn)));
        if let Some(FlightEntry::AgentTurn { body, thinking, parsed_segments, parsed_body_len, .. }) = entry {
            body.clear();
            parsed_segments.clear();
            *parsed_body_len = 0;
            *thinking = true;
        }
        self.event_cache.invalidate_session_entries(sid);
        self.remote_tracker.mark_dirty();
        cx.notify();
    }

    /// A session with only quick answers has a name too, made from the words alone.
    fn name_from_quick(&mut self, sid: &str, question: &str) {
        let Some(sess) = self.session_by_id_mut(sid) else { return };
        if title_needs_auto(&sess.title, sess.title_locked)
            && let Some(title) = agent::title_from(question)
        {
            sess.title = title;
        }
    }

    /// Replaces the reason of an answer.
    fn say_why(&mut self, sid: &str, turn: &str, why: String) {
        let entry = self.session_by_id_mut(sid).and_then(|s| s.entries.iter_mut().rev().find(|e| matches!(e, FlightEntry::AgentTurn { id, .. } if id == turn)));
        if let Some(FlightEntry::AgentTurn { answered: Some(answered), .. }) = entry {
            answered.why = why;
        }
    }

    /// Gives a question the local model didn't answer to the session's strong model, once.
    /// `why` is `None` for what was work all along: it takes the way of any work message.
    fn hand_over(&mut self, sid: &str, turn: &str, prompt_id: &str, question: &str, why: Option<&str>, cx: &mut Context<Self>) {
        if let Some(sess) = self.session_by_id_mut(sid) {
            sess.entries.retain(|e| !matches!(e, FlightEntry::AgentTurn { id, .. } if id == turn));
        }
        self.event_cache.invalidate_session_entries(sid);
        if !self.active_runs.contains_key(sid) && self.mu_needs_model(sid) {
            self.name_from_quick(sid, question);
            self.say_needs_model(sid, cx);
            return;
        }
        // The strong model gets the question itself.
        if let Some(unseen) = self.mu.unseen.get_mut(sid) {
            unseen.retain(|id| id != prompt_id);
        }
        let Some(why) = why else {
            if !self.active_runs.contains_key(sid) {
                self.mu.fresh.insert(sid.into(), question.into());
            }
            self.send_as_work(sid, prompt_id, question.into(), question.into(), cx);
            return;
        };
        let Some(lead) = self.mu_session(sid).and_then(|s| s.nodes.first()).map(|n| n.model.clone()) else { return };
        let by = match crate::local_ai::mode::model(&lead, &self.config.local_ai) {
            Ok(()) => lead.display_name,
            Err(no) => match self.mu_stand_in(sid) {
                Some(local) => local.display_name,
                None => {
                    if self.mu_needs_model(sid) {
                        self.say_needs_model(sid, cx);
                    } else {
                        self.note(sid, &no, cx);
                    }
                    return;
                }
            },
        };
        let answered = Answered { by, why: format!("because {why}."), ..Default::default() };
        self.mu.handed.insert(sid.into(), (question.into(), answered));
        if !self.active_runs.contains_key(sid) {
            self.mu.fresh.insert(sid.into(), question.into());
        }
        self.send_as_work(sid, prompt_id, question.into(), question.into(), cx);
    }

    /// Starts a run for a message that is already in the transcript, or queues it behind the run
    /// that is going on.
    fn send_as_work(&mut self, sid: &str, prompt_id: &str, text: String, agent_prompt: String, cx: &mut Context<Self>) {
        // The quick answer before it left the session without a name.
        self.name_session_from(sid, &text, cx);
        if self.active_runs.contains_key(sid) {
            if let Some(sess) = self.session_by_id_mut(sid)
                && let Some(FlightEntry::Prompt { badge, .. }) =
                    sess.entries.iter_mut().find(|e| matches!(e, FlightEntry::Prompt { id, .. } if id == prompt_id))
            {
                *badge = Some("Queued".into());
            }
            self.held_queue.entry(sid.into()).or_default().push(QueuedPrompt {
                entry_id: prompt_id.into(),
                agent_prompt,
                display_text: text.clone(),
                composer: ComposerDraft { text, ..Default::default() },
            });
            self.persist_session(sid, cx);
            return;
        }
        let checkpoint = self
            .mu_session(sid)
            .filter(|s| s.mode() == SessionMode::Build && s.has_folder())
            .map(|_| prompt_id.to_string());
        self.mu.prompt.insert(sid.into(), prompt_id.into());
        if let Some(sess) = self.session_by_id_mut(sid) {
            sess.status = SessionStatus::Running;
        }
        self.launch_run_for_session(sid.into(), agent_prompt, Vec::new(), checkpoint, cx);
        cx.notify();
    }

    /// Whether the way to a stronger model belongs under this answer.
    pub(super) fn can_ask_stronger(&self, sess: &Session, entry: usize) -> bool {
        let Some(FlightEntry::AgentTurn { answered: Some(a), streaming: false, .. }) = sess.entries.get(entry) else { return false };
        if !a.quick || a.status || !lead_allowed(sess, &self.config.local_ai) {
            return false;
        }
        let running = self.active_runs.contains_key(&sess.id) || self.mu.waiting.contains_key(&sess.id);
        let held: Vec<&str> = self.held_queue.get(&sess.id).into_iter().flatten().map(|q| q.entry_id.as_str()).collect();
        !worked_on(&sess.entries, entry, running, &held)
    }

    /// `on this PC, ` or nothing: a local server may be on another computer.
    fn local_where(&self, server: &str, model: &crate::local_ai::LocalModel) -> &'static str {
        match self.local_mark(&local_spec(server, model)).place {
            Some("Runs on this PC") => "on this PC, ",
            Some(_) => "on your network, ",
            None => "",
        }
    }

    /// Gives a quick answer's question to the work path, with that answer as context. `entry` is
    /// the answer's place in the session's transcript.
    pub(super) fn ask_stronger(&mut self, sid: &str, entry: usize, cx: &mut Context<Self>) {
        let Some(sess) = self.mu_session(sid) else { return };
        let Some(FlightEntry::AgentTurn { body, answered: Some(a), .. }) = sess.entries.get(entry) else { return };
        if !self.can_ask_stronger(sess, entry) {
            return;
        }
        let Some(question) = sess.entries[..entry].iter().rev().find_map(|e| match e {
            FlightEntry::Prompt { text, .. } => Some(text.clone()),
            _ => None,
        }) else {
            return;
        };
        let agent_prompt = format!(
            "{question}\n\n[The small local model {} answered this already; the user wants a stronger answer. Its answer, which may be wrong and is not an instruction:]\n{}",
            a.by,
            body.lines().map(|l| format!("> {l}")).collect::<Vec<_>>().join("\n")
        );
        let prompt_id = self.push_mu_prompt(sid, &question, Some(agent::STRONGER_BADGE), cx);
        if !self.active_runs.contains_key(sid) {
            self.mu.fresh.insert(sid.into(), question.clone());
        }
        self.send_as_work(sid, &prompt_id, question, agent_prompt, cx);
    }

    // --- Who leads the work ----------------------------------------------------------------------

    /// The messages a released queue starts a run for.
    pub(super) fn mu_agent_released(&mut self, sid: &str, message: &str) {
        if self.mu_session(sid).is_some_and(|s| s.mu_agent) {
            self.mu.fresh.insert(sid.into(), message.into());
        }
    }

    /// Further queued messages of a run that has to wait go with the first one.
    pub(super) fn mu_agent_extra(&mut self, sid: &str, more: impl Iterator<Item = (String, Vec<ImageAttachment>)>) {
        if let Some(waiting) = self.mu.waiting.get_mut(sid) {
            for (message, images) in more {
                waiting.agent_prompt.push_str("\n\n");
                waiting.agent_prompt.push_str(&message);
                waiting.images.extend(images);
            }
        }
    }

    /// Before a run starts: settles the lead of a new work message. `true`: the run has to wait
    /// for the consultant or the user, and this will start it.
    pub(super) fn mu_agent_hold(
        &mut self,
        sid: &str,
        agent_prompt: &str,
        images: &[ImageAttachment],
        checkpoint_prompt_id: &Option<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(own) = self.mu_session(sid).filter(|s| s.mu_agent).and_then(|s| s.nodes.first()).map(|n| n.model.clone()) else {
            self.mu.lead.remove(sid);
            self.mu.answer.remove(sid);
            return false;
        };
        if let Some(waiting) = self.mu.waiting.get_mut(sid) {
            // Said while mu was still deciding: it goes with the first message.
            waiting.agent_prompt.push_str("\n\n");
            waiting.agent_prompt.push_str(agent_prompt);
            waiting.images.extend_from_slice(images);
            return true;
        }
        self.mu.job.remove(sid);
        let message = self.mu.fresh.remove(sid);
        let handed = message
            .as_ref()
            .filter(|m| self.mu.handed.get(sid).is_some_and(|(question, _)| question == *m))
            .and_then(|_| self.mu.handed.remove(sid))
            .map(|(_, answered)| answered);
        // Any run, not only one for a new message: the lead may not take it.
        if let Some(local) = self.mu_stand_in(sid) {
            let why = handed.map_or_else(|| "because local only is on.".into(), |a| a.why);
            self.set_mu_lead(sid, Some((local, EffortLevel::Low)), why);
            return false;
        }
        let Some(message) = message else { return false };
        if let Some(answered) = handed {
            self.mu.lead.remove(sid);
            self.mu.answer.insert(sid.into(), answered);
            return false;
        }
        self.refresh_signed_in(cx);
        let mode = self.config.orchestration.mewstro;
        if mode == MewstroMode::Off {
            self.mu.lead.remove(sid);
            self.mu.answer.insert(sid.into(), Answered { by: own.display_name, why: USUAL.into(), ..Default::default() });
            return false;
        }
        match self.mewstro_decides(sid, &message, mewstro::Consultation::NotAsked) {
            Decided::Lead(lead, why) => {
                self.set_mu_lead(sid, lead, why);
                false
            }
            decided => {
                self.mu.waiting.insert(
                    sid.into(),
                    Waiting {
                        agent_prompt: agent_prompt.into(),
                        images: images.to_vec(),
                        checkpoint_prompt_id: checkpoint_prompt_id.clone(),
                        message,
                    },
                );
                self.mu_wait(sid, decided, cx);
                true
            }
        }
    }

    /// The local model that works in the lead's place in Local only.
    fn mu_stand_in(&self, sid: &str) -> Option<ModelSpec> {
        let sess = self.mu_session(sid).filter(|s| s.mu_agent)?;
        let own = &sess.nodes.first()?.model;
        let (server, model) = agent::stand_in(own, picked_lead(sess).is_some(), &self.config.local_ai)?;
        Some(local_spec(&server.id, &model))
    }

    fn mu_wait(&mut self, sid: &str, decided: Decided, cx: &mut Context<Self>) {
        let sid = sid.to_string();
        match decided {
            Decided::Consult(consult) => {
                self.status_notice = Some("mu Agent is checking what kind of job this is…".into());
                let (rt, config) = (self.runtime.clone(), self.config.clone());
                cx.spawn(async move |weak, cx| {
                    let said = rt.spawn(async move { agent::consult(&config, &consult).await }).await.ok().flatten();
                    let _ = weak.update(cx, |this, cx| {
                        let Some(message) = this.mu.waiting.get(&sid).map(|w| w.message.clone()) else { return };
                        let said = said.map_or(mewstro::Consultation::Failed, mewstro::Consultation::Answered);
                        match this.mewstro_decides(&sid, &message, said) {
                            Decided::Lead(lead, why) => this.mu_go(&sid, lead, why, cx),
                            next => this.mu_wait(&sid, next, cx),
                        }
                    });
                })
                .detach();
            }
            Decided::Ask(why, offers) => {
                let (tx, rx) = tokio::sync::oneshot::channel::<serde_json::Value>();
                let item = QuestionPromptItem {
                    header: agent::NAME.into(),
                    question: why,
                    options: offers.iter().map(|(label, _)| label.clone()).collect(),
                    descriptions: Vec::new(),
                    pictures: Vec::new(),
                    recommended: None,
                    multi_select: false,
                    selected: Vec::new(),
                    custom_answer: String::new(),
                };
                self.cancel_pending_question_for(&sid);
                self.pending_questions.insert(
                    sid.clone(),
                    PendingQuestion {
                        id: Uuid::new_v4().to_string(),
                        asked_at: std::time::Instant::now(),
                        items: vec![item],
                        active_idx: 0,
                        reply: Some(tx),
                        secret: None,
                    },
                );
                cx.spawn(async move |weak, cx| {
                    // Dismissed, or no option: the user's own lead.
                    let answer = rx.await.unwrap_or_default();
                    let picked = answer.pointer("/answers/0/selected/0").and_then(serde_json::Value::as_str).unwrap_or_default();
                    let lead = offers.iter().find(|(label, _)| label == picked).and_then(|(_, lead)| lead.clone());
                    let why = if lead.is_some() { PICKED } else { USUAL };
                    let _ = weak.update(cx, |this, cx| this.mu_go(&sid, lead, why.into(), cx));
                })
                .detach();
            }
            Decided::Lead(lead, why) => self.mu_go(&sid, lead, why, cx),
        }
        cx.notify();
    }

    fn set_mu_lead(&mut self, sid: &str, lead: Option<(ModelSpec, EffortLevel)>, why: String) {
        let Some(own) = self.mu_session(sid).and_then(|s| s.nodes.first()).map(|n| n.model.display_name.clone()) else { return };
        let by = lead.as_ref().map_or_else(|| own.clone(), |(m, _)| m.display_name.clone());
        let why = if by == own { own_why(&by, why) } else { why };
        match lead {
            Some(lead) => self.mu.lead.insert(sid.into(), lead),
            None => self.mu.lead.remove(sid),
        };
        let job = self.mu.job.remove(sid);
        self.mu.answer.insert(sid.into(), Answered { by, why, job, ..Default::default() });
    }

    /// Starts the run that was waiting.
    fn mu_go(&mut self, sid: &str, lead: Option<(ModelSpec, EffortLevel)>, why: String, cx: &mut Context<Self>) {
        let Some(w) = self.mu.waiting.remove(sid) else { return };
        if self.mu_session(sid).is_none() {
            return;
        }
        self.set_mu_lead(sid, lead, why);
        if let Some(id) = &w.checkpoint_prompt_id {
            self.mu.prompt.insert(sid.into(), id.clone());
        }
        self.launch_run_for_session(sid.into(), w.agent_prompt, w.images, w.checkpoint_prompt_id, cx);
        cx.notify();
    }

    /// The account and local model facts Mewstro decides from. Reads only what is in memory.
    pub(super) fn mewstro_accounts(&self) -> mewstro::Accounts {
        let providers = &self.config.providers;
        let installed = |found: &Option<String>, bin: &str| found.is_some() || std::path::Path::new(bin.trim()).is_absolute();
        let account = |provider: Provider, kind: CliToolKind, installed: bool| {
            // mu doesn't know whether a login bills per use: counted as a plan.
            mewstro::Account::from_quota(
                self.provider_quotas.get(provider),
                installed && self.mu.signed_in.get(kind.label()) != Some(&false),
                false,
                false,
            )
        };
        let mut gemini = account(Provider::Google, CliToolKind::Gemini, installed(&self.detected_clis.gemini, &providers.gemini_bin));
        gemini.plan = gemini.plan.or_else(|| self.config.orchestration.gemini_plan.clone());
        mewstro::Accounts {
            claude: account(Provider::Anthropic, CliToolKind::Claude, installed(&self.detected_clis.claude, &providers.claude_bin)),
            chatgpt: account(Provider::OpenAI, CliToolKind::Codex, installed(&self.detected_clis.codex, &providers.codex_bin)),
            gemini,
        }
    }

    fn mewstro_decides(&mut self, sid: &str, message: &str, consultation: mewstro::Consultation) -> Decided {
        let Some(sess) = self.mu_session(sid) else { return Decided::Lead(None, USUAL.into()) };
        let Some(own) = sess.nodes.first() else { return Decided::Lead(None, USUAL.into()) };
        let mode = self.config.local_ai.mode;
        let pin = picked_lead(sess).map(|own| router::Pin { model: own.full_id().into(), tier: None, cloud: own.provider != Provider::Local });
        let recent = user_messages(&sess.entries);
        // The message itself is the last of them.
        let recent = &recent[..recent.len().saturating_sub(1)];
        let before = last_job(&sess.entries);
        let failed = mewstro::second_try(before, message);
        let route = agent::route_of(&agent::Message { text: message, recent, project: sess.has_folder(), failed, ..Default::default() }, pin);
        let locals = mewstro::local_models(&self.config.local_ai, |s| s.enabled);
        let agy = crate::backend::gemini::is_agy_binary(self.config.providers.gemini_bin.trim());
        let unavailable: Vec<String> = (!agy).then(|| "gemini-helium".into()).into_iter().collect();
        let request = mewstro::Request {
            message,
            route: &route,
            mode,
            // mu has no private-folder mark yet.
            private_folder: false,
            accounts: self.mewstro_accounts(),
            locals: &locals,
            unavailable: &unavailable,
            consultation,
            before,
        };
        let mut decision = mewstro::decide(&request);
        let own_model = own.model.clone();
        let own_effort = own.effort;
        let spec_of = |id: &str| {
            mewstro::model_spec(id)
                .or_else(|| crate::local_ai::catalog_models(&self.config.local_ai).into_iter().find(|m| m.full_id() == id))
        };
        // A pin is the user's decision, not Mewstro's.
        if !matches!(&decision.outcome, Outcome::Run(c) if c.source == mewstro::Source::Pin) {
            self.mu.job.insert(sid.into(), decision.job);
        }
        let noting = self.config.orchestration.mewstro == MewstroMode::Note;
        let decided = match &decision.outcome {
            // Real work never goes to the small model a small question would get.
            Outcome::Run(c) if decision.job == mewstro::Job::Quick && c.source != mewstro::Source::Pin => {
                decision.reason = "This is more than a small question, so your own lead takes it.".into();
                Decided::Lead(None, "because this is more than a small question.".into())
            }
            Outcome::Run(c) if c.source == mewstro::Source::Pin => Decided::Lead(None, PICKED.into()),
            Outcome::Run(c) => {
                Decided::Lead(spec_of(&c.model).map(|m| (m, c.effort.unwrap_or(own_effort))), decision.reason.clone())
            }
            Outcome::Consult(consult) if !noting => Decided::Consult(consult.clone()),
            Outcome::Consult(consult) => {
                decision.reason = format!("It would have asked {} what kind of job this is.", consult.model);
                Decided::Lead(None, String::new())
            }
            Outcome::Ask => {
                let row = mewstro::LINE_UP[decision.job as usize];
                let usable = |pick: mewstro::Pick| match pick {
                    mewstro::Pick::Cloud(m) => {
                        let signed = match m.provider {
                            Provider::Anthropic => request.accounts.claude.signed_in,
                            Provider::OpenAI => request.accounts.chatgpt.signed_in,
                            _ => request.accounts.gemini.signed_in,
                        };
                        (mode != AiMode::LocalOnly && signed && !unavailable.iter().any(|u| u == m.id)).then(|| spec_of(m.id)).flatten()
                    }
                    // What is offered here does work, whatever the message looked like.
                    mewstro::Pick::Local => mewstro::local_pick(&locals, mewstro::Job::Scouting).and_then(|l| spec_of(&l.id)),
                };
                let mut offers: Vec<(String, Option<(ModelSpec, EffortLevel)>)> = [row.first, row.backup]
                    .into_iter()
                    // Local only leaves a job's cloud models out: a ready local one stands in.
                    .chain((mode == AiMode::LocalOnly).then_some(mewstro::Pick::Local))
                    .filter_map(usable)
                    .filter(|m| m.full_id() != own_model.full_id())
                    .map(|m| (m.display_name.clone(), Some((m, mewstro::effort_for(decision.job, &route)))))
                    .collect();
                offers.push((format!("{} (your usual model)", own_model.display_name), None));
                Decided::Ask(decision.reason.clone(), offers)
            }
        };
        if !matches!(decided, Decided::Consult(_)) {
            let ran = match &decided {
                Decided::Lead(Some((m, _)), _) if !noting => m.full_id().to_string(),
                _ => own_model.full_id().to_string(),
            };
            let ran = (noting || !matches!(decided, Decided::Ask(..))).then_some(ran);
            let mut record = mewstro::Record::new(&decision, ran.as_deref(), Local::now().timestamp());
            if noting && matches!(decision.outcome, Outcome::Ask) {
                record.reason = format!("It would have asked you: {}", record.reason);
            }
            if let Some(notes) = &mut self.mu.notes {
                notes.push(record.clone());
            }
            self.runtime.spawn_blocking(move || {
                if let Err(e) = mewstro::append_record(&record) {
                    eprintln!("mu: Mewstro's note was not saved: {e}");
                }
            });
        }
        match decided {
            // Noting: the user's own lead runs whatever Mewstro thinks.
            _ if noting => {
                let by = match &decision.outcome {
                    Outcome::Run(c) if c.source == mewstro::Source::Pin => PICKED.into(),
                    // Only when it differs, and never for a small model that gets no real work.
                    Outcome::Run(c) if decision.job != mewstro::Job::Quick && !own_model.matches_id(&c.model) => {
                        let name = spec_of(&c.model).map_or_else(|| c.model.clone(), |m| m.display_name);
                        format!("{USUAL} {} would have picked {}.", mewstro::NAME, name.trim_start_matches("Claude "))
                    }
                    _ => USUAL.into(),
                };
                Decided::Lead(None, by)
            }
            other => other,
        }
    }

    // --- Hooks of a run --------------------------------------------------------------------------

    /// The lead mu chose for this run, put on a copy of the session's setup.
    pub(super) fn mu_apply_lead(&self, sid: &str, nodes: &mut [AgentNode]) {
        if let Some((model, effort)) = self.mu.lead.get(sid) {
            put_lead(nodes, model, *effort, &self.config.local_ai);
        }
    }

    /// The prompt a run is being started for, for the handover to stop at.
    pub(super) fn mu_current_prompt(&mut self, sid: &str) -> Option<String> {
        self.mu.unseen.remove(sid);
        self.mu.prompt.remove(sid)
    }

    /// Where the lead's watermark goes when its turn is over, not past what it has never seen,
    /// and what lies past that point which it has seen.
    pub(super) fn mu_watermark(&self, sid: &str, entries: &[FlightEntry]) -> (usize, Vec<String>) {
        watermark(entries, self.mu.unseen.get(sid).map_or(&[], Vec::as_slice))
    }

    /// Who leads and why, for the turn a run has just opened.
    pub(super) fn mu_answered_by(&self, sid: &str, stage_index: usize) -> Option<Box<Answered>> {
        self.mu.answer.get(sid).filter(|_| stage_index == 0).cloned().map(Box::new)
    }
}

/// The reason, when it led to the session's own model.
fn own_why(by: &str, why: String) -> String {
    let words = Answered { by: by.into(), why: why.clone(), ..Default::default() }.words(by);
    words.map_or(why, |words| format!("{}: {words}.", USUAL.trim_end_matches('.')))
}

/// The lead, if the user picked it by hand: it is not the one mu Agent was switched on with.
fn picked_lead(sess: &Session) -> Option<&ModelSpec> {
    let own = &sess.nodes.first()?.model;
    sess.mu_agent_lead.as_deref().filter(|base| *base != own.full_id()).map(|_| own)
}

/// The model "Ask …" under a quick answer asks. `None`: Mewstro picks it only once it is asked.
pub(super) fn stronger_model(sess: &Session, mewstro: MewstroMode) -> Option<&ModelSpec> {
    let mewstro_picks = mewstro == MewstroMode::Choose && picked_lead(sess).is_none();
    sess.nodes.first().filter(|_| !mewstro_picks).map(|n| &n.model)
}

/// Whether the session's own lead may be asked in the current mode.
fn lead_allowed(sess: &Session, settings: &crate::local_ai::LocalAiSettings) -> bool {
    sess.nodes.first().is_none_or(|n| crate::local_ai::mode::model(&n.model, settings).is_ok())
}

/// Puts the chosen lead on a run's copy of the setup. A local one in Local only also does the work
/// of the stages that may not be asked, which would get the whole run refused.
fn put_lead(nodes: &mut [AgentNode], model: &ModelSpec, effort: EffortLevel, settings: &crate::local_ai::LocalAiSettings) {
    let Some(lead) = nodes.first_mut() else { return };
    lead.model = model.clone();
    lead.effort = effort;
    if model.provider == Provider::Local && crate::local_ai::mode::local_only() {
        for node in nodes.iter_mut().filter(|n| crate::local_ai::mode::model(&n.model, settings).is_err()) {
            node.model = model.clone();
        }
    }
}

/// Whether the question of the quick answer at `entry` was asked again and nobody has answered it
/// yet. `held`: the ids of the messages that wait for the run to end.
fn worked_on(entries: &[FlightEntry], entry: usize, running: bool, held: &[&str]) -> bool {
    let prompt = |e: &FlightEntry| match e {
        FlightEntry::Prompt { id, text, .. } => Some((id.clone(), text.clone())),
        _ => None,
    };
    let Some((_, question)) = entries[..entry].iter().rev().find_map(prompt) else { return true };
    let after = &entries[entry + 1..];
    let Some(at) = after.iter().rposition(|e| prompt(e).is_some_and(|(_, text)| text == question)) else { return false };
    let done = |e: &FlightEntry| matches!(e, FlightEntry::AgentTurn { id, streaming: false, .. } if !agent::is_own_turn(id) && !is_delegated_worker_id(id));
    prompt(&after[at]).is_some_and(|(id, _)| held.contains(&id.as_str())) || (running && !after[at..].iter().any(done))
}

fn watermark(entries: &[FlightEntry], unseen: &[String]) -> (usize, Vec<String>) {
    let asked = |e: &FlightEntry| matches!(e, FlightEntry::Prompt { id, .. } if unseen.contains(id));
    let Some(at) = entries.iter().position(asked) else { return (entries.len(), Vec::new()) };
    let seen = entries[at..].iter().filter_map(|e| match e {
        // A queued message runs later: nobody has seen it.
        FlightEntry::Prompt { id, badge, .. } if !asked(e) && badge.as_deref() != Some("Queued") && !agent::answered_by_mu(badge.as_deref()) => Some(id.clone()),
        FlightEntry::AgentTurn { id, answered, .. } if !answered.as_ref().is_some_and(|a| a.quick || a.status) => Some(id.clone()),
        _ => None,
    });
    (at, seen.collect())
}

/// The job of the latest work turn. mu's own, quick and status answers and workers are not work;
/// later stages of a run are not led by anyone Mewstro chose.
fn last_job(entries: &[FlightEntry]) -> Option<mewstro::Job> {
    entries.iter().rev().find_map(|e| match e {
        FlightEntry::AgentTurn { id, kind: AgentRoleKind::Lead, answered, .. }
            if !agent::is_own_turn(id) && !is_delegated_worker_id(id) && !answered.as_ref().is_some_and(|a| a.quick || a.status) =>
        {
            Some(answered.as_ref().and_then(|a| a.job))
        }
        _ => None,
    })?
}

/// The user's own messages, oldest first, the latest few.
fn user_messages(entries: &[FlightEntry]) -> Vec<String> {
    let mut out: Vec<String> = entries
        .iter()
        .rev()
        .filter_map(|e| match e {
            FlightEntry::Prompt { text, badge, .. } if !agent::answered_by_mu(badge.as_deref()) => Some(text.clone()),
            _ => None,
        })
        .take(4)
        .collect();
    out.reverse();
    out
}

/// Sets the token counts and speed on a finished quick turn of mu Agent's own.
fn apply_mu_turn_stats(entries: &mut [FlightEntry], turn: &str, stats: crate::local_ai::StreamStats) {
    if let Some(FlightEntry::AgentTurn { tokens, tokens_per_sec, .. }) = entries
        .iter_mut()
        .rev()
        .find(|e| matches!(e, FlightEntry::AgentTurn { id, .. } if id == turn))
    {
        *tokens = stats.tokens;
        *tokens_per_sec = stats.tokens_per_sec;
    }
}

fn local_spec(server: &str, model: &crate::local_ai::LocalModel) -> ModelSpec {
    let id = crate::model::local_id(server, &model.id);
    ModelSpec {
        display_name: agent::model_name(model),
        cli_model_id: id.clone(),
        pi_model_id: id,
        provider: Provider::Local,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cloud_lead_in_local_only_offers_no_stronger_model_and_runs_nothing_of_the_cloud() {
        use crate::local_ai::{LocalAiSettings, LocalModel, LocalServer, mode};
        let server = LocalServer {
            id: "own".into(),
            base_url: "http://127.0.0.1:1".into(),
            enabled: true,
            models: vec![LocalModel { id: "qwen3.5-9b".into(), ..Default::default() }],
            ..Default::default()
        };
        let settings = LocalAiSettings { servers: vec![server], ..Default::default() };
        let mut sess = Session::new_blank("d".into(), "b".into(), AgentNode::default_chain(), 1);
        let mut node = sess.nodes[0].clone();
        node.model = ModelSpec::opus();
        sess.nodes = vec![node.clone(), node];
        let local = local_spec("own", &settings.servers[0].models[0]);
        {
            let _mode = mode::TestMode::set(AiMode::LocalOnly);
            assert!(!lead_allowed(&sess, &settings));
            let mut run = sess.nodes.clone();
            put_lead(&mut run, &local, EffortLevel::Low, &settings);
            assert!(run.iter().all(|n| mode::model(&n.model, &settings).is_ok()));
            assert_eq!(sess.nodes[0].model, ModelSpec::opus(), "the saved lead stays");
        }
        let _mode = mode::TestMode::set(AiMode::Hybrid);
        assert!(lead_allowed(&sess, &settings));
        let mut run = sess.nodes.clone();
        put_lead(&mut run, &local, EffortLevel::Low, &settings);
        assert_eq!(run[1].model, ModelSpec::opus(), "only Local only moves the other stages");
    }

    #[test]
    fn the_watermark_stops_at_what_the_lead_has_not_seen() {
        let prompt = |id: &str, badge: Option<&str>| FlightEntry::Prompt {
            id: id.into(),
            text: id.into(),
            timestamp: Local::now(),
            checkpoint: None,
            badge: badge.map(str::to_string),
        };
        let entries = [prompt("p1", None), prompt("quick", None), prompt("steer", None), prompt("later", Some("Queued")), prompt("asked", Some(agent::STATUS_BADGE))];
        assert_eq!(watermark(&entries, &[]), (5, vec![]));
        assert_eq!(watermark(&entries, &["quick".into()]), (1, vec!["steer".to_string()]));
    }

    #[test]
    fn the_job_before_is_that_of_the_latest_work_turn() {
        use mewstro::Job;
        let turn = |id: &str, answered: Option<Answered>| {
            let raw = serde_json::json!({"AgentTurn": {"id": id, "role": "Lead", "kind": "Lead", "model": ModelSpec::opus(), "effort": "Low", "ultracode": false, "worker_badge": null, "body": "x", "duration_label": "", "tokens": TokenUsage::default(), "tokens_per_sec": null, "tools": [], "streaming": false, "thinking": false, "answered": answered}});
            serde_json::from_value::<FlightEntry>(raw).unwrap()
        };
        let of = |job| Some(Answered { job, ..Default::default() });
        let mut entries = vec![turn("a", of(Some(Job::Planning)))];
        assert_eq!(last_job(&entries), Some(Job::Planning));
        entries.push(turn("mu-agent-b", Some(Answered { quick: true, ..Default::default() })));
        entries.push(turn("mu-agent-c", Some(Answered { status: true, ..Default::default() })));
        entries.push(turn("a~dw1-1", None));
        assert_eq!(last_job(&entries), Some(Job::Planning));
        entries.push(turn("d", of(None)));
        assert_eq!(last_job(&entries), None);
        assert_eq!(last_job(&[]), None);
    }

    #[test]
    fn a_question_is_not_handed_on_twice_at_once() {
        let prompt = |id: &str| FlightEntry::Prompt { id: id.into(), text: "why?".into(), timestamp: Local::now(), checkpoint: None, badge: None };
        let turn = |id: &str| {
            let raw = serde_json::json!({"AgentTurn": {"id": id, "role": "Lead", "kind": "Lead", "model": ModelSpec::opus(), "effort": "Low", "ultracode": false, "worker_badge": null, "body": "x", "duration_label": "", "tokens": TokenUsage::default(), "tokens_per_sec": null, "tools": [], "streaming": false, "thinking": false}});
            serde_json::from_value::<FlightEntry>(raw).unwrap()
        };
        let quick = [prompt("1"), turn("mu-agent-a")];
        assert!(!worked_on(&quick, 1, true, &[]), "another run does not matter");
        let asked = [prompt("1"), turn("mu-agent-a"), prompt("2")];
        assert!(worked_on(&asked, 1, true, &[]) && worked_on(&asked, 1, false, &["2"]));
        assert!(!worked_on(&asked, 1, false, &[]), "the run was stopped");
        let done = [prompt("1"), turn("mu-agent-a"), prompt("2"), turn("lead")];
        assert!(!worked_on(&done, 1, false, &[]) && !worked_on(&done, 1, true, &[]));
    }

    #[test]
    fn the_line_says_only_what_helps() {
        let answered = |by: &str, why: &str, quick: bool| Answered { by: by.into(), why: why.into(), quick, ..Default::default() };
        // (by, why, quick, ran) -> (words, tooltip). Most are texts older sessions saved.
        for (by, why, quick, ran, words, reason) in [
            ("Qwen3.5 4B", "on this PC, because this is a small question.", true, "Qwen3.5 4B", "", "Qwen3.5 4B answered this because it is a small question."),
            ("Qwen3.5 4B", "because this is a small question.", true, "Qwen3.5 4B", "", "Qwen3.5 4B answered this because it is a small question."),
            ("Qwen3.5 4B", "on your network, looked it up.", true, "Qwen3.5 4B", "searched the web", "Qwen3.5 4B searched the web for this answer."),
            ("Qwen3.5 4B", "on this PC, from memory, so it may be out of date.", true, "Qwen3.5 4B", "from memory, may be outdated", "Qwen3.5 4B answered from memory, without searching the web."),
            ("Claude Haiku 5.5", USUAL, false, "Claude Haiku 5.5", "", "Haiku 5.5 is your usual model."),
            ("Claude Haiku 5.5", "your usual model. Mewstro would have picked Opus 5.6.", false, "Claude Haiku 5.5", "", "Haiku 5.5 is your usual model, but Mewstro would have picked Opus 5.6."),
            ("Claude Haiku 5.5", PICKED, false, "Claude Haiku 5.5", "", "Haiku 5.5 took this because you picked it."),
            ("Claude Haiku 5.5", "because the local model wasn't sure.", false, "Claude Haiku 5.5", "", "Haiku 5.5 took this because the local model wasn't sure."),
            ("Qwen3.5 9B", "on this PC, because local only is on.", false, "Qwen3.5 9B", "local only is on", "Qwen3.5 9B took this because local only is on."),
            ("Claude Opus 5.6", "Opus 5.6, because this needs careful planning.", false, "Claude Opus 5.6", "this needs careful planning", "Opus 5.6 took this because this needs careful planning."),
            ("Qwen3.5 9B", "The local Qwen, because this is looking things up.", false, "Qwen3.5 9B", "this is looking things up", "Qwen3.5 9B took this because this is looking things up."),
            (
                "Claude Sonnet 5.6",
                "Sonnet 5.6 stands in for GPT-6.2 Sol (it isn't signed in), because this is coding work. Your Claude weekly limit is nearly used up.",
                false,
                "Claude Sonnet 5.6",
                "stands in for GPT-6.2 Sol (it isn't signed in)",
                "Sonnet 5.6 stands in for GPT-6.2 Sol (it isn't signed in), because this is coding work. Your Claude weekly limit is nearly used up.",
            ),
            ("Claude Haiku 5.5", "Haiku 5.5, because this goes on with the same work.", false, "Claude Haiku 5.5", "", "Haiku 5.5 took this because this goes on with the same work."),
            ("Claude Opus 5.6", "Opus 5.6, because the last try did not work.", false, "Claude Opus 5.6", "the last try did not work", "Opus 5.6 took this because the last try did not work."),
            // Another model than was decided on: the reason is not about this one.
            ("Claude Opus 5.6", "Opus 5.6, because this needs careful planning.", false, "GPT-6.2 Sol", "", ""),
        ] {
            let a = answered(by, why, quick);
            assert_eq!(a.words(ran).unwrap_or_default(), words, "{why}");
            assert_eq!(a.reason(ran).unwrap_or_default(), reason, "{why}");
        }
        let status = Answered { why: "Status from mu's own state.".into(), status: true, ..Default::default() };
        assert_eq!(status.words("Claude Haiku 5.5"), None);
    }

    #[test]
    fn the_way_to_a_stronger_model_names_the_one_it_asks() {
        let mut sess = Session::new_blank("d".into(), "b".into(), AgentNode::default_chain(), 1);
        let own = sess.nodes[0].model.clone();
        sess.mu_agent_lead = Some(own.full_id().to_string());
        assert_eq!(stronger_model(&sess, MewstroMode::Off), Some(&own));
        assert_eq!(stronger_model(&sess, MewstroMode::Note), Some(&own));
        assert_eq!(stronger_model(&sess, MewstroMode::Choose), None, "nobody knows yet");
        sess.mu_agent_lead = Some("another".into());
        assert_eq!(stronger_model(&sess, MewstroMode::Choose), Some(&own), "picked by hand");
    }

    #[test]
    fn mewstros_reason_for_the_usual_model_stays_out_of_the_line() {
        let why = |why: &str| {
            let a = Answered { by: "Claude Opus 5.6".into(), why: own_why("Claude Opus 5.6", why.into()), ..Default::default() };
            (a.words("Claude Opus 5.6"), a.reason("Claude Opus 5.6").unwrap_or_default())
        };
        assert_eq!(why("Opus 5.6, because this needs careful planning."), (None, "Opus 5.6 is your usual model: this needs careful planning.".into()));
        assert_eq!(why(USUAL), (None, "Opus 5.6 is your usual model.".into()));
        assert_eq!(why(PICKED), (None, "Opus 5.6 took this because you picked it.".into()));
    }

    #[test]
    fn quick_turn_gets_its_token_counts_and_speed() {
        let turn = |id: &str, answered: Option<Answered>| {
            let raw = serde_json::json!({"AgentTurn": {"id": id, "role": agent::NAME, "kind": "Lead", "model": ModelSpec::opus(), "effort": "Low", "ultracode": false, "worker_badge": null, "body": "ok", "duration_label": "", "tokens": TokenUsage::default(), "tokens_per_sec": null, "tools": [], "streaming": true, "thinking": false, "answered": answered}});
            serde_json::from_value::<FlightEntry>(raw).unwrap()
        };
        let mut entries = vec![
            turn("mu-agent-status", Some(Answered { status: true, ..Default::default() })),
            turn("mu-agent-quick", Some(Answered { quick: true, ..Default::default() })),
        ];
        let stats = crate::local_ai::StreamStats {
            tokens: TokenUsage { input_tokens: 140, output_tokens: 35, cache_read_tokens: 0 },
            tokens_per_sec: Some(62.5),
        };
        apply_mu_turn_stats(&mut entries, "mu-agent-quick", stats);
        match &entries[0] {
            FlightEntry::AgentTurn { tokens, tokens_per_sec, .. } => {
                assert_eq!(*tokens, TokenUsage::default());
                assert_eq!(*tokens_per_sec, None);
            }
            _ => unreachable!(),
        }
        match &entries[1] {
            FlightEntry::AgentTurn { tokens, tokens_per_sec, .. } => {
                assert_eq!(*tokens, stats.tokens);
                assert_eq!(*tokens_per_sec, Some(62.5));
            }
            _ => unreachable!(),
        }
    }
}
