//! Colours, type and motion: a flat near-black window, soft corners, Segoe UI in two weights, white
//! as the only accent. Everything is painted at exact positions, in points (pixels at 100%).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontFamily, FontId, Mesh, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2, pos2,
    vec2,
};

pub const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

pub const BG: Color32 = Color32::from_gray(12);
pub const WHITE: Color32 = Color32::WHITE;
pub const TEXT: Color32 = Color32::from_gray(238);
/// Every grey meant to be read has a contrast of at least 5.9 to 1 on the background.
pub const SOFT: Color32 = rgb(181, 181, 184);
pub const QUIET: Color32 = rgb(163, 163, 165);
pub const SMALL: Color32 = rgb(152, 152, 155);
pub const FAINT: Color32 = rgb(142, 142, 145);
pub const ACCENT: Color32 = Color32::from_gray(244);
pub const ON_ACCENT: Color32 = Color32::from_gray(17);
pub const HOVER: Color32 = rgb(25, 25, 27);
pub const PLAIN_BUTTON: Color32 = rgb(48, 48, 52);
pub const PLAIN_BUTTON_HOVER: Color32 = rgb(62, 62, 67);
pub const RAISED: Color32 = rgb(38, 38, 41);
/// The hairline Windows draws around the window.
pub const OUTLINE: u8 = 34;

// ---------------------------------------------------------------------------------------------
// Type
// ---------------------------------------------------------------------------------------------

pub fn semibold() -> FontFamily {
    FontFamily::Name("semibold".into())
}

pub fn install(ctx: &egui::Context) {
    // Windows' own Segoe UI in regular and semibold.
    let dir =
        std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows")).join("Fonts");
    let mut defs = egui::FontDefinitions::default();
    let fallback = defs.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let mut load = |file: &str| -> Option<String> {
        let bytes = std::fs::read(dir.join(file)).ok()?;
        defs.font_data.insert(file.into(), Arc::new(egui::FontData::from_owned(bytes)));
        Some(file.to_string())
    };
    let (regular, bold) = (load("segoeui.ttf"), load("seguisb.ttf"));
    let family = |first: Option<&String>| -> Vec<String> {
        first.into_iter().chain(&regular).cloned().chain(fallback.iter().cloned()).collect()
    };
    defs.families.insert(FontFamily::Proportional, family(None));
    defs.families.insert(semibold(), family(bold.as_ref()));
    ctx.set_fonts(defs);

    ctx.set_theme(egui::ThemePreference::Dark);
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    ctx.set_visuals_of(egui::Theme::Dark, v);
}

#[derive(Clone, Copy)]
pub enum Weight {
    Regular,
    Semibold,
}
pub use Weight::{Regular, Semibold};

/// Segoe UI's ascent and descent, in units of the font size.
const ASCENT: f32 = 2210.0 / 2048.0;
const DESCENT: f32 = 514.0 / 2048.0;

/// Where the baseline goes for a line of `size` centred on `y`: a whole number of points below it, so
/// neighbours on one line agree and it never wobbles while it moves.
pub fn baseline(y: f32, size: f32) -> f32 {
    let (line, up, down) = (1.4 * size, (ASCENT * size).round(), (DESCENT * size).round());
    y - (line / 2.0 - 0.5).ceil() + ((line - up - down) / 2.0).floor() + up
}

fn galley(p: &Painter, text: &str, size: f32, weight: Weight, color: Color32) -> Arc<egui::Galley> {
    let family = match weight {
        Regular => FontFamily::Proportional,
        Semibold => semibold(),
    };
    p.layout_no_wrap(text.to_owned(), FontId::new(size, family), color)
}

pub fn text_width(p: &Painter, text: &str, size: f32, weight: Weight) -> f32 {
    galley(p, text, size, weight, WHITE).size().x
}

