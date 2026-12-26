//! The settings window: its top bar, the live desktop, and two sections that take turns opening.
//! Installing and uninstalling happen in here too.
//!
//! It has one height that never changes. What a section needs comes from the live desktop.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui::{self, Align, Color32, Id, Key, Painter, Rect, Sense, Vec2, ViewportCommand, pos2, vec2};

use crate::config::{Config, HOLD_STEPS};
use crate::paths::{self, APP, ID};
use crate::scene::{self, Room, Setting, Stage, firmness};
use crate::theme::{
    self, EASE, Glide, Motion, OUT, Regular, SOFT_LANDING, Semibold, centered, mix, rect, rgb, text, text_at,
};
use crate::win::{self, Signal};
use crate::{icon, install};

pub const WIDTH: f32 = 440.0;
pub const HEIGHT: f32 = 584.0;
const EDGE: f32 = 22.0;
const TOP_BAR: f32 = 50.0;
const CLOSE: Vec2 = vec2(46.0, 34.0);
const CAPTION: f32 = 28.0;
const HEADING: f32 = 40.0;
const ROW: f32 = 34.0;
const MAIN: f32 = 178.0;
const MORE: f32 = 204.0;
const FOOT: f32 = 60.0;
const BOTTOM: f32 = 10.0;
/// Everything around the live desktop that is always there.
const FIXED: f32 = TOP_BAR + CAPTION + 2.0 * HEADING + BOTTOM;

const INSTALLING_NOTE: &str = "installing";

