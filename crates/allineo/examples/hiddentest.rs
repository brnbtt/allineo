//! End-to-end test on a desktop of its own that is never shown: the real agent and hook DLL, a
//! stand-in for an island bar, and windows dragged by sending them the messages a drag consists of.
//! Nothing on the visible desktop moves, and the mouse and keyboard aren't used.
//!
//!     $env:ALLINEO_ID = "allineo-preview"; cargo build --release -p allineo --bins --examples
//!     .\target\release\examples\hiddentest.exe
//!
//! Only runs as a preview build, which leaves an installed allineo and its settings alone.

use std::cell::RefCell;
use std::process::{Child, Command};
use std::ptr::{null, null_mut};
use std::thread::sleep;
use std::time::Duration;

use allineo_core::{ID, PREVIEW};
use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::{
    CombineRgn, CreateRectRgn, CreateRoundRectRgn, GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
    MonitorFromWindow, RGN_OR, SetWindowRgn,
};
use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE};
use windows_sys::Win32::System::Diagnostics::Debug::{
    SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SEM_NOOPENFILEERRORBOX, SetErrorMode,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, CreateDesktopW, GetThreadDesktop, GetUserObjectInformationW, UOI_NAME,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, GetCurrentThreadId, GetExitCodeProcess, INFINITE, PROCESS_INFORMATION, STARTF_USESTDHANDLES,
    STARTUPINFOW, WaitForSingleObject,
};
use windows_sys::Win32::UI::Accessibility::NotifyWinEvent;
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, DPI_AWARENESS_CONTEXT_UNAWARE, SetProcessDpiAwarenessContext,
    SetThreadDpiAwarenessContext,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const DESKTOP: &str = "allineo-hiddentest";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn main() {
    if !PREVIEW {
        eprintln!("Build with ALLINEO_ID=allineo-preview: this must never reach an installed allineo.");
        std::process::exit(2);
    }
    // Whatever goes wrong, no message from Windows about it. The processes started here inherit it.
    unsafe { SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX) };
    if std::env::args().nth(1).as_deref() == Some("run") {
        run();
    } else {
        std::process::exit(launch());
    }
}

/// Starts this exe again on a desktop nobody sees, from beside the agent's exe: a preview only
/// touches windows of programs in its own folder.
fn launch() -> i32 {
    let me = std::env::current_exe().unwrap();
    let copy = me.parent().unwrap().parent().unwrap().join("hiddentest-run.exe");
    std::fs::copy(&me, &copy).unwrap();
    let mut code = 1;
    unsafe {
        const GENERIC_ALL: u32 = 0x1000_0000;
        let desktop = CreateDesktopW(wide(DESKTOP).as_ptr(), null(), null(), 0, GENERIC_ALL, null());
        assert!(!desktop.is_null(), "couldn't create a desktop");
        let mut name = wide(DESKTOP);
        let mut line = wide(&format!("\"{}\" run", copy.display()));
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = size_of::<STARTUPINFOW>() as u32;
        si.lpDesktop = name.as_mut_ptr();
        si.dwFlags = STARTF_USESTDHANDLES;
        si.hStdOutput = GetStdHandle(STD_OUTPUT_HANDLE);
        si.hStdError = GetStdHandle(STD_ERROR_HANDLE);
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        if CreateProcessW(null(), line.as_mut_ptr(), null(), null(), 1, 0, null(), null(), &si, &mut pi) != 0 {
            WaitForSingleObject(pi.hProcess, INFINITE);
            GetExitCodeProcess(pi.hProcess, &mut code);
            CloseHandle(pi.hThread);
            CloseHandle(pi.hProcess);
        }
        CloseDesktop(desktop);
    }
    let _ = std::fs::remove_file(copy);
    code as i32
}

// -------------------------------------------------------------------------------------------------

struct Agent(Child);

impl Agent {
    fn start() -> Self {
        let exe = std::env::current_exe().unwrap().with_file_name("allineo.exe");
        let child = Command::new(exe).arg("agent").spawn().expect("allineo.exe isn't built");
        for _ in 0..100 {
            if !agent_window().is_null() {
                break;
            }
            sleep(Duration::from_millis(50));
        }
        assert!(!agent_window().is_null(), "the agent didn't start");
        sleep(Duration::from_millis(200));
        Agent(child)
    }

