//! The dark right-click menu every one of our apps uses. This file stands on its own: copy it as it is.
//!
//! It needs `windows-sys` with `Win32_Foundation`, `Win32_Graphics_Gdi`, `Win32_System_LibraryLoader`,
//! `Win32_UI_Accessibility`, `Win32_UI_HiDpi`, `Win32_UI_Input_KeyboardAndMouse` and
//! `Win32_UI_WindowsAndMessaging`.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Instant;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, SysAllocString, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, ANTIALIASED_QUALITY, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
    CreateDIBSection, CreateFontW, DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, GetMonitorInfoW,
    GetTextExtentPoint32W, GetTextMetricsW, HDC, HGDIOBJ, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    SelectObject, SetBkMode, SetTextColor, TEXTMETRICW, TRANSPARENT, TextOutW,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Accessibility::{LresultFromObject, NotifyWinEvent};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI, SetThreadDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME,
    VK_LBUTTON, VK_RBUTTON, VK_RETURN, VK_SPACE, VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EVENT_OBJECT_FOCUS, EVENT_SYSTEM_MENUPOPUPEND,
    EVENT_SYSTEM_MENUPOPUPSTART, GetCursorPos, GetForegroundWindow, GetMessageW, IDC_ARROW, KillTimer, LoadCursorW,
    MSG, OBJID_CLIENT, PostMessageW, PostQuitMessage, RegisterClassW, SPI_GETCLIENTAREAANIMATION, SW_SHOW,
    SetForegroundWindow, SetTimer, ShowWindow, SystemParametersInfoW, TranslateMessage, ULW_ALPHA, UpdateLayeredWindow,
    WA_INACTIVE, WM_ACTIVATE, WM_APP, WM_CHAR, WM_CLOSE, WM_DESTROY, WM_DISPLAYCHANGE, WM_GETOBJECT, WM_KEYDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};
use windows_sys::core::GUID;

/// Put this between two rows for a line.
pub const LINE: &str = "";

// Greys.
const FILL: f32 = 19.0;
const BORDER: f32 = 35.0;
const HIGHLIGHT: f32 = 31.0;
const TEXT: f32 = 238.0;

// Sizes at 100%.
const MIN_WIDTH: f32 = 180.0;
const PADDING: f32 = 4.0;
const ROW: f32 = 32.0;
const INSET: f32 = 12.0;
const LINE_GAP: f32 = 4.0;
const CORNER: f32 = 8.0;
const HIGHLIGHT_CORNER: f32 = 5.0;
const FONT: f32 = 14.0;

const FADE_MS: f32 = 140.0;

/// Shows a menu at a point on the screen and returns right away. `then` gets the place of the chosen row in
/// `rows` (lines count too), on the menu's own thread; it isn't called when nothing is chosen.
pub fn open(at: (i32, i32), rows: &'static [&'static str], then: impl FnOnce(usize) + Send + 'static) {
    std::thread::spawn(move || run(at, rows, Box::new(then)));
}

