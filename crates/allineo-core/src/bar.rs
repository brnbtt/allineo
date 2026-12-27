//! Bars made of separate islands (levigo, a fork of Smooth) instead of one taskbar across the
//! screen.
//!
//! Such a bar reserves a strip along the whole edge so maximised windows stop above it, but only
//! part of the strip has something in it. Taken as a taskbar, the strip is a wall over empty
//! space. Here it's turned into what is really there: the islands, and the bare screen edge
//! between them.
//!
//! The islands are read from the region of the bar's input window, the exact area it takes clicks
//! in. It also holds what the bar has open (panels, menus) and, while the bar is hidden, a thread
//! along the edge that calls it back; neither is an island.

use crate::geom::Rect;
use crate::shared::MonitorRects;

/// How far from the screen edge islands are looked for: beyond the thread that calls a hidden bar
/// back (2 units), below the middle of the thinnest island.
pub const PROBE: i32 = 12;

/// A monitor with an island bar, the way windows should see it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IslandBar {
    /// The monitor without the strip the bar reserves.
    pub monitor: MonitorRects,
    /// What windows stop at instead. They reach down (or up) to the screen edge.
    pub islands: Vec<Rect>,
}

/// `region`: the bar's input region as the disjoint rectangles Windows keeps it in, in screen
/// pixels. `taskbar_at`: whether a taskbar of Windows itself is in view at the bottom (`false`) or
/// top (`true`) of this monitor.
///
/// `None` when there are no islands here, or when the reserved strip isn't theirs (the Windows
/// taskbar, another program): then the work area counts as it is.
pub fn detect(monitor: &MonitorRects, region: &[Rect], taskbar_at: impl Fn(bool) -> bool) -> Option<IslandBar> {
    [false, true].into_iter().find_map(|top| {
        // Looked at upside down, a bar at the top is a bar at the bottom.
        let flip = |r: &Rect| if top { Rect::new(r.left, -r.bottom, r.right, -r.top) } else { *r };
        let (bounds, mut work) = (flip(&monitor.bounds), flip(&monitor.work));
        let region: Vec<Rect> = region.iter().map(flip).collect();
        let mut islands = at_bottom(&bounds, &region);
        let thinnest = islands.iter().map(Rect::height).min()?;
        let reserved = bounds.bottom - work.bottom;
        if reserved > 0 {
            // The bar leaves about as much room above its islands as below them, so its strip is
            // hardly deeper than they are. Anything else was reserved by somebody else.
            let theirs = reserved * 100 >= thinnest * 85 && reserved * 100 <= thinnest * 135;
            if !theirs || taskbar_at(top) {
                return None;
            }
            // Above an island windows stop where they always did, level with maximised ones.
            for i in &mut islands {
                i.top = work.bottom;
            }
            work.bottom = bounds.bottom;
        }
        Some(IslandBar {
            monitor: MonitorRects { bounds: monitor.bounds, work: flip(&work) },
            islands: islands.iter().map(flip).collect(),
        })
    })
}

