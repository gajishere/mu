//! mu-setup: the installer and uninstaller for mu. One small frameless window drawn in mu's own
//! visual language (OLED black, bone ink, the pink signal). The cat on the line is the progress bar;
//! mu's setup wizard carries the same line on. Install work lives in `mu_setup/install.rs`.
#![cfg_attr(not(test), windows_subsystem = "windows")]

#[path = "mu_setup/install.rs"]
mod install;
#[path = "../ui/pixels.rs"]
mod pixels;
#[allow(dead_code)] // the bots use the rest
#[path = "../bots/sprite.rs"]
mod sprite;

use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui_kit::{
    AnyElement, App, AppContext as _, AssetSource, Bounds, ClickEvent, Context, FocusHandle, InteractiveElement as _,
    IntoElement, KeyBinding, ParentElement as _, PathPromptOptions, Render, Result, Rgba, SharedString,
    StatefulInteractiveElement as _, Styled, component::StyledExt as _, TitlebarOptions, Window, WindowBounds, WindowControlArea,
    WindowOptions, div, img, prelude::FluentBuilder as _, px, rgb, size, svg,
};

gpui_kit::actions!(mu_setup, [Primary, Dismiss, Left, Right, Up, Down]);

// mu's palette (AMOLED Pure Black, Cat-Eye Pink accent).
const BG_1: u32 = 0x070709;
const BG_2: u32 = 0x0e0e11;
const BG_3: u32 = 0x17171c;
const HOVER: u32 = 0x1c1c22;
const LINE: u32 = 0x1d1d22;
const LINE_STRONG: u32 = 0x2e2e36;
const INK_1: u32 = 0xf3f2ee;
const INK_2: u32 = 0xb6b3ac;
const INK_3: u32 = 0x8b8881;
const SIGNAL: u32 = 0xf75275;
const SIGNAL_FG: u32 = 0x1a0509;
const WARN_FG: u32 = 0xfbbf24;

/// The window until a theme is chosen.
const SKIN: install::Colors = install::Colors {
    base: 0x000000,
    raised: BG_2,
    hover: HOVER,
    line: LINE_STRONG,
    ink_1: INK_1,
    ink_2: INK_2,
    ink_3: INK_3,
    accent: SIGNAL,
    accent_fg: SIGNAL_FG,
};

const WINDOW: (f32, f32) = (640., 560.);
const LOOKS_IN_A_ROW: usize = 4;
const SIDE: f32 = 40.;
const UNIT: f32 = 3.;
const HOP_SQUARES: f32 = 8.;
const HOPS: f32 = 5.;