/// Lets a menu that's still there fade out. For just before the program ends, which would cut it off.
pub fn finish() {
    let started = Instant::now();
    loop {
        let hwnd = SHOWN.load(Relaxed);
        if hwnd == 0 || started.elapsed().as_millis() > 300 {
            return;
        }
        // SAFETY: a plain message; nothing happens if it's gone or already closing.
        unsafe { PostMessageW(hwnd as HWND, WM_CLOSE, 0, 0) };
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

// ---------------------------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------------------------

/// Where everything is, in pixels.
pub struct Layout {
    pub width: i32,
    pub height: i32,
    /// Top and bottom of each row, or of each line itself.
    pub rows: Vec<(i32, i32)>,
    /// Of the border and the lines.
    pub thin: i32,
    padding: i32,
    inset: i32,
}

pub fn layout(rows: &[&str], widest_text: f32, scale: f32) -> Layout {
    let px = |v: f32| (v * scale).round() as i32;
    let thin = (scale.floor() as i32).max(1);
    let (padding, inset) = (px(PADDING), px(INSET));
    let mut y = thin + padding;
    let mut places = Vec::new();
    for row in rows {
        let (before, height) = if *row == LINE { (px(LINE_GAP), thin) } else { (0, px(ROW)) };
        places.push((y + before, y + before + height));
        y += 2 * before + height;
    }
    let around = 2 * (thin + padding + inset);
    let width = px(MIN_WIDTH).max(widest_text.ceil() as i32 + around);
    Layout { width, height: y + padding + thin, rows: places, thin, padding, inset }
}

impl Layout {
    fn row_at(&self, x: i32, y: i32, rows: &[&str]) -> Option<usize> {
        let inside = x >= 0 && x < self.width;
        self.rows.iter().zip(rows).position(|(r, text)| inside && *text != LINE && y >= r.0 && y < r.1)
    }
}

/// A drawing surface in memory.
struct Canvas {
    dc: HDC,
    bitmap: HGDIOBJ,
    old: HGDIOBJ,
    width: i32,
    height: i32,
    bits: *mut u32,
}

impl Canvas {
    fn new(width: i32, height: i32) -> Self {
        // SAFETY: documented calls; the bitmap is kept until the canvas goes away.
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            let mut info: BITMAPINFO = zeroed();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                ..zeroed()
            };
            let mut bits = null_mut();
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            let old = SelectObject(dc, bitmap);
            Self { dc, bitmap, old, width, height, bits: bits.cast() }
        }
    }

    fn pixels(&mut self) -> &mut [u32] {
        if self.bits.is_null() {
            return &mut [];
        }
        // SAFETY: a 32-bit bitmap of this size, borrowed for as long as the canvas is.
        unsafe {
            GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, (self.width * self.height) as usize)
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        // SAFETY: made in `new` and used by nobody else.
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

/// How finely letters are drawn before they're scaled down, so they keep their exact size and shape.
const FINE: i32 = 4;

struct Text {
    font: HGDIOBJ,
    dc: HDC,
    /// Above and below the baseline, in fine pixels.
    metrics: (i32, i32),
}

impl Text {
    fn new(scale: f32) -> Self {
        // SAFETY: documented calls; both are deleted in `drop`.
        unsafe {
            let name: Vec<u16> = "Segoe UI\0".encode_utf16().collect();
            let height = -(FONT * scale * FINE as f32).round() as i32;
            let quality = ANTIALIASED_QUALITY as u32;
            let font = CreateFontW(height, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, quality, 0, name.as_ptr());
            let dc = CreateCompatibleDC(null_mut());
            SelectObject(dc, font);
            let mut m: TEXTMETRICW = zeroed();
            GetTextMetricsW(dc, &mut m);
            Self { font, dc, metrics: (m.tmAscent, m.tmDescent) }
        }
    }

    fn width(&self, text: &str) -> f32 {
        let text: Vec<u16> = text.encode_utf16().collect();
        let mut size = SIZE { cx: 0, cy: 0 };
        // SAFETY: valid text and out-pointer.
        unsafe { GetTextExtentPoint32W(self.dc, text.as_ptr(), text.len() as i32, &mut size) };
        size.cx as f32 / FINE as f32
    }

    /// How much of every pixel the letters cover, for a strip as high as the row.
    fn draw(&self, text: &str, height: i32) -> (i32, Vec<f32>) {
        let (up, down) = self.metrics;
        // On a whole pixel, so every row looks the same.
        let baseline = (((height * FINE - up - down) / 2 + up) as f32 / FINE as f32).round() as i32;
        let width = self.width(text).ceil() as i32 + 2;
        let mut fine = Canvas::new(width * FINE, height * FINE);
        let text: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: drawing into our own canvas.
        unsafe {
            let old = SelectObject(fine.dc, self.font);
            SetBkMode(fine.dc, TRANSPARENT as i32);
            SetTextColor(fine.dc, 0x00FF_FFFF);
            TextOutW(fine.dc, 0, baseline * FINE - up, text.as_ptr(), text.len() as i32);
            SelectObject(fine.dc, old);
        }
        let mut cover = vec![0.0; (width * height) as usize];
        let step = 1.0 / (255 * FINE * FINE) as f32;
        for (i, p) in fine.pixels().iter().enumerate() {
            let (x, y) = (i as i32 % (width * FINE) / FINE, i as i32 / (width * FINE) / FINE);
            cover[(y * width + x) as usize] += (p & 0xFF) as f32 * step;
        }
        (width, cover)
    }
}

impl Drop for Text {
    fn drop(&mut self) {
        // SAFETY: made in `new`.
        unsafe {
            DeleteDC(self.dc);
            DeleteObject(self.font);
        }
    }
}

/// How much of the pixel at `x`, `y` a rounded box covers. `r` is left, top, right, bottom.
fn cover(x: i32, y: i32, r: [i32; 4], corner: f32) -> f32 {
    let from_middle = |v: i32, a: i32, b: i32| (v as f32 + 0.5 - (a + b) as f32 / 2.0).abs() - (b - a) as f32 / 2.0;
    let (dx, dy) = (from_middle(x, r[0], r[2]) + corner, from_middle(y, r[1], r[3]) + corner);
    let outside = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - corner;
    (0.5 - outside).clamp(0.0, 1.0)
}

/// The finished picture: its layout and its pixels as premultiplied ARGB.
pub fn draw(rows: &[&str], scale: f32, hot: Option<usize>) -> (Layout, Vec<u32>) {
    let text = Text::new(scale);
    let at = layout(rows, rows.iter().map(|r| text.width(r)).fold(0.0, f32::max), scale);
    let (w, h, t) = (at.width, at.height, at.thin);
    let mut grey = vec![0.0f32; (w * h) as usize];
    let mix = |to: &mut f32, grey: f32, amount: f32| *to += (grey - *to) * amount;

    for (i, g) in grey.iter_mut().enumerate() {
        let (x, y) = (i as i32 % w, i as i32 / w);
        *g = BORDER;
        mix(g, FILL, cover(x, y, [t, t, w - t, h - t], CORNER * scale - t as f32));
        if let Some((top, bottom)) = hot.and_then(|i| at.rows.get(i)) {
            let side = t + at.padding;
            mix(g, HIGHLIGHT, cover(x, y, [side, *top, w - side, *bottom], HIGHLIGHT_CORNER * scale));
        }
    }
    let left = t + at.padding + at.inset;
    for (row, &(top, bottom)) in rows.iter().zip(&at.rows) {
        if *row == LINE {
            for y in top..bottom {
                grey[(y * w + left) as usize..(y * w + w - left) as usize].fill(BORDER);
            }
            continue;
        }
        let (width, letters) = text.draw(row, bottom - top);
        for (i, amount) in letters.iter().enumerate() {
            let (x, y) = (left + i as i32 % width, top + i as i32 / width);
            if x < w {
                mix(&mut grey[(y * w + x) as usize], TEXT, *amount);
            }
        }
    }
    let pixels = grey.iter().enumerate().map(|(i, g)| {
        let alpha = cover(i as i32 % w, i as i32 / w, [0, 0, w, h], CORNER * scale);
        let v = (g * alpha).round() as u32;
        ((alpha * 255.0).round() as u32) << 24 | v << 16 | v << 8 | v
    });
    let pixels = pixels.collect();
    (at, pixels)
}

// ---------------------------------------------------------------------------------------------
// Placing and moving through it
// ---------------------------------------------------------------------------------------------

/// Beside the pointer, on whichever side there's room, and always inside `area` (left, top, right, bottom).
fn place(at: (i32, i32), size: (i32, i32), area: [i32; 4]) -> (i32, i32) {
    let along = |at: i32, size: i32, from: i32, to: i32| {
        let before = if at + size > to { at - size } else { at };
        before.min(to - size).max(from)
    };
    (along(at.0, size.0, area[0], area[2]), along(at.1, size.1, area[1], area[3]))
}

/// The next row down (`by` 1) or up (-1), around the ends and over the lines.
fn step(rows: &[&str], hot: Option<usize>, by: isize) -> Option<usize> {
    let n = rows.len() as isize;
    let from = hot.map_or(if by > 0 { -1 } else { n }, |i| i as isize);
    (1..=n).map(|k| (from + by * k).rem_euclid(n) as usize).find(|&i| rows[i] != LINE)
}

/// The next row that starts with `letter`, and whether it's the only one.
fn by_letter(rows: &[&str], hot: Option<usize>, letter: char) -> Option<(usize, bool)> {
    let starts = |i: &usize| rows[*i].chars().next().is_some_and(|c| c.to_lowercase().eq(letter.to_lowercase()));
    let found: Vec<usize> = (0..rows.len()).filter(starts).collect();
    let next = found.iter().find(|&&i| hot.is_none_or(|h| i > h)).or(found.first())?;
    Some((*next, found.len() == 1))
}

// ---------------------------------------------------------------------------------------------
// The window
// ---------------------------------------------------------------------------------------------

const FADE_TIMER: usize = 1;
const LOOK_TIMER: usize = 2;
/// Choose the row in wParam (from a screen reader).
const WM_CHOOSE: u32 = WM_APP + 1;

/// The menu on screen, so a new one replaces it.
static SHOWN: AtomicUsize = AtomicUsize::new(0);

struct Menu {
    hwnd: HWND,
    rows: &'static [&'static str],
    scale: f32,
    at: POINT,
    layout: Layout,
    canvas: Canvas,
    hot: Option<usize>,
    /// From 0 to 1.
    shown: f32,
    closing: bool,
    faded: Instant,
    fades: bool,
    /// Whether Windows gave us the keyboard.
    active: bool,
    leave_asked: bool,
    then: Option<Then>,
}

thread_local! {
    static MENU: RefCell<Option<Menu>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Menu) -> R) -> Option<R> {
    MENU.with(|m| m.try_borrow_mut().ok()?.as_mut().map(f))
}

