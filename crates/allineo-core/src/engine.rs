//! The snapping engine.
//!
//! AquaSnap-style magnets *attract*: once an edge is within N pixels of a
//! line it jumps onto it, in either direction. macOS behaves like a
//! *detent* instead:
//!
//! * the window follows the cursor exactly until one of its edges actually
//!   reaches a line, then stops there like it hit a wall (an optional
//!   `catch_distance` would pull it onto lines it gets close to; macOS
//!   doesn't, so the default is 0);
//! * it then stays put while the cursor keeps pushing, until the cursor has
//!   travelled the hold distance past the line, at which point the window
//!   jumps back under the cursor and continues;
//! * the hold depends on speed across the line: creeping into a real edge
//!   (another window's side, the screen) never breaks through; an ordinary
//!   push gets through after `resistance`, and the faster you push the
//!   sooner it lets go ("a subtle snap, not a hard stick");
//! * alignment lines (lining up tops and left sides while moving; any
//!   matching edge while resizing) hold a little less and are never solid,
//!   so a window can always slide past them;
//! * pulling back the way you came releases it immediately;
//! * moves faster than `fast_speed` pass straight through.
//!
//! The Windows move/size loop computes every proposed rect from the cursor
//! offset relative to the drag start, not from the rect we returned last
//! time, so the engine is fed the *unmodified* proposal on every event and
//! only has to remember which line (if any) it is currently holding.

use std::collections::VecDeque;

use crate::config::{Config, flags};
use crate::geom::Rect;
use crate::shared::{MonitorRects, Snapshot};
use crate::visible::{Edge, subtract};

/// Bit mask of the edges being dragged during a resize.
pub mod edges {
    pub const LEFT: u8 = 1;
    pub const TOP: u8 = 2;
    pub const RIGHT: u8 = 4;
    pub const BOTTOM: u8 = 8;

