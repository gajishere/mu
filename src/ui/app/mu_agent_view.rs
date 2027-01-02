//! What mu Agent looks like: its row in the model picker, the line under its answers, and Mewstro
//! in the settings. What it does is in `mu_agent.rs`.

use super::*;
use crate::mewstro::{self, Job, Pick, Record};
use crate::model::Answered;
use crate::mu_agent::{self as agent, MewstroMode};
use crate::ui::a11y::{a11y_button, a11y_option, activation_key, settings_controls_interactive};
use crate::ui::fluid_controls::{lerp_rgba, transparent_of};
use crate::ui::palette::corner;
use crate::ui::primitives::{BadgeTone, ButtonVariant, action_button, status_badge};
use crate::ui::theme::ts;
use super::mu_agent::stronger_model;

pub(super) const ICON: &str = "icons/mu-agent.svg";
const LINE: &str = "Answers easy things itself and finds the right AI for the rest.";
/// How many notes the settings list.
const SHOWN_NOTES: usize = 8;

fn job_name(job: Job) -> &'static str {
    match job {
        Job::Planning => "Planning and hard problems",
        Job::Coding => "Coding",
        Job::Design => "Design",
        Job::Scouting => "Looking things up",
        Job::Research => "Research",
        Job::Quick => "Small questions",
        Job::SecondOpinion => "Second opinion",
    }
}

fn when(at_unix: i64, now: chrono::DateTime<Local>) -> String {
    let Some(at) = chrono::DateTime::from_timestamp(at_unix, 0).map(|t| t.with_timezone(&Local)) else { return String::new() };
    at.format(if at.date_naive() == now.date_naive() { "Today %H:%M" } else { "%-d %b %H:%M" }).to_string()
}

impl MuApp {
    pub(super) fn mu_icon(&self, size: f32, vis: Option<FluidControlVisuals>) -> AnyElement {
        let p = self.palette();
        let icon = svg().path(ICON).size(px(size)).flex_shrink_0().text_color(p.readable_mark(p.signal));
        match vis {
            Some(vis) => vis.apply_to_svg(icon),
            None => icon,
        }
        .into_any_element()
    }

    /// Whether this stage of the open session is mu Agent's: the first one, while it is on.
    pub(super) fn is_mu_node(&self, node_id: &str) -> bool {
        let sess = self.active_session();
        sess.mu_agent && sess.nodes.first().is_some_and(|n| n.id == node_id)
    }

    // --- The picker -----------------------------------------------------------------------------

    /// Whether the picker of this stage begins with mu Agent.
    pub(super) fn has_mu_row(&self, node_id: &str) -> bool {
        let typed = self.agent_setup.model_search_query.trim().to_ascii_lowercase();
        self.active_session().nodes.first().is_some_and(|n| n.id == node_id)
            && self.agent_setup.model_provider_filter == crate::ui::agent_setup::ModelProviderFilter::All
            && agent::NAME.to_ascii_lowercase().contains(&typed)
    }

    fn mu_has_local(&self) -> bool {
        agent::local_model(&self.config.local_ai, None).is_some()
    }

    fn set_one_up(&self, id: &'static str, interactive: bool, cx: & Context<Self>) -> AnyElement {
        let p = self.palette();
        a11y_button(div().id(id), p.signal, "Set up a local model", interactive)
            .flex_shrink_0()
            .text_size(self.fs(11.))
            .font_medium()
            .text_color(p.signal_soft_fg)
            .cursor_pointer()
            .hover(|s| s.underline())
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_click(cx.listener(|this, _, window, cx| {
                cx.stop_propagation();
                this.open_local_ai(window, cx);
            }))
            .child("Set one up")
            .into_any_element()
    }