struct Assets;
impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(match path {
            "logo.png" => Some(Cow::Borrowed(&include_bytes!("../../assets/mu-logo.png")[..])),
            "close.svg" => Some(Cow::Borrowed(
                br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none"><path d="M4.4 4.4L11.6 11.6M11.6 4.4L4.4 11.6" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/></svg>"##,
            )),
            "check.svg" => Some(Cow::Borrowed(
                br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none"><path d="M3.5 8.5L6.5 11.5L12.5 4.8" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            )),
            _ => None,
        })
    }
    fn list(&self, _path: &str) -> Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

#[derive(Clone, PartialEq)]
enum Mode {
    Install,
    Update(String),
    Uninstall,
}

#[derive(Clone, PartialEq)]
enum Screen {
    Welcome,
    /// Programs this PC lacks. Only for a new install, and only when there are any.
    Needs,
    Working,
    /// The end of a new install: mu is there, and gets its theme.
    Look,
    Done,
    Failed(String),
}

#[derive(Clone, PartialEq)]
enum Get {
    Wanted,
    Unwanted,
    Waiting,
    Now,
    Done,
    Failed(String),
}

#[derive(Default)]
struct Prog {
    frac: f32,
    label: String,
    blocked: bool,
    result: Option<Result<(), String>>,
    looks: install::Looks,
}

struct Setup {
    mode: Mode,
    screen: Screen,
    dir: PathBuf,
    desktop: bool,
    delete_data: bool,
    running: bool,
    prog: Arc<Mutex<Prog>>,
    shown: f32,
    label: String,
    /// Each step label with the progress at which it began, so the label follows the eased bar.
    steps: Vec<(f32, String)>,
    since: Instant,
    still: bool,
    focus: FocusHandle,
    /// `None` until the PC was looked at.
    needs: Option<Vec<(install::Need, Get)>>,
    can_download: bool,
    /// Install was pressed before that was done.
    eager: bool,
    looks: install::Looks,
    chosen: Option<String>,
    /// The theme is being saved, and the window closes after it.
    leaving: bool,
    skin: install::Colors,
}

impl Setup {
    fn new(mode: Mode, dir: PathBuf, cx: &mut Context<Self>) -> Self {
        let this = Self {
            mode,
            screen: Screen::Welcome,
            dir,
            desktop: true,
            delete_data: false,
            running: false,
            prog: Arc::default(),
            shown: 0.0,
            label: String::new(),
            steps: Vec::new(),
            since: Instant::now(),
            still: reduced_motion(),
            focus: cx.focus_handle(),
            needs: None,
            can_download: false,
            eager: false,
            looks: Default::default(),
            chosen: None,
            leaving: false,
            skin: SKIN,
        };
        this.recheck(cx);
        if this.mode == Mode::Install {
            cx.spawn(async move |weak, cx| {
                let (missing, can) = cx.background_executor().spawn(async { (install::missing(), install::can_download()) }).await;
                let _ = weak.update(cx, |this, cx| {
                    this.can_download = can;
                    this.needs = Some(missing.into_iter().map(|n| (n, Get::Wanted)).collect());
                    if std::mem::take(&mut this.eager) {
                        this.primary(cx);
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        if !this.still {
            cx.spawn(async move |weak, cx| {
                while let Ok(next) = weak.update(cx, |this: &mut Self, cx| {
                    cx.notify();
                    sprite::play(this.mood(), this.since.elapsed()).1
                }) {
                    cx.background_executor().timer(next.clamp(Duration::from_millis(30), Duration::from_millis(250))).await;
                }
            })
            .detach();
        }
        this
    }

    fn recheck(&self, cx: &mut Context<Self>) {
        let dir = self.dir.clone();
        cx.spawn(async move |weak, cx| {
            let running = cx.background_executor().spawn(async move { install::mu_running(&dir) }).await;
            let _ = weak.update(cx, |this, cx| {
                this.running = running;
                cx.notify();
            });
        })
        .detach();
    }

    /// Starts the work on a thread; `close_first` ends mu.exe from the install dir beforehand.
    fn start(&mut self, close_first: bool, cx: &mut Context<Self>) {
        let (dir, desktop, wipe, mode) = (self.dir.clone(), self.desktop, self.delete_data, self.mode.clone());
        self.screen = Screen::Working;
        self.shown = 0.0;
        self.steps.clear();
        self.label = if close_first { "Closing mu".into() } else { "Checking".into() };
        self.running = false;
        let prog: Arc<Mutex<Prog>> = Arc::default();
        self.prog = prog.clone();
        std::thread::spawn(move || {
            let set = |f: f32, l: &str| {
                let mut p = prog.lock().unwrap();
                p.frac = f;
                p.label = l.to_string();
            };
            if close_first {
                install::close_mu(&dir);
            } else if install::mu_running(&dir) {
                prog.lock().unwrap().blocked = true;
                return;
            }
            let res = if mode == Mode::Uninstall {
                let r = install::uninstall(&dir, wipe, &set);
                // Queue the folder's removal now: it runs once this process exits, however it exits.
                install::schedule_cleanup(&dir);
                r
            } else if mode == Mode::Install {
                let done = install::install(&dir, desktop, &|f, l| set(f * 0.95, l));
                if done.is_ok() {
                    set(0.96, "Preparing the themes");
                    let looks = install::looks(&dir);
                    prog.lock().unwrap().looks = looks;
                    set(1.0, "Done");
                }
                done
            } else {
                install::install(&dir, desktop, &set)
            };
            prog.lock().unwrap().result = Some(res);
        });
        cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(40)).await;
                if !weak.update(cx, |this, cx| this.tick(cx)).unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    /// Eases the bar toward the real progress so each step is visible; true while still working.
    fn tick(&mut self, cx: &mut Context<Self>) -> bool {
        let (frac, label, blocked, finished) = {
            let p = self.prog.lock().unwrap();
            (p.frac, p.label.clone(), p.blocked, p.result.clone())
        };
        if blocked {
            self.screen = Screen::Welcome;
            self.running = true;
            cx.notify();
            return false;
        }
        let speed = if std::env::var_os("MU_SETUP_SLOW").is_some() { 0.003 } else { 0.03 };
        self.shown = (self.shown + speed).min(frac);
        if !label.is_empty() && label != "Done" && self.steps.last().map(|(_, l)| l) != Some(&label) {
            self.steps.push((frac, label));
        }
        if let Some((_, l)) = self.steps.iter().rev().find(|(f, _)| *f <= self.shown + 0.001) {
            self.label = l.clone();
        }
        match finished {
            Some(Err(e)) => {
                self.screen = Screen::Failed(e);
                cx.notify();
                return false;
            }
            Some(Ok(())) if self.shown >= 0.999 => {
                self.looks = std::mem::take(&mut self.prog.lock().unwrap().looks);
                self.screen = if self.looks.looks.is_empty() { Screen::Done } else { Screen::Look };
                self.wear();
                cx.notify();
                return false;
            }
            _ => {}
        }
        cx.notify();
        true
    }

    fn primary(&mut self, cx: &mut Context<Self>) {
        match self.screen.clone() {
            Screen::Welcome if !self.running => match &self.needs {
                None if self.mode == Mode::Install => {
                    self.eager = true;
                    cx.notify();
                }
                Some(n) if !n.is_empty() => {
                    self.screen = Screen::Needs;
                    cx.notify();
                }
                _ => self.start(false, cx),
            },
            Screen::Needs if self.is_getting() => {}
            Screen::Needs if self.wants_some() => self.get_needs(cx),
            Screen::Needs => self.start(false, cx),
            Screen::Look => self.leave(Some(false), cx),
            Screen::Done => {
                if self.mode != Mode::Uninstall {
                    install::launch_mu(&self.dir, false);
                }
                self.quit(cx);
            }
            Screen::Failed(_) => self.start(false, cx),
            _ => {}
        }
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        match self.screen {
            Screen::Working => {}
            Screen::Look => self.leave(None, cx),
            _ => self.quit(cx),
        }
    }

    fn is_getting(&self) -> bool {
        self.needs.iter().flatten().any(|(_, g)| matches!(g, Get::Waiting | Get::Now))
    }

    fn wants_some(&self) -> bool {
        self.can_download && self.needs.iter().flatten().any(|(_, g)| *g == Get::Wanted)
    }

    /// Gets the wanted programs one after the other, then installs mu. mu goes in without them too.
    fn get_needs(&mut self, cx: &mut Context<Self>) {
        for (_, g) in self.needs.iter_mut().flatten().filter(|(_, g)| *g == Get::Wanted) {
            *g = Get::Waiting;
        }
        cx.spawn(async move |weak, cx| {
            loop {
                let next = weak.update(cx, |this, cx| {
                    let (need, g) = this.needs.iter_mut().flatten().find(|(_, g)| *g == Get::Waiting)?;
                    *g = Get::Now;
                    cx.notify();
                    Some(need.clone())
                });
                let Ok(Some(need)) = next else { break };
                let name = need.name;
                let got = cx.background_executor().spawn(async move { install::get(&need) }).await;
                let _ = weak.update(cx, |this, cx| {
                    if let Some((_, g)) = this.needs.iter_mut().flatten().find(|(n, _)| n.name == name) {
                        *g = got.map_or_else(Get::Failed, |_| Get::Done);
                    }
                    cx.notify();
                });
            }
            let _ = weak.update(cx, |this, cx| {
                let all_well = !this.needs.iter().flatten().any(|(_, g)| matches!(g, Get::Failed(_)));
                if this.screen == Screen::Needs && all_well {
                    this.start(false, cx);
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// The window takes the colors of the theme that is chosen, or on already.
    fn wear(&mut self) {
        let id = self.chosen.as_ref().or(self.looks.current.as_ref());
        self.skin = self.looks.looks.iter().find(|l| Some(&l.id) == id).map_or(SKIN, |l| l.colors);
    }

    fn choose(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.leaving {
            self.chosen = Some(id);
            self.wear();
            cx.notify();
        }
    }

    /// Arrow keys go through the themes.
    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        if self.screen != Screen::Look {
            return;
        }
        let id = self.chosen.as_ref().or(self.looks.current.as_ref());
        let to = match self.looks.looks.iter().position(|l| Some(&l.id) == id) {
            Some(at) => at.checked_add_signed(by),
            None => Some(0),
        };
        if let Some(l) = to.and_then(|i| self.looks.looks.get(i)) {
            self.choose(l.id.clone(), cx);
        }
    }

    /// Saves the theme, if one was chosen, and closes. `open` says whether mu opens, and with its Theme Studio.
    fn leave(&mut self, open: Option<bool>, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.leaving, true) {
            return;
        }
        let (dir, chosen) = (self.dir.clone(), self.chosen.clone());
        cx.spawn(async move |weak, cx| {
            let work = async move {
                if let Some(id) = chosen {
                    install::use_look(&dir, &id);
                }
                if let Some(customize) = open {
                    install::launch_mu(&dir, customize);
                }
            };
            cx.background_executor().spawn(work).await;
            let _ = weak.update(cx, |this, cx| this.quit(cx));
        })
        .detach();
        cx.notify();
    }

    fn quit(&self, cx: &mut Context<Self>) {
        install::forget_looks();
        cx.quit();
    }

    fn pick_dir(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose where to install mu".into()),
        });
        cx.spawn(async move |weak, cx| {
            let picked = rx.await.ok().and_then(|r| r.ok()).flatten().and_then(|v| v.into_iter().next());
            if let Some(p) = picked {
                let _ = weak.update(cx, |this, cx| {
                    this.dir = install::dir_from_picked(&p);
                    this.recheck(cx);
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

// ---- small view helpers ----

fn button(id: &'static str, label: &str, primary: bool, skin: &install::Colors) -> gpui_kit::Stateful<gpui_kit::Div> {
    let c = *skin;
    div()
        .id(id)
        .h(px(36.))
        .px(px(20.))
        .rounded(px(8.))
        .bg(rgb(if primary { c.ink_1 } else { c.raised }))
        .hover(move |s| if primary { s.opacity(0.88) } else { s.bg(rgb(c.hover)) })
        .when(!primary, |d| d.border_1().border_color(rgb(c.line)))
        .text_size(px(13.))
        .font_semibold()
        .text_color(rgb(if primary { c.base } else { c.ink_1 }))
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .child(label.to_string())
}

fn text(s: impl Into<SharedString>, size_px: f32, color: u32) -> gpui_kit::Div {
    div().text_size(px(size_px)).text_color(rgb(color)).child(s.into())
}

fn row_card() -> gpui_kit::Div {
    div().w_full().min_h(px(44.)).px(px(14.)).flex().items_center().gap(px(12.))
}

impl Setup {
    fn title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let closable = self.screen != Screen::Working;
        div()
            .h(px(40.))
            .w_full()
            .flex()
            .flex_shrink_0()
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .window_control_area(WindowControlArea::Drag)
                    .px(px(20.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    // White, so it needs a dark ground on a light theme.
                    .child(img("logo.png").size(px(16.)).rounded(px(3.)).when(self.skin.base & 0xFF00 > 0x8000, |d| d.bg(rgb(0x1C1C20))))
                    .child(text(if self.mode == Mode::Uninstall { "Uninstall mu" } else { "mu setup" }, 12., self.skin.ink_2)),
            )
            .child(
                div()
                    .id("close")
                    .w(px(46.))
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(closable, |d| {
                        let hover = self.skin.hover;
                        d.cursor_pointer()
                            .hover(move |s| s.bg(rgb(hover)))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.dismiss(cx)))
                    })
                    .child(svg().path("close.svg").size(px(14.)).text_color(rgb(if closable { self.skin.ink_2 } else { self.skin.line }))),
            )
    }

    fn mood(&self) -> &'static [&'static str] {
        match (&self.screen, &self.mode) {
            (Screen::Welcome, Mode::Uninstall) => &["sad"],
            (Screen::Welcome, _) if self.running => &["ask"],
            (Screen::Welcome, _) => &["sleep"],
            (Screen::Needs, _) if self.is_getting() => &["work"],
            (Screen::Needs, _) => &["ask"],
            (Screen::Working, _) => &["work"],
            (Screen::Done, Mode::Uninstall) => &["sleep"],
            (Screen::Done | Screen::Look, _) => &["done", "idle"],
            (Screen::Failed(_), _) => &["sad"],
        }
    }

    /// The line and the cat: it hops along as the files go in, and the line behind it fills.
    fn stage(&self, window: &Window) -> impl IntoElement {
        let scale = window.scale_factor();
        let unit = pixels::whole(UNIT, scale);
        let snap = |v: f32| (v * scale).round() / scale;
        let (w, h) = (sprite::CAT.w, sprite::CAT.h);
        let (from, to) = (SIDE + 13. * unit, WINDOW.0 - SIDE - 19. * unit);
        let along = match self.screen {
            Screen::Welcome | Screen::Needs => 0.,
            Screen::Done if self.mode != Mode::Uninstall => 1.,
            _ => self.shown.clamp(0., 1.),
        };
        let (mut x, mut up) = (from + (to - from) * along, 0.);
        let (mut pose, _) = sprite::play(self.mood(), self.since.elapsed());
        if self.still {
            pose = (self.mood()[0], 0);
        } else if self.screen == Screen::Working && along > 0. && along < 1. {
            let (step, high) = pixels::hop((along * HOPS).fract());
            x = from + (to - from) * ((along * HOPS).floor() + step) / HOPS;
            up = high * HOP_SQUARES * unit;
            pose = ("drag", 0);
        }
        let ground = (h as f32 + HOP_SQUARES) * unit;
        let (_, letters) = sprite::CAT.frame(pose.0, pose.1);
        let cat = pixels::draw(letters.chunks(w).enumerate(), (w, h), unit, |c| sprite::colour("mu", c));
        // Past the end, the line runs on to mu's own setup.
        let filled = if along >= 1. { WINDOW.0 - from } else { x - from };
        div()
            .relative()
            .flex_shrink_0()
            .w_full()
            .h(px(ground + 2.))
            .child(div().absolute().left_0().top(px(ground)).w_full().h(px(2.)).bg(rgb(LINE_STRONG)))
            .when(self.mode != Mode::Uninstall, |d| d.child(div().absolute().left(px(from)).top(px(ground)).w(px(filled)).h(px(2.)).bg(rgb(SIGNAL))))
            .child(div().absolute().left(px(snap(x - 17. * unit))).top(px(snap(ground - h as f32 * unit - up))).child(cat))
    }

    /// Every screen: what is happening, one line about it, then its own part and the buttons.
    fn page(&self, title: impl Into<SharedString>, sub: impl Into<SharedString>, middle: Option<AnyElement>, note: &str, buttons: Vec<AnyElement>) -> AnyElement {
        div()
            .size_full()
            .px(px(SIDE))
            .pt(px(26.))
            .flex()
            .flex_col()
            .child(div().text_size(px(26.)).line_height(px(32.)).font_semibold().text_color(rgb(self.skin.ink_1)).child(title.into()))
            .child(div().mt(px(6.)).text_size(px(14.)).line_height(px(21.)).text_color(rgb(self.skin.ink_2)).child(sub.into()))
            .children(middle.map(|m| div().mt(px(20.)).child(m)))
            .child(div().flex_1())
            .child(
                div()
                    .h(px(80.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(div().flex_1().child(text(note.to_string(), 12., self.skin.ink_3)))
                    .children(buttons),
            )
            .into_any_element()
    }

    fn notice(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .w_full()
            .px(px(14.))
            .py(px(9.))
            .rounded(px(8.))
            .bg(gpui_kit::rgba(0xf59e0b22))
            .flex()
            .items_center()
            .gap(px(12.))
            .child(div().flex_1().child(text("Close mu to continue", 13., WARN_FG)))
            .child(
                div()
                    .id("close-mu")
                    .px(px(12.))
                    .h(px(26.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(gpui_kit::rgba(0xfbbf2466))
                    .text_size(px(12.))
                    .text_color(rgb(WARN_FG))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(gpui_kit::rgba(0xfbbf2422)))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.start(true, cx)))
                    .child("Close mu"),
            )
            .into_any_element()
    }

    fn toggle(&self, id: &'static str, on: bool, cx: &mut Context<Self>, flip: impl Fn(&mut Setup) + 'static) -> impl IntoElement {
        div()
            .id(id)
            .w(px(34.))
            .h(px(20.))
            .rounded(px(10.))
            .bg(rgb(if on { SIGNAL } else { BG_3 }))
            .border_1()
            .border_color(rgb(if on { SIGNAL } else { LINE_STRONG }))
            .px(px(2.))
            .flex()
            .items_center()
            .when(on, |d| d.justify_end())
            .cursor_pointer()
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                flip(this);
                cx.notify();
            }))
            .child(div().size(px(14.)).rounded(px(7.)).bg(rgb(if on { SIGNAL_FG } else { INK_2 })))
    }

    fn welcome(&self, cx: &mut Context<Self>) -> AnyElement {
        let uninstall = self.mode == Mode::Uninstall;
        let version = install::VERSION;
        let (title, sub, label) = match &self.mode {
            Mode::Install => ("Install mu".to_string(), "Claude Code, Codex, Gemini CLI, Grok and Pi, side by side in one app.".to_string(), "Install"),
            Mode::Update(from) if from == version => ("Reinstall mu".into(), format!("Version {version} is already here. This puts its files back."), "Reinstall"),
            Mode::Update(from) => (format!("Update mu to {version}"), format!("You have {from}. Your sessions and settings stay."), "Update"),
            Mode::Uninstall => ("Remove mu?".into(), "Your sessions and settings stay on this PC unless you choose to delete them.".into(), "Remove"),
        };
        let can_go = !self.running;
        let can_change = matches!(self.mode, Mode::Install);

        let settings = if uninstall {
            div()
                .w_full()
                .rounded(px(10.))
                .border_1()
                .border_color(rgb(LINE))
                .bg(rgb(BG_1))
                .child(
                    row_card()
                        .child(div().flex_1().child(text("Also delete my sessions and settings", 13., INK_1)))
                        .child(self.toggle("wipe", self.delete_data, cx, |s| s.delete_data = !s.delete_data)),
                )
        } else {
            div()
                .w_full()
                .rounded(px(10.))
                .border_1()
                .border_color(rgb(LINE))
                .bg(rgb(BG_1))
                .child(
                    row_card()
                        .child(text("Install to", 12., INK_3).w(px(86.)).flex_shrink_0())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(px(12.5))
                                .text_color(rgb(INK_1))
                                .child(self.dir.display().to_string()),
                        )
                        .when(can_change, |d| {
                            d.child(
                                div()
                                    .id("change")
                                    .px(px(10.))
                                    .h(px(26.))
                                    .rounded(px(6.))
                                    .border_1()
                                    .border_color(rgb(LINE_STRONG))
                                    .text_size(px(12.))
                                    .text_color(rgb(INK_1))
                                    .flex()
                                    .items_center()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(rgb(HOVER)))
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.pick_dir(cx)))
                                    .child("Change…"),
                            )
                        }),
                )
                .child(
                    row_card()
                        .border_t_1()
                        .border_color(rgb(LINE))
                        .child(div().flex_1().child(text("Desktop shortcut", 13., INK_1)))
                        .child(self.toggle("desktop", self.desktop, cx, |s| s.desktop = !s.desktop)),
                )
        };

        let middle = div().flex().flex_col().gap(px(10.)).child(settings).when(self.running, |d| d.child(self.notice(cx)));
        let mut buttons = vec![];
        if uninstall {
            buttons.push(button("cancel", "Cancel", false, &self.skin).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.dismiss(cx))).into_any_element());
        }
        buttons.push(
            button("primary", if self.eager { "Checking…" } else { label }, true, &self.skin)
                .when(!can_go || self.eager, |d| d.opacity(0.4).cursor_default())
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.primary(cx)))
                .into_any_element(),
        );
        let note = if uninstall { "" } else { "Only for your account. No admin rights needed." };
        self.page(title, sub, Some(middle.into_any_element()), note, buttons)
    }

    fn needs(&self, cx: &mut Context<Self>) -> AnyElement {
        let needs = self.needs.as_deref().unwrap_or_default();
        let getting = self.is_getting();
        let rows = needs.iter().enumerate().map(|(i, (need, get))| {
            let quiet = |t: &str, c: u32| text(t.to_string(), 12.5, c).into_any_element();
            let page = need.page;
            let by_hand = || {
                button(need.name, "Open website", false, &self.skin).h(px(28.)).px(px(12.)).on_click(cx.listener(move |_, _: &ClickEvent, _, cx| cx.open_url(page))).into_any_element()
            };
            let right = match get {
                Get::Wanted | Get::Unwanted if self.can_download && !getting => self
                    .toggle(["need-0", "need-1", "need-2"][i.min(2)], *get == Get::Wanted, cx, move |s| {
                        if let Some((_, g)) = s.needs.as_mut().and_then(|n| n.get_mut(i)) {
                            *g = if *g == Get::Wanted { Get::Unwanted } else { Get::Wanted };
                        }
                    })
                    .into_any_element(),
                Get::Wanted | Get::Failed(_) => by_hand(),
                Get::Unwanted => quiet("", INK_3),
                Get::Waiting => quiet("Waiting", INK_3),
                Get::Now => quiet("Downloading and installing…", INK_1),
                Get::Done => svg().path("check.svg").size(px(16.)).text_color(rgb(SIGNAL)).into_any_element(),
            };
            let (line, color) = match get {
                Get::Failed(_) => ("It didn't install. You can get it from its website.".to_string(), WARN_FG),
                _ => (need.why.to_string(), INK_3),
            };
            row_card()
                .min_h(px(58.))
                .when(i > 0, |d| d.border_t_1().border_color(rgb(LINE)))
                .child(div().flex_1().min_w_0().child(text(need.name, 13.5, INK_1)).child(text(line, 12., color)))
                .child(right)
        });
        let list = div().w_full().rounded(px(10.)).border_1().border_color(rgb(LINE)).bg(rgb(BG_1)).children(rows);
        let failed: Vec<_> = needs.iter().filter(|(_, g)| matches!(g, Get::Failed(_))).collect();
        let all = needs.iter().all(|(_, g)| *g == Get::Wanted);
        let mut buttons = vec![];
        if getting || self.wants_some() {
            let label = if getting { "Skip the rest" } else { "Install mu only" };
            buttons.push(button("skip-needs", label, false, &self.skin).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                for (_, g) in this.needs.iter_mut().flatten().filter(|(_, g)| *g == Get::Waiting) {
                    *g = Get::Unwanted;
                }
                this.start(false, cx);
            })).into_any_element());
        }
        if !getting {
            let label = if !self.wants_some() { "Install mu" } else if all { "Install all" } else { "Install selected" };
            buttons.push(button("get-needs", label, true, &self.skin).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.primary(cx))).into_any_element());
        }
        let (title, sub) = match failed.as_slice() {
            _ if getting => ("Installing the free programs".to_string(), "This can take a few minutes. mu installs right after."),
            [(one, _)] => (format!("{} didn't install", one.name), "You can still install mu now and add it later."),
            [_, ..] => ("Some programs didn't install".into(), "You can still install mu now and add them later."),
            [] if needs.len() == 1 => ("Add this free program?".into(), "mu works better with it. You can also add it later."),
            [] => ("Add these free programs?".into(), "mu works better with them. You can also add them later."),
        };
        let note = if getting { "Windows may ask for permission." } else { "" };
        self.page(title, sub, Some(list.into_any_element()), note, buttons)
    }

    fn look(&self, cx: &mut Context<Self>) -> AnyElement {
        let c = self.skin;
        let id = self.chosen.as_ref().or(self.looks.current.as_ref());
        let gap = 10.;
        let of = LOOKS_IN_A_ROW as f32;
        let w = ((WINDOW.0 - 2. - 2. * SIDE - (of - 1.) * gap) / of).floor();
        let cards = self.looks.looks.iter().map(|l| {
            let on = Some(&l.id) == id;
            let pick = l.id.clone();
            div()
                .id(SharedString::from(l.id.clone()))
                .w(px(w))
                .flex()
                .flex_col()
                .gap(px(5.))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.choose(pick.clone(), cx)))
                .child(
                    div()
                        .relative()
                        .w_full()
                        .h(px((w * 0.625).round()))
                        .rounded(px(9.))
                        .border_2()
                        .border_color(rgb(if on { c.accent } else { c.line }))
                        .child(img(l.picture.clone()).size_full().rounded(px(7.)))
                        .when(on, |d| {
                            d.child(
                                div().absolute().top(px(5.)).right(px(5.)).size(px(18.)).rounded_full().bg(rgb(c.accent)).flex().items_center().justify_center().child(
                                    svg().path("check.svg").size(px(12.)).text_color(rgb(c.accent_fg)),
                                ),
                            )
                        }),
                )
                .child(text(l.name.clone(), 12., if on { c.ink_1 } else { c.ink_2 }).when(on, |d| d.font_medium()))
        });
        self.page(
            "mu is ready. Make it yours",
            "Pick a theme, or change every part of it in mu's Theme Studio.",
            Some(div().flex().flex_wrap().gap_x(px(gap)).gap_y(px(8.)).children(cards).into_any_element()),
            if self.leaving { "Opening mu…" } else { "You can change it any time." },
            vec![
                button("customize", "Customize everything", false, &self.skin).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.leave(Some(true), cx))).into_any_element(),
                button("open-look", "Open mu", true, &self.skin).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.primary(cx))).into_any_element(),
            ],
        )
    }

    fn working(&self) -> AnyElement {
        let title = match &self.mode {
            Mode::Install => "Installing mu",
            Mode::Update(from) if from == install::VERSION => "Reinstalling mu",
            Mode::Update(_) => "Updating mu",
            Mode::Uninstall => "Removing mu",
        };
        self.page(title, format!("{}, {}%", self.label, (self.shown * 100.).round() as u32), None, "", vec![])
    }

    fn done(&self, cx: &mut Context<Self>) -> AnyElement {
        let uninstall = self.mode == Mode::Uninstall;
        let (title, sub) = match &self.mode {
            Mode::Uninstall => ("mu is removed", "Thanks for trying it."),
            Mode::Install => ("mu is ready", "Open it and it helps you connect the plans you have."),
            Mode::Update(_) => ("mu is up to date", "Your sessions and settings are where you left them."),
        };
        let mut buttons = vec![
            button("close-done", "Close", uninstall, &self.skin).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.dismiss(cx))).into_any_element(),
        ];
        if !uninstall {
            let customize = |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                install::launch_mu(&this.dir, true);
                this.quit(cx);
            };
            buttons.push(button("customize-done", "Customize the look", false, &self.skin).on_click(cx.listener(customize)).into_any_element());
            buttons.push(button("open", "Open mu", true, &self.skin).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.primary(cx))).into_any_element());
        }
        self.page(title, sub, None, "", buttons)
    }

    fn failed(&self, msg: &str, cx: &mut Context<Self>) -> AnyElement {
        let verb = if self.mode == Mode::Uninstall { "remove" } else { "install" };
        self.page(
            format!("Couldn't {verb} mu"),
            msg.to_string(),
            None,
            "",
            vec![
                button("close-err", "Close", false, &self.skin).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.dismiss(cx))).into_any_element(),
                button("retry", "Try again", true, &self.skin).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.primary(cx))).into_any_element(),
            ],
        )
    }
}