/// The islands along the bottom edge of `bounds`.
fn at_bottom(bounds: &Rect, region: &[Rect]) -> Vec<Rect> {
    let covers = |r: &Rect, x: i32, y: i32| r.left <= x && x < r.right && r.top <= y && y < r.bottom;
    let row = bounds.bottom - PROBE;
    let mut feet: Vec<Rect> = region
        .iter()
        .filter(|r| r.top <= row && row < r.bottom)
        .map(|r| Rect::new(r.left.max(bounds.left), r.top, r.right.min(bounds.right), bounds.bottom))
        .filter(|r| !r.is_empty())
        // An island takes clicks all the way down to the edge; a panel above the bar doesn't.
        .filter(|r| region.iter().any(|b| covers(b, (r.left + r.right) / 2, bounds.bottom - 1)))
        .collect();
    feet.sort_by_key(|r| r.left);
    for foot in &mut feet {
        // Rounded corners: the rows above get narrower. A wider one is a panel lying on top.
        while let Some(above) = region.iter().find(|r| {
            r.bottom == foot.top && r.left >= foot.left && r.right <= foot.right && r.width() * 2 > foot.width()
        }) {
            foot.top = above.top;
        }
    }
    feet
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Windows keeps for the user's bar at 150% (three islands, a 87 px strip), with fewer
    /// steps in the corners.
    fn islands_4k() -> Vec<Rect> {
        let mut v = Vec::new();
        for (l, r, foot_l, foot_r) in [(12, 1277, 0, 1277), (1629, 2211, 1629, 2211), (3464, 3828, 3464, 3840)] {
            v.push(Rect::new(l + 32, 2079, r - 32, 2080));
            v.push(Rect::new(l + 8, 2080, r - 8, 2092));
            v.push(Rect::new(l, 2092, r, 2114));
            v.push(Rect::new(foot_l, 2114, foot_r, 2160));
        }
        v
    }

    fn monitor(reserved: i32) -> MonitorRects {
        MonitorRects { bounds: Rect::new(0, 0, 3840, 2160), work: Rect::new(0, 0, 3840, 2160 - reserved) }
    }

    #[test]
    fn the_strip_becomes_its_islands() {
        let bar = detect(&monitor(87), &islands_4k(), |_| false).unwrap();
        assert_eq!(bar.monitor.work, bar.monitor.bounds);
        assert_eq!(
            bar.islands,
            [Rect::new(0, 2073, 1277, 2160), Rect::new(1629, 2073, 2211, 2160), Rect::new(3464, 2073, 3840, 2160)]
        );
    }

    #[test]
    fn at_the_top_on_a_second_monitor() {
        // Upside down and moved to a monitor left of and above the main one.
        let (dx, dy) = (-3840, -500);
        let region: Vec<Rect> = islands_4k()
            .iter()
            .map(|r| Rect::new(r.left + dx, 2160 - r.bottom + dy, r.right + dx, 2160 - r.top + dy))
            .collect();
        let bounds = Rect::new(dx, dy, 0, 2160 + dy);
        let m = MonitorRects { bounds, work: Rect { top: dy + 87, ..bounds } };
        let bar = detect(&m, &region, |_| false).unwrap();
        assert_eq!(bar.monitor.work, bounds);
        assert_eq!(bar.islands[1], Rect::new(1629 + dx, dy, 2211 + dx, dy + 87));
        // The monitor next to it has no islands of its own.
        assert_eq!(detect(&monitor(87), &region, |_| false), None);
    }

    #[test]
    fn a_strip_of_somebody_else_stays_a_wall() {
        assert_eq!(detect(&monitor(87), &[], |_| false), None, "no islands");
        assert_eq!(detect(&monitor(72), &islands_4k(), |top| !top), None, "the Windows taskbar is there");
        assert_eq!(detect(&monitor(160), &islands_4k(), |_| false), None, "another program reserves more");
    }

    #[test]
    fn without_a_reserved_strip_windows_stop_at_the_islands_themselves() {
        let bar = detect(&monitor(0), &islands_4k(), |_| false).unwrap();
        assert_eq!(bar.islands[1], Rect::new(1629, 2079, 2211, 2160));
    }

    #[test]
    fn what_is_open_or_hidden_is_no_island() {
        // A menu right above the middle island, touching it, and a panel elsewhere.
        let mut region = islands_4k();
        region.push(Rect::new(1500, 1500, 2300, 2079));
        region.push(Rect::new(2500, 1400, 3000, 2060));
        let bar = detect(&monitor(0), &region, |_| false).unwrap();
        assert_eq!(bar.islands.len(), 3);
        assert_eq!(bar.islands[1].top, 2079);

        // Hidden: only the thread along the edge that calls it back.
        let thread = Rect::new(0, 2157, 3840, 2160);
        assert_eq!(detect(&monitor(0), &[thread], |_| false), None);
        // One island came out by itself: it isn't as wide as the thread it stands on.
        let alone = [Rect::new(1629, 2079, 2211, 2157), thread];
        let bar = detect(&monitor(0), &alone, |_| false).unwrap();
        assert_eq!(bar.islands, [Rect::new(1629, 2079, 2211, 2160)]);
    }
}