/// What to do with the row that was chosen.
type Then = Box<dyn FnOnce(usize) + Send>;

fn run(at: (i32, i32), rows: &'static [&'static str], then: Then) {
    // SAFETY: a window of this thread, with the usual message loop; every pointer outlives its call.
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(null(), COINIT_APARTMENTTHREADED);

        let monitor = MonitorFromPoint(POINT { x: at.0, y: at.1 }, MONITOR_DEFAULTTONEAREST);
        let (mut dpi, mut dpi_y) = (96, 96);
        GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
        let mut info: MONITORINFO = zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(monitor, &mut info);
        let RECT { left, top, right, bottom } = info.rcWork;

        // Opened with the keyboard if the pointer is somewhere else.
        let mut pointer = POINT { x: at.0, y: at.1 };
        GetCursorPos(&mut pointer);
        let near = (pointer.x - at.0).abs().max((pointer.y - at.1).abs()) < dpi as i32 / 4;
        let hot = if near { None } else { step(rows, None, 1) };

        let scale = dpi as f32 / 96.0;
        let (layout, _) = draw(rows, scale, None);
        let (x, y) = place(at, (layout.width, layout.height), [left, top, right, bottom]);

        let class: Vec<u16> = "dark.menu\0".encode_utf16().collect();
        let instance = GetModuleHandleW(null());
        let mut wc: WNDCLASSW = zeroed();
        wc.lpfnWndProc = Some(wnd_proc);
        wc.hInstance = instance;
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        wc.lpszClassName = class.as_ptr();
        RegisterClassW(&wc);
        let (w, h) = (layout.width, layout.height);
        let style = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
        let hwnd = CreateWindowExW(
            style,
            class.as_ptr(),
            null(),
            WS_POPUP,
            x,
            y,
            w,
            h,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if hwnd.is_null() {
            return;
        }
        let earlier = SHOWN.swap(hwnd as usize, Relaxed);
        if earlier != 0 {
            PostMessageW(earlier as HWND, WM_CLOSE, 0, 0);
        }

        let mut fades = 1i32;
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut fades).cast(), 0);
        let mut menu = Menu {
            hwnd,
            rows,
            scale,
            at: POINT { x, y },
            canvas: Canvas::new(w, h),
            layout,
            hot,
            shown: if fades != 0 { 0.0 } else { 1.0 },
            closing: false,
            faded: Instant::now(),
            fades: fades != 0,
            active: false,
            leave_asked: false,
            then: Some(then),
        };
        menu.paint();
        MENU.with(|m| *m.borrow_mut() = Some(menu));

        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        SetFocus(hwnd);
        NotifyWinEvent(EVENT_SYSTEM_MENUPOPUPSTART, hwnd, OBJID_CLIENT, 0);
        if let Some(i) = hot {
            NotifyWinEvent(EVENT_OBJECT_FOCUS, hwnd, OBJID_CLIENT, i as i32 + 1);
        }
        SetTimer(hwnd, FADE_TIMER, 10, None);
        SetTimer(hwnd, LOOK_TIMER, 60, None);
        // Forgets the click that opened it.
        pressed();

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        MENU.with(|m| m.borrow_mut().take());
        let _ = SHOWN.compare_exchange(hwnd as usize, 0, Relaxed, Relaxed);
        CoUninitialize();
    }
}