impl Render for Setup {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focus.is_focused(window) {
            window.focus(&self.focus, cx);
        }
        let body = match self.screen.clone() {
            Screen::Welcome => self.welcome(cx),
            Screen::Needs => self.needs(cx),
            Screen::Working => self.working(),
            Screen::Look => self.look(cx),
            Screen::Done => self.done(cx),
            Screen::Failed(m) => self.failed(&m, cx),
        };
        let line: Rgba = rgb(self.skin.line);
        div()
            .id("root")
            .track_focus(&self.focus)
            .key_context("MuSetup")
            .on_action(cx.listener(|this, _: &Primary, _, cx| this.primary(cx)))
            .on_action(cx.listener(|this, _: &Dismiss, _, cx| this.dismiss(cx)))
            .on_action(cx.listener(|this, _: &Left, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &Right, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &Up, _, cx| this.step(-(LOOKS_IN_A_ROW as isize), cx)))
            .on_action(cx.listener(|this, _: &Down, _, cx| this.step(LOOKS_IN_A_ROW as isize, cx)))
            .size_full()
            .font_family("Inter")
            .bg(rgb(self.skin.base))
            .border_1()
            .border_color(line)
            .text_color(rgb(self.skin.ink_1))
            .flex()
            .flex_col()
            .child(self.title_bar(cx))
            // The themes need its room.
            .when(self.screen != Screen::Look, |d| d.child(self.stage(window)))
            .child(div().flex_1().min_h_0().child(body))
    }
}