    fn quit(&mut self) {
        unsafe { PostMessageW(agent_window(), WM_APP + 11, 0, 0) };
        let _ = self.0.wait();
    }

    fn kill(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        self.kill();
    }
}

fn agent_window() -> HWND {
    unsafe { FindWindowW(wide(&format!("{ID}.agent")).as_ptr(), null()) }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

struct Win(HWND);

impl Drop for Win {
    fn drop(&mut self) {
        unsafe { DestroyWindow(self.0) };
    }
}

fn create(class: &str, style: u32, ex: u32, parent: HWND, r: [i32; 4]) -> Win {
    let class = wide(class);
    unsafe {
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.lpfnWndProc = Some(proc);
        wc.hInstance = GetModuleHandleW(null());
        wc.lpszClassName = class.as_ptr();
        RegisterClassW(&wc);
        let [x, y, w, h] = r;
        let instance = wc.hInstance;
        let hwnd = CreateWindowExW(ex, class.as_ptr(), null(), style, x, y, w, h, parent, null_mut(), instance, null());
        assert!(!hwnd.is_null());
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        pump(60);
        Win(hwnd)
    }
}

/// A window whose visible frame is `f` (left, top, right, bottom).
fn window(f: [i32; 4]) -> Win {
    styled(f, WS_OVERLAPPEDWINDOW, 0)
}

fn styled(f: [i32; 4], style: u32, ex: u32) -> Win {
    let w = create("allineoHiddenTest", style, ex, null_mut(), [f[0], f[1], f[2] - f[0], f[3] - f[1]]);
    place(&w, f);
    w
}

fn place(w: &Win, f: [i32; 4]) {
    let (o, v) = (outer(w.0), frame(w.0));
    let r = [f[0] - (v[0] - o[0]), f[1] - (v[1] - o[1]), f[2] + (o[2] - v[2]), f[3] + (o[3] - v[3])];
    let flags = SWP_NOACTIVATE | SWP_NOZORDER;
    unsafe { SetWindowPos(w.0, null_mut(), r[0], r[1], r[2] - r[0], r[3] - r[1], flags) };
    pump(30);
    assert_eq!(frame(w.0), f, "test window in place");
}

fn list(r: RECT) -> [i32; 4] {
    [r.left, r.top, r.right, r.bottom]
}

fn outer(hwnd: HWND) -> [i32; 4] {
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    unsafe { GetWindowRect(hwnd, &mut r) };
    list(r)
}

fn frame(hwnd: HWND) -> [i32; 4] {
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    let attr = DWMWA_EXTENDED_FRAME_BOUNDS as u32;
    unsafe { DwmGetWindowAttribute(hwnd, attr, (&raw mut r).cast(), size_of::<RECT>() as u32) };
    list(r)
}

fn pump(ms: u64) {
    let until = std::time::Instant::now() + Duration::from_millis(ms);
    loop {
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                DispatchMessageW(&msg);
            }
        }
        if std::time::Instant::now() >= until {
            break;
        }
        sleep(Duration::from_millis(1));
    }
}

/// One drag, the way Windows does it: every proposal is where the pointer has the window, whatever
/// became of the last one.
struct Drag {
    hwnd: HWND,
    /// 0 to move, or a `WMSZ_*`.
    how: u32,
    at: [i32; 4],
    /// Pixels per 10 ms or a little more.
    step: i32,
}

const CREEP: i32 = 1;
const PUSH: i32 = 10;

impl Drag {
    fn start(w: &Win, how: u32) -> Self {
        unsafe {
            SendMessageW(w.0, WM_ENTERSIZEMOVE, 0, 0);
            NotifyWinEvent(EVENT_SYSTEM_MOVESIZESTART, w.0, OBJID_WINDOW, CHILDID_SELF as i32);
        }
        pump(150);
        Drag { hwnd: w.0, how, at: outer(w.0), step: CREEP }
    }

