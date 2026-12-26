//! The small live desktop at the top of the window: two windows that act out the setting you point
//! at, and that you can drag and stretch yourself.
//!
//! Every movement goes through [`allineo_core::Session`], the same code that runs inside the apps
//! whose windows you drag, with the same settings, in the same whole pixels. Nothing in here
//! decides where a window stops.
//!
//! It only asks for frames while something moves ([`Stage::next_frame`]).

use allineo_core::config::flags;
use allineo_core::engine::{Held, edges};
use allineo_core::shared::MonitorRects;
use allineo_core::{Config as Engine, Rect as Px, Session};
use eframe::egui::{
    self, Align, Color32, CornerRadius, Mesh, Painter, Pos2, Shape, Stroke, StrokeKind, Vec2, pos2, vec2,
};

use crate::config::Config;
use crate::theme::{self, EASE, EASE_IN_OUT, Glide, IN_OUT, Motion, Regular, SOFT_LANDING, Semibold, mix, rect, rgb};

pub const WIDTH: f32 = 396.0;
const RADIUS: f32 = 14.0;
/// The small taskbar along the bottom.
const BAR: f32 = 24.0;
const TITLE: f32 = 20.0;
/// Between the two windows at rest.
const GAP: f32 = 46.0;
/// How wide the edges you can stretch a window by are.
const GRIP: f32 = 8.0;
const MIN_WIDTH: f32 = 70.0;
const MIN_HEIGHT: f32 = 44.0;
/// Nobody watches a demonstration forever: after this many it rests until you point again.
const MAX_LOOPS: u32 = 4;

/// Everything in the window that the live desktop can act out.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Setting {
    Hold,
    Other,
    Matching,
    Screen,
    Resize,
    Quick,
    Ctrl,
    Startup,
    Tray,
}

impl Setting {
    /// What you are looking at, in words.
    fn caption(self, c: &Config) -> &'static str {
        let pick = |on: bool, yes: &'static str, no: &'static str| if on { yes } else { no };
        match self {
            Setting::Hold => match firmness(c.hold) {
                "very light" => "the slightest push gets past",
                "light" => "a light push gets past",
                "medium" => "a real push gets past",
                "firm" => "it takes a firm push to get past",
                _ => "it takes a long, firm push to get past",
            },
            Setting::Other => pick(c.other_windows, "it stops when they touch", "it slides right over"),
            Setting::Matching => pick(c.matching_edges, "it stops level with its neighbour", "nothing lines up"),
            Setting::Screen => pick(c.screen_edges, "it stops at the edge", "it slides off the screen"),
            Setting::Resize => pick(c.resizing, "stretching stops there too", "stretching goes right over"),
            Setting::Quick => pick(c.fast_flicks_pass, "a fast drag goes straight past", "a fast drag catches too"),
            Setting::Ctrl => pick(c.ctrl_bypass, "with Ctrl held, nothing stops it", "Ctrl makes no difference"),
            Setting::Startup => pick(c.start_with_windows, "ready as soon as you sign in", "you open allineo yourself"),
            Setting::Tray => pick(c.tray_icon, "click it to pause or open settings", "allineo works without it too"),
        }
    }

    /// How long one round of the ones without moving windows takes, in milliseconds.
    fn round(self) -> f64 {
        if self == Setting::Tray { 1300.0 } else { 3000.0 }
    }
}

/// `hold` in words.
pub fn firmness(hold: u32) -> &'static str {
    match hold {
        ..=8 => "very light",
        9..=16 => "light",
        17..=26 => "medium",
        27..=40 => "firm",
        _ => "very firm",
    }
}

/// What the stage has to know about the window around it.
#[derive(Clone, Copy)]
pub struct Room {
    pub cfg: Config,
    /// Height the stage has, or is on its way to.
    pub height: f32,
    /// allineo is installed and not paused, so your own drags snap.
    pub snapping: bool,
    pub paused: bool,
    /// The uninstall question is in front of it.
    pub behind: bool,
    /// The small taskbar has allineo's icon.
    pub icon: bool,
    /// Pixels per point.
    pub scale: f32,
}

impl Room {
    fn floor(&self) -> f32 {
        self.height - BAR
    }

    /// Where the two windows rest: (in front, behind).
    fn places(&self) -> [Place; 2] {
        let floor = self.floor();
        let u = ((self.height - 150.0) / 204.0).clamp(0.0, 1.0);
        let (w, front, back) = ((118.0 + 28.0 * u).round(), (74.0 + 62.0 * u).round(), (92.0 + 84.0 * u).round());
        let x = ((WIDTH - 2.0 * w - GAP) / 2.0).round();
        let y = ((floor - back) / 2.0).round();
        [Place { x, y: y + (14.0 + 14.0 * u).round(), w, h: front }, Place { x: x + w + GAP, y, w, h: back }]
    }

    fn session(&self, neighbour: Place, cfg: Engine) -> Session {
        let s = self.scale;
        let work = Px::new(0, 0, (WIDTH * s).round() as i32, (self.floor() * s).round() as i32);
        let bounds = Px { bottom: (self.height * s).round() as i32, ..work };
        // Exactly what the agent does for a real drag (see `snapshot::capture`).
        let cfg = cfg.scaled((s * 96.0).round() as u32);
        Session::new(&[neighbour.px(s)], &[MonitorRects { bounds, work }], cfg)
    }
}

