//! Plays a script through the real window and saves pictures of it, for the README and for comparing
//! versions. Only in builds with the `capture` feature; see `docs/how-it-works.md`.
//!
//! The window opens off screen and without taking the keyboard. Its clock is driven frame by frame,
//! so recordings are smooth and the same every time. Mouse and keyboard go in where winit's would,
//! so everything after that is the app itself.
//!
//! `ALLINEO_AWAY=1` only opens it off screen, to measure it. `ALLINEO_SCRIPT` names a file with one
//! command per line:
//!
//! ```text
//! scale 1.5            still on|off        real (saves and installs for real)
//! state every|first|installing|failed|fresh|more|closed|paused|update|ask|gone
//! wait 300             move 220 400        glide 220 400 500 (in ms)
//! down   up   ctrl on|off   shift on|off   key Tab
//! shot every.png       record demo.rgba    stop
//! ```

use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use eframe::egui::{self, Event, Key, PointerButton, Pos2, ViewportCommand, pos2, vec2};

use crate::config::Config;
use crate::icon;
use crate::ui::{HEIGHT, Phase, Section, WIDTH, Window};

const FRAME: f64 = 1000.0 / 60.0;

pub fn options(mut o: eframe::NativeOptions) -> eframe::NativeOptions {
    if ["ALLINEO_SCRIPT", "ALLINEO_AWAY"].iter().any(|v| std::env::var_os(v).is_some()) {
        o.centered = false;
        o.viewport = o
            .viewport
            .with_position([-5000.0, 0.0])
            .with_active(std::env::var_os("ALLINEO_FRONT").is_some())
            .with_taskbar(false);
    }
    o
}

pub struct Player {
    lines: Vec<String>,
    folder: PathBuf,
    now: f64,
    still: bool,
    real: bool,
    until: f64,
    pointer: Pos2,
    glide: Option<(Pos2, Pos2, f64, f64)>,
    modifiers: egui::Modifiers,
    shot: Option<PathBuf>,
    waiting: bool,
    picture: Arc<Mutex<Option<Arc<egui::ColorImage>>>>,
    film: Option<File>,
}

impl Player {
    pub fn from_env() -> Option<Self> {
        let path = PathBuf::from(std::env::var_os("ALLINEO_SCRIPT")?);
        let mut lines: Vec<String> = std::fs::read_to_string(&path).ok()?.lines().map(str::to_owned).collect();
        lines.reverse();
        Some(Self {
            lines,
            folder: path.parent()?.to_path_buf(),
            now: 1000.0,
            still: false,
            real: false,
            until: 0.0,
            pointer: Pos2::ZERO,
            glide: None,
            modifiers: egui::Modifiers::NONE,
            shot: None,
            waiting: false,
            picture: Arc::default(),
            film: None,
        })
    }

    pub fn now(&self) -> f64 {
        self.now
    }

    pub fn still(&self) -> bool {
        self.still
    }
}

/// Recordings show where the pointer is; pictures don't.
pub fn draw_pointer(w: &Window, p: &egui::Painter) {
    if let Some(player) = w.capture.as_ref().filter(|p| p.film.is_some()) {
        crate::scene::draw_arrow(p, player.pointer);
    }
}

fn pose(w: &mut Window, name: &str) {
    w.cfg = Config::default();
    w.greet_at = None;
    (w.note, w.can_update, w.open) = (None, false, Some(Section::Main));
    w.phase = Phase::Ready;
    match name {
        "every" => {}
        "first" => w.phase = Phase::New,
        "installing" => w.phase = Phase::Installing,
        "failed" => {
            w.phase = Phase::New;
            w.installed(Err("couldn’t install. If allineo is open, quit it and try again".into()));
        }
        "fresh" => w.phase = Phase::Fresh,
        "more" => w.open = Some(Section::More),
        "closed" => w.open = None,
        "paused" => w.cfg.enabled = false,
        "update" => w.can_update = true,
        "ask" => w.ask(),
        "gone" => {
            w.open = None;
            w.removed();
            return;
        }
        other => panic!("unknown state {other}"),
    }
    if name == "failed" {
        w.phase = Phase::New;
    }
    w.home();
}