    /// Moves the pointer by that much; returns the frame of the window then.
    fn by(&mut self, dx: i32, dy: i32) -> [i32; 4] {
        let (mut x, mut y) = (0, 0);
        while (x, y) != (dx, dy) {
            let (sx, sy) = ((dx - x).clamp(-self.step, self.step), (dy - y).clamp(-self.step, self.step));
            (x, y) = (x + sx, y + sy);
            let (l, t, r, b) = match self.how {
                0 => (1, 1, 1, 1),
                1 => (1, 0, 0, 0),
                2 => (0, 0, 1, 0),
                3 => (0, 1, 0, 0),
                4 => (1, 1, 0, 0),
                5 => (0, 1, 1, 0),
                6 => (0, 0, 0, 1),
                7 => (1, 0, 0, 1),
                _ => (0, 0, 1, 1),
            };
            self.at = [self.at[0] + sx * l, self.at[1] + sy * t, self.at[2] + sx * r, self.at[3] + sy * b];
            self.propose();
            pump(10);
        }
        frame(self.hwnd)
    }

    fn propose(&self) {
        let [left, top, right, bottom] = self.at;
        let mut r = RECT { left, top, right, bottom };
        let msg = if self.how == 0 { WM_MOVING } else { WM_SIZING };
        let flags = SWP_NOACTIVATE | SWP_NOZORDER;
        unsafe {
            SendMessageW(self.hwnd, msg, self.how as usize, &raw mut r as LPARAM);
            SetWindowPos(self.hwnd, null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, flags);
        }
    }
}

impl Drop for Drag {
    fn drop(&mut self) {
        unsafe {
            SendMessageW(self.hwnd, WM_EXITSIZEMOVE, 0, 0);
            NotifyWinEvent(EVENT_SYSTEM_MOVESIZEEND, self.hwnd, OBJID_WINDOW, CHILDID_SELF as i32);
        }
        pump(60);
    }
}

// -------------------------------------------------------------------------------------------------