/// A window of the small desktop, in points.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Place {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Place {
    fn px(self, s: f32) -> Px {
        let f = |v: f32| (v * s).round() as i32;
        Px::new(f(self.x), f(self.y), f(self.x + self.w), f(self.y + self.h))
    }

    fn from_px(r: Px, s: f32) -> Self {
        let f = |v: i32| v as f32 / s;
        Self { x: f(r.left), y: f(r.top), w: f(r.width()), h: f(r.height()) }
    }

    fn rect(self, origin: Pos2) -> egui::Rect {
        rect(origin.x + self.x, origin.y + self.y, self.w, self.h)
    }
}

struct Pane {
    at: Place,
    /// On its way to a resting place.
    slide: Option<[Glide; 4]>,
}

/// One drag, by you or by the drawn pointer. In pixels.
struct Drag {
    who: usize,
    scale: f32,
    /// The window and the pointer when it started.
    start: Px,
    from: Pos2,
    pointer: Pos2,
    /// Which edges it stretches ([`edges`]); 0 moves the window.
    mask: u8,
    session: Session,
    ctrl_frees: bool,
    /// What the window is stopped at, and since when.
    held: Vec<(Held, f64)>,
}

impl Drag {
    /// The pointer is at `to` at `t` ms: where does the window go? `now` is the time on the window's
    /// clock, for the drawing.
    fn step(&mut self, to: Pos2, t: f64, free: bool, now: f64, seams: &mut Vec<(Seam, f64)>) -> Place {
        self.pointer = to;
        let (dx, dy) = ((to.x - self.from.x).round() as i32, (to.y - self.from.y).round() as i32);
        let by = |edge: u8, d: i32| if self.mask == 0 || self.mask & edge != 0 { d } else { 0 };
        let r = self.start;
        let proposed = Px::new(
            r.left + by(edges::LEFT, dx),
            r.top + by(edges::TOP, dy),
            r.right + by(edges::RIGHT, dx),
            r.bottom + by(edges::BOTTOM, dy),
        );
        let out = if self.mask == 0 {
            self.session.on_move(proposed, t, free)
        } else {
            self.session.on_size(proposed, self.mask, t, free)
        };
        self.follow(out, now, seams);

        let mut at = Place::from_px(out, self.scale);
        if self.mask != 0 {
            // Keeps a stretched window from disappearing.
            if at.w < MIN_WIDTH {
                if self.mask & edges::LEFT != 0 {
                    at.x = self.start.right as f32 / self.scale - MIN_WIDTH;
                }
                at.w = MIN_WIDTH;
            }
            at.h = at.h.max(MIN_HEIGHT);
        }
        at
    }

    /// Keeps track of when the window was caught, and lets a line it was pushed through fade.
    fn follow(&mut self, window: Px, now: f64, seams: &mut Vec<(Seam, f64)>) {
        let same = |a: &Held, b: &Held| (a.side, a.pos, a.aligned) == (b.side, b.pos, b.aligned);
        let before = std::mem::take(&mut self.held);
        for h in self.session.held() {
            let since = before.iter().find(|(b, _)| same(b, &h)).map_or(now, |&(_, t)| t);
            self.held.push((h, since));
        }
        for (h, _) in before {
            let edge = match h.side {
                edges::LEFT => window.left,
                edges::TOP => window.top,
                edges::RIGHT => window.right,
                _ => window.bottom,
            };
            let pushed_through = (edge - h.pos) * h.dir > 0;
            if pushed_through && !self.held.iter().any(|(b, _)| same(b, &h)) {
                seams.push((Seam::new(&h, window), now));
            }
        }
    }
}

/// How close a held window is to letting go, 0 to 1.
fn push(h: &Held, scale: f32) -> f32 {
    (h.pushed as f32 / (h.limit as f32).clamp(1.0, 60.0 * scale)).clamp(0.0, 1.0)
}

/// The lit line where two edges meet, in pixels.
#[derive(Clone, Copy)]
struct Seam {
    upright: bool,
    pos: i32,
    lo: i32,
    hi: i32,
}

impl Seam {
    fn new(h: &Held, window: Px) -> Self {
        let upright = h.side & (edges::LEFT | edges::RIGHT) != 0;
        let (lo, hi) = if upright { (window.top, window.bottom) } else { (window.left, window.right) };
        // Lined up: along both windows. Stopped: only where they touch.
        let (lo, hi) = if h.aligned { (lo.min(h.lo), hi.max(h.hi)) } else { (lo.max(h.lo), hi.min(h.hi)) };
        Self { upright, pos: h.pos, lo, hi }
    }
}

/// How one demonstration goes: the drawn pointer drags the front window by `go`.
struct Script {
    cfg: Engine,
    start: Place,
    mask: u8,
    go: Vec2,
    /// Real pointer speed in points per second, and how much slower it is shown (while held).
    speed: f32,
    slow: f64,
    slow_held: Option<f64>,
    /// Ctrl is drawn, and whether it does anything.
    key: bool,
    free: bool,
    /// Outlines left behind by a fast window.
    trail: Option<Vec<f32>>,
}

struct Demo {
    what: Setting,
    loops: u32,
    /// `None` for the ones where no window moves.
    script: Option<Script>,
    drag: Option<Drag>,
    state: State,
    since: f64,
    /// Points travelled, engine time, and time not spent yet (ms).
    done: f32,
    clock: f64,
    left: f64,
}

#[derive(PartialEq)]
enum State {
    /// The windows go to their places first.
    Home,
    Going,
    Rest,
    /// Animations are off: a still picture of the moment that matters.
    Frozen,
}

/// Moving a window with the arrow keys.
struct Keys {
    pointer: Pos2,
    clock: f64,
    stretch: bool,
    last: f64,
}