impl Menu {
    fn paint(&mut self) {
        let (_, pixels) = draw(self.rows, self.scale, self.hot);
        if self.canvas.pixels().len() == pixels.len() {
            self.canvas.pixels().copy_from_slice(&pixels);
        }
        self.show();
    }

    fn show(&self) {
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: (self.shown * 255.0).round() as u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let size = SIZE { cx: self.canvas.width, cy: self.canvas.height };
        let from = POINT { x: 0, y: 0 };
        // SAFETY: our own window and canvas.
        unsafe {
            UpdateLayeredWindow(self.hwnd, null_mut(), &self.at, &size, self.canvas.dc, &from, 0, &blend, ULW_ALPHA)
        };
    }

    fn point_at(&mut self, hot: Option<usize>) {
        if self.hot == hot || self.closing {
            return;
        }
        self.hot = hot;
        self.paint();
        if let Some(i) = hot {
            // SAFETY: tells screen readers about our own window.
            unsafe { NotifyWinEvent(EVENT_OBJECT_FOCUS, self.hwnd, OBJID_CLIENT, i as i32 + 1) };
        }
    }

    fn close(&mut self) {
        if self.closing {
            return;
        }
        self.closing = true;
        self.faded = Instant::now();
        // SAFETY: our own window.
        unsafe {
            NotifyWinEvent(EVENT_SYSTEM_MENUPOPUPEND, self.hwnd, OBJID_CLIENT, 0);
            SetTimer(self.hwnd, FADE_TIMER, 10, None);
        }
    }

    /// Closes, and hands out what to do with the choice (after letting go of the menu itself).
    fn choose(&mut self, row: Option<usize>) -> Option<(Then, usize)> {
        let row = row.filter(|&i| !self.closing && self.rows.get(i).is_some_and(|r| *r != LINE))?;
        self.close();
        Some((self.then.take()?, row))
    }