/// One line of text with its baseline at `y` (on a whole pixel). Returns the space it took.
pub fn text_at(
    p: &Painter,
    (x, y): (f32, f32),
    align: egui::Align,
    text: &str,
    size: f32,
    weight: Weight,
    color: Color32,
) -> egui::Rangef {
    let galley = galley(p, text, size, weight, color);
    let width = galley.size().x;
    let left = match align {
        egui::Align::Min => x,
        egui::Align::Center => x - width / 2.0,
        egui::Align::Max => x - width,
    };
    let own = galley.rows.first().and_then(|r| Some(r.pos.y + r.glyphs.first()?.pos.y)).unwrap_or(0.0);
    let scale = p.pixels_per_point();
    p.galley(pos2(left, (y * scale).round() / scale - own), galley, color);
    egui::Rangef::new(left, left + width)
}

/// One line of text, vertically centred on `y`.
pub fn text(
    p: &Painter,
    (x, y): (f32, f32),
    align: egui::Align,
    text: &str,
    size: f32,
    weight: Weight,
    color: Color32,
) -> egui::Rangef {
    text_at(p, (x, baseline(y, size)), align, text, size, weight, color)
}

/// `text` cut to `width` with an ellipsis, if it has to be.
pub fn fit(p: &Painter, text: &str, size: f32, width: f32) -> String {
    if text_width(p, text, size, Regular) <= width {
        return text.to_owned();
    }
    let mut chars: Vec<char> = text.chars().collect();
    while chars.pop().is_some() {
        let short = format!("{}…", chars.iter().collect::<String>().trim_end());
        if text_width(p, &short, size, Regular) <= width {
            return short;
        }
    }
    String::new()
}

// ---------------------------------------------------------------------------------------------
// Shapes
// ---------------------------------------------------------------------------------------------

/// Moves edges onto whole pixels, so flat shapes stay sharp at every scale.
pub fn snap(p: &Painter, r: Rect) -> Rect {
    let s = p.pixels_per_point();
    let f = |v: f32| (v * s).round() / s;
    Rect::from_min_max(pos2(f(r.min.x), f(r.min.y)), pos2(f(r.max.x), f(r.max.y)))
}

pub fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_min_size(pos2(x, y), vec2(w, h))
}

pub fn fill(p: &Painter, r: Rect, radius: impl Into<CornerRadius>, color: Color32) {
    p.rect_filled(snap(p, r), radius, color);
}

/// A soft shadow like CSS's `0 <down> <blur> <color>`.
pub fn shadow(p: &Painter, r: Rect, radius: u8, down: f32, blur: f32, color: Color32) {
    // A Gaussian of sigma blur / 2 is nearly a straight ramp of the same variance.
    let shape = egui::epaint::RectShape::filled(r.translate(vec2(0.0, down)), radius, color);
    p.add(shape.with_blur_width(blur * 1.73));
}

/// The white ring that shows where the keyboard is.
pub fn focus_ring(p: &Painter, r: Rect, radius: u8, offset: f32) {
    let radius = (radius as f32 + offset).max(2.0) as u8;
    p.rect_stroke(snap(p, r.expand(offset)), radius, Stroke::new(2.0, WHITE), StrokeKind::Outside);
}

/// Paints `color` over what sticks out of `r`'s rounded corners (clipping is only rectangular).
pub fn round_off(p: &Painter, r: Rect, radius: f32, color: Color32) {
    const STEPS: u32 = 16;
    let r = snap(p, r);
    let half = 0.5 / p.pixels_per_point();
    let mut mesh = Mesh::default();
    for (corner, center, from) in [
        (r.left_top(), r.left_top() + vec2(radius, radius), 180.0f32),
        (r.right_top(), r.right_top() + vec2(-radius, radius), 270.0),
        (r.right_bottom(), r.right_bottom() + vec2(-radius, -radius), 0.0),
        (r.left_bottom(), r.left_bottom() + vec2(radius, -radius), 90.0),
    ] {
        let base = mesh.vertices.len() as u32;
        mesh.colored_vertex(corner, color);
        for i in 0..=STEPS {
            let dir = Vec2::angled((from + 90.0 * i as f32 / STEPS as f32).to_radians());
            mesh.colored_vertex(center + dir * (radius - half), Color32::TRANSPARENT);
            mesh.colored_vertex(center + dir * (radius + half), color);
            if i > 0 {
                let v = base + 1 + 2 * i;
                mesh.add_triangle(v - 2, v - 1, v);
                mesh.add_triangle(v - 1, v, v + 1);
                mesh.add_triangle(base, v - 1, v + 1);
            }
        }
    }
    p.with_clip_rect(r.intersect(p.clip_rect())).add(Shape::mesh(mesh));
}