pub struct Stage {
    /// The one that shows the settings, and its neighbour.
    panes: [Pane; 2],
    front: usize,
    drag: Option<Drag>,
    keys: Option<Keys>,
    demo: Option<Demo>,
    want: Option<Setting>,
    seams: Vec<(Seam, f64)>,
    /// You have dragged one yourself.
    pub tried: bool,
}

impl Stage {
    pub fn new(room: &Room) -> Self {
        let panes = room.places().map(|at| Pane { at, slide: None });
        Self { panes, front: 0, drag: None, keys: None, demo: None, want: None, seams: Vec::new(), tried: false }
    }

    pub fn caption(&self, cfg: &Config) -> Option<&'static str> {
        self.demo.as_ref().map(|d| d.what.caption(cfg))
    }

    pub fn busy(&self) -> bool {
        self.demo.is_some() || self.drag.is_some()
    }

    fn slide(&mut self, i: usize, to: Place, length: f32, m: &Motion) {
        let pane = &mut self.panes[i];
        if m.still || pane.at == to {
            (pane.at, pane.slide) = (to, None);
            return;
        }
        let from = pane.at;
        pane.slide = Some([(from.x, to.x), (from.y, to.y), (from.w, to.w), (from.h, to.h)].map(|(a, b)| {
            let mut g = Glide::still(a);
            g.go(b, m.now, length, IN_OUT);
            g
        }));
    }

    /// Sends the windows back to where they rest (and starts what you point at, if anything).
    pub fn home(&mut self, room: &Room, m: &Motion) {
        self.demo = None;
        let [mut front, mut back] = room.places();
        if room.paused {
            // Nothing holds them together.
            (front.x, front.y, back.x) = (front.x - 14.0, front.y + 12.0, back.x + 12.0);
        }
        self.slide(0, front, 300.0, m);
        self.slide(1, back, 300.0, m);
        if let Some(k) = self.want {
            self.play(k, room, m);
        }
    }

    /// allineo is gone, and so are they.
    pub fn leave(&mut self, m: &Motion) {
        self.drop_window(m.now);
        (self.demo, self.want) = (None, None);
        let (a, b) = (self.panes[0].at, self.panes[1].at);
        self.slide(0, Place { x: -260.0, y: a.y + 60.0, ..a }, 560.0, m);
        self.slide(1, Place { x: WIDTH + 60.0, y: b.y - 60.0, ..b }, 560.0, m);
    }

    /// You point at a setting, or at nothing anymore.
    pub fn point(&mut self, at: Option<Setting>, room: &Room, m: &Motion) {
        self.want = at;
        match (at, &self.demo) {
            (Some(k), d) if d.as_ref().is_none_or(|d| d.what != k) => self.play(k, room, m),
            (None, Some(d)) if m.still || d.script.is_none() => self.home(room, m),
            _ => {}
        }
    }

    pub fn play(&mut self, what: Setting, room: &Room, m: &Motion) {
        self.play_again(what, 0, room, m);
    }

    fn play_again(&mut self, what: Setting, loops: u32, room: &Room, m: &Motion) {
        self.drop_window(m.now);
        self.front = 0;
        let places = room.places();
        let script = script(what, room);
        let length = if script.is_some() { 260.0 } else { 220.0 };
        self.slide(0, script.as_ref().map_or(places[0], |s| s.start), length, m);
        self.slide(1, places[1], length, m);
        let state = if script.is_some() { State::Home } else { State::Rest };
        let mut demo = Demo { what, loops, script, drag: None, state, since: m.now, done: 0.0, clock: 0.0, left: 0.0 };
        if m.still && demo.script.is_some() {
            self.begin(&mut demo, room, m.now);
            self.act(&mut demo, 1e6, m);
            demo.state = State::Frozen;
        }
        self.demo = Some(demo);
    }

    fn begin(&mut self, demo: &mut Demo, room: &Room, now: f64) {
        let Some(script) = &demo.script else { return };
        self.panes[0] = Pane { at: script.start, slide: None };
        self.panes[1] = Pane { at: room.places()[1], slide: None };
        let r = script.start;
        let pointer = if script.mask == 0 {
            pos2(r.x + (r.w * 0.5).round(), r.y + 10.0)
        } else {
            pos2(r.x + r.w, r.y + (r.h * 0.55).round())
        };
        let mut drag = self.take(0, (pointer.to_vec2() * room.scale).to_pos2(), script.mask, script.cfg, room);
        drag.step(drag.from, 0.0, false, now, &mut self.seams);
        demo.drag = Some(drag);
        demo.state = State::Going;
    }

    /// Plays `ms` of a demonstration. True once it has arrived.
    fn act(&mut self, demo: &mut Demo, ms: f64, m: &Motion) -> bool {
        let (Some(script), Some(drag)) = (&mut demo.script, &mut demo.drag) else { return true };
        let total = script.go.length();
        // The engine sees the real speed, in steps like a mouse sends them; only the showing is slower.
        let tick = if script.speed > 1000.0 { 1.0 } else { 4.0 };
        demo.left += ms;
        while demo.done < total {
            let held = drag.held.first().map(|(h, _)| *h);
            let slow = held.and(script.slow_held).unwrap_or(script.slow);
            if demo.left < tick / slow {
                return false;
            }
            demo.left -= tick / slow;
            demo.clock += tick;
            demo.done = (demo.done + script.speed * tick as f32 / 1000.0).min(total);
            let moment = match demo.what {
                Setting::Hold => 0.85,
                Setting::Quick => 0.4,
                _ => f32::INFINITY,
            };
            if m.still && held.is_some_and(|h| push(&h, drag.scale) > moment) {
                return true;
            }
            let to = drag.from + script.go * (demo.done / total * drag.scale);
            self.panes[0].at = drag.step(to, demo.clock, script.free, m.now, &mut self.seams);
            if let Some(trail) = &mut script.trail {
                let x = self.panes[0].at.x;
                if trail.last().is_none_or(|last| (last - x).abs() > 26.0) {
                    trail.push(x);
                }
            }
        }
        true
    }

    // -- your own dragging ----------------------------------------------------------------------

    fn take(&self, who: usize, pointer: Pos2, mask: u8, cfg: Engine, room: &Room) -> Drag {
        Drag {
            who,
            scale: room.scale,
            start: self.panes[who].at.px(room.scale),
            from: pointer,
            pointer,
            mask,
            session: room.session(self.panes[1 - who].at, cfg),
            ctrl_frees: cfg.bypass_vk != 0,
            held: Vec::new(),
        }
    }

    fn grab(&mut self, who: usize, pointer: Pos2, mask: u8, room: &Room) {
        self.demo = None;
        for p in &mut self.panes {
            p.slide = None;
        }
        (self.front, self.tried) = (who, true);
        let mut cfg = room.cfg.engine();
        if !room.snapping {
            cfg.flags = 0;
        }
        self.drag = Some(self.take(who, pointer, mask, cfg, room));
    }

    fn pull(&mut self, to: Pos2, t: f64, ctrl: bool, room: &Room, now: f64) {
        let Some(drag) = &mut self.drag else { return };
        let mut at = drag.step(to, t, ctrl && drag.ctrl_frees, now, &mut self.seams);
        // Never lose one completely.
        at.x = at.x.clamp(34.0 - at.w, WIDTH - 34.0);
        at.y = at.y.clamp(-4.0, room.floor() - TITLE);
        self.panes[drag.who].at = at;
    }

    fn drop_window(&mut self, now: f64) {
        self.keys = None;
        let Some(drag) = self.drag.take() else { return };
        let window = self.panes[drag.who].at.px(drag.scale);
        self.seams.extend(drag.held.iter().map(|(h, _)| (Seam::new(h, window), now)));
    }

    /// Mouse, touch and keyboard on the two windows. Returns which one the keyboard is on.
    pub fn interact(&mut self, ui: &mut egui::Ui, origin: Pos2, room: &Room, m: &Motion) -> Option<usize> {
        // The one in front is asked last, so it wins where they overlap.
        let order = [1 - self.front, self.front];
        order.into_iter().filter(|&i| self.interact_with(i, ui, origin, room, m)).last()
    }

    fn interact_with(&mut self, i: usize, ui: &mut egui::Ui, origin: Pos2, room: &Room, m: &Motion) -> bool {
        let desk = rect(origin.x, origin.y, WIDTH, room.floor());
        let r = self.panes[i].at.rect(origin);
        let local = |p: Pos2| ((p - origin) * room.scale).to_pos2();
        let id = egui::Id::unique(("window", i));
        let response = ui.interact(r.intersect(desk), id, egui::Sense::drag());
        response.widget_info(|| {
            let name = ["Window in front", "Window behind"][i];
            let help = "Arrow keys move it, Shift and arrows stretch it";
            egui::WidgetInfo::labeled(egui::Role::Group, true, format!("{name}. {help}"))
        });

        let grip = |p: Pos2| {
            let (x, y) = (p.x - r.left(), p.y - r.top());
            match () {
                _ if y < TITLE => 0,
                _ if x < GRIP => edges::LEFT,
                _ if x > r.width() - GRIP => edges::RIGHT,
                _ if y > r.height() - GRIP => edges::BOTTOM,
                _ => 0,
            }
        };
        if response.drag_started()
            && let Some(p) = ui.input(|i| i.pointer.press_origin())
        {
            self.drop_window(m.now);
            self.grab(i, local(p), grip(p), room);
        }
        let mine = self.keys.is_none() && self.drag.as_ref().is_some_and(|d| d.who == i);
        if mine {
            // Every position the mouse reported since the last frame, not only the latest one.
            let (moves, ctrl, down) = ui.input(|i| {
                let moves = i.events.iter().filter_map(|e| match e {
                    egui::Event::PointerMoved(p) => Some(*p),
                    _ => None,
                });
                (moves.collect::<Vec<_>>(), i.modifiers.ctrl, i.pointer.any_down())
            });
            for p in moves {
                self.pull(local(p), m.now, ctrl, room, m.now);
            }
            if !down {
                self.drop_window(m.now);
            }
        }
        if response.hovered() || mine {
            let mask = match &self.drag {
                Some(d) => d.mask,
                None => response.hover_pos().map_or(0, grip),
            };
            ui.set_cursor_icon(match mask {
                0 if mine => egui::CursorIcon::Grabbing,
                0 => egui::CursorIcon::Grab,
                edges::BOTTOM => egui::CursorIcon::ResizeVertical,
                _ => egui::CursorIcon::ResizeHorizontal,
            });
        }
        if response.has_focus() {
            ui.memory_mut(|mem| {
                let arrows = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() };
                mem.set_focus_lock_filter(id, arrows);
            });
            self.type_on(ui, i, room, m);
        }
        response.has_focus()
    }

    fn type_on(&mut self, ui: &egui::Ui, i: usize, room: &Room, m: &Motion) {
        let presses: Vec<(Vec2, bool, bool)> = ui.input(|input| {
            let step = |e: &egui::Event| {
                let egui::Event::Key { key, pressed: true, modifiers, .. } = e else { return None };
                let by = match key {
                    egui::Key::ArrowLeft => vec2(-8.0, 0.0),
                    egui::Key::ArrowRight => vec2(8.0, 0.0),
                    egui::Key::ArrowUp => vec2(0.0, -8.0),
                    egui::Key::ArrowDown => vec2(0.0, 8.0),
                    _ => return None,
                };
                Some((by, modifiers.shift, modifiers.ctrl))
            };
            input.events.iter().filter_map(step).collect()
        });
        let px = |p: Pos2| (p.to_vec2() * room.scale).to_pos2();
        for (by, stretch, ctrl) in presses {
            let going = self.keys.as_ref().is_some_and(|k| k.stretch == stretch)
                && self.drag.as_ref().is_some_and(|d| d.who == i);
            if !going {
                self.drop_window(m.now);
                let at = self.panes[i].at;
                let pointer = pos2(at.x + at.w / 2.0, at.y + 9.0);
                self.grab(i, px(pointer), if stretch { edges::RIGHT | edges::BOTTOM } else { 0 }, room);
                self.pull(px(pointer), 0.0, ctrl, room, m.now);
                self.keys = Some(Keys { pointer, clock: 0.0, stretch, last: m.now });
            }
            if let Some(k) = &mut self.keys {
                k.pointer += by;
                k.clock += 20.0;
                k.last = m.now;
                let (to, t) = (px(k.pointer), k.clock);
                self.pull(to, t, ctrl, room, m.now);
            }
        }
    }

    // -- time -----------------------------------------------------------------------------------

    /// Moves everything on by the `elapsed` ms since the last frame.
    pub fn advance(&mut self, room: &Room, m: &Motion, elapsed: f64) {
        for pane in &mut self.panes {
            if let Some([x, y, w, h]) = &pane.slide {
                pane.at = Place { x: x.at(m.now), y: y.at(m.now), w: w.at(m.now), h: h.at(m.now) };
                if [x, y, w, h].iter().all(|g| g.done(m.now)) {
                    pane.slide = None;
                }
            }
        }
        if self.keys.as_ref().is_some_and(|k| m.now - k.last > 700.0) {
            self.drop_window(m.now);
        }
        self.seams.retain(|(_, t)| m.now - t < if m.still { 1.0 } else { 300.0 });

        let Some(mut demo) = self.demo.take() else { return };
        let waited = m.now - demo.since;
        match demo.state {
            State::Home if waited > 460.0 => self.begin(&mut demo, room, m.now),
            State::Going => {
                if self.act(&mut demo, elapsed.min(50.0), m) {
                    (demo.state, demo.since) = (State::Rest, m.now);
                }
            }
            State::Rest if demo.script.is_some() && waited > 1300.0 => {
                if self.want == Some(demo.what) && demo.loops + 1 < MAX_LOOPS {
                    return self.play_again(demo.what, demo.loops + 1, room, m);
                }
                self.want = self.want.filter(|&w| w != demo.what);
                return self.home(room, m);
            }
            State::Rest if demo.script.is_none() && !m.still && waited > demo.what.round() * MAX_LOOPS as f64 => {
                self.want = None;
                return self.home(room, m);
            }
            _ => {}
        }
        self.demo = Some(demo);
    }

    /// When the next frame is needed, in milliseconds from now. `None`: nothing moves.
    pub fn next_frame(&self, m: &Motion) -> Option<f64> {
        let demo_drag = self.demo.as_ref().and_then(|d| d.drag.as_ref());
        let just_hit = |d: &Drag| !m.still && d.held.iter().any(|(_, t)| m.now - t < 260.0);
        let drags = self.drag.iter().chain(demo_drag);
        if self.panes.iter().any(|p| p.slide.is_some()) || !self.seams.is_empty() || { drags }.any(just_hit) {
            return Some(0.0);
        }
        if let Some(d) = &self.demo {
            return match d.state {
                State::Frozen => None,
                State::Home => Some((d.since + 461.0 - m.now).max(0.0)),
                State::Going => Some(0.0),
                State::Rest if d.script.is_some() => Some((d.since + 1301.0 - m.now).max(0.0)),
                State::Rest if m.still => None,
                State::Rest => Some(0.0),
            };
        }
        self.keys.as_ref().map(|k| (k.last + 701.0 - m.now).max(0.0))
    }

    // -- drawing --------------------------------------------------------------------------------

    /// `height` is what it is right now, on its way to `room.height`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        p: &Painter,
        origin: Pos2,
        height: f32,
        room: &Room,
        m: &mut Motion,
        focused: Option<usize>,
        icon: &mut theme::Sharp,
    ) {
        let all = rect(origin.x, origin.y, WIDTH, height);
        let scene = p.with_clip_rect(theme::snap(p, all));
        theme::fill(&scene, all, 0, rgb(27, 27, 29));

        // The two windows.
        let mut desk = p.with_clip_rect(theme::snap(p, rect(origin.x, origin.y, WIDTH, height - BAR)));
        desk.multiply_opacity(1.0 - 0.65 * m.fade(("behind", 0), room.behind, 280.0, EASE));
        let paused = m.fade(("paused", 0), room.paused, 200.0, EASE);
        for i in [1 - self.front, self.front] {
            let front = m.fade(("front", i as u32), i == self.front, 200.0, EASE);
            let r = self.panes[i].at.rect(origin);
            if front > 0.0 {
                theme::shadow(&desk, r, 10, 4.0, 18.0, Color32::from_black_alpha((119.0 * front) as u8));
            }
            theme::fill(&desk, r, 10, mix(rgb(44, 44, 48), rgb(59, 59, 65), front));
            let lit = mix(rgb(236, 236, 238), rgb(139, 139, 144), paused);
            let title = rect(r.left(), r.top(), r.width(), TITLE);
            let corners = CornerRadius { nw: 10, ne: 10, sw: 0, se: 0 };
            theme::fill(&desk, title, corners, mix(rgb(68, 68, 73), lit, front));
            desk.circle_filled(r.right_top() + vec2(-12.0, 10.0), 3.0, Color32::from_black_alpha(102));
            if focused == Some(i) {
                theme::focus_ring(&desk, r, 10, -2.0);
            }
        }

        self.draw_taskbar(&scene, all, room, m, icon);
        self.draw_marks(&scene, origin, room, m);

        // "start with Windows": the screen comes on.
        if let Some(d) = self.demo.as_ref().filter(|d| d.what == Setting::Startup && !m.still) {
            let t = ((m.now - d.since) / d.what.round()).fract() as f32;
            let dark = match t {
                ..0.16 => 1.0,
                ..0.34 => 1.0 - (t - 0.16) / 0.18,
                ..0.94 => 0.0,
                _ => (t - 0.94) / 0.06,
            };
            theme::fill(&scene, all, 0, Color32::from_gray(5).gamma_multiply(dark));
        }
    }

    /// The scene's soft corners, over everything in it.
    pub fn draw_corners(p: &Painter, origin: Pos2, height: f32) {
        theme::round_off(p, rect(origin.x, origin.y, WIDTH, height), RADIUS, theme::BG);
    }

    fn draw_taskbar(&self, p: &Painter, all: egui::Rect, room: &Room, m: &mut Motion, icon: &mut theme::Sharp) {
        let bar = rect(all.left(), all.bottom() - BAR, WIDTH, BAR);
        theme::fill(p, bar, 0, theme::RAISED);
        let (time, y) = (crate::win::clock(), bar.center().y);
        let taken = theme::text(p, (bar.right() - 12.0, y), Align::Max, &time, 11.0, Regular, rgb(185, 185, 188));

        let mut shown = m.fade(("icon", 0), room.icon, 280.0, SOFT_LANDING);
        let (mut glow, mut ring) = (0.0, 0.0);
        if let Some(d) = self.demo.as_ref().filter(|_| !m.still) {
            let t = ((m.now - d.since) / d.what.round()).fract() as f32;
            match d.what {
                Setting::Tray => {
                    glow = EASE_IN_OUT.at(1.0 - (2.0 * t - 1.0).abs());
                    ring = 3.0 * glow;
                }
                Setting::Startup if !room.cfg.start_with_windows => shown = 0.0,
                Setting::Startup if room.icon => {
                    shown = SOFT_LANDING.at((t - 0.38) / 0.12);
                    glow = shown * (1.0 - SOFT_LANDING.at((t - 0.6) / 0.15));
                }
                _ => {}
            }
        }
        if shown <= 0.0 {
            return;
        }
        let p = p.with_clip_rect(theme::snap(p, bar));
        let c = pos2(taken.min - 18.0, y + 20.0 * (1.0 - shown));
        if glow > 0.0 {
            let r = rect(c.x - 9.0, c.y - 9.0, 18.0, 18.0).expand(ring);
            p.rect_filled(r, (5.0 + ring) as u8, rgb(90, 90, 95).gamma_multiply(glow * shown));
        }
        let dim = 1.0 - 0.55 * m.fade(("paused", 1), room.paused, 280.0, EASE);
        icon.show(&p, c, 14.0, Color32::WHITE.gamma_multiply(shown * dim), crate::icon::mark_rgba);
    }

    fn draw_marks(&self, p: &Painter, origin: Pos2, room: &Room, m: &Motion) {
        let s = room.scale;
        let floor = room.floor();
        let line = |seam: &Seam, width: f32, alpha: f32| {
            let (long, across) = if seam.upright { (floor, WIDTH) } else { (WIDTH, floor) };
            let (lo, hi) = ((seam.lo as f32 / s).max(0.0) + 6.0, (seam.hi as f32 / s).min(long) - 6.0);
            if hi <= lo {
                return;
            }
            let at = (seam.pos as f32 / s).clamp(2.0, across - 2.0);
            let half = width / 2.0;
            let r = if seam.upright {
                rect(at - half, lo - half, width, hi - lo + width)
            } else {
                rect(lo - half, at - half, hi - lo + width, width)
            };
            p.rect_filled(r.translate(origin.to_vec2()), half.ceil() as u8, Color32::WHITE.gamma_multiply(alpha));
        };

        for (seam, t) in &self.seams {
            let left = (1.0 - (m.now - t) / 300.0).clamp(0.0, 1.0) as f32;
            line(seam, 2.0 + 3.0 * left, left);
        }
        let demo = self.demo.as_ref().filter(|d| d.state != State::Home);
        let Some(drag) = self.drag.as_ref().or_else(|| demo.and_then(|d| d.drag.as_ref())) else { return };
        let script = demo.and_then(|d| d.script.as_ref());
        let window = self.panes[drag.who].at;

        if let Some(trail) = script.and_then(|s| s.trail.as_ref()) {
            for (i, &x) in trail.iter().enumerate() {
                let alpha = 0.08 + 0.2 * i as f32 / trail.len() as f32;
                let r = Place { x, ..window }.rect(origin);
                p.rect_stroke(r, 10, Stroke::new(1.5, Color32::WHITE.gamma_multiply(alpha)), StrokeKind::Middle);
            }
        }
        for (h, t) in &drag.held {
            let flash = if m.still { 0.0 } else { (1.0 - (m.now - t) / 260.0).clamp(0.0, 1.0) as f32 };
            line(&Seam::new(h, window.px(s)), 2.5 + 2.5 * push(h, s) + 2.0 * flash, 0.95);
        }

        // Where you hold the window, and how far the pointer has pushed past it.
        let pointer = origin + drag.pointer.to_vec2() / s;
        let start = vec2(drag.start.left as f32, drag.start.top as f32);
        let grip = origin + vec2(window.x, window.y) + (drag.from.to_vec2() - start) / s;
        if !drag.held.is_empty() && drag.mask == 0 && grip.distance(pointer) > 3.0 {
            theme::round_line(p, &[grip, pointer], 5.0, Color32::BLACK);
            theme::round_line(p, &[grip, pointer], 2.0, Color32::WHITE);
            p.circle(grip, 3.5, Color32::WHITE, Stroke::new(1.5, Color32::BLACK));
        }
        if let Some(script) = script.filter(|_| self.drag.is_none()) {
            draw_pointer(p, pointer, script);
        }
    }
}