/// Why the window was opened.
#[derive(Clone, Copy, PartialEq)]
pub enum Start {
    Settings,
    Install,
    Uninstall,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Phase {
    /// Not installed yet.
    New,
    Installing,
    Ready,
    /// Just installed.
    Fresh,
    /// "remove allineo?"
    Ask,
    Removing,
    Gone,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Section {
    Main,
    More,
}

type Outcome = Arc<Mutex<Option<Result<(), String>>>>;

pub fn run(start: Start) -> Result<(), String> {
    let Some(_instance) = win::SingleSettings::acquire() else {
        if start == Start::Uninstall {
            win::tell_settings(Signal::Uninstall);
        }
        win::focus_settings();
        return Ok(());
    };
    let cfg = Config::load();
    let installed = install::is_installed();
    if start == Start::Uninstall && !installed {
        return Ok(());
    }
    // Opening the settings also brings the magnet back if it isn't running (e.g. after "quit").
    if start == Start::Settings && installed && (cfg.enabled || cfg.tray_icon) && !win::agent_running() {
        let _ = win::start_agent(&paths::installed_exe());
    }

    let viewport = egui::ViewportBuilder::default()
        .with_title(ID)
        .with_inner_size([WIDTH, HEIGHT])
        .with_resizable(false)
        .with_maximize_button(false)
        .with_minimize_button(false)
        .with_decorations(false)
        .with_icon(egui::IconData::default()); // `win::dress` sets the real one, at the right sizes
    let options = eframe::NativeOptions {
        viewport,
        centered: true,
        dithering: false,
        system_font_fallback: false,
        ..Default::default()
    };
    #[cfg(feature = "capture")]
    let options = crate::capture::options(options);
    eframe::run_native(ID, options, Box::new(move |cc| Ok(Box::new(Window::new(cc, cfg, installed, start)))))
        .map_err(|e| e.to_string())
}

pub struct Window {
    pub cfg: Config,
    pub saved: Config,
    pub phase: Phase,
    /// Another copy is installed than the one that's running, so this one can replace it.
    pub can_update: bool,
    start: Start,
    pub open: Option<Section>,
    /// The section to go back to after "keep it".
    back: Option<Section>,
    /// Something went wrong, and what to do about it.
    pub note: Option<String>,
    task: Option<Outcome>,

    pub stage: Stage,
    pub motion: Motion,
    mark: theme::Sharp,
    /// Pixels per point.
    scale: f32,
    main: Glide,
    more: Glide,
    foot: Glide,
    knob: Glide,
    hovered: Option<Setting>,
    focused: Option<Setting>,
    sliding: bool,
    /// The keyboard was used last, so show where it is.
    keyboard: bool,
    focus_next: Option<&'static str>,

    /// When to show, once, what allineo does.
    pub greet_at: Option<f64>,
    /// Settings save themselves shortly after the last change.
    changed_at: Option<f64>,
    signals: Arc<Mutex<Vec<Signal>>>,
    #[cfg(feature = "capture")]
    pub capture: Option<crate::capture::Player>,
}

impl Window {
    pub fn new(cc: &eframe::CreationContext, cfg: Config, installed: bool, start: Start) -> Self {
        theme::install(&cc.egui_ctx);
        if let Some(hwnd) = hwnd(cc) {
            win::dress(hwnd, theme::OUTLINE);
        }
        let signals: Arc<Mutex<Vec<Signal>>> = Arc::default();
        let (inbox, ctx) = (signals.clone(), cc.egui_ctx.clone());
        win::listen(move |s| {
            inbox.lock().unwrap().push(s);
            ctx.request_repaint();
        });

        let phase = if installed { Phase::Ready } else { Phase::New };
        let scale = cc.egui_ctx.pixels_per_point();
        let height = HEIGHT - FIXED - MAIN;
        let room = Room { cfg, height, snapping: false, paused: false, behind: false, icon: installed, scale };
        let mut w = Self {
            stage: Stage::new(&room),
            saved: cfg,
            cfg,
            phase,
            can_update: installed && !paths::running_from_install_dir(),
            start,
            open: Some(Section::Main),
            back: None,
            note: None,
            task: None,
            motion: Motion::default(),
            mark: Default::default(),
            scale,
            main: Glide::still(1.0),
            more: Glide::still(0.0),
            foot: Glide::still(0.0),
            knob: Glide::still(nearest_step(cfg.hold) as f32),
            hovered: None,
            focused: None,
            sliding: false,
            keyboard: false,
            focus_next: None,
            greet_at: (start == Start::Settings && installed && cfg.enabled).then_some(700.0),
            changed_at: None,
            signals,
            #[cfg(feature = "capture")]
            capture: crate::capture::Player::from_env(),
        };
        w.motion.still = !win::animations();
        w.foot = Glide::still(w.has_foot() as u8 as f32);
        match start {
            Start::Settings => {}
            Start::Install => w.install(&cc.egui_ctx),
            Start::Uninstall => {
                w.ask();
                (w.main, w.more) = (Glide::still(0.0), Glide::still(0.0));
            }
        }
        w.resettle();
        w
    }

    /// Puts the two small windows straight where they belong.
    fn resettle(&mut self) {
        self.stage = Stage::new(&self.room());
        self.with_stage(|stage, room, m| stage.home(room, m));
    }

    // -- what it is ------------------------------------------------------------------------------

    fn unborn(&self) -> bool {
        matches!(self.phase, Phase::New | Phase::Installing)
    }

    fn leaving(&self) -> bool {
        matches!(self.phase, Phase::Ask | Phase::Removing | Phase::Gone)
    }

    /// The settings can be used.
    fn usable(&self) -> bool {
        matches!(self.phase, Phase::New | Phase::Ready | Phase::Fresh)
    }

    /// The big button at the bottom: install, or update.
    fn has_foot(&self) -> bool {
        self.unborn() || (self.can_update && self.phase == Phase::Ready)
    }

    /// Height the live desktop has, or is on its way to.
    fn stage_height(&self) -> f32 {
        let section = match self.open {
            Some(Section::Main) => MAIN,
            Some(Section::More) => MORE,
            None => 0.0,
        };
        HEIGHT - FIXED - section - if self.has_foot() { FOOT } else { 0.0 }
    }

    fn room(&self) -> Room {
        let born = !self.unborn();
        Room {
            cfg: self.cfg,
            height: self.stage_height(),
            snapping: born && self.cfg.enabled,
            paused: born && !self.cfg.enabled,
            behind: matches!(self.phase, Phase::Ask | Phase::Removing),
            icon: born && self.phase != Phase::Gone && self.cfg.tray_icon,
            scale: self.scale,
        }
    }

    fn with_stage(&mut self, f: impl FnOnce(&mut Stage, &Room, &Motion)) {
        let room = self.room();
        f(&mut self.stage, &room, &self.motion);
    }

    // -- what it does ----------------------------------------------------------------------------

    /// Moves the sections and the live desktop to where the state wants them.
    fn settle(&mut self) {
        let to = |on: bool| on as u8 as f32;
        let (main, more, foot) =
            (to(self.open == Some(Section::Main)), to(self.open == Some(Section::More)), to(self.has_foot()));
        for (glide, to) in [(&mut self.main, main), (&mut self.more, more), (&mut self.foot, foot)] {
            self.motion.send(glide, to, 320.0, OUT);
        }
    }

    pub fn home(&mut self) {
        self.settle();
        self.with_stage(|stage, room, m| stage.home(room, m));
    }

    fn play(&mut self, what: Setting) {
        self.settle();
        self.with_stage(|stage, room, m| stage.play(what, room, m));
    }

    fn work(&mut self, ctx: &egui::Context, job: impl FnOnce() -> Result<(), String> + Send + 'static) {
        let outcome: Outcome = Arc::default();
        let (slot, ctx) = (outcome.clone(), ctx.clone());
        std::thread::spawn(move || {
            let result = job();
            *slot.lock().unwrap() = Some(result);
            ctx.request_repaint();
        });
        self.task = Some(outcome);
    }

    fn install(&mut self, ctx: &egui::Context) {
        self.cfg = self.cfg.normalized();
        (self.phase, self.note, self.changed_at) = (Phase::Installing, None, None);
        self.point(None);
        let cfg = self.cfg;
        self.work(ctx, move || install::install(&cfg));
        self.home();
    }

    pub fn installed(&mut self, result: Result<(), String>) {
        match result {
            Ok(()) => {
                self.saved = self.cfg;
                (self.phase, self.can_update) = (Phase::Fresh, false);
                self.home();
                self.play(Setting::Other);
            }
            Err(note) => {
                self.phase = if install::is_installed() { Phase::Ready } else { Phase::New };
                self.note = Some(note);
                self.focus_next = Some("go");
                self.home();
            }
        }
    }

    pub fn ask(&mut self) {
        if !matches!(self.phase, Phase::Ready | Phase::Fresh) {
            return;
        }
        (self.phase, self.back, self.open) = (Phase::Ask, self.open, None);
        self.point(None);
        self.focus_next = Some("keep");
        self.home();
    }

    fn keep(&mut self, ctx: &egui::Context) {
        if self.start == Start::Uninstall {
            // Opened from Windows Settings only to ask this.
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        (self.phase, self.open) = (Phase::Ready, self.back.or(Some(Section::More)));
        self.focus_next = Some("uninstall");
        self.home();
    }

    fn remove(&mut self, ctx: &egui::Context) {
        self.phase = Phase::Removing;
        self.work(ctx, || {
            install::uninstall();
            Ok(())
        });
    }

    pub fn removed(&mut self) {
        self.phase = Phase::Gone;
        self.focus_next = Some("close it");
        self.settle();
        self.with_stage(|stage, _, m| stage.leave(m));
    }

    fn power(&mut self, on: bool) {
        self.cfg.enabled = on;
        self.home();
        if on {
            self.play(Setting::Other);
        }
    }

    fn firm(&mut self, step: i32) {
        let hold = HOLD_STEPS[step.clamp(0, HOLD_STEPS.len() as i32 - 1) as usize];
        if hold != self.cfg.hold {
            self.cfg.set_hold(hold);
            self.play(Setting::Hold);
        }
    }

    fn point(&mut self, at: Option<Setting>) {
        self.with_stage(|stage, room, m| stage.point(at, room, m));
    }

    fn save(&mut self) {
        let cfg = self.cfg.normalized();
        let autostart_changed = cfg.start_with_windows != self.saved.start_with_windows;
        let result = cfg.save().and_then(|_| {
            if autostart_changed {
                install::set_autostart(cfg.start_with_windows)?;
            }
            if win::agent_running() {
                win::reload_agent();
            } else if cfg.enabled || cfg.tray_icon {
                win::start_agent(&paths::installed_exe())?;
            }
            Ok(())
        });
        self.note = match result {
            Ok(()) => {
                self.saved = self.cfg;
                None
            }
            Err(_) => Some("couldn’t save that. Close allineo, open it and try again".into()),
        };
    }

    /// Changes not saved yet, once there is somewhere to save them.
    fn unsaved(&self) -> bool {
        matches!(self.phase, Phase::Ready | Phase::Fresh) && self.cfg != self.saved
    }

    /// Shows what allineo does once, shortly after opening, unless you're already doing something.
    fn greet(&mut self) -> Option<Duration> {
        let wait = self.greet_at? - self.motion.now;
        if wait > 0.0 {
            return Some(Duration::from_millis(wait as u64 + 1));
        }
        self.greet_at = None;
        if self.phase == Phase::Ready && self.cfg.enabled && !self.stage.busy() && !self.stage.tried {
            self.play(Setting::Other);
        }
        None
    }

    /// Everything that happened since the last frame, outside the window's own widgets.
    fn catch_up(&mut self, ctx: &egui::Context) -> Option<Duration> {
        let done = self.task.as_ref().and_then(|t| t.lock().unwrap().take());
        if let Some(result) = done {
            self.task = None;
            match self.phase {
                Phase::Removing => self.removed(),
                _ => self.installed(result),
            }
        }
        let signals = std::mem::take(&mut *self.signals.lock().unwrap());
        for s in signals {
            match s {
                Signal::Changed if matches!(self.phase, Phase::Ready | Phase::Fresh) && !self.unsaved() => {
                    let on_disk = Config::load();
                    let flipped = on_disk.enabled != self.cfg.enabled;
                    (self.cfg, self.saved) = (on_disk, on_disk);
                    if flipped {
                        self.power(self.cfg.enabled);
                    }
                }
                Signal::Uninstall => self.ask(),
                Signal::Changed | Signal::Look => {}
            }
        }

        if !self.unsaved() {
            self.changed_at = None;
            return None;
        }
        let since = self.motion.now - *self.changed_at.get_or_insert(self.motion.now);
        if since >= 400.0 && !ctx.egui_is_using_pointer() {
            self.changed_at = None;
            self.save();
            return None;
        }
        Some(Duration::from_millis((400.0 - since).max(50.0) as u64))
    }

    // -- words -----------------------------------------------------------------------------------

    fn caption(&self) -> &str {
        match self.phase {
            Phase::Ask | Phase::Removing | Phase::Gone => return "",
            Phase::Installing => return INSTALLING_NOTE,
            _ => {}
        }
        if let Some(words) = self.stage.caption(&self.cfg) {
            return words;
        }
        match (&self.note, self.phase) {
            (Some(note), _) => note,
            (_, Phase::New) => "windows that stop when they touch, like on a Mac",
            _ if !self.cfg.enabled => "paused, windows move freely",
            _ if self.has_foot() => "allineo is already installed, this copy can replace it",
            (_, Phase::Fresh) if !self.stage.tried => "drag a window toward another to try it",
            _ if self.stage.tried => "",
            _ => "drag these two to feel it",
        }
    }

    /// A closed section's values, on one line.
    fn summary(&self, section: Section) -> String {
        let c = &self.cfg;
        let list = |items: &[(bool, &str)]| {
            items.iter().filter(|(on, _)| *on).map(|(_, name)| *name).collect::<Vec<_>>().join(", ")
        };
        let or = |s: String, empty: &str| if s.is_empty() { empty.to_owned() } else { s };
        match section {
            Section::Main => {
                let near = [(c.other_windows, "windows"), (c.matching_edges, "sides"), (c.screen_edges, "screen")];
                format!("{}, {}", firmness(c.hold), or(list(&near), "nothing stops them"))
            }
            Section::More => {
                let on = [
                    (c.resizing, "resizing"),
                    (c.fast_flicks_pass, "fast drags"),
                    (c.ctrl_bypass, "Ctrl"),
                    (c.start_with_windows, "starts with Windows"),
                ];
                or(list(&on), "all off")
            }
        }
    }
}

/// The slider stop closest to `hold` (the file may have any value).
fn nearest_step(hold: u32) -> i32 {
    let far = |i: &usize| HOLD_STEPS[*i].abs_diff(hold);
    (0..HOLD_STEPS.len()).min_by_key(far).unwrap_or(0) as i32
}

fn hwnd(cc: &eframe::CreationContext) -> Option<windows_sys::Win32::Foundation::HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match cc.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get() as _),
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------------------------

/// Lets a screen reader read out words that were painted, as soon as they appear.
fn say(ui: &egui::Ui, id: &'static str, r: Rect, words: &str) {
    let response = ui.interact(r, Id::unique(id), Sense::HOVER);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, words));
    ui.ctx().accesskit_node_builder(response.id, |node| node.set_live(egui::accesskit::Live::Polite));
}