/// Called in place of the real mouse and keyboard, right before every frame.
pub fn feed(w: &mut Window, ctx: &egui::Context, raw: &mut egui::RawInput) {
    let Some(mut p) = w.capture.take() else { return };
    if !p.real {
        w.saved = w.cfg;
    }

    raw.events.clear();
    let picture = p.picture.lock().unwrap().take();
    if let Some(image) = picture {
        p.waiting = false;
        p.take(&image);
    }
    if !p.waiting {
        p.now += FRAME;
        p.advance(w, ctx, raw);
        if p.shot.is_some() || p.film.is_some() {
            let picture = p.picture.clone();
            ctx.request_screenshot(move |image| *picture.lock().unwrap() = Some(image));
            p.waiting = true;
        }
    }
    raw.time = Some(p.now / 1000.0);
    raw.focused = true;
    ctx.request_repaint();
    w.capture = Some(p);
}

impl Player {
    fn take(&mut self, image: &Arc<egui::ColorImage>) {
        let bytes: Vec<u8> = image.pixels.iter().flat_map(|c| c.to_array()).collect();
        if let Some(path) = self.shot.take() {
            std::fs::write(path, icon::png(image.width() as u32, image.height() as u32, &bytes)).unwrap();
        }
        if let Some(film) = &mut self.film {
            film.write_all(&bytes).unwrap();
        }
    }

    fn advance(&mut self, w: &mut Window, ctx: &egui::Context, raw: &mut egui::RawInput) {
        if let Some((from, to, start, length)) = self.glide {
            let t = ((self.now - start) / length).clamp(0.0, 1.0) as f32;
            self.pointer = from + (to - from) * (t * t * (3.0 - 2.0 * t));
            raw.events.push(Event::PointerMoved(self.pointer));
            if t >= 1.0 {
                self.glide = None;
            }
        }
        while self.now >= self.until && self.glide.is_none() && self.shot.is_none() {
            let Some(line) = self.lines.pop() else {
                ctx.send_viewport_cmd(ViewportCommand::Close);
                return;
            };
            let words: Vec<&str> = line.split_whitespace().collect();
            let number = |i: usize| words[i].parse::<f64>().unwrap_or_else(|_| panic!("number expected: {line}"));
            let point = || pos2(number(1) as f32, number(2) as f32);
            let press = |pressed: bool, p: &Self| Event::PointerButton {
                pos: p.pointer,
                button: PointerButton::Primary,
                pressed,
                modifiers: p.modifiers,
            };
            match words.first().copied().unwrap_or("#") {
                "#" => continue,
                "scale" => {
                    let native = ctx.native_pixels_per_point().unwrap_or(1.0);
                    ctx.set_zoom_factor(number(1) as f32 / native);
                    ctx.send_viewport_cmd(ViewportCommand::InnerSize(vec2(WIDTH, HEIGHT)));
                    self.until = self.now + 100.0;
                }
                "still" => self.still = words[1] == "on",
                "real" => self.real = true,
                "state" => pose(w, words[1]),
                "wait" => self.until = self.now + number(1),
                "move" => {
                    self.pointer = point();
                    raw.events.push(Event::PointerMoved(self.pointer));
                    self.until = self.now + FRAME;
                }
                "glide" => self.glide = Some((self.pointer, point(), self.now, number(3))),
                "down" | "up" => {
                    raw.events.push(press(words[0] == "down", self));
                    self.until = self.now + FRAME;
                }
                "ctrl" | "shift" => {
                    let on = words[1] == "on";
                    let key = if words[0] == "ctrl" { &mut self.modifiers.ctrl } else { &mut self.modifiers.shift };
                    *key = on;
                    raw.events.push(Event::ModifiersChanged(self.modifiers));
                }
                "key" => {
                    let key = Key::from_name(words[1]).unwrap_or_else(|| panic!("no such key: {line}"));
                    let modifiers = self.modifiers;
                    for pressed in [true, false] {
                        let event = Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
                        raw.events.push(event);
                    }
                    self.until = self.now + FRAME;
                }
                "shot" => self.shot = Some(self.folder.join(words[1])),
                "record" => self.film = Some(File::create(self.folder.join(words[1])).unwrap()),
                "stop" => self.film = None,
                _ => panic!("unknown command: {line}"),
            }
        }
    }
}