    pub(super) fn render_mu_row(&self, interactive: bool, lit: f32, cx: & Context<Self>) -> AnyElement {
        let p = self.palette();
        let on = self.active_session().mu_agent;
        let small = |text: &'static str| div().min_w_0().text_size(self.fs(11.)).line_height(px(15.)).text_color(p.ink_3).child(text);
        let base = if on { p.bg_2 } else { transparent_of(p.signal_soft) };
        let row = a11y_option(div().id("agent-setup-mu-agent"), p.signal, format!("{}: {LINE}", agent::NAME), on, interactive)
            .w_full()
            .px(px(8.))
            .py(px(6.))
            .rounded(corner(5.))
            .bg(lerp_rgba(base, p.signal_soft, lit))
            .flex()
            .gap_1p5()
            .when(interactive, |d| {
                d.cursor_pointer()
                    .on_hover(cx.listener(|this, over: &bool, _, cx| {
                        if *over && this.agent_setup.highlighted_model_idx != 0 {
                            this.agent_setup.highlighted_model_idx = 0;
                            cx.notify();
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                            this.pick_mu_agent(window, cx);
                        }),
                    )
                    .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                        if activation_key(&ev.keystroke).is_some() {
                            window.prevent_default();
                            cx.stop_propagation();
                            this.pick_mu_agent(window, cx);
                        }
                    }))
            })
            .child(div().h(px(16.)).flex().items_center().child(self.mu_icon(12., None)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(div().text_size(self.fs(12.)).line_height(px(16.)).font_medium().text_color(lerp_rgba(p.ink_1, p.signal_soft_fg, lit)).child(agent::NAME))
                    .child(small(LINE))
                    .when(!self.mu_has_local(), |d| {
                        d.child(
                            div()
                                .mt(px(3.))
                                .flex()
                                .flex_wrap()
                                .gap_x_1p5()
                                .child(small("No local model is ready: everything goes to the strong model."))
                                .child(self.set_one_up("agent-setup-mu-set-up", interactive, cx)),
                        )
                    }),
            )
            .child(div().w(px(12.)).h(px(16.)).flex_shrink_0().flex().items_center().when(on, |d| d.child(svg().path("icons/check.svg").size(px(11.)).text_color(p.signal_soft_fg))));
        div().w_full().pb(px(3.)).mb(px(1.)).border_b_1().border_color(p.line).child(row).into_any_element()
    }

    /// Under the picker while mu Agent is on: who does the bigger work.
    pub(super) fn render_mu_help(&self, node: &AgentNode, interactive: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let strong = self.local_mark(&node.model).name;
        let local = self.mu_has_local();
        let text = if !local {
            format!("Everything goes to {strong} until a local model is ready.")
        } else if self.config.orchestration.mewstro == MewstroMode::Choose {
            format!("{} picks the AI for bigger work.", mewstro::NAME)
        } else {
            format!("Bigger work goes to {strong}. To change that, pick another model, then {} again.", agent::NAME)
        };
        div()
            .pt(px(3.))
            .flex()
            .flex_wrap()
            .gap_x_1p5()
            .child(div().min_w_0().text_size(self.fs(11.)).line_height(px(15.)).text_color(p.ink_3).child(text))
            .when(!local, |d| d.child(self.set_one_up("agent-setup-mu-help-set-up", interactive, cx)))
            .into_any_element()
    }

    /// What a new session or chat begins with.
    pub(super) fn begin_with_mu_agent(orchestration: &crate::config::OrchestrationSettings, sess: &mut Session) {
        if orchestration.default_mu_agent && orchestration.default_template_id.is_none() {
            sess.mu_agent = true;
            sess.mu_agent_lead = sess.nodes.first().map(|n| n.model.full_id().to_string());
        }
    }

    // --- Under an answer --------------------------------------------------------------------------

    /// The words of the line under an answer. `None`: there is no line. The header of a run's turn
    /// names its model, so there the line is only for a reason.
    pub(super) fn answered_line(&self, own_turn: bool, model: &ModelSpec, ran: &str, a: &Answered) -> Option<String> {
        let words = a.words(ran);
        if own_turn {
            return (!a.status).then(|| words.unwrap_or_default());
        }
        let usual = self.active_session().nodes.first().is_some_and(|n| n.model.full_id() == model.full_id());
        words.filter(|_| !usual).map(|w| mewstro::capital(&w))
    }

    /// Who answered or why that one, and the way to a stronger model.
    pub(super) fn render_answered(&self, sid: &str, idx: usize, own_turn: bool, model: &ModelSpec, a: &Answered, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette();
        let mark = self.local_mark(model);
        let words = self.answered_line(own_turn, model, &mark.name, a)?;
        let icon = if own_turn { self.render_model_icon(model.provider, model.full_id(), 11.) } else { self.mu_icon(11., None) };
        let small = |text: String| div().min_w_0().text_size(ts(11.5)).line_height(px(16.)).text_color(p.ink_3).child(text);
        let line = div()
            .id(("answered-by", idx))
            .max_w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_1p5()
            .when_some(a.reason(&mark.name), |d, whole| d.tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(whole.clone()).build(window, cx)))
            .child(div().h(px(16.)).flex().items_center().child(icon))
            .when(own_turn, |d| d.child(small(crate::model::short_name(&mark.name).into())).children(self.local_chip(("answered-local", idx), &mark)))
            .when(own_turn && !words.is_empty(), |d| d.child(small("·".into())))
            .when(!words.is_empty(), |d| d.child(small(words)));
        let ask = self.can_ask_stronger(self.active_session(), idx).then(|| self.render_ask_stronger(sid, idx, cx));
        Some(div().w_full().flex().flex_wrap().items_center().gap_x_4().gap_y_1().child(line).children(ask).into_any_element())
    }

    /// Always there on the latest answer; on an older one it comes with the pointer, like "Copy".
    fn render_ask_stronger(&self, sid: &str, idx: usize, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let sess = self.active_session();
        let name = stronger_model(sess, self.config.orchestration.mewstro).map_or_else(|| "a stronger model".into(), |m| crate::model::short_name(&self.local_mark(m).name).to_string());
        let latest = !sess.entries[idx + 1..].iter().any(|e| matches!(e, FlightEntry::AgentTurn { .. }));
        let (now, motion) = (std::time::Instant::now(), self.motion());
        let opacity = self.fluid_transcript.entry_action_opacity(idx, latest, now, motion);
        // Only the words fade: the focus ring has to be seen on an older answer too.
        let words = div().text_size(ts(11.5)).line_height(px(16.)).child(format!("Ask {name}"));
        let words = match self.fluid_transcript.entry_action_pulse(idx, latest, now, motion) {
            Some((from, to, since)) => {
                let ms = crate::ui::fluid_transcript::TURN_HOVER_FLUID_MS as u64;
                scene_pulse_since(pulse_oneshot_opacity(ms, from, to), since, Duration::from_millis(ms), words)
            }
            None => words.opacity(opacity).into_any_element(),
        };
        let sid = sid.to_string();
        a11y_button(div().id(("ask-stronger", idx)), p.signal, format!("Ask {name} the same question"), !self.has_modal_overlay_open())
            .px(px(6.5))
            .mx(px(-6.5))
            .py(px(2.))
            .my(px(-2.))
            .rounded(corner(5.))
            .cursor_pointer()
            .text_color(p.ink_3)
            .hover(|s| s.bg(p.hover).text_color(p.ink_1))
            .active(|s| crate::ui::theme::press(s, 0.76))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.pending_scroll_bottom = true;
                this.ask_stronger(&sid, idx, cx);
            }))
            .child(words)
            .into_any_element()
    }

    /// Beside the name of an answer of mu Agent's own, while the work it was asked beside goes on.
    pub(super) fn render_still_working(&self, idx: usize) -> Option<AnyElement> {
        let sess = self.active_session();
        let working = self.active_runs.contains_key(&sess.id)
            && sess.entries[..idx].iter().any(|e| matches!(e, FlightEntry::AgentTurn { id, streaming: true, .. } if !agent::is_own_turn(id)));
        let p = self.palette();
        working.then(|| {
            let dot = div().flex_shrink_0().size(px(6.)).rounded_full().bg(p.signal);
            let dot = if self.motion().allow_ambient_pulse() { scene_pulse(pulse_half_sine(900, 0.0, 0.35, 1.0), dot) } else { dot.into_any_element() };
            div()
                .px(px(6.))
                .py(px(1.))
                .rounded(corner(4.))
                .bg(p.signal_soft)
                .flex()
                .items_center()
                .gap_1p5()
                .child(dot)
                .child(div().text_size(ts(11.)).text_color(p.signal_soft_fg).child("Work above still running"))
                .into_any_element()
        })
    }

    // --- Settings ---------------------------------------------------------------------------------

    pub(super) fn load_mewstro_notes(&mut self, cx: &mut Context<Self>) {
        self.mu.clear_sure = false;
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.runtime.spawn_blocking(move || tx.send(mewstro::read_records()));
        cx.spawn(async move |weak, cx| {
            if let Ok(notes) = rx.await {
                let _ = weak.update(cx, |this, cx| {
                    this.mu.notes = Some(notes);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn clear_mewstro_notes(&mut self, cx: &mut Context<Self>) {
        if !std::mem::replace(&mut self.mu.clear_sure, true) {
            cx.notify();
            return;
        }
        match mewstro::clear_records() {
            Ok(()) => self.mu.notes = Some(Vec::new()),
            Err(e) => self.status_notice = Some(format!("The notes could not be cleared: {e}")),
        }
        self.mu.clear_sure = false;
        cx.notify();
    }

    pub(super) fn render_mewstro_mode(&self, sr: &SettingRow, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let live = settings_controls_interactive(self.settings_open);
        let now = self.config.orchestration.mewstro;
        let tiles = [
            (MewstroMode::Off, "Off", "Your usual model does the work."),
            (MewstroMode::Note, "Only note what it would pick", "Your usual model still does the work."),
            (MewstroMode::Choose, "Let it choose", "When unsure, it asks a small cloud model or you."),
        ]
        .map(|(mode, name, line)| {
            let badge = (mode == MewstroMode::Choose).then(|| status_badge(&p, "New, experimental", BadgeTone::Warning));
            self.la_tile_option(format!("mewstro-{mode:?}"), name, line, badge, now == mode, live)
                .flex_none()
                .w_full()
                .on_click(cx.listener(move |this, _, _, cx| {
                    if settings_controls_interactive(this.settings_open) && this.config.orchestration.mewstro != mode {
                        this.config.orchestration.mewstro = mode;
                        let _ = this.save_config();
                        cx.notify();
                    }
                }))
        });
        self.la_section(sr, false).child(div().w_full().flex().flex_col().gap_2().children(tiles)).children(self.render_gemini_plan(cx)).into_any_element()
    }

    /// Asked only when Gemini is there and agy doesn't say its plan.
    fn render_gemini_plan(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let known = self.provider_quotas.get(Provider::Google).is_some_and(|q| q.plan_label.is_some());
        if known || self.config.providers.gemini_on_ultra() || !self.mewstro_accounts().gemini.signed_in {
            return None;
        }
        let p = self.palette();
        let live = settings_controls_interactive(self.settings_open);
        let now = self.config.orchestration.gemini_plan.as_deref();
        let plans = [("free", "Free"), ("pro", "Pro"), ("ultra", "Ultra")].map(|(plan, label)| {
            let chosen = now == Some(plan);
            a11y_option(div().id(ElementId::Name(format!("gemini-plan-{plan}").into())), p.signal, format!("Your Gemini plan: {label}"), chosen, live)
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
                .on_click(cx.listener(move |this, _, _, cx| {
                    if settings_controls_interactive(this.settings_open) {
                        this.config.orchestration.gemini_plan = Some(plan.into());
                        let _ = this.save_config();
                        cx.notify();
                    }
                }))
                .child(label)
        });
        Some(
            div()
                .pt_1()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(self.render_provider_icon(Provider::Google, 12.))
                .child(div().text_size(ts(12.)).text_color(p.ink_2).child("Which Gemini plan do you have?"))
                .children(plans)
                .into_any_element(),
        )
    }

    /// In a small window the tables have room for the words alone.
    fn mewstro_tight(&self) -> bool {
        self.layout.last_viewport_width < 460.
    }

    /// One line of a small table, its columns equally wide.
    fn mewstro_row(&self, cells: Vec<AnyElement>) -> AnyElement {
        div().w_full().flex().items_center().gap(px(if self.mewstro_tight() { 6. } else { 12. })).children(cells.into_iter().map(|c| div().flex_1().min_w_0().child(c))).into_any_element()
    }

    fn mewstro_model(&self, spec: Option<&ModelSpec>, name: &str, strong: bool) -> AnyElement {
        let p = self.palette();
        let logo = spec.filter(|_| self.config.appearance.show_provider_logos && !self.mewstro_tight()).map(|m| self.render_model_icon(m.provider, m.full_id(), 12.));
        div()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap_1p5()
            .children(logo)
            .child(div().min_w_0().text_size(ts(12.)).text_color(if strong { p.ink_1 } else { p.ink_2 }).child(name.trim_start_matches("Claude ").to_string()))
            .into_any_element()
    }

    fn mewstro_head(&self, names: &[&'static str]) -> AnyElement {
        let p = self.palette();
        self.mewstro_row(names.iter().map(|n| div().text_size(ts(11.)).text_color(p.ink_3).child(*n).into_any_element()).collect())
    }

    pub(super) fn render_mewstro_line_up(&self, sr: &SettingRow) -> AnyElement {
        let p = self.palette();
        let pick = |pick: Pick, job: Job, strong: bool| match pick {
            Pick::Cloud(m) => self.mewstro_model(mewstro::model_spec(m.id).as_ref(), m.display, strong),
            Pick::Local => {
                let (model, name) = if job == Job::Quick { ("nemotron-3.5-bolt-e2b", "Nemotron 3.5 Bolt, local") } else { ("qwen3.5-9b", "Qwen3.5, local") };
                let id = crate::model::local_id("mu", model);
                self.mewstro_model(Some(&ModelSpec::custom(id, Provider::Local)), name, strong)
            }
        };
        let mut rows = vec![self.mewstro_head(&["Job", "First choice", "Backup"])];
        rows.extend(mewstro::LINE_UP.iter().map(|r| {
            let job = div().text_size(ts(12.)).text_color(p.ink_1).child(job_name(r.job)).into_any_element();
            self.mewstro_row(vec![job, pick(r.first, r.job, true), pick(r.backup, r.job, false)])
        }));
        let checked = chrono::NaiveDate::parse_from_str(mewstro::CHECKED_ON, "%Y-%m-%d").map_or_else(|_| mewstro::CHECKED_ON.into(), |d| d.format("%-d %B %Y").to_string());
        self.la_section(sr, false)
            .child(self.la_table(rows))
            .child(div().text_size(ts(12.)).text_color(p.ink_3).child(format!("Checked on {checked}. With a bigger ChatGPT plan, Claude and GPT swap places.")))
            .into_any_element()
    }

    pub(super) fn render_mewstro_notes(&self, sr: &SettingRow, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let live = settings_controls_interactive(self.settings_open);
        let notes: &[Record] = self.mu.notes.as_deref().unwrap_or_default();
        let sure = self.mu.clear_sure;
        let button = |id: &'static str, variant, label: &'static str, say: &'static str| {
            a11y_button(action_button(id, &p, variant, label, ts(12.), corner(6.)), p.signal, say, live)
        };
        let buttons = (!notes.is_empty()).then(|| {
            div()
                .flex_shrink_0()
                .flex()
                .gap_2()
                .when(sure, |d| {
                    d.child(button("mewstro-keep", ButtonVariant::Secondary, "Keep", "Keep the notes").on_click(cx.listener(|this, _, _, cx| {
                        this.mu.clear_sure = false;
                        cx.notify();
                    })))
                })
                .child(
                    button("mewstro-clear", if sure { ButtonVariant::Danger } else { ButtonVariant::Secondary }, if sure { "Clear all" } else { "Clear" }, "Clear the notes")
                        // The second click of a double click would answer the question it has just been asked.
                        .on_click(cx.listener(|this, ev: &ClickEvent, _, cx| if ev.click_count() == 1 { this.clear_mewstro_notes(cx) })),
                )
                .into_any_element()
        });
        let model = |id: Option<&str>, none: &'static str, strong: bool| match id {
            None => div().text_size(ts(12.)).text_color(p.ink_3).child(none).into_any_element(),
            Some(id) => {
                let spec = mewstro::model_spec(id).or_else(|| ModelSpec::resolve_from_catalog(id, &self.provider_catalog.models));
                let name = spec.as_ref().map_or_else(|| id.to_string(), |m| self.local_mark(m).name);
                self.mewstro_model(spec.as_ref(), &name, strong)
            }
        };
        let body = if notes.is_empty() {
            div().text_size(ts(12.)).text_color(p.ink_3).child("Nothing noted yet.").into_any_element()
        } else {
            let now = Local::now();
            let mut rows = vec![self.mewstro_head(&["When", "Job", "Would have picked", "Really ran"])];
            rows.extend(notes.iter().rev().take(SHOWN_NOTES).map(|n| {
                let word = |text: String, color| div().text_size(ts(12.)).text_color(color).child(text).into_any_element();
                self.mewstro_row(vec![
                    word(when(n.at_unix, now), p.ink_3),
                    word(job_name(n.job).split(" and ").next().unwrap_or_default().into(), p.ink_1),
                    model(n.choice.as_deref(), "Would have asked", false),
                    model(n.ran.as_deref(), "Not known", true),
                ])
            }));
            self.la_table(rows).into_any_element()
        };
        let kept = match notes.len() {
            n if n > SHOWN_NOTES => format!("The last {SHOWN_NOTES} of {n}. "),
            _ => String::new(),
        };
        self.la_section_with(sr, false, buttons)
            .child(body)
            .child(div().text_size(ts(12.)).text_color(p.ink_3).child(format!("{kept}They hold no text of your messages and never leave this PC.")))
            .into_any_element()
    }

    /// "mu Agent" among the default models.
    pub(super) fn render_default_mu_agent(&self, interactive: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let on = self.config.orchestration.default_mu_agent;
        a11y_option(div().id("set-def-mu-agent"), p.signal, format!("Default model: {}", agent::NAME), on, interactive)
            .px(px(9.))
            .py(px(5.))
            .rounded(corner(6.))
            .bg(if on { p.signal_soft } else { p.bg_1 })
            .border_1()
            .border_color(if on { p.signal } else { p.line })
            .flex()
            .items_center()
            .gap_1p5()
            .cursor_pointer()
            .hover(|s| s.bg(p.hover))
            .on_click(cx.listener(|this, _, _, cx| {
                if settings_controls_interactive(this.settings_open) {
                    cx.stop_propagation();
                    this.config.orchestration.default_mu_agent = true;
                    let _ = this.save_config();
                    cx.notify();
                }
            }))
            .child(self.mu_icon(11.5, None))
            .child(div().text_size(ts(11.5)).font_medium().text_color(if on { p.signal } else { p.ink_2 }).child(agent::NAME))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_say_when() {
        let now = Local::now();
        assert!(when(now.timestamp(), now).starts_with("Today "));
        assert!(!when(now.timestamp() - 3 * 86_400, now).contains("Today"));
    }
}