fn script(what: Setting, room: &Room) -> Option<Script> {
    let c = room.cfg;
    let [front, back] = room.places();
    // Only the setting being shown is on, so nothing else gets in the way.
    let only = |which: u32, on: bool| Engine {
        flags: flags::RESIZE | if on { which } else { 0 },
        ..Config { fast_flicks_pass: true, ctrl_bypass: true, ..c }.engine()
    };
    let across = |cfg: Engine, x: f32| Script {
        cfg,
        start: front,
        mask: 0,
        go: vec2(x, 0.0),
        speed: 140.0,
        slow: 1.0,
        slow_held: None,
        key: false,
        free: false,
        trail: None,
    };
    let touching = only(flags::OUTER_EDGES, true);
    Some(match what {
        Setting::Hold => {
            Script { speed: 240.0, slow: 0.55, slow_held: Some(0.2), ..across(touching, GAP + c.hold as f32 + 44.0) }
        }
        Setting::Other => {
            let go = if c.other_windows { GAP + 10.0 } else { GAP + front.w * 0.6 };
            across(only(flags::OUTER_EDGES, c.other_windows), go)
        }
        Setting::Matching => {
            let low = room.floor() - front.h - 4.0;
            let start = Place { x: back.x - front.w, y: (back.y + 38.0).min(low), ..front };
            let up = (low - back.y).min(38.0) + if c.matching_edges { 3.0 } else { 13.0 };
            let cfg = only(flags::ALIGNED_EDGES, c.matching_edges);
            Script { start, go: vec2(0.0, -up), speed: 60.0, ..across(cfg, 0.0) }
        }
        Setting::Screen => {
            let past = if c.screen_edges { 10.0 } else { 46.0 };
            across(only(flags::SCREEN_EDGES, c.screen_edges), -front.x - past)
        }
        Setting::Resize => {
            let cfg = if c.resizing { touching } else { Engine { flags: flags::OUTER_EDGES, ..touching } };
            let start = Place { x: front.x - 18.0, ..front };
            let past = if c.resizing { 9.0 } else { 54.0 };
            Script { start, mask: edges::RIGHT, ..across(cfg, GAP + 18.0 + past) }
        }
        Setting::Quick => Script {
            start: Place { x: 8.0, ..front },
            speed: 2600.0,
            slow: 0.13,
            slow_held: Some(0.016),
            trail: Some(Vec::new()),
            ..across(Engine { fast_speed: c.engine().fast_speed, ..touching }, WIDTH - front.w - 16.0)
        },
        Setting::Ctrl => Script { key: true, free: c.ctrl_bypass, ..across(touching, GAP + front.w * 0.6) },
        Setting::Startup | Setting::Tray => return None,
    })
}