// ---- silent / entry ----

/// Windows' own "show animations" switch.
fn reduced_motion() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW};
    let mut on = windows::core::BOOL(1);
    // SAFETY: `on` is the BOOL this query writes.
    let asked = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some((&raw mut on).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) };
    asked.is_ok() && !on.as_bool()
}

struct Args {
    uninstall: bool,
    silent: bool,
    desktop: bool,
    dir: Option<PathBuf>,
}

fn parse_args() -> Args {
    let mut a = Args { uninstall: false, silent: false, desktop: true, dir: None };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--uninstall" => a.uninstall = true,
            "--silent" | "/S" | "/silent" => a.silent = true,
            "--no-desktop" => a.desktop = false,
            "--dir" => a.dir = it.next().map(PathBuf::from),
            _ => {}
        }
    }
    // A copy that lives as `uninstall.exe` can only mean one thing.
    if std::env::current_exe().ok().and_then(|p| p.file_name().map(|n| n.eq_ignore_ascii_case("uninstall.exe"))) == Some(true) {
        a.uninstall = true;
    }
    a
}

fn main() {
    let args = parse_args();
    let existing = install::existing();
    let me_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf()));
    let dir = args
        .dir
        .clone()
        .or_else(|| if args.uninstall { me_dir.filter(|_| std::env::var_os("MU_SETUP_DIR").is_none()) } else { None })
        .or_else(|| existing.as_ref().map(|e| e.dir.clone()))
        .unwrap_or_else(install::default_dir);

    if args.silent {
        let _ = &install::VERSION;
        if install::mu_running(&dir) {
            install::close_mu(&dir);
        }
        let res = if args.uninstall {
            let r = install::uninstall(&dir, false, &|_, _| {});
            install::schedule_cleanup(&dir);
            r
        } else {
            install::install(&dir, args.desktop, &|_, _| {})
        };
        std::process::exit(if res.is_ok() { 0 } else { 1 });
    }

    let mode = if args.uninstall {
        Mode::Uninstall
    } else if let Some(e) = existing.filter(|e| !e.version.is_empty()) {
        Mode::Update(e.version)
    } else {
        Mode::Install
    };

    gpui_kit::application().with_assets(Assets).run(move |cx: &mut App| {
        gpui_kit::init(cx);
        // Without it the window falls back to the system font.
        let _ = cx.text_system().add_fonts(vec![Cow::Borrowed(&include_bytes!("../../assets/fonts/Inter.ttf")[..])]);
        cx.bind_keys([KeyBinding::new("enter", Primary, None), KeyBinding::new("escape", Dismiss, None), KeyBinding::new("left", Left, None), KeyBinding::new("right", Right, None), KeyBinding::new("up", Up, None), KeyBinding::new("down", Down, None)]);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(WINDOW.0), px(WINDOW.1)), cx))),
            titlebar: Some(TitlebarOptions {
                title: Some("mu setup".into()),
                appears_transparent: true,
                traffic_light_position: None,
            }),
            is_resizable: false,
            ..Default::default()
        };
        gpui_kit::open_window(options, cx, |_, cx| cx.new(|cx| Setup::new(mode, dir, cx))).expect("failed to open setup window");
        cx.activate(true);
    });
}