/// How a button looks.
#[derive(Clone, Copy)]
enum Look {
    White,
    Plain,
}

impl Window {
    /// Whether the ring that shows the keyboard belongs on `r`.
    fn ring(&self, r: &egui::Response) -> bool {
        self.keyboard && r.has_focus()
    }

    fn button(&mut self, ui: &mut egui::Ui, p: &Painter, id: &'static str, r: Rect, look: Look, enabled: bool) -> bool {
        let response = enabled.then(|| ui.interact(r, Id::unique(id), Sense::click()));
        let over = response.as_ref().is_some_and(|r| r.hovered());
        let t = self.motion.fade((id, 0), over, 140.0, EASE);
        let (fill, ink) = match look {
            Look::White => (mix(theme::ACCENT, theme::WHITE, t), theme::ON_ACCENT),
            Look::Plain => (mix(theme::PLAIN_BUTTON, theme::PLAIN_BUTTON_HOVER, t), theme::TEXT),
        };
        theme::fill(p, r, 11, fill);
        let label = match id {
            "keep" => "keep it",
            "close it" => "close",
            "go" if self.can_update => "update",
            "go" if self.note.is_some() => "try again",
            "go" => "install",
            other => other,
        };
        centered(p, r, label, ink);
        let Some(response) = response else { return false };
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
        if self.ring(&response) {
            theme::focus_ring(p, r, 11, 2.0);
        }
        response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
    }