    /// Whether it's gone.
    fn fade(&mut self) -> bool {
        let ms = self.faded.elapsed().as_secs_f32() * 1000.0;
        self.faded = Instant::now();
        let by = if self.fades { ms / FADE_MS } else { 1.0 };
        let to = if self.closing { 0.0 } else { 1.0 };
        self.shown = if self.closing { self.shown - by } else { self.shown + by }.clamp(0.0, 1.0);
        self.show();
        if self.shown == to {
            // SAFETY: our own timer.
            unsafe { KillTimer(self.hwnd, FADE_TIMER) };
        }
        self.closing && self.shown == 0.0
    }

    /// Without the keyboard Windows doesn't tell us about clicks elsewhere, so look for them.
    fn look(&mut self) {
        // SAFETY: plain queries.
        unsafe {
            if GetForegroundWindow() == self.hwnd {
                self.active = true;
                return;
            }
            let pressed = pressed();
            let mut p = POINT { x: 0, y: 0 };
            GetCursorPos(&mut p);
            let (x, y) = (p.x - self.at.x, p.y - self.at.y);
            let inside = x >= 0 && y >= 0 && x < self.layout.width && y < self.layout.height;
            if self.active || pressed && !inside {
                self.close();
            }
        }
    }
}

/// Whether a mouse button or Escape is down, or was since the last time this was asked.
fn pressed() -> bool {
    // SAFETY: plain queries. All of them are asked, so none is left over for the next time.
    let keys = [VK_LBUTTON, VK_RBUTTON, VK_ESCAPE].map(|k| unsafe { GetAsyncKeyState(k as i32) });
    keys.iter().any(|&k| k != 0)
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let (x, y) = (lparam as i16 as i32, (lparam >> 16) as i16 as i32);
    let mut chosen = None;
    match msg {
        WM_MOUSEMOVE => {
            with(|m| {
                m.point_at(m.layout.row_at(x, y, m.rows));
                if !m.leave_asked {
                    m.leave_asked = true;
                    let size = size_of::<TRACKMOUSEEVENT>() as u32;
                    let mut ask = TRACKMOUSEEVENT { cbSize: size, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                    // SAFETY: a filled-in struct about our own window.
                    unsafe { TrackMouseEvent(&mut ask) };
                }
            });
        }
        WM_MOUSELEAVE => {
            with(|m| {
                m.leave_asked = false;
                m.point_at(None);
            });
        }
        WM_LBUTTONUP | WM_RBUTTONUP => chosen = with(|m| m.choose(m.layout.row_at(x, y, m.rows))).flatten(),
        WM_CHOOSE => chosen = with(|m| m.choose(Some(wparam))).flatten(),
        WM_KEYDOWN => {
            chosen = with(|m| {
                match wparam as u16 {
                    VK_DOWN | VK_TAB => m.point_at(step(m.rows, m.hot, 1)),
                    VK_UP => m.point_at(step(m.rows, m.hot, -1)),
                    VK_HOME => m.point_at(step(m.rows, None, 1)),
                    VK_END => m.point_at(step(m.rows, None, -1)),
                    VK_RETURN | VK_SPACE => return m.choose(m.hot),
                    VK_ESCAPE => m.close(),
                    _ => {}
                }
                None
            })
            .flatten()
        }
        WM_CHAR => {
            let letter = char::from_u32(wparam as u32).filter(|c| c.is_alphanumeric());
            chosen = with(|m| {
                let (row, only) = by_letter(m.rows, m.hot, letter?)?;
                m.point_at(Some(row));
                m.choose(only.then_some(row))
            })
            .flatten();
        }
        WM_TIMER if wparam == FADE_TIMER => {
            if with(Menu::fade) == Some(true) {
                // SAFETY: our own window, on its own thread.
                unsafe { DestroyWindow(hwnd) };
            }
        }
        WM_TIMER => {
            with(Menu::look);
        }
        // Also comes when Windows keeps the keyboard with another app, so it doesn't mean we have it.
        WM_ACTIVATE if wparam as u32 & 0xFFFF != WA_INACTIVE => {}
        WM_ACTIVATE | WM_CLOSE | WM_SYSKEYDOWN | WM_DISPLAYCHANGE => {
            with(Menu::close);
        }
        WM_GETOBJECT if lparam as i32 == OBJID_CLIENT => {
            let Some(it) = with(|m| Accessible::new(m)) else { return 0 };
            // SAFETY: hands the object to Windows, which holds on to it for as long as it's needed.
            return unsafe {
                let result = LresultFromObject(&IID_IACCESSIBLE, wparam, it.cast_mut().cast());
                release(it);
                result
            };
        }
        // SAFETY: ends this thread's message loop.
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        // SAFETY: default handling.
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
    if let Some((then, row)) = chosen {
        then(row);
    }
    0
}

// ---------------------------------------------------------------------------------------------
// For screen readers: a small, hand-written IAccessible
// ---------------------------------------------------------------------------------------------

const WM_MOUSELEAVE: u32 = 0x02A3;
const COINIT_APARTMENTTHREADED: u32 = 2;

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *const c_void, how: u32) -> i32;
    fn CoUninitialize();
}

