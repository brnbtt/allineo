//! The background magnet ("allineo agent"): watches for window drags and, while one is going on,
//! hooks the dragged window's thread so the hook DLL can adjust where Windows puts the window.

use std::cell::RefCell;
use std::ptr::null_mut;

use allineo_core::shared::Snapshot;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, LRESULT, WPARAM,
};
use windows_sys::Win32::System::SystemInformation::IMAGE_FILE_MACHINE_UNKNOWN;
use windows_sys::Win32::System::Threading::{
    CreateMutexW, IsWow64Process2, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CHILDID_SELF, DefWindowProcW, DestroyWindow, DispatchMessageW, EVENT_SYSTEM_MOVESIZEEND,
    EVENT_SYSTEM_MOVESIZESTART, GWL_STYLE, GetMessageW, GetWindowLongPtrW, GetWindowThreadProcessId, HHOOK, IsWindow,
    KillTimer, MSG, OBJID_WINDOW, PostQuitMessage, SetTimer, TranslateMessage, UnhookWindowsHookEx,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_TIMER, WS_CHILD,
};

use crate::config::Config;
use crate::hooklib::HookLib;
use crate::paths::ID;
use crate::sharedmem::SharedMemory;
use crate::win::{Signal, WM_AGENT_QUIT, WM_AGENT_RELOAD, tell_settings, wide};
use crate::{snapshot, tray};

/// Debug builds append a trace to %TEMP%\allineo\agent.log; compiled out of release builds.
macro_rules! log {
    ($($arg:tt)*) => {
        if cfg!(debug_assertions) {
            use std::io::Write;
            let dir = crate::paths::hook_dir();
            let _ = std::fs::create_dir_all(&dir);
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("agent.log")) {
                let _ = writeln!(f, "{}", format_args!($($arg)*));
            }
        }
    };
}
pub(crate) use log;

struct Agent {
    cfg: Config,
    shared: SharedMemory,
    hook: HookLib,
    hwnd: HWND,
    tray_shown: bool,
    active: Option<ActiveDrag>,
    drags: u32,
}

struct ActiveDrag {
    hwnd: HWND,
    hook: HHOOK,
    snap: Box<Snapshot>,
    /// The windows there were when it started.
    known: snapshot::Known,
}

/// While a window is dragged, what's around it is looked at again this often: the bar may hide or
/// change, windows close, displays come and go, and the window may reach a display with another
/// scaling. Nothing runs between drags.
const REFRESH_TIMER: usize = 1;
const REFRESH_MS: u32 = 100;

thread_local! {
    static AGENT: RefCell<Option<Agent>> = const { RefCell::new(None) };
}

/// Borrow the agent. Returns `None` on re-entrancy (e.g. a WinEvent arriving while the tray menu
/// is pumping messages) instead of panicking.
fn with_agent<R>(f: impl FnOnce(&mut Agent) -> R) -> Option<R> {
    AGENT.with(|cell| cell.try_borrow_mut().ok()?.as_mut().map(f))
}

pub fn run() -> Result<(), String> {
    // SAFETY: process-wide setup call.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let Some(_instance) = SingleInstance::acquire() else {
        return Ok(()); // already running
    };

    let cfg = Config::load();
    let shared = SharedMemory::create()?;
    shared.set_enabled(cfg.enabled);
    let hook = HookLib::load()?;
    let hwnd = tray::create_window(Some(wnd_proc))?;
    AGENT.with(|cell| {
        *cell.borrow_mut() = Some(Agent { cfg, shared, hook, hwnd, tray_shown: false, active: None, drags: 0 });
    });
    with_agent(Agent::sync_tray);

    // SAFETY: out-of-context hook; callbacks arrive through our message loop.
    let win_event = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_MOVESIZESTART,
            EVENT_SYSTEM_MOVESIZEEND,
            null_mut(),
            Some(on_win_event),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    };
    if win_event.is_null() {
        return Err("Couldn't watch for window drags.".into());
    }
    log!("agent running");

    // SAFETY: standard message loop.
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        UnhookWinEvent(win_event);
    }
    with_agent(|a| {
        a.end_active();
        if a.tray_shown {
            tray::remove(a.hwnd);
        }
        unsafe { DestroyWindow(a.hwnd) };
    });
    AGENT.with(|cell| cell.borrow_mut().take());
    crate::menu::finish();
    log!("agent stopped");
    Ok(())
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        tray::WM_TRAY => {
            match tray::event(lparam) {
                Some(tray::Click::Primary) => open_settings(),
                Some(tray::Click::Menu) => {
                    let paused = with_agent(|a| !a.cfg.enabled).unwrap_or(false);
                    tray::menu(hwnd, paused, wparam);
                }
                None => {}
            }
            0
        }
        tray::WM_CHOSEN => {
            match tray::chosen(wparam) {
                Some(tray::Choice::Settings) => open_settings(),
                Some(tray::Choice::TogglePause) => {
                    with_agent(|a| {
                        a.cfg.enabled = !a.cfg.enabled;
                        let _ = a.cfg.save();
                        a.apply();
                    });
                    tell_settings(Signal::Changed);
                }
                Some(tray::Choice::Quit) => unsafe { PostQuitMessage(0) },
                None => {}
            }
            0
        }
        WM_TIMER if wparam == REFRESH_TIMER => {
            with_agent(Agent::refresh);
            0
        }
        WM_AGENT_RELOAD => {
            with_agent(|a| {
                a.cfg = Config::load();
                a.apply();
            });
            0
        }
        WM_AGENT_QUIT => {
            unsafe { PostQuitMessage(0) };
            0
        }
        m if m != 0 && m == tray::taskbar_created() => {
            // Explorer restarted; put the icon back.
            with_agent(|a| {
                a.tray_shown = false;
                a.sync_tray();
            });
            0
        }
        // SAFETY: default handling.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn open_settings() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).arg("settings").spawn();
    }
}

