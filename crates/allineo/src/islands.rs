//! Finds the islands of a bar like levigo and the area each one covers. What to make of them is
//! decided in [`allineo_core::bar`].

use std::ptr::{null, null_mut};

use allineo_core::Rect;
use allineo_core::bar::{self, PROBE};
use allineo_core::shared::{MonitorRects, Snapshot};
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    CreateRectRgn, DeleteObject, GetRegionData, GetWindowRgn, RDH_RECTANGLES, RGNDATA, RGNDATAHEADER,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetWindowRect, IsWindowVisible};

use crate::win::{from_win, rect_zero, wide};

/// levigo, before and after its rename. Per screen it has one window that only shows things, over
/// the whole screen, and one that takes the clicks, whose region is the exact shape of the islands.
const BARS: &[&str] = &["LevigoShell", "SmoothShell"];
const TASKBARS: &[&str] = &["Shell_TrayWnd", "Shell_SecondaryTrayWnd"];

/// Adds a monitor to the snapshot. A strip reserved for islands is replaced by the islands.
pub fn push_monitor(s: &mut Snapshot, monitor: MonitorRects, region: &[Rect]) {
    match bar::detect(&monitor, region, |top| taskbar_at(&monitor.bounds, top)) {
        Some(found) => {
            s.push_monitor(found.monitor);
            for island in found.islands {
                s.push_island(island);
            }
        }
        None => {
            s.push_monitor(monitor);
        }
    }
}

/// Where the bars on all screens take clicks, in screen pixels.
pub fn regions() -> Vec<Rect> {
    visible(BARS).into_iter().filter_map(region).flatten().collect()
}

/// The region of a window as disjoint rectangles in screen pixels; `None` without one.
pub fn region(hwnd: HWND) -> Option<Vec<Rect>> {
    // SAFETY: plain GDI and window queries; the region is ours and deleted here, and the buffer is
    // as large as GetRegionData asked for and aligned for its header.
    unsafe {
        let rgn = CreateRectRgn(0, 0, 0, 0);
        let mut rects = None;
        let mut wr = rect_zero();
        if GetWindowRgn(hwnd, rgn) != 0 && GetWindowRect(hwnd, &mut wr) != 0 {
            let size = GetRegionData(rgn, 0, null_mut());
            let mut buf = vec![0u32; (size as usize).div_ceil(4)];
            let data = buf.as_mut_ptr().cast::<RGNDATA>();
            if size as usize >= size_of::<RGNDATAHEADER>() && GetRegionData(rgn, size, data) != 0 {
                let head = (*data).rdh;
                if head.iType == RDH_RECTANGLES {
                    let first = (&raw const (*data).Buffer).cast::<RECT>();
                    rects = Some(
                        std::slice::from_raw_parts(first, head.nCount as usize)
                            .iter()
                            .map(|r| Rect::new(r.left + wr.left, r.top + wr.top, r.right + wr.left, r.bottom + wr.top))
                            .collect(),
                    );
                }
            }
        }
        DeleteObject(rgn);
        rects
    }
}

/// Whether Explorer's taskbar is in view at that edge of a monitor (one that hides itself leaves a
/// thread of a few pixels).
fn taskbar_at(bounds: &Rect, top: bool) -> bool {
    let y = if top { bounds.top + PROBE } else { bounds.bottom - PROBE };
    visible(TASKBARS).into_iter().any(|hwnd| {
        let mut r = rect_zero();
        // SAFETY: out-pointer to a RECT.
        let ok = unsafe { GetWindowRect(hwnd, &mut r) } != 0;
        ok && from_win(r).left < bounds.right && r.right > bounds.left && r.top <= y && y < r.bottom
    })
}

fn visible(classes: &[&str]) -> Vec<HWND> {
    let mut found = Vec::new();
    for class in classes {
        let class = wide(class);
        let mut last: HWND = null_mut();
        loop {
            // SAFETY: NUL-terminated class name. If `last` is gone by now the search just ends.
            last = unsafe { FindWindowExW(null_mut(), last, class.as_ptr(), null()) };
            if last.is_null() {
                break;
            }
            if unsafe { IsWindowVisible(last) } != 0 {
                found.push(last);
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only looks at it. Run with levigo as the taskbar and compare with what's on screen.
    #[test]
    #[ignore = "needs an island bar on the main screen"]
    fn finds_the_bar_that_is_running() {
        use windows_sys::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromWindow,
        };
        use windows_sys::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext};
        let mut s = Snapshot::empty();
        unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = size_of::<MONITORINFO>() as u32;
            GetMonitorInfoW(MonitorFromWindow(null_mut(), MONITOR_DEFAULTTOPRIMARY), &mut mi);
            push_monitor(
                &mut s,
                MonitorRects { bounds: from_win(mi.rcMonitor), work: from_win(mi.rcWork) },
                &regions(),
            );
        }
        println!("{:?}\n{:?}", s.monitors(), s.islands());
        assert!(!s.islands().is_empty());
    }
}
