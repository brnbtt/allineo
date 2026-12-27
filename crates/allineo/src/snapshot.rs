//! Captures everything the hook needs for one drag: the target's frame
//! insets, what can be seen of the edges of the other windows and the monitor layout.

use std::collections::HashSet;
use std::ptr::null_mut;

use allineo_core::shared::{MAX_EDGES, MonitorRects, Snapshot};
use allineo_core::visible::{Seen, visible_edges};
use allineo_core::{Config, Insets, Rect};
use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GWL_EXSTYLE, GWL_STYLE, GetClassNameW, GetLayeredWindowAttributes, GetWindow,
    GetWindowLongPtrW, GetWindowRect, IsIconic, IsWindowVisible, IsZoomed, LWA_ALPHA, WS_CAPTION, WS_EX_APPWINDOW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_THICKFRAME,
};
use windows_sys::core::BOOL;

use crate::islands;
use crate::win::{from_win, rect_zero};

const MIN_SIZE: i32 = 40;
const IGNORED_CLASSES: &[&str] = &["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"];

/// The windows a drag knows about.
pub type Known = HashSet<usize>;

/// The snapshot for a drag that starts now, and which windows were on screen then.
pub fn capture(target: HWND, drag: u32, config: &Config) -> (Snapshot, Known) {
    let mut s = Snapshot::empty();
    s.target_hwnd = target as u64;
    s.drag = drag;
    surroundings(&mut s, target, config);
    let mut wr = rect_zero();
    // SAFETY: out-pointer to a RECT.
    unsafe { GetWindowRect(target, &mut wr) };
    let outer = from_win(wr);
    s.insets = Insets::between(outer, frame_bounds(target).unwrap_or(outer));
    let windows = look(target, None);
    push_edges(&mut s, &windows);
    (s, windows.iter().map(|w| w.id).collect())
}

/// The same drag a moment later: windows that opened, closed, moved or changed places, islands and
/// displays that changed.
pub fn refresh(before: &Snapshot, known: &Known, config: &Config) -> Snapshot {
    let target = before.target_hwnd as HWND;
    let mut s = Snapshot::empty();
    s.target_hwnd = before.target_hwnd;
    s.drag = before.drag;
    s.insets = before.insets;
    surroundings(&mut s, target, config);
    push_edges(&mut s, &look(target, Some(known)));
    s
}

fn push_edges(s: &mut Snapshot, windows: &[Seen]) {
    for e in visible_edges(windows) {
        if !s.push_edge(e) {
            break;
        }
    }
}

/// The windows on screen, the topmost first.
///
/// With `known`, of those that weren't there before only the windows of apps count. What else
/// appears during a drag is mostly Windows' own (snap layouts, the preview of where a window will
/// go), and may cover the whole screen without hiding anything.
fn look(target: HWND, known: Option<&Known>) -> Vec<Seen> {
    let mut ctx = WindowCtx { target, known, windows: Vec::with_capacity(96) };
    // SAFETY: the callback gets the WindowCtx it expects.
    unsafe { EnumWindows(Some(window_cb), &raw mut ctx as LPARAM) };
    ctx.windows
}
/// Monitors, islands, and the settings for the display the window is on.
fn surroundings(s: &mut Snapshot, target: HWND, config: &Config) {
    let mut monitors: Vec<MonitorRects> = Vec::new();
    // SAFETY: plain Win32 queries; the callback gets the Vec it expects.
    unsafe {
        let monitor = MonitorFromWindow(target, MONITOR_DEFAULTTONEAREST);
        let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
        GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        s.config = config.scaled(dpi_x);
        EnumDisplayMonitors(null_mut(), std::ptr::null(), Some(monitor_cb), &raw mut monitors as LPARAM);
    }
    let bars = islands::regions();
    for m in monitors {
        islands::push_monitor(s, m, &bars);
    }
}

/// Visible, not minimised, and not on another virtual desktop.
fn on_screen(hwnd: HWND) -> bool {
    // SAFETY: read-only queries; a window that is gone isn't visible.
    unsafe { IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 && !cloaked(hwnd) }
}

/// Visible frame (without the invisible resize borders) in physical pixels.
fn frame_bounds(hwnd: HWND) -> Option<Rect> {
    let mut r = rect_zero();
    // SAFETY: out-pointer to a RECT of the size we pass.
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            (&mut r as *mut RECT).cast(),
            size_of::<RECT>() as u32,
        )
    };
    (hr >= 0).then(|| from_win(r)).filter(|r| !r.is_empty())
}

struct WindowCtx<'a> {
    target: HWND,
    known: Option<&'a Known>,
    windows: Vec<Seen>,
}