    /// A few words you can press. `y` is the middle of the line.
    #[allow(clippy::too_many_arguments)]
    fn link(
        &mut self,
        ui: &mut egui::Ui,
        p: &Painter,
        id: &'static str,
        x: f32,
        y: f32,
        color: Color32,
        shown: f32,
        enabled: bool,
    ) -> bool {
        let width = theme::text_width(p, id, 14.0, Regular);
        let r = rect(x, y - 13.0, width, 26.0);
        let response = enabled.then(|| ui.interact(r, Id::unique(id), Sense::click()));
        let over = response.as_ref().is_some_and(|r| r.hovered());
        let t = self.motion.fade((id, 0), over, 140.0, EASE);
        let color = mix(color, theme::WHITE, t).gamma_multiply(shown);
        text(p, (x, y), Align::Min, id, 14.0, Regular, color);
        if t > 0.0 {
            let line = theme::baseline(y, 14.0) + 4.0;
            theme::fill(p, rect(x, line, width, 1.0), 0, color.gamma_multiply(t));
        }
        let Some(response) = response else { return false };
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, id));
        if self.ring(&response) {
            theme::focus_ring(p, r, 4, 2.0);
        }
        response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
    }

    fn switch(&mut self, p: &Painter, id: &'static str, right: f32, y: f32, on: bool) {
        let t = self.motion.fade((id, 1), on, 200.0, EASE);
        let knob = self.motion.fade((id, 2), on, 220.0, SOFT_LANDING);
        let r = theme::snap(p, rect(right - 38.0, y - 11.0, 38.0, 22.0));
        p.rect_filled(r, 11, mix(rgb(29, 29, 31), theme::ACCENT, t));
        if t < 1.0 {
            let line = egui::Stroke::new(1.0, mix(rgb(74, 74, 78), theme::ACCENT, t));
            p.rect_stroke(r, 11, line, egui::StrokeKind::Inside);
        }
        let c = pos2(r.left() + 11.0 + 16.0 * knob, r.center().y);
        p.circle_filled(c, 7.0, mix(rgb(154, 154, 158), Color32::from_gray(14), t));
    }

    /// A setting that is on or off.
    fn toggle(
        &mut self,
        ui: &mut egui::Ui,
        p: &Painter,
        y: f32,
        (at, label, on): (Setting, &'static str, bool),
        live: bool,
    ) {
        let r = rect(12.0, y, WIDTH - 24.0, ROW);
        let visible = r.intersect(p.clip_rect());
        let response = (live && visible.is_positive()).then(|| ui.interact(visible, Id::unique(label), Sense::click()));
        let over = response.as_ref().is_some_and(|r| r.hovered());
        let t = self.motion.fade((label, 0), over, 140.0, EASE);
        if t > 0.0 {
            theme::fill(p, r, 9, theme::HOVER.gamma_multiply(t));
        }
        text(p, (EDGE, r.center().y), Align::Min, label, 14.0, Regular, theme::TEXT);
        self.switch(p, label, WIDTH - EDGE, r.center().y, on);
        let Some(response) = response else { return };
        response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Switch, true, on, label));
        if self.ring(&response) {
            theme::focus_ring(p, r, 9, -2.0);
        }
        self.notice(at, over, &response);
        if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            self.flip(at);
        }
    }

    /// Remembers which setting the pointer and the keyboard are on.
    fn notice(&mut self, at: Setting, over: bool, response: &egui::Response) {
        if over {
            self.hovered = Some(at);
        }
        if self.ring(response) {
            self.focused = Some(at);
        }
    }

    fn heading(&mut self, ui: &mut egui::Ui, p: &Painter, section: Section, y: f32) {
        let (id, title) = match section {
            Section::Main => ("main", "when windows touch"),
            Section::More => ("more", "more settings"),
        };
        let r = rect(12.0, y, WIDTH - 24.0, HEADING);
        let open = self.open == Some(section);
        let response = self.usable().then(|| ui.interact(r, Id::unique(id), Sense::click()));
        let over = response.as_ref().is_some_and(|r| r.hovered());
        let lit = self.motion.fade((id, 0), over, 140.0, EASE);
        let ink = mix(theme::QUIET, theme::WHITE, lit);

        let taken = text(p, (EDGE, r.center().y), Align::Min, title, 15.0, Semibold, theme::TEXT);
        let values = 1.0 - self.motion.fade((id, 1), open, 200.0, EASE);
        let right = WIDTH - EDGE - 16.0 - 12.0;
        let summary = self.summary(section);
        if values > 0.0 {
            let line = theme::fit(p, &summary, 13.0, right - taken.max - 12.0);
            text(p, (right, r.center().y), Align::Max, &line, 13.0, Regular, ink.gamma_multiply(values));
        }
        let turn =
            egui::emath::Rot2::from_angle(self.motion.fade((id, 2), open, 320.0, SOFT_LANDING) * std::f32::consts::PI);
        let c = pos2(WIDTH - EDGE - 8.0, r.center().y);
        let arrow = [vec2(-4.0, -2.0), vec2(0.0, 2.0), vec2(4.0, -2.0)].map(|v| c + turn * v);
        theme::round_line(p, &arrow, 1.7, ink);

        let Some(response) = response else { return };
        response.widget_info(|| {
            let state = if open { String::new() } else { format!(": {summary}") };
            egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{title}{state}"))
        });
        ui.ctx().accesskit_node_builder(response.id, |node| node.set_expanded(open));
        if self.ring(&response) {
            theme::focus_ring(p, r, 9, -2.0);
        }
        if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            self.open = (!open).then_some(section);
            self.home();
        }
    }

    /// How firmly they hold.
    fn firmness(&mut self, ui: &mut egui::Ui, p: &Painter, y: f32, live: bool) {
        let hold = self.cfg.hold;
        let live = live && p.clip_rect().height() > 1.0;
        let left = EDGE;
        let right = WIDTH - EDGE;
        let length = right - left;

        // One line, one baseline.
        let line = theme::baseline(y + 15.0, 14.0);
        text_at(p, (left, line), Align::Min, "how firmly they hold", 14.0, Regular, theme::TEXT);
        let px = format!("{hold} px");
        text_at(p, (right, line), Align::Max, &px, 12.0, Regular, theme::SMALL);
        let taken = theme::text_width(p, &px, 12.0, Regular).max(32.0);
        text_at(p, (right - taken - 8.0, line), Align::Max, firmness(hold), 14.0, Semibold, theme::TEXT);

        let (step, last) = (nearest_step(hold), HOLD_STEPS.len() as f32 - 1.0);
        let bar = rect(left, y + 28.0, length, 24.0);
        let id = Id::unique("firmness");
        let response = live.then(|| ui.interact(bar.intersect(p.clip_rect()), id, Sense::drag()));

        self.motion.send(&mut self.knob, step as f32, 140.0, SOFT_LANDING);
        let at = self.motion.read(&self.knob) / last;
        let over = self.sliding || response.as_ref().is_some_and(|r| r.hovered());
        let big = 1.0 + 0.12 * self.motion.fade(("knob", 0), over, 140.0, EASE);
        let c = pos2(left + 11.0 + (length - 22.0) * at, bar.top() + 12.0);
        let track = rect(left, bar.top() + 10.0, length, 4.0);
        theme::fill(p, track, 2, rgb(56, 56, 59));
        theme::fill(p, Rect::from_min_max(track.min, pos2(c.x, track.bottom())), 2, theme::ACCENT);
        p.circle_filled(c, 10.0 * big, theme::ACCENT);

        let y = bar.bottom() + 10.0;
        let line = y + 5.0;
        text_at(p, (left, line), Align::Min, "lighter", 12.0, Regular, theme::SMALL);
        text_at(p, (right, line), Align::Max, "firmer", 12.0, Regular, theme::SMALL);
        let mac = nearest_step(Config::default().hold);
        let x = left + 11.0 + (length - 22.0) * mac as f32 / last;
        let width = theme::text_width(p, "like a Mac", 12.0, Regular) + 10.0;
        let mark = rect(x - width / 2.0, y - 10.0, width, 20.0);
        let pressed =
            live.then(|| ui.interact(mark.intersect(p.clip_rect()), Id::unique("like a Mac"), Sense::click()));
        let here = step == mac || pressed.as_ref().is_some_and(|r| r.hovered());
        let lit = self.motion.fade(("like a Mac", 0), here, 140.0, EASE);
        text_at(p, (x, line), Align::Center, "like a Mac", 12.0, Regular, mix(theme::SMALL, theme::WHITE, lit));

        let (Some(response), Some(pressed)) = (response, pressed) else { return };
        let around = rect(12.0, y - 62.0, WIDTH - 24.0, 76.0).intersect(p.clip_rect());
        let over = ui.rect_contains_pointer(around);
        self.notice(Setting::Hold, over, &response);
        self.notice(Setting::Hold, over, &pressed);
        response.widget_info(|| {
            let words = format!("How firmly they hold: {}, {hold} pixels", firmness(hold));
            egui::WidgetInfo::slider(true, step as f64, words)
        });
        pressed.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "like a Mac"));
        if self.ring(&response) {
            theme::focus_ring(p, bar, 12, 2.0);
        }
        if self.ring(&pressed) {
            theme::focus_ring(p, mark, 5, 2.0);
        }

        if response.has_focus() {
            let all = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() };
            ui.memory_mut(|m| m.set_focus_lock_filter(id, all));
            let by = ui.input(|i| {
                let keys = [
                    (Key::ArrowRight, 1),
                    (Key::ArrowUp, 1),
                    (Key::ArrowLeft, -1),
                    (Key::ArrowDown, -1),
                    (Key::Home, -9),
                    (Key::End, 9),
                ];
                keys.iter().map(|&(k, by)| by * i.num_presses(k) as i32).sum::<i32>()
            });
            if by != 0 {
                self.firm(step + by);
            }
        }
        self.sliding = response.is_pointer_button_down_on();
        if self.sliding {
            response.request_focus();
            if let Some(at) = response.interact_pointer_pos() {
                self.firm(((at.x - left - 11.0) / (length - 22.0) * last).round() as i32);
            }
        }
        response.on_hover_cursor(egui::CursorIcon::PointingHand);
        if pressed.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            self.firm(mac);
        }
    }

    fn top_bar(&mut self, ui: &mut egui::Ui, p: &Painter) {
        let ctx = ui.ctx().clone();
        let y = TOP_BAR / 2.0;
        let mut buttons = vec![Rect::from_min_size(pos2(WIDTH - CLOSE.x, 0.0), CLOSE)];
        self.mark.show(p, pos2(EDGE + 11.0, y), 22.0, Color32::WHITE, icon::mark_rgba);
        text(p, (EDGE + 22.0 + 11.0, y), Align::Min, APP, 18.0, Semibold, theme::TEXT);

        let shown = self.motion.fade(("power", 3), !self.unborn() && !self.leaving(), 200.0, EASE);
        if shown > 0.0 {
            let mut p = p.clone();
            p.multiply_opacity(shown);
            let on = self.cfg.enabled;
            let right = WIDTH - CLOSE.x - 19.0;
            let word = if on { "on" } else { "paused" };
            let width = theme::text_width(&p, word, 14.0, Regular);
            let r = rect(right - 6.0 - 38.0 - 11.0 - width - 6.0, y - 17.0, width + 61.0, 34.0);
            let lit = self.motion.fade(("power", 0), on, 200.0, EASE);
            let ink = mix(theme::QUIET, theme::TEXT, lit);
            text(&p, (right - 55.0, y), Align::Max, word, 14.0, Regular, ink);
            self.switch(&p, "power", right - 6.0, y, on);
            if self.usable() {
                buttons.push(r);
                let response = ui.interact(r, Id::unique("power"), Sense::click());
                let label = if on { "allineo is on" } else { "allineo is paused" };
                response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Switch, true, on, label));
                if self.ring(&response) {
                    theme::focus_ring(&p, r, 9, -2.0);
                }
                if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    self.power(!on);
                }
            }
        }

        // Anywhere else on the bar moves the window.
        win::set_handle(rect(0.0, 0.0, WIDTH, TOP_BAR), &buttons, self.scale);
        let r = buttons[0];
        let response = ui.interact(r, Id::unique("close"), Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Close"));
        let t = self.motion.fade(("close", 0), response.hovered(), 140.0, EASE);
        if t > 0.0 {
            theme::fill(p, r, 0, rgb(196, 43, 28).gamma_multiply(t));
        }
        if self.ring(&response) {
            theme::focus_ring(p, r, 4, -2.0);
        }
        let (c, ink) = (r.center(), mix(SOFT_CLOSE, theme::WHITE, t));
        for d in [vec2(4.5, 4.5), vec2(4.5, -4.5)] {
            theme::round_line(p, &[c - d, c + d], 1.1, ink);
        }
        if response.clicked() {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    fn settings(&mut self, ui: &mut egui::Ui, p: &Painter, y: f32, main: f32, more: f32) {
        self.heading(ui, p, Section::Main, y);
        let y = y + HEADING;
        if main > 0.0 {
            // A section that is closing can't be used anymore.
            let p = p.with_clip_rect(theme::snap(p, rect(0.0, y, WIDTH, MAIN * main)));
            let live = self.usable() && self.open == Some(Section::Main);
            self.firmness(ui, &p, y, live);
            let c = self.cfg;
            let rows = [
                (Setting::Other, "stop at other windows", c.other_windows),
                (Setting::Matching, "line up tops and sides", c.matching_edges),
                (Setting::Screen, "stop at the screen’s edge", c.screen_edges),
            ];
            for (i, row) in rows.into_iter().enumerate() {
                self.toggle(ui, &p, y + 76.0 + ROW * i as f32, row, live);
            }
        }
        let y = y + MAIN * main;
        self.heading(ui, p, Section::More, y);
        let y = y + HEADING;
        if more > 0.0 {
            let p = p.with_clip_rect(theme::snap(p, rect(0.0, y, WIDTH, MORE * more)));
            let live = self.usable() && self.open == Some(Section::More);
            let c = self.cfg;
            let rows = [
                (Setting::Resize, "do the same when resizing", c.resizing),
                (Setting::Quick, "let fast drags go past", c.fast_flicks_pass),
                (Setting::Ctrl, "hold Ctrl to move freely", c.ctrl_bypass),
                (Setting::Startup, "start with Windows", c.start_with_windows),
                (Setting::Tray, "icon next to the clock", c.tray_icon),
            ];
            for (i, row) in rows.into_iter().enumerate() {
                self.toggle(ui, &p, y + ROW * i as f32, row, live);
            }
            self.last_row(ui, &p, y + ROW * 5.5, live);
        }
    }

    fn last_row(&mut self, ui: &mut egui::Ui, p: &Painter, y: f32, live: bool) {
        let mut x = EDGE;
        if !self.unborn() {
            if self.link(ui, p, "uninstall", x, y, theme::QUIET, 1.0, live) {
                self.ask();
            }
            x += theme::text_width(p, "uninstall", 14.0, Regular) + 20.0;
        }
        let changed = !self.cfg.feels_like_mac();
        let shown = self.motion.fade(("reset", 0), changed, 200.0, EASE);
        if self.link(ui, p, "reset to Mac feel", x, y, theme::WHITE, shown, live && changed) {
            self.cfg.restore_mac_feel();
            self.focus_next = Some("uninstall");
            self.play(Setting::Hold);
        }
        text(p, (WIDTH - EDGE, y), Align::Max, env!("CARGO_PKG_VERSION"), 14.0, Regular, theme::FAINT);
    }

    fn flip(&mut self, at: Setting) {
        let c = &mut self.cfg;
        let value = match at {
            Setting::Other => &mut c.other_windows,
            Setting::Matching => &mut c.matching_edges,
            Setting::Screen => &mut c.screen_edges,
            Setting::Resize => &mut c.resizing,
            Setting::Quick => &mut c.fast_flicks_pass,
            Setting::Ctrl => &mut c.ctrl_bypass,
            Setting::Startup => &mut c.start_with_windows,
            Setting::Tray => &mut c.tray_icon,
            Setting::Hold => return,
        };
        *value = !*value;
        self.play(at);
    }

    fn foot(&mut self, ui: &mut egui::Ui, p: &Painter, y: f32) {
        let r = rect(EDGE, y + 8.0, WIDTH - 2.0 * EDGE, 42.0);
        if self.phase != Phase::Installing {
            let enabled = self.usable() && self.has_foot();
            if self.button(ui, p, "go", r, Look::White, enabled) {
                self.install(&ui.ctx().clone());
            }
            return;
        }
        theme::fill(p, r, 11, theme::RAISED);
        if !self.motion.still {
            let t = (self.motion.now / 1500.0).fract() as f32;
            let x = r.left() + r.width() * (2.7 * t - 0.55);
            theme::sheen(p, theme::snap(p, r), x, r.width() / 2.0, Color32::from_white_alpha(34));
            theme::round_off(p, r, 11.0, theme::BG);
            self.motion.moving = true;
        }
        centered(p, r, INSTALLING_NOTE, Color32::from_gray(221));
    }

    /// "remove allineo?", over the live desktop.
    fn question(&mut self, ui: &mut egui::Ui, p: &Painter, stage: Rect) {
        let asking = matches!(self.phase, Phase::Ask | Phase::Removing);
        let shown = self.motion.fade(("question", 0), asking, 200.0, EASE);
        let rise = self.motion.fade(("question", 1), asking, 280.0, SOFT_LANDING);
        if shown <= 0.0 {
            return;
        }
        let mut p = p.with_clip_rect(theme::snap(p, stage));
        p.multiply_opacity(shown);
        let y = stage.center().y - 82.0 + 8.0 * (1.0 - rise);
        let r = rect(stage.center().x - 140.0, y, 280.0, 159.0);
        theme::shadow(&p, r, 14, 16.0, 44.0, Color32::from_black_alpha(187));
        theme::fill(&p, r, 14, theme::RAISED);
        let x = r.left() + 20.0;
        text_at(&p, (x, y + 36.0), Align::Min, "remove allineo?", 17.0, Semibold, theme::TEXT);
        for (i, words) in ["your windows go back to moving", "freely"].into_iter().enumerate() {
            text_at(&p, (x, y + 58.8 + 19.6 * i as f32), Align::Min, words, 14.0, Regular, theme::SOFT);
        }
        if asking {
            say(ui, "question", r, "remove allineo? your windows go back to moving freely");
        }
        let live = self.phase == Phase::Ask;
        let (left, right) = (rect(x, y + 99.0, 115.0, 42.0), rect(x + 125.0, y + 99.0, 115.0, 42.0));
        let escape = live && ui.input(|i| i.key_pressed(Key::Escape));
        if self.button(ui, &p, "keep", left, Look::Plain, live) || escape {
            self.keep(&ui.ctx().clone());
        }
        if self.button(ui, &p, "remove", right, Look::White, live) {
            self.remove(&ui.ctx().clone());
        }
    }

    fn goodbye(&mut self, ui: &mut egui::Ui, p: &Painter) {
        let gone = self.phase == Phase::Gone;
        let shown = self.motion.fade(("gone", 0), gone, 300.0, EASE);
        if shown <= 0.0 {
            return;
        }
        let mut p = p.clone();
        p.multiply_opacity(shown);
        text(&p, (WIDTH / 2.0, 220.0), Align::Center, "allineo is gone", 20.0, Semibold, theme::TEXT);
        if gone {
            say(ui, "gone", rect(EDGE, 206.0, WIDTH - 2.0 * EDGE, 28.0), "allineo is gone");
        }
        if self.button(ui, &p, "close it", rect((WIDTH - 150.0) / 2.0, 250.0, 150.0, 42.0), Look::Plain, gone) {
            ui.ctx().send_viewport_cmd(ViewportCommand::Close);
        }
    }

    fn frame(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if let Some(id) = self.focus_next.take() {
            ctx.memory_mut(|m| m.request_focus(Id::unique(id)));
        }
        ctx.input(|i| {
            for e in &i.events {
                match e {
                    egui::Event::Key { pressed: true, key, .. } if *key != Key::Escape => self.keyboard = true,
                    egui::Event::PointerButton { pressed: true, .. } => self.keyboard = false,
                    _ => {}
                }
            }
        });

        let p = ui.painter().clone();
        let (main, more, foot) =
            (self.motion.read(&self.main), self.motion.read(&self.more), self.motion.read(&self.foot));
        let height = HEIGHT - FIXED - MAIN * main - MORE * more - FOOT * foot;
        let origin = pos2(EDGE, TOP_BAR);
        let (hovered, focused) = (self.hovered.take(), self.focused.take());

        self.top_bar(ui, &p);

        let mut on = None;
        if matches!(self.phase, Phase::New | Phase::Ready | Phase::Fresh) {
            let room = self.room();
            on = self.stage.interact(ui, origin, &room, &self.motion).filter(|_| self.keyboard);
        }
        let room = self.room();
        self.stage.draw(&p, origin, height, &room, &mut self.motion, on, &mut self.mark);
        self.question(ui, &p, rect(origin.x, origin.y, scene::WIDTH, height));
        Stage::draw_corners(&p, origin, height);

        // The line under it says what you're looking at.
        let y = TOP_BAR + height;
        let words = self.caption().to_owned();
        let ink = if self.note.as_ref() == Some(&words) { theme::WHITE } else { theme::SOFT };
        let line = theme::fit(&p, &words, 13.0, WIDTH - 2.0 * EDGE);
        text(&p, (WIDTH / 2.0, y + CAPTION / 2.0), Align::Center, &line, 13.0, Regular, ink);
        if !words.is_empty() {
            say(ui, "caption", rect(EDGE, y, WIDTH - 2.0 * EDGE, CAPTION), &words);
        }

        let y = y + CAPTION;
        let mut below = p.clone();
        let faint = self.motion.fade(("set", 0), matches!(self.phase, Phase::Ask | Phase::Removing), 250.0, EASE);
        let gone = self.motion.fade(("set", 1), self.phase == Phase::Gone, 250.0, EASE);
        below.multiply_opacity((1.0 - 0.6 * faint) * (1.0 - gone));
        self.settings(ui, &below, y, main, more);
        if foot > 0.0 {
            let y = y + 2.0 * HEADING + MAIN * main + MORE * more;
            let p = p.with_clip_rect(theme::snap(&p, rect(0.0, y, WIDTH, FOOT * foot)));
            self.foot(ui, &p, y);
        }
        self.goodbye(ui, &p);

        // Point at a setting, or reach it by keyboard, and the live desktop acts it out.
        if self.sliding {
            self.hovered = hovered.or(self.hovered);
        }
        if self.hovered != hovered {
            self.point(self.hovered);
        }
        if self.focused != focused {
            self.point(self.focused.or(self.hovered));
        }
    }
}

const SOFT_CLOSE: Color32 = Color32::from_gray(181);

impl eframe::App for Window {
    #[cfg(feature = "capture")]
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        crate::capture::feed(self, ctx, raw);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let before = self.motion.now;
        #[allow(unused_mut)]
        let (mut now, mut still) = (ctx.input(|i| i.time) * 1000.0, !win::animations());
        #[cfg(feature = "capture")]
        if let Some(player) = &self.capture {
            (now, still) = (player.now(), player.still());
        }
        self.motion.begin(now, still);
        self.scale = ctx.pixels_per_point();
        let save_in = self.catch_up(&ctx);
        let greet_in = self.greet();
        self.with_stage(|stage, room, m| stage.advance(room, m, m.now - before));

        ui.painter().rect_filled(ctx.content_rect(), 0, theme::BG);
        self.frame(ui);
        #[cfg(feature = "capture")]
        crate::capture::draw_pointer(self, ui.painter());

        // Ask for another frame only if there's something to see. When nothing moves, nothing runs,
        // except the small clock once a minute.
        if ctx.input(|i| i.viewport().minimized == Some(true)) {
            return;
        }
        let next = self.stage.next_frame(&self.motion).map(|ms| Duration::from_micros((ms * 1000.0) as u64));
        if self.motion.moving || self.focus_next.is_some() || next.is_some_and(|t| t.is_zero()) {
            ctx.request_repaint();
        } else {
            let wait = [Some(win::until_next_minute()), next, save_in, greet_in].into_iter().flatten().min();
            ctx.request_repaint_after(wait.unwrap_or_default());
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if self.phase == Phase::Gone {
            install::delete_folder();
        } else if self.unsaved() {
            self.save();
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        theme::BG.to_normalized_gamma_f32()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_a_small_laptop() {
        const { assert!(HEIGHT <= 672.0) };
        // Even with everything open the live desktop keeps room for two windows.
        const { assert!(HEIGHT - FIXED - MORE - FOOT >= 150.0) };
    }
}