/// A line with round ends through `points`.
pub fn round_line(p: &Painter, points: &[Pos2], width: f32, color: Color32) {
    p.add(Shape::line(points.to_vec(), Stroke::new(width, color)));
    for &c in [points.first(), points.last()].into_iter().flatten() {
        p.circle_filled(c, width / 2.0, color);
    }
}

/// `color` fading to nothing on both sides of `x`, across `r`.
pub fn sheen(p: &Painter, r: Rect, x: f32, half_width: f32, color: Color32) {
    let mut mesh = Mesh::default();
    for (x, c) in [(x - half_width, Color32::TRANSPARENT), (x, color), (x + half_width, Color32::TRANSPARENT)] {
        mesh.colored_vertex(pos2(x, r.top()), c);
        mesh.colored_vertex(pos2(x, r.bottom()), c);
    }
    for i in [0, 2] {
        mesh.add_triangle(i, i + 1, i + 2);
        mesh.add_triangle(i + 1, i + 2, i + 3);
    }
    p.with_clip_rect(r.intersect(p.clip_rect())).add(Shape::mesh(mesh));
}

/// A picture drawn pixel for pixel: redrawn, never scaled, when the display's scaling changes.
#[derive(Default)]
pub struct Sharp(HashMap<u32, egui::TextureHandle>);

impl Sharp {
    /// Draws `render(pixels)` at `size` points, centred on `c`.
    pub fn show(&mut self, p: &Painter, c: Pos2, size: f32, tint: Color32, render: impl Fn(u32) -> Vec<u8>) {
        let s = p.pixels_per_point();
        let px = (size * s).round() as u32;
        let texture = self.0.entry(px).or_insert_with(|| {
            let image = egui::ColorImage::from_rgba_unmultiplied([px as usize; 2], &render(px));
            p.ctx().load_texture("sharp", image, egui::TextureOptions::NEAREST)
        });
        let min = ((c * s) - Vec2::splat(px as f32 / 2.0)).round() / s;
        let uv = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
        p.image(texture.id(), Rect::from_min_size(min, Vec2::splat(px as f32 / s)), uv, tint);
    }
}

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_premultiplied(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()), l(a.a(), b.a()))
}

pub fn centered(p: &Painter, r: Rect, label: &str, color: Color32) {
    text(p, (r.center().x, r.center().y), egui::Align::Center, label, 14.0, Semibold, color);
}

// ---------------------------------------------------------------------------------------------
// Motion
// ---------------------------------------------------------------------------------------------

/// CSS's `cubic-bezier(x1, y1, x2, y2)`.
#[derive(Clone, Copy)]
pub struct Curve(f32, f32, f32, f32);

/// Fast, then soft.
pub const SOFT_LANDING: Curve = Curve(0.22, 1.0, 0.36, 1.0);
/// CSS's default, for colours.
pub const EASE: Curve = Curve(0.25, 0.1, 0.25, 1.0);
/// Fast, then soft: `1 - (1 - t)^3`.
pub const OUT: Curve = Curve(1.0 / 3.0, 1.0, 2.0 / 3.0, 1.0);
/// CSS's ease-in-out.
pub const EASE_IN_OUT: Curve = Curve(0.42, 0.0, 0.58, 1.0);
/// Soft at both ends.
pub const IN_OUT: Curve = Curve(0.65, 0.0, 0.35, 1.0);