const IID_IUNKNOWN: GUID = GUID::from_u128(0x00000000_0000_0000_C000_000000000046);
const IID_IDISPATCH: GUID = GUID::from_u128(0x00020400_0000_0000_C000_000000000046);
const IID_IACCESSIBLE: GUID = GUID::from_u128(0x618736E0_3C3D_11CF_810C_00AA00389B71);

const S_OK: i32 = 0;
const S_FALSE: i32 = 1;
const E_NOTIMPL: i32 = 0x8000_4001_u32 as i32;
const E_NOINTERFACE: i32 = 0x8000_4002_u32 as i32;
const E_INVALIDARG: i32 = 0x8007_0057_u32 as i32;

const NUMBER: u16 = 3;
const MENU_POPUP: i32 = 11;
const MENU_ITEM: i32 = 12;
const SEPARATOR: i32 = 21;
const FOCUSED: i32 = 0x4;
const FOCUSABLE: i32 = 0x10_0000;

/// A COM VARIANT that is empty or holds a number.
#[repr(C)]
#[derive(Clone, Copy)]
struct Variant {
    kind: u16,
    reserved: [u16; 3],
    value: i64,
    more: usize,
}

impl Variant {
    fn number(value: i32) -> Self {
        Self { kind: NUMBER, reserved: [0; 3], value: value as i64, more: 0 }
    }

    fn nothing() -> Self {
        Self { kind: 0, reserved: [0; 3], value: 0, more: 0 }
    }
}

type This = *const Accessible;
type Ask<T> = unsafe extern "system" fn(This, Variant, *mut T) -> i32;
/// For what we don't answer. On 64-bit Windows a function may ignore arguments it was given.
type Missing = unsafe extern "system" fn(This) -> i32;

/// The functions of IUnknown, IDispatch and IAccessible, in Windows' order.
#[repr(C)]
struct Table {
    query: unsafe extern "system" fn(This, *const GUID, *mut *const c_void) -> i32,
    add_ref: unsafe extern "system" fn(This) -> u32,
    release: unsafe extern "system" fn(This) -> u32,
    dispatch: [Missing; 4],
    parent: Missing,
    child_count: unsafe extern "system" fn(This, *mut i32) -> i32,
    child: Ask<*const c_void>,
    name: Ask<*const u16>,
    value: Missing,
    description: Missing,
    role: Ask<Variant>,
    state: Ask<Variant>,
    help: Missing,
    help_topic: Missing,
    shortcut: Missing,
    focus: unsafe extern "system" fn(This, *mut Variant) -> i32,
    selection: Missing,
    default_action: Ask<*const u16>,
    select: unsafe extern "system" fn(This, i32, Variant) -> i32,
    location: unsafe extern "system" fn(This, *mut i32, *mut i32, *mut i32, *mut i32, Variant) -> i32,
    navigate: Missing,
    hit_test: unsafe extern "system" fn(This, i32, i32, *mut Variant) -> i32,
    act: unsafe extern "system" fn(This, Variant) -> i32,
    set: [Missing; 2],
}

static TABLE: Table = Table {
    query,
    add_ref,
    release,
    dispatch: [missing; 4],
    parent: missing,
    child_count,
    child,
    name,
    value: missing,
    description: missing,
    role,
    state,
    help: missing,
    help_topic: missing,
    shortcut: missing,
    focus,
    selection: missing,
    default_action,
    select,
    location,
    navigate: missing,
    hit_test,
    act,
    set: [missing; 2],
};

/// What a screen reader asks its questions to. Windows only calls it on the menu's own thread.
#[repr(C)]
struct Accessible {
    table: *const Table,
    count: Cell<u32>,
    hwnd: HWND,
    rows: &'static [&'static str],
}

impl Accessible {
    fn new(menu: &Menu) -> This {
        Box::into_raw(Box::new(Self { table: &TABLE, count: Cell::new(1), hwnd: menu.hwnd, rows: menu.rows }))
    }

    /// Child 0 is the menu itself (None); the rows count from 1.
    fn row(&self, child: Variant) -> Result<Option<usize>, i32> {
        match child.value as i32 {
            0 if child.kind == NUMBER => Ok(None),
            i if child.kind == NUMBER && i > 0 && i as usize <= self.rows.len() => Ok(Some(i as usize - 1)),
            _ => Err(E_INVALIDARG),
        }
    }
}

