//! Which parts of the edges of windows can be seen. Only those stop a dragged window: an edge
//! hidden behind other windows would be a wall in what looks like empty space.

use crate::engine::edges;
use crate::geom::Rect;

/// A stretch of one side of a window.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Edge {
    /// Which side of its window it is (an [`edges`] bit).
    pub side: u32,
    pub pos: i32,
    /// Its extent along the other axis.
    pub lo: i32,
    pub hi: i32,
}

impl Edge {
    pub fn around(r: &Rect) -> [Edge; 4] {
        let edge = |side: u8, pos: i32, lo: i32, hi: i32| Edge { side: side as u32, pos, lo, hi };
        [
            edge(edges::LEFT, r.left, r.top, r.bottom),
            edge(edges::TOP, r.top, r.left, r.right),
            edge(edges::RIGHT, r.right, r.top, r.bottom),
            edge(edges::BOTTOM, r.bottom, r.left, r.right),
        ]
    }

    /// The part of this edge that `cover` hides, if it reaches it. An edge is the outermost row of
    /// pixels of its window, so a window right beside it hides nothing.
    fn hidden_by(&self, cover: &Rect) -> Option<(i32, i32)> {
        let (from, to, lo, hi) = if self.side == edges::LEFT as u32 || self.side == edges::RIGHT as u32 {
            (cover.left, cover.right, cover.top, cover.bottom)
        } else {
            (cover.top, cover.bottom, cover.left, cover.right)
        };
        let far = self.side == edges::RIGHT as u32 || self.side == edges::BOTTOM as u32;
        let row = if far { self.pos - 1 } else { self.pos };
        (from <= row && row < to && lo < self.hi && self.lo < hi).then_some((lo, hi))
    }
}

/// A window on screen.
#[derive(Clone, Debug, Default)]
pub struct Seen {
    pub id: usize,
    /// Its visible frame, if it's something to snap to.
    pub frame: Option<Rect>,
    /// What it hides of the windows below it.
    pub covers: Vec<Rect>,
    /// The window it only decorates (a glow, buttons over a title bar), or 0. It doesn't hide the
    /// edges of that one.
    pub part_of: usize,
}

/// Shorter pieces are what's left at rounded corners, not something to run into.
const SHORTEST: i32 = 8;

/// The visible edges of `windows`, which come in z-order, the topmost first.
pub fn visible_edges(windows: &[Seen]) -> Vec<Edge> {
    let mut out = Vec::with_capacity(windows.len() * 4);
    let mut pieces: Vec<(i32, i32)> = Vec::new();
    for (i, w) in windows.iter().enumerate() {
        let Some(frame) = w.frame.filter(|f| !f.is_empty()) else { continue };
        for edge in Edge::around(&frame) {
            pieces.clear();
            pieces.push((edge.lo, edge.hi));
            for above in windows[..i].iter().filter(|a| a.part_of != w.id) {
                for cut in above.covers.iter().filter_map(|c| edge.hidden_by(c)) {
                    subtract(&mut pieces, cut);
                }
                if pieces.is_empty() {
                    break;
                }
            }
            out.extend(pieces.iter().filter(|p| p.1 - p.0 >= SHORTEST).map(|&(lo, hi)| Edge { lo, hi, ..edge }));
        }
    }
    out
}

/// Takes `cut` out of every span.
pub(crate) fn subtract(spans: &mut Vec<(i32, i32)>, (c0, c1): (i32, i32)) {
    let mut i = 0;
    while i < spans.len() {
        let (a, b) = spans[i];
        if c1 <= a || c0 >= b {
            i += 1;
            continue;
        }
        spans.remove(i);
        for piece in [(a, c0), (c1, b)] {
            if piece.1 > piece.0 {
                spans.insert(i, piece);
                i += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(id: usize, r: Rect) -> Seen {
        Seen { id, frame: Some(r), covers: vec![r], part_of: 0 }
    }

    /// The visible pieces of one side of the last window.
    fn pieces(windows: &[Seen], side: u8) -> Vec<(i32, i32)> {
        let frame = windows.last().unwrap().frame.unwrap();
        let pos = Edge::around(&frame).into_iter().find(|e| e.side == side as u32).unwrap().pos;
        let own = |e: &&Edge| e.side == side as u32 && e.pos == pos;
        visible_edges(windows).iter().filter(own).map(|e| (e.lo, e.hi)).collect()
    }

    const BELOW: Rect = Rect::new(500, 100, 900, 700);

    #[test]
    fn only_what_shows_of_an_edge_counts() {
        // A window over the middle of the left side.
        let w = [win(1, Rect::new(300, 300, 600, 500)), win(2, BELOW)];
        assert_eq!(pieces(&w, edges::LEFT), [(100, 300), (500, 700)]);
        assert_eq!(pieces(&w, edges::RIGHT), [(100, 700)]);
        assert_eq!(pieces(&w, edges::TOP), [(500, 900)]);
        // It's the one below that is hidden, not the other way around.
        let w = [win(2, BELOW), win(1, Rect::new(300, 300, 600, 500))];
        assert_eq!(pieces(&w, edges::LEFT), [(300, 500)]);
        assert_eq!(pieces(&w, edges::RIGHT), []);
    }

    #[test]
    fn several_windows_hide_an_edge_together() {
        let above = [win(1, Rect::new(300, 0, 600, 400)), win(2, Rect::new(400, 400, 700, 800)), win(3, BELOW)];
        assert_eq!(pieces(&above, edges::LEFT), []);
        assert_eq!(pieces(&above, edges::TOP), [(600, 900)]);
        assert_eq!(pieces(&above, edges::BOTTOM), [(700, 900)]);
    }

    #[test]
    fn windows_side_by_side_hide_nothing() {
        let w = [win(1, Rect::new(100, 100, 500, 700)), win(2, Rect::new(900, 0, 1200, 900)), win(3, BELOW)];
        assert_eq!(pieces(&w, edges::LEFT), [(100, 700)]);
        assert_eq!(pieces(&w, edges::RIGHT), [(100, 700)]);
    }

    #[test]
    fn decoration_doesnt_hide_its_own_window() {
        let glow = Seen { id: 1, frame: None, covers: vec![Rect::new(490, 90, 910, 710)], part_of: 3 };
        let w = [glow.clone(), win(3, BELOW)];
        assert_eq!(visible_edges(&w).len(), 4);
        let w = [glow, win(4, BELOW)];
        assert_eq!(visible_edges(&w), [], "another window is hidden by it");
    }

    #[test]
    fn slivers_at_rounded_corners_are_no_edges() {
        // Covered but for the last 5 px, where the window above has round corners.
        let above = Seen { id: 1, frame: None, covers: vec![Rect::new(300, 105, 950, 695)], part_of: 0 };
        assert_eq!(pieces(&[above, win(2, BELOW)], edges::LEFT), []);
    }
}