    /// Map the `wParam` of `WM_SIZING` (`WMSZ_*`) to an edge mask.
    pub const fn from_wmsz(wmsz: usize) -> u8 {
        match wmsz {
            1 => LEFT,
            2 => RIGHT,
            3 => TOP,
            4 => TOP | LEFT,
            5 => TOP | RIGHT,
            6 => BOTTOM,
            7 => BOTTOM | LEFT,
            8 => BOTTOM | RIGHT,
            _ => 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum Side {
    Left = 0,
    Top = 1,
    Right = 2,
    Bottom = 3,
}

const SIDES: [Side; 4] = [Side::Left, Side::Top, Side::Right, Side::Bottom];

impl Side {
    const fn mask(self) -> u8 {
        1 << self as u8
    }

    const fn opposite(self) -> Side {
        match self {
            Side::Left => Side::Right,
            Side::Top => Side::Bottom,
            Side::Right => Side::Left,
            Side::Bottom => Side::Top,
        }
    }

    /// The way this side travels when it runs into something.
    const fn outward(self) -> i32 {
        match self {
            Side::Left | Side::Top => -1,
            Side::Right | Side::Bottom => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rule {
    /// Applies while the two spans overlap on the perpendicular axis
    /// (windows next to each other, screen edges).
    Overlap,
    /// Applies while the two spans touch on the perpendicular axis
    /// (windows stacked on top of each other: line up their sides).
    Adjacent,
}

/// A line an edge of the dragged window can stick to.
#[derive(Clone, Copy, Debug)]
struct Line {
    pos: i32,
    /// Extent of the source along the perpendicular axis.
    lo: i32,
    hi: i32,
    rule: Rule,
}

impl Line {
    fn applies(&self, lo: i32, hi: i32, tolerance: i32) -> bool {
        match self.rule {
            Rule::Overlap => lo < self.hi && self.lo < hi,
            Rule::Adjacent => (lo - self.hi).abs() <= tolerance || (hi - self.lo).abs() <= tolerance,
        }
    }
}

/// Candidate lines grouped by the edge of the dragged window they apply to.
#[derive(Debug, Default)]
struct Lines {
    by_side: [Vec<Line>; 4],
}

impl Lines {
    fn build(edges: &[Edge], monitors: &[MonitorRects], islands: &[Rect], cfg: &Config) -> Self {
        let mut l = Lines::default();
        let f = cfg.flags;
        for e in edges {
            let Some(side) = SIDES.into_iter().find(|s| s.mask() as u32 == e.side) else { continue };
            if f & flags::OUTER_EDGES != 0 {
                l.push(side.opposite(), e.pos, e.lo, e.hi, Rule::Overlap);
            }
            if f & flags::ALIGNED_EDGES != 0 {
                l.push(side, e.pos, e.lo, e.hi, Rule::Adjacent);
            }
        }
        let screen = f & flags::SCREEN_EDGES != 0;
        let between = f & flags::MONITOR_BOUNDS != 0;
        if screen {
            islands.iter().for_each(|i| l.push_around(i));
        }
        for (i, m) in monitors.iter().enumerate() {
            for side in SIDES {
                // Parts of this monitor's edge that another display continues past.
                let neighbours: Vec<(i32, i32)> = monitors
                    .iter()
                    .enumerate()
                    .filter(|&(j, _)| j != i)
                    .filter_map(|(_, o)| shared_span(&m.bounds, &o.bounds, side))
                    .collect();
                if screen {
                    let mut spans = vec![span(&m.work, side)];
                    // A taskbar edge is a real edge even next to another display; only the bare
                    // monitor edge is open.
                    if edge(&m.work, side) == edge(&m.bounds, side) {
                        for &cut in &neighbours {
                            subtract(&mut spans, cut);
                        }
                    }
                    for (lo, hi) in spans {
                        l.push(side, edge(&m.work, side), lo, hi, Rule::Overlap);
                    }
                }
                if between {
                    for &(lo, hi) in &neighbours {
                        l.push(side, edge(&m.bounds, side), lo, hi, Rule::Overlap);
                    }
                }
            }
        }
        l
    }

    /// The four walls around `r`.
    fn push_around(&mut self, r: &Rect) {
        self.push(Side::Left, r.right, r.top, r.bottom, Rule::Overlap);
        self.push(Side::Right, r.left, r.top, r.bottom, Rule::Overlap);
        self.push(Side::Top, r.bottom, r.left, r.right, Rule::Overlap);
        self.push(Side::Bottom, r.top, r.left, r.right, Rule::Overlap);
    }

    fn push(&mut self, side: Side, pos: i32, lo: i32, hi: i32, rule: Rule) {
        if hi > lo {
            self.by_side[side as usize].push(Line { pos, lo, hi, rule });
        }
    }
}

const fn edge(r: &Rect, side: Side) -> i32 {
    match side {
        Side::Left => r.left,
        Side::Top => r.top,
        Side::Right => r.right,
        Side::Bottom => r.bottom,
    }
}

/// Extent of `r` along the axis perpendicular to `side`.
const fn span(r: &Rect, side: Side) -> (i32, i32) {
    match side {
        Side::Left | Side::Right => (r.top, r.bottom),
        Side::Top | Side::Bottom => (r.left, r.right),
    }
}

/// The stretch of `a`'s `side` edge that `b` sits directly against, if any.
fn shared_span(a: &Rect, b: &Rect, side: Side) -> Option<(i32, i32)> {
    if edge(b, side.opposite()) != edge(a, side) {
        return None;
    }
    let ((a0, a1), (b0, b1)) = (span(a, side), span(b, side));
    let (lo, hi) = (a0.max(b0), a1.min(b1));
    (hi > lo).then_some((lo, hi))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Key {
    side: Side,
    index: u32,
}

#[derive(Clone, Copy, Debug)]
struct Candidate {
    /// Value the tracked coordinate must take for the edge to sit on the line.
    target: i32,
    key: Key,
    /// A real edge (another window's side, the screen) rather than an alignment line.
    wall: bool,
}

#[derive(Clone, Copy, Debug)]
struct Lock {
    key: Key,
    target: i32,
    /// Direction of travel when the line was hit (+1 / -1).
    dir: i32,
    /// How far past the line the pointer already was when it was caught (fast approaches).
    overshoot: i32,
    /// Running into a real edge. Leaving one (out of an overlap) only pauses, like an alignment.
    wall: bool,
}

/// How far the pointer may push past a caught line before the window breaks free, for walls and
/// for alignment lines, at the pointer's current speed across the line.
#[derive(Clone, Copy, Debug)]
struct Hold {
    wall: i32,
    align: i32,
}

/// Detent state machine for one scalar coordinate.
#[derive(Debug, Default)]
struct Detent {
    lock: Option<Lock>,
    prev: Option<i32>,
}

impl Detent {
    fn passthrough(&mut self, v: i32) -> i32 {
        self.lock = None;
        self.prev = Some(v);
        v
    }

    fn step(&mut self, proposed: i32, cands: &[Candidate], cfg: &Config, allow_new: bool, hold: Hold) -> i32 {
        let prev = self.prev.replace(proposed);

        if let Some(l) = &mut self.lock {
            // Not necessarily the same line: sliding from one neighbour to the next, their edges
            // may be flush. Where a real edge and an alignment meet (tiled windows), the edge counts.
            let here = cands.iter().filter(|c| c.key.side == l.key.side && c.target == l.target);
            let same = here.max_by_key(|c| c.wall);
            if let Some(c) = same {
                l.key = c.key;
                l.wall = c.wall && l.dir == c.key.side.outward();
            }
            let pushed = (proposed - l.target) * l.dir;
            let broke_through = pushed - l.overshoot > if l.wall { hold.wall } else { hold.align };
            if same.is_some() && pushed >= -cfg.catch_distance && !broke_through {
                return l.target;
            }
            // Released this frame; don't immediately grab a line again or a
            // pull-back would get caught by the same line from the other side.
            self.lock = None;
            return proposed;
        }

        if !allow_new {
            return proposed;
        }
        let Some(prev) = prev else { return proposed };
        let dir = (proposed - prev).signum();
        if dir == 0 {
            return proposed;
        }

        // First line reached along the direction of travel.
        let mut best: Option<(i32, &Candidate)> = None;
        for c in cands {
            let before = (prev - c.target) * dir;
            let now = (proposed - c.target) * dir;
            // Already touching a wall and pushing into it counts as reaching it.
            let into = c.wall && dir == c.key.side.outward();
            if (before < 0 || before == 0 && into) && now >= -cfg.catch_distance {
                let dist = -before;
                if best.is_none_or(|(d, _)| dist < d) {
                    best = Some((dist, c));
                }
            }
        }

        match best {
            Some((_, c)) => {
                let overshoot = ((proposed - c.target) * dir).max(0);
                let wall = c.wall && dir == c.key.side.outward();
                self.lock = Some(Lock { key: c.key, target: c.target, dir, overshoot, wall });
                c.target
            }
            None => proposed,
        }
    }
}

/// How far back the speed is measured. Mouse events can arrive every millisecond, so speed from
/// consecutive events alone would be noise.
const SPEED_WINDOW_MS: f64 = 60.0;

/// Pointer speed in px/s over the last [`SPEED_WINDOW_MS`].
#[derive(Debug, Default)]
struct Speed {
    samples: VecDeque<(i32, i32, f64)>,
    /// (horizontal, vertical, overall)
    value: (f64, f64, f64),
}

impl Speed {
    fn update(&mut self, x: i32, y: i32, now_ms: f64) -> (f64, f64, f64) {
        self.samples.push_back((x, y, now_ms));
        // Keep the newest sample that is at least a window old as the reference point.
        while self.samples.len() > 2 && now_ms - self.samples[1].2 >= SPEED_WINDOW_MS {
            self.samples.pop_front();
        }
        let (ox, oy, ot) = self.samples[0];
        let dt = now_ms - ot;
        if dt >= 1.0 {
            let (dx, dy) = ((x - ox) as f64, (y - oy) as f64);
            let k = 1000.0 / dt;
            self.value = (dx.abs() * k, dy.abs() * k, (dx * dx + dy * dy).sqrt() * k);
        }
        self.value
    }
}

/// Alignment lines (lining up tops or sides) hold this fraction of what a real edge holds, and
/// are never solid: they're a convenience you can always slide past.
const ALIGN_HOLD: f64 = 2.0 / 3.0;
/// Creeping into a real edge slower than `fast_speed / SOLID_RATIO` (150 pt/s at the defaults)
/// never breaks through: it takes a deliberate push. Just above that the edge is firmer than
/// usual, easing to the normal resistance by 1.5× that speed.
const SOLID_RATIO: f64 = 10.0;

/// A line the window is stopped at right now, for drawing it. See [`Session::held`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Held {
    /// The side of the window that touches the line (an [`edges`] bit).
    pub side: u8,
    /// Where the line is, and the stretch of it that belongs to the neighbour (or the screen).
    pub pos: i32,
    pub lo: i32,
    pub hi: i32,
    /// Direction of travel when it was hit (+1 / -1).
    pub dir: i32,
    /// Lined up with a neighbour rather than stopped against something.
    pub aligned: bool,
    /// How far the pointer has pushed past the line, and how far it has to for the window to let
    /// go at the current speed.
    pub pushed: i32,
    pub limit: i32,
}

/// A window further than this from its first proposal wasn't on its way there: it was restored or
/// placed.
const SEED_REACH: i32 = 64;

/// Snapping state for one drag (one move or one resize of one window).
#[derive(Debug)]
pub struct Session {
    cfg: Config,
    lines: Lines,
    x: Detent,
    y: Detent,
    sides: [Detent; 4],
    speed: Speed,
    /// Size of the last proposal of a move.
    size: Option<(i32, i32)>,
    buf: Vec<Candidate>,
}

impl Session {
    pub fn new(windows: &[Rect], monitors: &[MonitorRects], cfg: Config) -> Self {
        let edges: Vec<Edge> = windows.iter().filter(|w| !w.is_empty()).flat_map(Edge::around).collect();
        Self::with_islands(&edges, monitors, &[], cfg)
    }

    pub fn with_islands(edges: &[Edge], monitors: &[MonitorRects], islands: &[Rect], cfg: Config) -> Self {
        Self {
            lines: Lines::build(edges, monitors, islands, &cfg),
            cfg,
            x: Detent::default(),
            y: Detent::default(),
            sides: Default::default(),
            speed: Speed::default(),
            size: None,
            buf: Vec::with_capacity(64),
        }
    }

    pub fn from_snapshot(s: &Snapshot) -> Self {
        Self::with_islands(s.edges(), s.monitors(), s.islands(), s.config)
    }

    /// Something around the window changed during the drag. What it's held at stays held if it's
    /// still there.
    pub fn update(&mut self, s: &Snapshot) {
        self.cfg = s.config;
        self.lines = Lines::build(s.edges(), s.monitors(), s.islands(), &s.config);
    }

    /// Where the window is before its first proposal, so a window already touching something is
    /// stopped by it too: the first proposal is already past it.
    pub fn start_at(&mut self, now: Rect, proposed: Rect) {
        if SIDES.iter().any(|&s| (edge(&now, s) - edge(&proposed, s)).abs() > SEED_REACH) {
            return;
        }
        (self.x.prev, self.y.prev) = (Some(now.left), Some(now.top));
        for side in SIDES {
            self.sides[side as usize].prev = Some(edge(&now, side));
        }
    }

    /// What the window is being held at. Only looks: the settings window draws it.
    pub fn held(&self) -> impl Iterator<Item = Held> + '_ {
        let (vx, vy, _) = self.speed.value;
        [&self.x, &self.y].into_iter().chain(&self.sides).filter_map(move |d| {
            let lock = d.lock?;
            let Key { side, index } = lock.key;
            let line = self.lines.by_side[side as usize].get(index as usize)?;
            let hold = self.hold(if matches!(side, Side::Left | Side::Right) { vx } else { vy });
            Some(Held {
                side: side.mask(),
                pos: line.pos,
                lo: line.lo,
                hi: line.hi,
                dir: lock.dir,
                aligned: !lock.wall,
                pushed: (d.prev? - lock.target) * lock.dir - lock.overshoot,
                limit: if lock.wall { hold.wall } else { hold.align },
            })
        })
    }

    /// Updates the pointer speed; returns (too fast to catch anything new, hold for lines across
    /// the x axis, hold for lines across the y axis).
    ///
    /// macOS snapping is "a subtle snap, not a hard stick": a normal-speed push only feels a
    /// slight bump and a quick move goes straight past. Each axis uses the speed *across* its
    /// lines, so sliding along a neighbour never pulls a window away from it.
    fn pace(&mut self, x: i32, y: i32, now_ms: f64) -> (bool, Hold, Hold) {
        let (vx, vy, v) = self.speed.update(x, y, now_ms);
        let limit = self.cfg.fast_speed as f64;
        (limit > 0.0 && v > limit, self.hold(vx), self.hold(vy))
    }

    fn hold(&self, v: f64) -> Hold {
        let r = self.cfg.resistance as f64;
        let limit = self.cfg.fast_speed as f64;
        if limit <= 0.0 {
            return Hold { wall: r as i32, align: (r * ALIGN_HOLD).round() as i32 };
        }
        let ratio = (v / limit).min(1.0);
        let fade = 1.0 - ratio * ratio;
        let slow = limit / SOLID_RATIO;
        let firm = if v <= slow { f64::INFINITY } else { (1.5 * slow / v).powi(2).max(1.0) };
        Hold { wall: (r * fade * firm).min(1e6).round() as i32, align: (r * ALIGN_HOLD * fade).round() as i32 }
    }

    /// Collect the lines that currently apply, converted to values of the
    /// tracked coordinate (`pos + offset`).
    ///
    /// While moving (not resizing), alignment only lines up tops and left sides: lining up
    /// bottoms or right sides too would make a window sliding along a neighbour pause wherever
    /// those happen to meet, a wall that isn't there.
    fn collect(&mut self, sides: &[(Side, i32)], lo: i32, hi: i32, moving: bool) {
        let tolerance = self.cfg.catch_distance + self.cfg.resistance;
        self.buf.clear();
        for &(side, offset) in sides {
            for (i, line) in self.lines.by_side[side as usize].iter().enumerate() {
                let end_alignment = line.rule == Rule::Adjacent && matches!(side, Side::Right | Side::Bottom);
                if moving && end_alignment {
                    continue;
                }
                if line.applies(lo, hi, tolerance) {
                    self.buf.push(Candidate {
                        target: line.pos + offset,
                        key: Key { side, index: i as u32 },
                        wall: line.rule == Rule::Overlap,
                    });
                }
            }
        }
    }

    /// `proposed` is the visible frame the system wants to move the window
    /// to. Returns the frame to use instead.
    pub fn on_move(&mut self, proposed: Rect, now_ms: f64, bypass: bool) -> Rect {
        let (fast, hold_x, hold_y) = self.pace(proposed.left, proposed.top, now_ms);
        if bypass {
            self.x.passthrough(proposed.left);
            self.y.passthrough(proposed.top);
            return proposed;
        }
        let (w, h) = (proposed.width(), proposed.height());

        // Restored from maximised or snapped, or resized by a display with another scaling: the
        // window didn't travel here, so it crossed nothing. (Scaled apps vary by a pixel or two.)
        if self.size.replace((w, h)).is_some_and(|(pw, ph)| (pw - w).abs() > 8 || (ph - h).abs() > 8) {
            (self.x, self.y) = Default::default();
        }

        // Where the window is, not where the pointer has pushed to: held at the side of a
        // neighbour it isn't above or below it.
        let left = self.x.lock.map_or(proposed.left, |l| l.target);
        self.collect(&[(Side::Top, 0), (Side::Bottom, -h)], left, left + w, true);
        let y = self.y.step(proposed.top, &self.buf, &self.cfg, !fast, hold_y);

        self.collect(&[(Side::Left, 0), (Side::Right, -w)], y, y + h, true);
        let x = self.x.step(proposed.left, &self.buf, &self.cfg, !fast, hold_x);

        Rect::new(x, y, x + w, y + h)
    }

    /// Same as [`Session::on_move`] for resizes; `moving` is an [`edges`] mask.
    pub fn on_size(&mut self, proposed: Rect, moving: u8, now_ms: f64, bypass: bool) -> Rect {
        let px = if moving & edges::LEFT != 0 { proposed.left } else { proposed.right };
        let py = if moving & edges::TOP != 0 { proposed.top } else { proposed.bottom };
        let (fast, hold_x, hold_y) = self.pace(px, py, now_ms);
        let skip = bypass || self.cfg.flags & flags::RESIZE == 0;

        let mut out = proposed;
        for side in SIDES {
            if moving & side.mask() == 0 {
                continue;
            }
            // The other edges where they are held, not where the pointer has pushed to.
            let at = |s: Side| self.sides[s as usize].lock.map_or(edge(&proposed, s), |l| l.target);
            let value = edge(&proposed, side);
            let (lo, hi) = match side {
                Side::Left | Side::Right => (at(Side::Top), at(Side::Bottom)),
                Side::Top | Side::Bottom => (at(Side::Left), at(Side::Right)),
            };
            let v = if skip {
                self.sides[side as usize].passthrough(value)
            } else {
                self.collect(&[(side, 0)], lo, hi, false);
                let hold = if matches!(side, Side::Left | Side::Right) { hold_x } else { hold_y };
                self.sides[side as usize].step(value, &self.buf, &self.cfg, !fast, hold)
            };
            match side {
                Side::Left => out.left = v,
                Side::Top => out.top = v,
                Side::Right => out.right = v,
                Side::Bottom => out.bottom = v,
            }
        }
        // Never invert the rect; the app's min-size constraints handle the rest.
        if out.width() <= 0 {
            out.left = proposed.left;
            out.right = proposed.right;
        }
        if out.height() <= 0 {
            out.top = proposed.top;
            out.bottom = proposed.bottom;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Rect = Rect::new(0, 0, 1920, 1040);

    fn cfg() -> Config {
        Config { fast_speed: 2000, catch_distance: 4, resistance: 18, ..Config::DEFAULT }
    }

    fn monitor() -> MonitorRects {
        MonitorRects { bounds: Rect::new(0, 0, 1920, 1080), work: SCREEN }
    }

    fn at(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect::new(x, y, x + w, y + h)
    }

    /// Drag `win` horizontally until its left edge is at `to`, in `step`
    /// pixel increments, `ms` apart. Returns (proposed, actual) left values.
    fn drag_x(s: &mut Session, win: Rect, to: i32, step: i32, ms: f64) -> Vec<(i32, i32)> {
        let (w, h) = (win.width(), win.height());
        let dir = (to - win.left).signum();
        let mut out = Vec::new();
        let mut t = 0.0;
        let mut x = win.left;
        loop {
            let r = s.on_move(at(x, win.top, w, h), t, false);
            out.push((x, r.left));
            if x == to {
                break;
            }
            x += dir * step.min((to - x).abs());
            t += ms;
        }
        out
    }

    #[test]
    fn moves_freely_without_lines() {
        let mut s = Session::new(&[], &[], cfg());
        for (p, a) in drag_x(&mut s, at(100, 100, 300, 200), 600, 3, 16.0) {
            assert_eq!(p, a);
        }
    }

    #[test]
    fn sticks_to_screen_edge_then_breaks_free() {
        let mut s = Session::new(&[], &[monitor()], cfg());
        // Window 300 wide: right edge reaches 1920 when left == 1620. 6 px every 16 ms is an
        // ordinary, deliberate push (375 px/s): held for about `resistance`, then free.
        let trace = drag_x(&mut s, at(1500, 100, 300, 200), 1700, 6, 16.0);
        for (p, a) in trace {
            if p < 1620 {
                assert_eq!(a, p, "free before the edge (p={p})");
            } else if p <= 1632 {
                assert_eq!(a, 1620, "held at the edge while pushing (p={p})");
            } else {
                assert_eq!(a, p, "breaks free after the resistance (p={p})");
            }
        }
    }

    #[test]
    fn creeping_into_an_edge_never_breaks_through() {
        // Really slow pushes (60-125 px/s) against the screen edge: a solid wall.
        for step in [1, 2] {
            let mut s = Session::new(&[], &[monitor()], Config::DEFAULT);
            let trace = drag_x(&mut s, at(1600, 100, 300, 200), 1800, step, 16.0);
            assert!(trace.iter().all(|&(_, a)| a <= 1620), "never past the edge (step {step})");
            assert_eq!(trace.last().unwrap().1, 1620, "still at the edge (step {step})");
        }
        // The same push at an ordinary pace gets through.
        let mut s = Session::new(&[], &[monitor()], Config::DEFAULT);
        let trace = drag_x(&mut s, at(1600, 100, 300, 200), 1800, 8, 16.0);
        assert_eq!(trace.last().unwrap().1, 1800);
    }

    #[test]
    fn alignment_lines_can_always_be_slid_past() {
        // Docked against "photos", sliding up slowly: the tops line up (y = 130), and a slow
        // slide keeps going past them, unlike a real edge. The window stays docked throughout.
        let photos = Rect::new(660, 130, 1080, 530);
        let mut s = Session::new(&[photos], &[], Config::DEFAULT);
        let (w, h) = (360, 290);
        let x = 660 - w + 6;
        let mut t = 0.0;
        for x in (120..=x).step_by(3) {
            s.on_move(Rect::new(x, 250, x + w, 250 + h), t, false);
            t += 16.0;
        }
        let mut stopped_at_top = false;
        for y in (90..250).rev() {
            let r = s.on_move(Rect::new(x, y, x + w, y + h), t, false);
            t += 16.0;
            assert_eq!(r.right, 660, "stays docked (y={y})");
            stopped_at_top |= y < 130 && r.top == 130;
            if y <= 110 {
                assert_eq!(r.top, y, "slid past the alignment (y={y})");
            }
        }
        assert!(stopped_at_top, "paused where the tops line up");
    }

    #[test]
    fn pulling_back_releases_immediately() {
        let mut s = Session::new(&[], &[monitor()], cfg());
        drag_x(&mut s, at(1500, 100, 300, 200), 1630, 2, 16.0);
        let back = drag_x(&mut s, at(1630, 100, 300, 200), 1550, 2, 16.0);
        // Stays on the line while the cursor is still past it ...
        assert!(back.iter().filter(|(p, _)| *p >= 1616).all(|(_, a)| *a == 1620));
        // ... and follows the cursor as soon as it's back on the inside.
        assert!(back.iter().filter(|(p, _)| *p < 1616).all(|(p, a)| p == a));
    }

    #[test]
    fn sliding_along_a_neighbour_has_no_false_wall() {
        // The README demo: "notes" docked against the left side of "photos", then slid up until
        // their tops line up. Its bottom passes the neighbour's bottom on the way; that must not
        // hold it up. It should follow the pointer until the tops meet.
        let photos = Rect::new(660, 130, 1080, 530);
        let cfg = Config::DEFAULT;
        let mut s = Session::new(&[photos], &[], cfg);
        let (w, h) = (360, 290);
        let mut t = 0.0;
        // Dock: slide right until the right edge is 6 px past photos.left (held there).
        let mut x = 120;
        while x < 660 - w + 6 {
            x += 3;
            s.on_move(Rect::new(x, 250, x + w, 250 + h), t, false);
            t += 16.0;
        }
        // Slide up slowly, past the point where the bottoms line up (y = 240), to the tops.
        for y in (130..250).rev() {
            let r = s.on_move(Rect::new(x, y, x + w, y + h), t, false);
            t += 16.0;
            assert_eq!(r.right, 660, "stays docked against photos (y={y})");
            assert_eq!(r.top, y, "follows the pointer with no false wall (y={y})");
        }
    }

    #[test]
    fn no_pull_by_default_window_hits_a_wall() {
        // Creeping toward the screen edge 1 px at a time: the window never gets ahead of the
        // pointer, and stops exactly when its edge reaches the line (left == 1620).
        let mut s = Session::new(&[], &[monitor()], Config::DEFAULT);
        for (p, a) in drag_x(&mut s, at(1600, 100, 300, 200), 1630, 1, 16.0) {
            if p <= 1620 {
                assert_eq!(a, p, "follows the pointer exactly until contact (p={p})");
            } else {
                assert_eq!(a, 1620, "stops at the edge (p={p})");
            }
        }
    }

    #[test]
    fn hold_fades_with_speed() {
        // How far past the screen edge (at 1620) the pointer got while the window was still held.
        let held_for = |step: i32, ms: f64| {
            let mut s = Session::new(&[], &[monitor()], cfg());
            let trace = drag_x(&mut s, at(1500, 100, 300, 200), 1700, step, ms);
            trace.iter().filter(|&&(p, a)| p > 1620 && a == 1620).map(|&(p, _)| p - 1620).max().unwrap_or(0)
        };
        let ordinary = held_for(6, 16.0); // 375 px/s: a deliberate push
        let medium = held_for(16, 16.0); // 1000 px/s: an ordinary move
        assert_eq!(ordinary, 12, "about the full resistance");
        assert!(medium > 0 && medium < ordinary, "a lighter bump at normal speed ({medium} px)");
    }

    #[test]
    fn fast_flicks_pass_through() {
        let mut s = Session::new(&[], &[monitor()], cfg());
        // 40px every 8ms = 5000 px/s
        for (p, a) in drag_x(&mut s, at(1300, 100, 300, 200), 1900, 40, 8.0) {
            assert_eq!(p, a);
        }
    }

    #[test]
    fn docks_against_neighbour_window() {
        let other = at(1000, 100, 400, 400);
        let mut s = Session::new(&[other], &[], cfg());
        // Our right edge should stop at other.left == 1000 -> left == 700.
        let trace = drag_x(&mut s, at(500, 200, 300, 200), 760, 2, 16.0);
        assert!(trace.iter().any(|&(p, a)| p > 700 && a == 700));
        assert!(trace.iter().all(|&(_, a)| a <= 700 || a > 700 + 18));
    }

    #[test]
    fn ignores_windows_that_dont_overlap_vertically() {
        let other = at(1000, 900, 400, 100);
        let mut s = Session::new(&[other], &[], cfg());
        for (p, a) in drag_x(&mut s, at(500, 100, 300, 200), 900, 2, 16.0) {
            assert_eq!(p, a);
        }
    }

    #[test]
    fn aligns_sides_of_stacked_windows() {
        // Other window directly above ours (our top touches its bottom).
        let other = at(100, 0, 400, 300);
        let mut s = Session::new(&[other], &[], cfg());
        let trace = drag_x(&mut s, at(200, 300, 300, 200), 60, 2, 16.0);
        assert!(trace.iter().any(|&(p, a)| p < 100 && a == 100));
    }

    #[test]
    fn resize_snaps_moving_edge_only() {
        let other = at(1000, 100, 400, 400);
        let mut s = Session::new(&[other], &[], cfg());
        let mut t = 0.0;
        let mut last = Rect::default();
        for right in (800..=1010).step_by(2) {
            last = s.on_size(Rect::new(500, 200, right, 400), edges::RIGHT, t, false);
            t += 16.0;
        }
        assert_eq!(last, Rect::new(500, 200, 1000, 400));
    }

    #[test]
    fn bypass_key_disables_snapping() {
        let mut s = Session::new(&[], &[monitor()], cfg());
        let mut t = 0.0;
        for x in (1500..1700).step_by(2) {
            let r = s.on_move(at(x, 100, 300, 200), t, true);
            assert_eq!(r.left, x);
            t += 16.0;
        }
    }

    #[test]
    fn crossing_between_displays_is_free_by_default() {
        let left = MonitorRects { bounds: Rect::new(0, 0, 1920, 1080), work: Rect::new(0, 0, 1920, 1040) };
        let right = MonitorRects { bounds: Rect::new(1920, 0, 3840, 1080), work: Rect::new(1920, 0, 3840, 1040) };
        let mut s = Session::new(&[], &[left, right], cfg());
        for (p, a) in drag_x(&mut s, at(1500, 100, 300, 200), 1800, 2, 16.0) {
            assert_eq!(p, a, "no resistance at the shared edge");
        }

        let between = Config { flags: cfg().flags | flags::MONITOR_BOUNDS, ..cfg() };
        let mut s = Session::new(&[], &[left, right], between);
        let trace = drag_x(&mut s, at(1500, 100, 300, 200), 1800, 2, 16.0);
        assert!(trace.iter().any(|&(p, a)| p > 1620 && a == 1620), "opt-in resistance at the shared edge");
    }

    #[test]
    fn partially_shared_display_edge_still_snaps_beside_the_neighbour() {
        // The right display is shorter: below it, the left display's right edge is a real edge.
        let left = MonitorRects { bounds: Rect::new(0, 0, 1920, 1080), work: Rect::new(0, 0, 1920, 1080) };
        let right = MonitorRects { bounds: Rect::new(1920, 0, 3200, 720), work: Rect::new(1920, 0, 3200, 720) };
        let mut s = Session::new(&[], &[left, right], cfg());
        let low = drag_x(&mut s, at(1500, 800, 300, 200), 1700, 2, 16.0);
        assert!(low.iter().any(|&(p, a)| p > 1620 && a == 1620));
    }

    /// Moves `win` along `path` in steps of `step` px, 16 ms apart; returns where it ends up.
    fn drag(s: &mut Session, win: Rect, path: &[(i32, i32)], step: i32) -> Rect {
        let (mut x, mut y, mut t) = (win.left, win.top, 0.0);
        let mut last = s.on_move(win, t, false);
        for &(tx, ty) in path {
            while (x, y) != (tx, ty) {
                x += (tx - x).clamp(-step, step);
                y += (ty - y).clamp(-step, step);
                t += 16.0;
                last = s.on_move(at(x, y, win.width(), win.height()), t, false);
            }
        }
        last
    }

    /// Two islands with a gap from 700 to 1200.
    fn island_bar() -> Session {
        let bounds = Rect::new(0, 0, 1920, 1080);
        let islands = [Rect::new(0, 1040, 700, 1080), Rect::new(1200, 1040, 1920, 1080)];
        Session::with_islands(&[], &[MonitorRects { bounds, work: bounds }], &islands, Config::DEFAULT)
    }

    #[test]
    fn islands_stop_windows_and_gaps_dont() {
        // Creeping down over the gap: past the islands' top, to the real bottom of the screen.
        let gap = at(750, 700, 400, 300);
        assert_eq!(drag(&mut island_bar(), gap, &[(750, 760)], 1).bottom, 1060);
        assert_eq!(drag(&mut island_bar(), gap, &[(750, 830)], 1).bottom, 1080);

        // Partly above an island: stops on it.
        let above = at(650, 700, 400, 300);
        assert_eq!(drag(&mut island_bar(), above, &[(650, 790)], 1).bottom, 1040);

        // Down in the gap, then sideways: stops at the island's side, left and right.
        assert_eq!(drag(&mut island_bar(), gap, &[(750, 760), (600, 760)], 1).left, 700);
        assert_eq!(drag(&mut island_bar(), gap, &[(750, 760), (900, 760)], 1).right, 1200);

        // Held on an island and slid over the gap, the window comes down to the pointer.
        assert_eq!(drag(&mut island_bar(), above, &[(650, 760), (750, 760)], 1).bottom, 1060);
    }

    #[test]
    fn resizing_into_a_gap() {
        let size_to = |left: i32| {
            let mut s = island_bar();
            let mut last = Rect::default();
            for (i, b) in (1000..=1070).enumerate() {
                last = s.on_size(Rect::new(left, 700, 1150, b), edges::BOTTOM, i as f64 * 16.0, false);
            }
            last.bottom
        };
        assert_eq!(size_to(750), 1070, "over the gap");
        assert_eq!(size_to(650), 1040, "over an island");
    }

    #[test]
    fn a_window_held_by_a_neighbour_is_not_over_it() {
        // Held at the left side of `other` with the pointer 40 px into it, then slowly down past
        // its bottom. The window was never above or below it, so nothing is in the way.
        let other = Rect::new(660, 130, 1080, 530);
        let mut s = Session::new(&[other], &[], Config::DEFAULT);
        drag(&mut s, at(250, 250, 360, 290), &[(340, 250)], 1);
        for y in 250..540 {
            let r = s.on_move(at(340, y, 360, 290), 2000.0 + 16.0 * y as f64, false);
            assert_eq!(r.top, y);
        }

        // Resizing by a corner: held on top of `other`, the right side passes `other`'s left.
        let mut s = Session::new(&[Rect::new(600, 500, 900, 900)], &[], Config::DEFAULT);
        let mut t = 0.0;
        let mut size = |right: i32, bottom: i32| {
            t += 16.0;
            s.on_size(Rect::new(400, 300, right, bottom), edges::RIGHT | edges::BOTTOM, t, false)
        };
        for b in 450..540 {
            size(700, b);
        }
        for r in (601..700).rev() {
            assert_eq!(size(r, 540), Rect::new(400, 300, r, 500));
        }
        assert_eq!(size(590, 540).right, 590);
    }

    #[test]
    fn sliding_from_one_neighbour_to_the_next_stays_docked() {
        // Two windows on top of each other with the same left side.
        let stack = [Rect::new(800, 0, 1200, 400), Rect::new(800, 400, 1200, 900)];
        let mut s = Session::new(&stack, &[], Config { flags: flags::OUTER_EDGES, ..Config::DEFAULT });
        let last = drag(&mut s, at(450, 100, 300, 200), &[(530, 100), (530, 600)], 1);
        assert_eq!(last.right, 800);
    }

    #[test]
    fn a_real_edge_counts_where_an_alignment_meets_it() {
        // Resized by its bottom right corner into the place between two tiled windows: the one
        // below ends exactly where the one beside it begins.
        let below = Rect::new(100, 500, 800, 900);
        let beside = Rect::new(800, 100, 1200, 900);
        let mut s = Session::new(&[below, beside], &[], Config::DEFAULT);
        let mut last = Rect::default();
        for i in 0..100 {
            let p = Rect::new(100, 100, 750 + i, 450 + i);
            last = s.on_size(p, edges::RIGHT | edges::BOTTOM, i as f64 * 16.0, false);
        }
        assert_eq!(last, Rect::new(100, 100, 800, 500));
    }

    #[test]
    fn a_window_already_touching_is_stopped_too() {
        // Dropped flush against the screen edge, then grabbed again and pushed into it.
        let docked = at(1620, 100, 300, 200);
        let first = at(1622, 100, 300, 200);
        let mut s = Session::new(&[], &[monitor()], Config::DEFAULT);
        s.start_at(docked, first);
        assert_eq!(drag(&mut s, first, &[(1700, 100)], 1).left, 1620);
        // Pulling away from it is free from the first pixel.
        let mut s = Session::new(&[], &[monitor()], Config::DEFAULT);
        s.start_at(docked, at(1619, 100, 300, 200));
        assert_eq!(s.on_move(at(1619, 100, 300, 200), 0.0, false).left, 1619);
    }

    #[test]
    fn slowly_leaving_an_overlap_is_not_a_solid_wall() {
        // The window lies over `other`; dragged slowly off it, its left side passes `other`'s
        // right side. There's nothing there to run into.
        let other = Rect::new(400, 100, 800, 500);
        let mut s = Session::new(&[other], &[], Config::DEFAULT);
        assert_eq!(drag(&mut s, at(700, 200, 300, 200), &[(900, 200)], 1).left, 900);
    }

    #[test]
    fn a_restored_window_crossed_nothing() {
        // Maximised, then dragged off: the first proposals may still have the old size.
        let other = Rect::new(500, 0, 700, 1000);
        let (full, restored) = (at(0, 0, 1920, 1040), at(900, 5, 600, 400));
        let mut s = Session::new(&[other], &[], Config::DEFAULT);
        s.on_move(full, 0.0, false);
        assert_eq!(s.on_move(restored, 1000.0, false), restored);

        let mut s = Session::new(&[other], &[], Config::DEFAULT);
        s.start_at(full, restored);
        assert_eq!(s.on_move(restored, 0.0, false), restored);
    }

    #[test]
    fn changes_during_a_drag_keep_or_drop_the_hold() {
        let neighbour = Rect::new(800, 100, 1200, 500);
        let mut snap = Snapshot::empty();
        Edge::around(&neighbour).into_iter().for_each(|e| _ = snap.push_edge(e));
        let mut s = Session::from_snapshot(&snap);
        assert_eq!(drag(&mut s, at(450, 200, 300, 200), &[(530, 200)], 1).right, 800);
        // Another window comes first in the list: still held.
        snap.edge_count = 0;
        for r in [Rect::new(0, 900, 100, 1000), neighbour] {
            Edge::around(&r).into_iter().for_each(|e| _ = snap.push_edge(e));
        }
        s.update(&snap);
        assert_eq!(s.on_move(at(531, 200, 300, 200), 2000.0, false).right, 800);
        // The neighbour closes: free.
        snap.edge_count = 4;
        s.update(&snap);
        assert_eq!(s.on_move(at(532, 200, 300, 200), 2016.0, false).left, 532);
    }

    #[test]
    fn a_hidden_part_of_an_edge_is_no_wall() {
        // The left side of the window at 800 shows from 100 to 300; the rest is behind another.
        let edge = Edge { side: edges::LEFT as u32, pos: 800, lo: 100, hi: 300 };
        let session = || Session::with_islands(&[edge], &[], &[], Config::DEFAULT);
        assert_eq!(drag(&mut session(), at(450, 400, 300, 200), &[(560, 400)], 1).left, 560);
        assert_eq!(drag(&mut session(), at(450, 200, 300, 200), &[(560, 200)], 1).right, 800);
        // Held at the part that shows and slid down past it: free.
        assert_eq!(drag(&mut session(), at(450, 200, 300, 200), &[(560, 200), (560, 400)], 1).left, 560);
    }

    #[test]
    fn wmsz_mapping() {
        assert_eq!(edges::from_wmsz(8), edges::BOTTOM | edges::RIGHT);
        assert_eq!(edges::from_wmsz(1), edges::LEFT);
        assert_eq!(edges::from_wmsz(0), 0);
    }
}