// SAFETY for all of these: `this` is alive while its count is above zero, and Windows passes valid places to
// write the answers to.

unsafe extern "system" fn query(this: This, id: *const GUID, out: *mut *const c_void) -> i32 {
    unsafe {
        let same = |a: &GUID| {
            let b = &*id;
            (a.data1, a.data2, a.data3, a.data4) == (b.data1, b.data2, b.data3, b.data4)
        };
        if [IID_IUNKNOWN, IID_IDISPATCH, IID_IACCESSIBLE].iter().any(same) {
            add_ref(this);
            *out = this.cast();
            return S_OK;
        }
        *out = null();
        E_NOINTERFACE
    }
}

unsafe extern "system" fn add_ref(this: This) -> u32 {
    let count = unsafe { &(*this).count };
    count.set(count.get() + 1);
    count.get()
}

unsafe extern "system" fn release(this: This) -> u32 {
    let count = unsafe { &(*this).count };
    let left = count.get() - 1;
    count.set(left);
    if left == 0 {
        drop(unsafe { Box::from_raw(this.cast_mut()) });
    }
    left
}

unsafe extern "system" fn missing(_: This) -> i32 {
    E_NOTIMPL
}

unsafe extern "system" fn child_count(this: This, out: *mut i32) -> i32 {
    unsafe {
        let rows = (*this).rows;
        *out = rows.len() as i32;
    }
    S_OK
}

/// The rows have no object of their own.
unsafe extern "system" fn child(_: This, _: Variant, out: *mut *const c_void) -> i32 {
    unsafe { *out = null() };
    S_FALSE
}

unsafe fn say(text: &str, out: *mut *const u16) -> i32 {
    let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
    unsafe { *out = SysAllocString(text.as_ptr()) };
    S_OK
}

unsafe extern "system" fn name(this: This, child: Variant, out: *mut *const u16) -> i32 {
    unsafe {
        *out = null();
        match (*this).row(child) {
            Ok(None) => say("menu", out),
            Ok(Some(i)) if (*this).rows[i] != LINE => say((*this).rows[i], out),
            Ok(_) => S_FALSE,
            Err(e) => e,
        }
    }
}

unsafe extern "system" fn role(this: This, child: Variant, out: *mut Variant) -> i32 {
    unsafe {
        let role = match (*this).row(child) {
            Ok(None) => MENU_POPUP,
            Ok(Some(i)) if (*this).rows[i] == LINE => SEPARATOR,
            Ok(_) => MENU_ITEM,
            Err(e) => return e,
        };
        *out = Variant::number(role);
        S_OK
    }
}

unsafe extern "system" fn state(this: This, child: Variant, out: *mut Variant) -> i32 {
    unsafe {
        let hot = with(|m| m.hot).flatten();
        let state = match (*this).row(child) {
            Ok(Some(i)) if (*this).rows[i] == LINE => 0,
            Ok(Some(i)) if hot == Some(i) => FOCUSABLE | FOCUSED,
            Ok(_) => FOCUSABLE,
            Err(e) => return e,
        };
        *out = Variant::number(state);
        S_OK
    }
}

unsafe extern "system" fn focus(_: This, out: *mut Variant) -> i32 {
    let hot = with(|m| m.hot).flatten();
    unsafe { *out = hot.map_or(Variant::nothing(), |i| Variant::number(i as i32 + 1)) };
    if hot.is_some() { S_OK } else { S_FALSE }
}

unsafe extern "system" fn default_action(this: This, child: Variant, out: *mut *const u16) -> i32 {
    unsafe {
        *out = null();
        match (*this).row(child) {
            Ok(Some(i)) if (*this).rows[i] != LINE => say("choose", out),
            Ok(_) => S_FALSE,
            Err(e) => e,
        }
    }
}

unsafe extern "system" fn select(this: This, _: i32, child: Variant) -> i32 {
    match unsafe { (*this).row(child) } {
        Ok(Some(i)) => {
            with(|m| m.point_at(Some(i).filter(|&i| m.rows[i] != LINE)));
            S_OK
        }
        Ok(None) => S_FALSE,
        Err(e) => e,
    }
}

unsafe extern "system" fn location(
    this: This,
    left: *mut i32,
    top: *mut i32,
    width: *mut i32,
    height: *mut i32,
    child: Variant,
) -> i32 {
    unsafe {
        let row = match (*this).row(child) {
            Ok(row) => row,
            Err(e) => return e,
        };
        let place = with(|m| {
            let (from, to) = row.map_or((0, m.layout.height), |i| m.layout.rows[i]);
            (m.at.x, m.at.y + from, m.layout.width, to - from)
        });
        (*left, *top, *width, *height) = place.unwrap_or_default();
        S_OK
    }
}