thread_local! {
    static FAILED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn check<T: PartialEq + std::fmt::Debug>(what: &str, got: T, want: T) {
    let ok = got == want;
    println!(
        "{} {what}{}",
        if ok { "ok  " } else { "FAIL" },
        if ok { String::new() } else { format!(": {got:?}, not {want:?}") }
    );
    if !ok {
        FAILED.with_borrow_mut(|f| f.push(what.into()));
    }
}

/// The input window of an island bar along the bottom: islands `(left, right)`, `thick` from the
/// screen edge up, and optionally a panel that is open somewhere.
fn set_islands(bar: &Win, screen: [i32; 4], thick: i32, islands: &[(i32, i32)], panel: Option<[i32; 4]>) {
    let top = panel.map_or(screen[3] - thick, |p| p[1].min(screen[3] - thick));
    let flags = SWP_NOACTIVATE | SWP_NOZORDER;
    unsafe {
        SetWindowPos(bar.0, null_mut(), screen[0], top, screen[2] - screen[0], screen[3] - top, flags);
        let all = CreateRectRgn(0, 0, 0, 0);
        let add = |l: i32, t: i32, r: i32, b: i32, round: i32| {
            let one = CreateRoundRectRgn(l - screen[0], t - top, r - screen[0] + 1, b - top + 1, round, round);
            CombineRgn(all, all, one, RGN_OR);
        };
        for &(l, r) in islands {
            add(l, screen[3] - thick, r, screen[3] - thick / 7, thick);
            add(l, screen[3] - thick * 4 / 7, r, screen[3], 0);
        }
        if let Some([l, t, r, b]) = panel {
            add(l, t, r, b, 20);
        }
        SetWindowRgn(bar.0, all, 0);
    }
    pump(20);
}

fn run() {
    unsafe {
        let mut name = [0u16; 64];
        let desktop = GetThreadDesktop(GetCurrentThreadId());
        GetUserObjectInformationW(desktop, UOI_NAME, name.as_mut_ptr().cast(), 128, null_mut());
        assert!(String::from_utf16_lossy(&name).starts_with(DESKTOP), "not on the hidden desktop");
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let mut mi: MONITORINFO = unsafe { std::mem::zeroed() };
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    unsafe { GetMonitorInfoW(MonitorFromWindow(null_mut(), MONITOR_DEFAULTTOPRIMARY), &mut mi) };
    let (screen, work) = (list(mi.rcMonitor), list(mi.rcWork));
    let strip = screen[3] - work[3];
    println!("screen {screen:?}, {strip} px reserved at the bottom");

    let mut agent = Agent::start();
    neighbours(screen);
    without_a_bar(screen, work);
    if strip > 0 {
        islands(screen, work, strip * 81 / 87);
    } else {
        println!("skipped: islands in a reserved strip (nothing is reserved right now)");
    }
    taskbar(screen, work, strip);
    maximised(screen, work);
    hidden_edges(screen);
    many_windows(screen, &agent);
    std::thread::spawn(scaled).join().unwrap();
    agent = agent_comes_and_goes(agent, screen);
    drop(agent);

    let failed = FAILED.with_borrow(|f| f.len());
    println!("{}", if failed == 0 { "PASS".into() } else { format!("{failed} FAILED") });
    std::process::exit((failed != 0) as i32);
}

fn neighbours(s: [i32; 4]) {
    let (x, y) = (s[0] + 600, s[1] + 500);
    // A window in the middle of four others, 60 px from each: resized by every edge and corner.
    let ring = [
        window([x - 400, y - 60, x - 60, y + 460]),
        window([x + 660, y - 60, x + 1000, y + 460]),
        window([x - 60, y - 400, x + 660, y - 60]),
        window([x - 60, y + 460, x + 660, y + 800]),
    ];
    let mid = [x, y, x + 600, y + 400];
    let w = window(mid);
    for (how, name) in [
        (1, "left"),
        (2, "right"),
        (3, "top"),
        (4, "top left"),
        (5, "top right"),
        (6, "bottom"),
        (7, "bottom left"),
        (8, "bottom right"),
    ] {
        place(&w, mid);
        let l = matches!(how, 1 | 4 | 7);
        let r = matches!(how, 2 | 5 | 8);
        let t = matches!(how, 3..=5);
        let b = how >= 6;
        let sign = |neg: bool, pos: bool| {
            if neg {
                -80
            } else if pos {
                80
            } else {
                0
            }
        };
        let got = Drag::start(&w, how).by(sign(l, r), sign(t, b));
        let to = |on: bool, by: i32| if on { by } else { 0 };
        let want = [mid[0] - to(l, 60), mid[1] - to(t, 60), mid[2] + to(r, 60), mid[3] + to(b, 60)];
        check(&format!("resized by its {name}, stops at the neighbour"), got, want);
    }

    place(&w, mid);
    check("moved slowly, stops at the neighbour", Drag::start(&w, 0).by(100, 0)[2], x + 660);
    check("grabbed again while touching it, stays", Drag::start(&w, 0).by(40, 0)[2], x + 660);
    let mut d = Drag::start(&w, 0);
    d.step = PUSH;
    check("pushed at an ordinary speed, gets through", d.by(100, 0)[2], x + 760);
    drop(d);
    place(&w, mid);
    let mut d = Drag::start(&w, 0);
    d.step = 60;
    check("flung, passes without stopping", d.by(300, 0)[2], x + 900);
    drop(d);

    place(&w, mid);
    let mut d = Drag::start(&w, 0);
    d.by(100, 0);
    let [_, right, _, _] = ring;
    drop(right);
    pump(250);
    check("the neighbour closes during the drag: free", d.by(1, 0)[2], x + 701);
    drop(d);

    // Other kinds of windows to stop at, and to drag.
    for (name, style, ex) in [
        ("fixed size", WS_CAPTION | WS_SYSMENU, 0),
        ("always on top", WS_OVERLAPPEDWINDOW, WS_EX_TOPMOST),
        ("no title bar", WS_POPUP | WS_THICKFRAME, 0),
    ] {
        let other = styled([x + 660, y - 60, x + 1000, y + 460], style, ex);
        place(&w, mid);
        check(&format!("stops at a window: {name}"), Drag::start(&w, 0).by(100, 0)[2], x + 660);
        place(&w, mid);
        place(&other, [x + 700, y, x + 1000, y + 400]);
        check(&format!("dragged itself: {name}"), Drag::start(&other, 0).by(-130, 0)[0], x + 600);
    }
}

fn without_a_bar(s: [i32; 4], work: [i32; 4]) {
    let w = window([s[0] + 1400, work[3] - 500, s[0] + 1700, work[3] - 100]);
    check("no islands: the reserved strip is a wall", Drag::start(&w, 0).by(0, 150)[3], work[3]);
}

fn islands(s: [i32; 4], work: [i32; 4], thick: i32) {
    let ex = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST;
    let bar = create("SmoothShell", WS_POPUP, ex, null_mut(), [0, 0, 1, 1]);
    let all = [(s[0], s[0] + 1277), (s[0] + 1629, s[0] + 2211), (s[2] - 376, s[2])];
    set_islands(&bar, s, thick, &all, None);
    let gap = [s[0] + 1300, work[3] - 480, s[0] + 1600, work[3] - 80];
    let above = [s[0] + 1500, work[3] - 480, s[0] + 1800, work[3] - 80];

    let w = window(gap);
    let mut d = Drag::start(&w, 0);
    check("over the gap: down to the bottom of the screen", d.by(0, 80 + (s[3] - work[3]) + 30)[3], s[3]);
    drop(d);
    let mut d = Drag::start(&w, 0);
    check("in the gap: stops at the island on the right", d.by(60, 0)[2], all[1].0);
    drop(d);
    check("in the gap: stops at the island on the left", Drag::start(&w, 0).by(-90, 0)[0], all[0].1);

    place(&w, above);
    check("over an island: stops level with maximised windows", Drag::start(&w, 0).by(0, 130)[3], work[3]);
    place(&w, gap);
    check("resized into the gap", Drag::start(&w, 6).by(0, 80 + (s[3] - work[3]) + 30)[3], s[3]);
    place(&w, above);
    check("resized onto an island", Drag::start(&w, 6).by(0, 130)[3], work[3]);

    // The island under a held window goes away.
    place(&w, above);
    let mut d = Drag::start(&w, 0);
    check("held on an island", d.by(0, 100)[3], work[3]);
    set_islands(&bar, s, thick, &[all[0], all[2]], None);
    pump(250);
    check("the bar changes during the drag: free", d.by(0, 1)[3], work[3] + 21);
    drop(d);

    // Something large is open: the bar's input window reaches over everything, its region doesn't.
    set_islands(&bar, s, thick, &all, Some([s[2] - 700, s[1] + 10, s[2] - 100, s[1] + 600]));
    let other = window([s[0] + 1500, s[1] + 700, s[0] + 1900, s[1] + 1100]);
    place(&w, [s[0] + 1100, s[1] + 700, s[0] + 1400, s[1] + 1100]);
    check("other windows still count while a panel is open", Drag::start(&w, 0).by(130, 0)[2], s[0] + 1500);
    drop(other);
}

/// The taskbar of Windows, alone and with islands drawn over it.
fn taskbar(s: [i32; 4], work: [i32; 4], strip: i32) {
    if strip == 0 {
        println!("skipped: the taskbar (nothing is reserved right now)");
        return;
    }
    let ex = WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
    let _taskbar = create("Shell_TrayWnd", WS_POPUP, ex, null_mut(), [s[0], work[3], s[2] - s[0], strip]);
    let at = [s[0] + 1300, work[3] - 480, s[0] + 1600, work[3] - 80];
    let w = window(at);
    check("Windows taskbar: a wall all along", Drag::start(&w, 0).by(0, 130)[3], work[3]);
    place(&w, at);
    check("Windows taskbar: resizing stops there too", Drag::start(&w, 6).by(0, 130)[3], work[3]);
    let bar = create("SmoothShell", WS_POPUP, ex | WS_EX_NOACTIVATE, null_mut(), [0, 0, 1, 1]);
    set_islands(&bar, s, strip * 81 / 87, &[(s[0], s[0] + 1277), (s[0] + 1629, s[0] + 2211)], None);
    place(&w, at);
    check("Windows taskbar with islands over it: still a wall", Drag::start(&w, 0).by(0, 130)[3], work[3]);
}

fn raise(w: &Win) {
    unsafe { SetWindowPos(w.0, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
    pump(30);
}

fn hidden_edges(s: [i32; 4]) {
    let (x, y) = (s[0] + 1200, s[1] + 300);
    let below = window([x, y, x + 800, y + 1200]);
    // Two windows that only together hide the left side of `below`, from its top down to 800.
    let upper = window([x - 40, y - 100, x + 300, y + 400]);
    let lower = window([x - 60, y + 400, x + 300, y + 800]);
    let w = window([x - 500, y + 275, x - 100, y + 525]);

    // Pushed through the two in front, then slowly on over the hidden side.
    let over = |w: &Win| {
        place(w, [x - 420, y + 275, x - 20, y + 525]);
        Drag::start(w, 0).by(60, 0)[2]
    };
    check("a side hidden by two windows together doesn't stop", over(&w), x + 40);
    place(&w, [x - 500, y + 900, x - 100, y + 1150]);
    check("the part of it that shows does", Drag::start(&w, 0).by(160, 0)[2], x);

    // The windows in front change while a window is on its way.
    place(&w, [x - 440, y + 275, x - 40, y + 525]);
    let mut d = Drag::start(&w, 0);
    d.by(10, 0);
    place(&upper, [x + 1000, y - 100, x + 1340, y + 400]);
    pump(250);
    check("a window in front moves away during the drag: its edge counts again", d.by(60, 0)[2], x);
    place(&upper, [x - 40, y - 100, x + 300, y + 400]);
    pump(250);
    check("and comes back: free", d.by(1, 0)[2], x + 31);
    drop(d);
    place(&w, [x - 430, y + 275, x - 30, y + 525]);
    let mut d = Drag::start(&w, 0);
    d.by(10, 0);
    raise(&below);
    raise(&w);
    pump(250);
    check("the window behind comes to the front during the drag: it counts", d.by(60, 0)[2], x);
    drop(d);
    drop((upper, lower));
    place(&w, [x - 440, y + 275, x - 40, y + 525]);
    let mut d = Drag::start(&w, 0);
    d.by(10, 0);
    let opened = window([x - 25, y - 100, x + 300, y + 800]);
    pump(250);
    d.by(10, 0);
    check("a window opens in front during the drag: stops at that one", d.by(20, 0)[2], x - 25);
    drop(d);
    drop(opened);

    // What a program puts over its own window doesn't hide that window's edges.
    let glow = create(
        "allineoHiddenGlow",
        WS_POPUP,
        WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        below.0,
        [x - 10, y - 10, 820, 1220],
    );
    place(&w, [x - 440, y + 275, x - 40, y + 525]);
    check("a glow around a window doesn't hide it", Drag::start(&w, 0).by(80, 0)[2], x);
    drop(glow);
}

/// How long a program waits for the hook, and what the agent costs, with lots of windows open.
fn many_windows(s: [i32; 4], agent: &Agent) {
    use std::os::windows::io::AsRawHandle;
    let cpu_ms = || {
        let mut t = [0u64; 4];
        let [a, b, c, d] = &mut t;
        let (h, p) = (agent.0.as_raw_handle(), |v: &mut u64| (v as *mut u64).cast());
        unsafe { windows_sys::Win32::System::Threading::GetProcessTimes(h, p(a), p(b), p(c), p(d)) };
        (t[2] + t[3]) as f64 / 10_000.0
    };
    let mut others = Vec::new();
    for n in [0, 50, 200] {
        while others.len() < n {
            let i = others.len() as i32;
            let (x, y) = (s[0] + 700 + (i % 20) * 60, s[1] + 40 + (i / 20) * 90 + i % 7);
            others.push(styled([x, y, x + 700, y + 500], WS_OVERLAPPEDWINDOW, 0));
        }
        let w = window([s[0] + 100, s[1] + 300, s[0] + 500, s[1] + 700]);
        let mut d = Drag::start(&w, 0);
        d.by(1, 0);
        let (cpu, start) = (cpu_ms(), std::time::Instant::now());
        let mut waits = Vec::new();
        let mut i = 0;
        while start.elapsed() < Duration::from_secs(3) {
            i += 1;
            // Something changes all the time: the worst case, everything is looked at and sent again.
            if let Some(o) = others.first() {
                let y = s[1] + 40 + i % 50;
                let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
                unsafe { SetWindowPos(o.0, null_mut(), s[0] + 700, y, 0, 0, flags) };
            }
            let mut r = RECT { left: d.at[0] + i, top: d.at[1], right: d.at[2] + i, bottom: d.at[3] };
            let t = std::time::Instant::now();
            unsafe { SendMessageW(w.0, WM_MOVING, 0, &raw mut r as LPARAM) };
            waits.push(t.elapsed().as_secs_f64() * 1e6);
            pump(4);
        }
        let share = (cpu_ms() - cpu) / start.elapsed().as_secs_f64() / 10.0;
        drop(d);
        waits.sort_by(f64::total_cmp);
        let at = |q: f64| waits[((waits.len() - 1) as f64 * q) as usize];
        println!(
            "     {n} windows: hook per mouse move {:.0} us, 99% under {:.0} us, worst {:.0} us; agent {share:.1}% of one core",
            at(0.5),
            at(0.99),
            at(1.0)
        );
        check(&format!("smooth with {n} other windows"), at(0.99) < 2000.0, true);
    }
}

fn maximised(s: [i32; 4], work: [i32; 4]) {
    let w = window([s[0] + 500, s[1] + 300, s[0] + 1100, s[1] + 700]);
    unsafe { ShowWindow(w.0, SW_MAXIMIZE) };
    pump(100);
    let mut d = Drag::start(&w, 0);
    unsafe { ShowWindow(w.0, SW_SHOWNOACTIVATE) };
    pump(100);
    d.at = outer(w.0);
    d.by(0, -290);
    check("dragged out of maximised, flush with the top", d.by(0, -60)[1], work[1]);
}

/// An app that knows nothing about scaling. Its messages are in its own pixels.
fn scaled() {
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_UNAWARE) };
    let other = create("allineoHiddenTest", WS_OVERLAPPEDWINDOW, 0, null_mut(), [900, 300, 301, 301]);
    let w = create("allineoHiddenTest", WS_OVERLAPPEDWINDOW, 0, null_mut(), [500, 330, 301, 201]);
    let mut d = Drag::start(&w, 0);
    let mut sizes = Vec::new();
    for _ in 0..130 {
        d.by(1, 0);
        let o = outer(w.0);
        sizes.push((o[2] - o[0], o[3] - o[1]));
    }
    sizes.dedup();
    let gap = frame(w.0)[2] - frame(other.0)[0];
    drop(d);
    let failed_before = FAILED.with_borrow(|f| f.len());
    check("scaled app: stops at the neighbour, to the pixel or two", gap.abs() <= 2, true);
    check("scaled app: keeps its size all the way", sizes, vec![(301, 201)]);
    if FAILED.with_borrow(|f| f.len()) != failed_before {
        println!("scaled app failed (gap {gap})");
        std::process::exit(1);
    }
}

fn agent_comes_and_goes(mut agent: Agent, s: [i32; 4]) -> Agent {
    let (x, y) = (s[0] + 600, s[1] + 500);
    let _other = window([x + 700, y, x + 1100, y + 400]);
    let mid = [x, y, x + 600, y + 400];
    let w = window(mid);

    let mut d = Drag::start(&w, 0);
    check("held before allineo quits", d.by(140, 0)[2], x + 700);
    agent.quit();
    check("allineo quits during the drag: free", d.by(1, 0)[2], x + 741);
    drop(d);
    place(&w, mid);
    check("without allineo nothing is held", Drag::start(&w, 0).by(140, 0)[2], x + 740);

    let mut agent = Agent::start();
    place(&w, mid);
    let mut d = Drag::start(&w, 0);
    check("allineo is back: held again", d.by(140, 0)[2], x + 700);
    agent.kill();
    check("allineo crashes during the drag: nothing breaks", d.by(5, 0)[2], x + 700);
    drop(d);
    place(&w, mid);
    check("after the crash nothing is held", Drag::start(&w, 0).by(140, 0)[2], x + 740);

    let agent = Agent::start();
    place(&w, mid);
    let d = Drag::start(&w, 0);
    drop(w); // its app closes the window during the drag
    pump(250);
    std::mem::forget(d);
    let w = window(mid);
    check("a window closed during its drag, the next one works", Drag::start(&w, 0).by(140, 0)[2], x + 700);
    agent
}