unsafe extern "system" fn window_cb(hwnd: HWND, data: LPARAM) -> BOOL {
    // SAFETY: `data` is the &mut WindowCtx passed to EnumWindows.
    let ctx = unsafe { &mut *(data as *mut WindowCtx) };
    if hwnd == ctx.target || !on_screen(hwnd) {
        return 1;
    }
    // SAFETY: read-only queries on a window handle.
    let (style, ex) =
        unsafe { (GetWindowLongPtrW(hwnd, GWL_STYLE) as u32, GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32) };
    let framed = style & WS_CAPTION == WS_CAPTION || style & WS_THICKFRAME != 0;
    let app = framed && is_app(hwnd, ex);
    if !app && ctx.known.is_some_and(|k| !k.contains(&(hwnd as usize))) {
        return 1;
    }
    // Glows, buttons over a title bar and the like belong to the window that owns them.
    let part_of = if framed { null_mut() } else { unsafe { GetWindow(hwnd, GW_OWNER) } };
    if part_of == ctx.target {
        return 1;
    }
    let bounds = frame_bounds(hwnd);
    // A maximised window hides what's behind it, but isn't something to snap to.
    let frame = bounds.filter(|f| app && f.width() >= MIN_SIZE && f.height() >= MIN_SIZE);
    let frame = frame.filter(|_| unsafe { IsZoomed(hwnd) } == 0);
    let covers = covers(hwnd, ex, framed, bounds);
    if frame.is_some() || !covers.is_empty() {
        ctx.windows.push(Seen { id: hwnd as usize, frame, covers, part_of: part_of as usize });
    }
    (ctx.windows.len() < MAX_EDGES) as BOOL
}
fn cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: out-pointer to a u32, as the attribute expects.
    unsafe {
        DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED as u32, (&mut cloaked as *mut u32).cast(), size_of::<u32>() as u32)
    };
    cloaked != 0
}

/// The area a visible window hides. Click-through overlays (FPS counters, recording frames) and
/// layered windows (often fully or partly transparent, like screen dimmers) hide nothing, except
/// the ordinary window of an app that is merely set to be opaque. A window with a region of its
/// own, like the input window of an island bar, hides nothing outside it.
fn covers(hwnd: HWND, ex: u32, framed: bool, bounds: Option<Rect>) -> Vec<Rect> {
    if ex & WS_EX_TRANSPARENT != 0 || ex & WS_EX_LAYERED != 0 && !(framed && opaque(hwnd)) {
        return Vec::new();
    }
    if let Some(parts) = islands::region(hwnd) {
        return parts;
    }
    let bounds = bounds.or_else(|| {
        let mut r = rect_zero();
        // SAFETY: out-pointer to a RECT.
        (unsafe { GetWindowRect(hwnd, &mut r) } != 0).then(|| from_win(r)).filter(|r| !r.is_empty())
    });
    bounds.into_iter().collect()
}

/// Whether a layered window lets nothing through.
fn opaque(hwnd: HWND) -> bool {
    let (mut key, mut alpha, mut flags) = (0u32, 0u8, 0u32);
    // SAFETY: out-pointers to locals. Fails for windows that are transparent pixel by pixel.
    let ok = unsafe { GetLayeredWindowAttributes(hwnd, &mut key, &mut alpha, &mut flags) } != 0;
    ok && flags == LWA_ALPHA && alpha == 255
}

/// Whether a window with a frame is one people know as a window: not a tool, an overlay, or part
/// of the desktop.
fn is_app(hwnd: HWND, ex: u32) -> bool {
    if ex & WS_EX_TOOLWINDOW != 0 && ex & WS_EX_APPWINDOW == 0 {
        return false;
    }
    if ex & (WS_EX_TRANSPARENT | WS_EX_NOACTIVATE) != 0 {
        return false;
    }
    let mut class = [0u16; 64];
    // SAFETY: a buffer of the length we pass.
    let n = unsafe { GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32) }.max(0) as usize;
    let class = String::from_utf16_lossy(&class[..n]);
    !IGNORED_CLASSES.contains(&class.as_str())
}
unsafe extern "system" fn monitor_cb(monitor: HMONITOR, _hdc: HDC, _clip: *mut RECT, data: LPARAM) -> BOOL {
    // SAFETY: `data` is the &mut Vec passed to EnumDisplayMonitors.
    let monitors = unsafe { &mut *(data as *mut Vec<MonitorRects>) };
    // SAFETY: zeroed MONITORINFO with cbSize set is a valid input.
    let mut mi: MONITORINFO = unsafe { std::mem::zeroed() };
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    if unsafe { GetMonitorInfoW(monitor, &mut mi) } != 0 {
        monitors.push(MonitorRects { bounds: from_win(mi.rcMonitor), work: from_win(mi.rcWork) });
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only looks at the windows that are open.
    #[test]
    #[ignore = "measures the desktop it runs on"]
    fn cost_on_this_desktop() {
        let config = Config::DEFAULT;
        let nobody = 1 as HWND;
        let time = |f: &mut dyn FnMut()| {
            let mut t: Vec<f64> = (0..200)
                .map(|_| {
                    let start = std::time::Instant::now();
                    f();
                    start.elapsed().as_secs_f64() * 1e3
                })
                .collect();
            t.sort_by(f64::total_cmp);
            (t[100], t[197])
        };
        let (s, known) = capture(nobody, 1, &config);
        println!("{} windows on screen, {} visible edges", known.len(), s.edge_count);
        println!("capture: {:.2?} ms (half, 99%)", time(&mut || drop(capture(nobody, 1, &config))));
        println!("refresh: {:.2?} ms (half, 99%)", time(&mut || _ = refresh(&s, &known, &config)));
    }
}