unsafe extern "system" fn hit_test(_: This, x: i32, y: i32, out: *mut Variant) -> i32 {
    let hit = with(|m| {
        let (x, y) = (x - m.at.x, y - m.at.y);
        let inside = x >= 0 && y >= 0 && x < m.layout.width && y < m.layout.height;
        inside.then(|| m.layout.row_at(x, y, m.rows).map_or(0, |i| i as i32 + 1))
    });
    let hit = hit.flatten();
    unsafe { *out = hit.map_or(Variant::nothing(), Variant::number) };
    if hit.is_some() { S_OK } else { S_FALSE }
}

unsafe extern "system" fn act(this: This, child: Variant) -> i32 {
    match unsafe { (*this).row(child) } {
        Ok(Some(i)) => {
            // SAFETY: a message to our own window, so the choice happens after this answer.
            unsafe { PostMessageW((*this).hwnd, WM_CHOOSE, i, 0) };
            S_OK
        }
        Ok(None) => S_FALSE,
        Err(e) => e,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROWS: &[&str] = &["settings", "pause", LINE, "quit"];

    #[test]
    fn every_measure_is_right_at_every_scale() {
        for scale in [1.0f32, 1.25, 1.5, 2.0] {
            let px = |v: f32| (v * scale).round() as i32;
            let (at, pixels) = draw(ROWS, scale, Some(1));
            let thin = scale as i32;
            assert_eq!(at.width, px(180.0));
            assert_eq!(at.height, 2 * (thin + px(4.0)) + 3 * px(32.0) + 2 * px(4.0) + thin);

            let grey = |x: i32, y: i32| pixels[(y * at.width + x) as usize] & 0xFF;
            let middle = at.width - px(20.0);
            assert_eq!((pixels[0] >> 24, grey(at.width / 2, 0)), (0, 35), "round corners and a border");
            assert_eq!(grey(at.width / 2, thin), 19);

            let (top, bottom) = at.rows[1];
            assert_eq!(bottom - top, px(32.0));
            assert_eq!([top - 1, top, bottom - 1, bottom].map(|y| grey(middle, y)), [19, 31, 31, 19]);
            let side = thin + px(4.0);
            let y = (top + bottom) / 2;
            assert_eq!([side - 1, side, at.width - side - 1, at.width - side].map(|x| grey(x, y)), [19, 31, 31, 19]);

            let (top, bottom) = at.rows[2];
            assert_eq!((bottom - top, top - at.rows[1].1, at.rows[3].0 - bottom), (thin, px(4.0), px(4.0)));
            let from = side + px(12.0);
            let ends = [from - 1, from, at.width - from - 1, at.width - from];
            assert_eq!(ends.map(|x| grey(x, top)), [19, 35, 35, 19]);

            // Letters start 12 px in, give or take their own side bearing.
            let first = (side..at.width).find(|&x| (at.rows[0].0..at.rows[0].1).any(|y| grey(x, y) > 60)).unwrap();
            assert!((from..=from + px(2.0)).contains(&first), "{first} instead of {from}");
        }
    }

    #[test]
    fn a_long_row_makes_the_menu_wider() {
        assert!(draw(&["a row with a lot more to say than usual"], 1.0, None).0.width > 200);
    }

    #[test]
    fn it_stays_on_the_screen_wherever_the_taskbar_is() {
        let size = (180, 114);
        let inside = |at, area: [i32; 4]| {
            let (x, y) = place(at, size, area);
            x >= area[0] && y >= area[1] && x + size.0 <= area[2] && y + size.1 <= area[3]
        };
        for (at, area) in [
            ((1900, 1070), [0, 0, 1920, 1040]),
            ((1900, 10), [0, 40, 1920, 1080]),
            ((10, 1000), [60, 0, 1920, 1080]),
            ((1910, 1000), [0, 0, 1860, 1080]),
            ((-30, 1070), [-1920, 0, 0, 1040]),
        ] {
            assert!(inside(at, area), "{at:?} in {area:?}");
        }
        assert_eq!(place((500, 500), size, [0, 0, 1920, 1040]), (500, 500));
        assert_eq!(place((500, 1000), size, [0, 0, 1920, 1040]), (500, 886), "above the pointer when it's low");
    }

    #[test]
    fn arrows_skip_the_line_and_letters_find_their_row() {
        assert_eq!(step(ROWS, None, 1), Some(0));
        assert_eq!(step(ROWS, Some(1), 1), Some(3));
        assert_eq!(step(ROWS, Some(3), 1), Some(0));
        assert_eq!(step(ROWS, Some(0), -1), Some(3));
        assert_eq!(by_letter(ROWS, None, 'Q'), Some((3, true)));
        assert_eq!(by_letter(&["one", "other"], Some(0), 'o'), Some((1, false)));
        assert_eq!(by_letter(ROWS, None, 'x'), None);
    }
}