type Outline = (&'static [(f32, f32)], &'static [[u32; 3]]);

const ARROW: Outline = (
    &[(0.0, 0.0), (0.0, 16.0), (3.8, 12.6), (6.4, 18.4), (9.2, 17.2), (6.7, 11.5), (11.6, 11.2)],
    &[[0, 1, 2], [0, 2, 5], [0, 5, 6], [2, 3, 4], [2, 4, 5]],
);
#[rustfmt::skip]
const STRETCH: Outline = (
    &[(-9.0, 0.0), (-4.0, -5.0), (-4.0, -1.6), (4.0, -1.6), (4.0, -5.0),
      (9.0, 0.0), (4.0, 5.0), (4.0, 1.6), (-4.0, 1.6), (-4.0, 5.0)],
    &[[0, 1, 9], [4, 5, 6], [2, 3, 7], [2, 7, 8]],
);

fn draw_shape(p: &Painter, at: Pos2, (outline, parts): Outline) {
    let points: Vec<Pos2> = outline.iter().map(|&(x, y)| at + vec2(x, y)).collect();
    let mut mesh = Mesh::default();
    for &v in &points {
        mesh.colored_vertex(v, Color32::WHITE);
    }
    for &[a, b, c] in parts {
        mesh.add_triangle(a, b, c);
    }
    p.add(Shape::mesh(mesh));
    p.add(Shape::closed_line(points, Stroke::new(1.4, rgb(10, 10, 10))));
}