unsafe extern "system" fn on_win_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if hwnd.is_null() || id_object != OBJID_WINDOW || id_child != CHILDID_SELF as i32 {
        return;
    }
    with_agent(|a| match event {
        EVENT_SYSTEM_MOVESIZESTART => a.begin(hwnd),
        EVENT_SYSTEM_MOVESIZEEND => a.end(hwnd),
        _ => {}
    });
}

impl Agent {
    /// Applies `self.cfg` (after a reload or a tray toggle).
    fn apply(&mut self) {
        self.shared.set_enabled(self.cfg.enabled);
        if !self.cfg.enabled {
            self.end_active();
        }
        self.sync_tray();
    }

    fn sync_tray(&mut self) {
        let paused = !self.cfg.enabled;
        match (self.cfg.tray_icon, self.tray_shown) {
            (true, false) => self.tray_shown = tray::add(self.hwnd, paused),
            (true, true) => tray::update(self.hwnd, paused),
            (false, true) => {
                tray::remove(self.hwnd);
                self.tray_shown = false;
            }
            (false, false) => {}
        }
    }

    fn begin(&mut self, hwnd: HWND) {
        self.end_active();
        if !self.cfg.enabled {
            return;
        }
        // A document inside its app's own window: the edges of other windows mean nothing there.
        if unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32 & WS_CHILD != 0 {
            return;
        }
        let mut pid = 0u32;
        // SAFETY: valid out-pointer.
        let tid = unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if tid == 0 {
            return;
        }
        if allineo_core::PREVIEW && !next_to_us(pid) {
            return; // an installed allineo may be running: two magnets on one window would fight
        }
        if !same_architecture(pid) {
            log!("skipping {hwnd:?}: 32-bit process (not supported yet)");
            return;
        }

        self.drags = self.drags.wrapping_add(1);
        let (snap, known) = snapshot::capture(hwnd, self.drags, &self.cfg.engine());
        self.shared.publish(&snap);

        let hook = self.hook.hook_thread(tid);
        if hook.is_null() {
            // Typically an elevated window while we run unelevated (UIPI).
            log!("couldn't hook thread {tid} ({hwnd:?}): error {}", unsafe { GetLastError() });
            self.shared.clear_target();
            return;
        }
        log!(
            "drag start {hwnd:?}: {} edges, {} monitors, islands {:?}, insets {:?}",
            snap.edge_count,
            snap.monitor_count,
            snap.islands(),
            snap.insets
        );
        self.active = Some(ActiveDrag { hwnd, hook, snap: Box::new(snap), known });
        // SAFETY: a timer of our own window.
        unsafe { SetTimer(self.hwnd, REFRESH_TIMER, REFRESH_MS, None) };
    }

    fn refresh(&mut self) {
        let Some(a) = &mut self.active else { return };
        // SAFETY: read-only query.
        if unsafe { IsWindow(a.hwnd) } == 0 {
            // Its app closed or crashed; no end of the drag is reported then.
            self.end_active();
            return;
        }
        let now = snapshot::refresh(&a.snap, &a.known, &self.cfg.engine());
        if now != *a.snap {
            log!("changed during the drag: {} edges, islands {:?}", now.edge_count, now.islands());
            self.shared.publish(&now);
            *a.snap = now;
        }
    }

    fn end(&mut self, hwnd: HWND) {
        if self.active.as_ref().is_some_and(|a| a.hwnd == hwnd) {
            self.end_active();
        }
    }

    fn end_active(&mut self) {
        if let Some(a) = self.active.take() {
            // SAFETY: timer and hook we created.
            unsafe {
                KillTimer(self.hwnd, REFRESH_TIMER);
                UnhookWindowsHookEx(a.hook);
            }
            self.shared.clear_target();
            log!("drag end {:?}", a.hwnd);
        }
    }
}

/// Whether process `pid` runs an exe from our own folder (a preview build's test windows).
fn next_to_us(pid: u32) -> bool {
    let folder = |p: std::path::PathBuf| p.parent().map(|d| d.to_string_lossy().to_lowercase());
    let ours = std::env::current_exe().ok().and_then(folder);
    ours.is_some() && crate::win::process_path(pid).and_then(folder) == ours
}

/// The hook DLL has to match the bitness of the target process. Only the native (64-bit) DLL
/// ships for now.
fn same_architecture(pid: u32) -> bool {
    // SAFETY: plain Win32 calls; the handle is closed before returning.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return true; // let SetWindowsHookEx decide
        }
        let (mut process, mut native) = (0u16, 0u16);
        let ok = IsWow64Process2(h, &mut process, &mut native);
        CloseHandle(h);
        ok == 0 || process == IMAGE_FILE_MACHINE_UNKNOWN
    }
}

struct SingleInstance(HANDLE);

impl SingleInstance {
    fn acquire() -> Option<Self> {
        let name = wide(&format!("Local\\{ID}.agent"));
        // SAFETY: valid NUL-terminated name.
        unsafe {
            let h = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
            if h.is_null() {
                return None;
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(h);
                return None;
            }
            Some(Self(h))
        }
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        // SAFETY: handle we own.
        unsafe { CloseHandle(self.0) };
    }
}