impl Curve {
    pub fn at(self, x: f32) -> f32 {
        if x <= 0.0 || x >= 1.0 {
            return x.clamp(0.0, 1.0);
        }
        let axis = |a: f32, b: f32, t: f32| 3.0 * a * t * (1.0 - t).powi(2) + 3.0 * b * t * t * (1.0 - t) + t.powi(3);
        let (mut lo, mut hi) = (0.0, 1.0);
        for _ in 0..20 {
            let mid = (lo + hi) / 2.0;
            if axis(self.0, self.2, mid) < x { lo = mid } else { hi = mid }
        }
        axis(self.1, self.3, (lo + hi) / 2.0)
    }
}

/// A value that travels. Times are in milliseconds.
#[derive(Clone, Copy)]
pub struct Glide {
    from: f32,
    pub to: f32,
    start: f64,
    length: f32,
    curve: Curve,
}

impl Glide {
    pub fn still(v: f32) -> Self {
        Self { from: v, to: v, start: 0.0, length: 0.0, curve: OUT }
    }

    pub fn go(&mut self, to: f32, now: f64, length: f32, curve: Curve) {
        if to != self.to {
            *self = Self { from: self.at(now), to, start: now, length, curve };
        }
    }

    pub fn at(&self, now: f64) -> f32 {
        if self.done(now) {
            return self.to;
        }
        let t = ((now - self.start) as f32 / self.length).clamp(0.0, 1.0);
        self.from + (self.to - self.from) * self.curve.at(t)
    }

    pub fn done(&self, now: f64) -> bool {
        self.length <= 0.0 || now - self.start >= self.length as f64
    }
}

/// The window's clock, and every small fade in it.
#[derive(Default)]
pub struct Motion {
    /// Milliseconds.
    pub now: f64,
    /// Windows' "animation effects" are off: everything arrives at once.
    pub still: bool,
    /// Something is on its way, so another frame is needed.
    pub moving: bool,
    fades: HashMap<(&'static str, u32), Glide>,
}

impl Motion {
    pub fn begin(&mut self, now: f64, still: bool) {
        (self.now, self.still, self.moving) = (now, still, false);
    }

    pub fn read(&mut self, g: &Glide) -> f32 {
        self.moving |= !g.done(self.now);
        g.at(self.now)
    }

    pub fn send(&self, g: &mut Glide, to: f32, length: f32, curve: Curve) {
        g.go(to, self.now, if self.still { 0.0 } else { length }, curve);
    }

    /// 0 → 1 as `on` becomes true, and back. The first look at a value doesn't animate.
    pub fn fade(&mut self, key: (&'static str, u32), on: bool, length: f32, curve: Curve) -> f32 {
        let to = on as u8 as f32;
        let mut g = *self.fades.entry(key).or_insert(Glide::still(to));
        self.send(&mut g, to, length, curve);
        self.fades.insert(key, g);
        self.read(&g)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curves_match_their_formulas() {
        for i in 0..=10 {
            let t = i as f32 / 10.0;
            assert!((OUT.at(t) - (1.0 - (1.0 - t).powi(3))).abs() < 0.002, "{t}");
        }
        assert_eq!((EASE.at(0.0), EASE.at(1.0)), (0.0, 1.0));
        assert!((EASE.at(0.5) - 0.8024).abs() < 0.002);
    }

    #[test]
    fn a_glide_redirected_midway_continues_from_where_it_is() {
        let mut g = Glide::still(0.0);
        g.go(100.0, 0.0, 100.0, OUT);
        let mid = g.at(40.0);
        g.go(0.0, 40.0, 100.0, OUT);
        assert_eq!(g.at(40.0), mid);
        assert_eq!(g.at(140.0), 0.0);
    }
}