/// The pointer of whoever watches, for recordings.
#[cfg(feature = "capture")]
pub fn draw_arrow(p: &Painter, at: Pos2) {
    draw_shape(p, at, ARROW);
}

fn draw_pointer(p: &Painter, at: Pos2, script: &Script) {
    draw_shape(p, at, if script.mask == 0 { ARROW } else { STRETCH });
    if script.key {
        let r = rect(at.x + 16.0, at.y + 16.0, 40.0, 24.0);
        p.rect_filled(r, 6, Color32::from_gray(242));
        theme::text_at(p, (r.center().x, r.top() + 16.5), Align::Center, "Ctrl", 12.0, Semibold, theme::ON_ACCENT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room(cfg: Config, scale: f32) -> Room {
        Room { cfg, height: 238.0, snapping: true, paused: false, behind: false, icon: true, scale }
    }

    /// Plays one demonstration to the end and says where the front window stood in every frame.
    fn watch(what: Setting, cfg: Config, scale: f32) -> (Stage, Vec<Place>) {
        let room = room(cfg, scale);
        let mut m = Motion::default();
        let mut stage = Stage::new(&room);
        stage.play(what, &room, &m);
        let mut seen = Vec::new();
        while stage.demo.as_ref().is_some_and(|d| d.state != State::Rest) {
            m.now += 16.0;
            stage.advance(&room, &m, 16.0);
            seen.push(stage.panes[0].at);
        }
        (stage, seen)
    }

    fn right(p: &Place, scale: f32) -> i32 {
        p.px(scale).right
    }

    #[test]
    fn each_setting_changes_what_you_see() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let on = Config::default();
            let wall = |stage: &Stage| stage.panes[1].at.px(scale);

            let (s, seen) = watch(Setting::Other, on, scale);
            assert_eq!(right(seen.last().unwrap(), scale), wall(&s).left, "stops flush at {scale}");
            let (s, seen) = watch(Setting::Other, Config { other_windows: false, ..on }, scale);
            assert!(right(seen.last().unwrap(), scale) > wall(&s).left + 20);

            let (s, seen) = watch(Setting::Matching, on, scale);
            assert_eq!(seen.last().unwrap().px(scale).top, wall(&s).top, "level at {scale}");
            let (s, seen) = watch(Setting::Matching, Config { matching_edges: false, ..on }, scale);
            assert!(seen.last().unwrap().px(scale).top < wall(&s).top);

            let (_, seen) = watch(Setting::Screen, on, scale);
            assert_eq!(seen.last().unwrap().px(scale).left, 0);
            let (_, seen) = watch(Setting::Screen, Config { screen_edges: false, ..on }, scale);
            assert!(seen.last().unwrap().px(scale).left < 0);

            let (s, seen) = watch(Setting::Resize, on, scale);
            assert_eq!(right(seen.last().unwrap(), scale), wall(&s).left);
            let (s, seen) = watch(Setting::Resize, Config { resizing: false, ..on }, scale);
            assert!(right(seen.last().unwrap(), scale) > wall(&s).left);

            // A fast drag stops on the way only when fast drags are caught.
            let stops = |seen: &[Place], at: i32| seen.iter().filter(|p| right(p, scale) == at).count() > 2;
            let (s, seen) = watch(Setting::Quick, on, scale);
            assert!(!stops(&seen, wall(&s).left));
            let (s, seen) = watch(Setting::Quick, Config { fast_flicks_pass: false, ..on }, scale);
            assert!(stops(&seen, wall(&s).left));

            let (s, seen) = watch(Setting::Ctrl, on, scale);
            assert!(right(seen.last().unwrap(), scale) > wall(&s).left);
            let (s, seen) = watch(Setting::Ctrl, Config { ctrl_bypass: false, ..on }, scale);
            assert_eq!(right(seen.last().unwrap(), scale), wall(&s).left);
        }
    }

    #[test]
    fn every_firmness_holds_and_then_lets_go() {
        for hold in crate::config::HOLD_STEPS {
            let cfg = Config { hold, ..Config::default() };
            let (s, seen) = watch(Setting::Hold, cfg, 1.5);
            let wall = s.panes[1].at.px(1.5).left;
            assert!(seen.iter().any(|p| right(p, 1.5) == wall), "{hold} is held");
            assert!(right(seen.last().unwrap(), 1.5) > wall, "{hold} lets go");
        }
    }

    #[test]
    fn it_rests_when_nobody_moves() {
        let cfg = Config::default();
        let room = room(cfg, 1.0);
        for what in [Setting::Other, Setting::Tray, Setting::Startup] {
            let mut m = Motion::default();
            let mut stage = Stage::new(&room);
            assert_eq!(stage.next_frame(&m), None);
            stage.point(Some(what), &room, &m);
            let mut frames = 0;
            while let Some(wait) = stage.next_frame(&m) {
                let step = wait.max(16.0);
                m.now += step;
                stage.advance(&room, &m, step);
                frames += 1;
                assert!(frames < 5000, "{what:?} never rests");
            }
            assert!(m.now < 30_000.0);
        }
    }

    #[test]
    fn your_own_drag_is_the_real_engine() {
        // The same path through the stage and straight through the engine, in pixels.
        let cfg = Config::default();
        let room = room(cfg, 1.5);
        let mut stage = Stage::new(&room);
        let start = stage.panes[0].at.px(1.5);
        let mut engine = room.session(stage.panes[1].at, cfg.engine());
        stage.grab(0, pos2(100.0, 100.0), 0, &room);
        for i in 1..=60 {
            let (d, t) = (i * 3, i as f64 * 8.0);
            stage.pull(pos2(100.0 + d as f32, 100.0), t, false, &room, t);
            let moved = Px::new(start.left + d, start.top, start.right + d, start.bottom);
            assert_eq!(stage.panes[0].at.px(1.5), engine.on_move(moved, t, false));
        }
    }
}
