//! Small Win32 helpers, and how the settings window talks to the background agent.

use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use crate::menu::{self, LINE};
use crate::paths::{APP, ID};
use allineo_core::Rect;
use eframe::egui;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, WAIT_OBJECT_0, WPARAM,
};
use windows_sys::Win32::Globalization::{GetTimeFormatEx, TIME_NOSECONDS};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::Threading::{
    CreateMutexW, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    QueryFullProcessImageNameW, WaitForSingleObject,
};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowW, GetForegroundWindow, GetPropW, GetWindowThreadProcessId, HTCAPTION, ICON_BIG, ICON_SMALL,
    IMAGE_ICON, LR_SHARED, LoadImageW, MB_ICONERROR, MessageBoxW, PostMessageW, RemovePropW, SC_MOVE,
    SPI_GETCLIENTAREAANIMATION, SW_RESTORE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SendMessageW, SetForegroundWindow, SetPropW, SetWindowPos, ShowWindow, SystemParametersInfoW, WM_APP, WM_CLOSE,
    WM_DPICHANGED, WM_NCCALCSIZE, WM_NCDESTROY, WM_NCHITTEST, WM_NCRBUTTONUP, WM_SETICON, WM_SETTINGCHANGE,
    WM_SYSCOMMAND,
};
use windows_sys::core::BOOL;

/// Window class of the agent's hidden window (also its tray icon's owner).
pub fn agent_class() -> String {
    format!("{ID}.agent")
}
/// Settings changed: re-read `config.json`.
pub const WM_AGENT_RELOAD: u32 = WM_APP + 10;
/// Exit (uninstall, update).
pub const WM_AGENT_QUIT: u32 = WM_APP + 11;
const WM_SETTINGS_CHANGED: u32 = WM_APP + 20;
const WM_SETTINGS_UNINSTALL: u32 = WM_APP + 21;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub const fn rect_zero() -> RECT {
    RECT { left: 0, top: 0, right: 0, bottom: 0 }
}

pub const fn from_win(r: RECT) -> Rect {
    Rect::new(r.left, r.top, r.right, r.bottom)
}

pub fn error_box(text: &str) {
    unsafe {
        MessageBoxW(null_mut(), wide(text).as_ptr(), wide(APP).as_ptr(), MB_ICONERROR);
    }
}

/// Opts out of legacy injection (global window hooks, AppInit DLLs). Overlays like RivaTuner /
/// MSI Afterburner use these to draw FPS counters into anything that renders with the GPU,
/// which is wrong for a small utility window. Must run before any window is created.
pub fn block_overlay_injection() {
    use windows_sys::Win32::System::Threading::{ProcessExtensionPointDisablePolicy, SetProcessMitigationPolicy};
    const DISABLE_EXTENSION_POINTS: u32 = 1;
    unsafe {
        SetProcessMitigationPolicy(
            ProcessExtensionPointDisablePolicy,
            &DISABLE_EXTENSION_POINTS as *const u32 as *const _,
            std::mem::size_of::<u32>(),
        );
    }
}

/// Whether Windows' "animation effects" are on.
pub fn animations() -> bool {
    let mut on: BOOL = 1;
    unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, &mut on as *mut BOOL as *mut _, 0) };
    on != 0
}

/// How long the small clock stays right.
pub fn until_next_minute() -> Duration {
    let mut now = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut now) };
    Duration::from_millis(60_050 - (now.wSecond as u64 * 1000 + now.wMilliseconds as u64).min(60_000))
}

/// The time of day the way the user's taskbar writes it, without seconds.
pub fn clock() -> String {
    let mut buf = [0u16; 32];
    let n = unsafe { GetTimeFormatEx(null(), TIME_NOSECONDS, null(), null(), buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..(n.max(1) - 1) as usize])
}

// ---------------------------------------------------------------------------------------------
// The settings window's frame
// ---------------------------------------------------------------------------------------------

/// The settings window draws its own top bar. Windows keeps doing the rest: shadow, soft corners,
/// opening and closing animations, moving.
pub fn dress(hwnd: HWND, outline: u8) {
    const DARK_MODE: u32 = 20;
    const CORNERS: u32 = 33;
    const BORDER_COLOR: u32 = 34;
    let set = |attr: u32, value: u32| unsafe {
        DwmSetWindowAttribute(hwnd, attr, &value as *const u32 as *const _, 4);
    };
    set(DARK_MODE, 1);
    set(CORNERS, 2);
    set(BORDER_COLOR, outline as u32 * 0x01_01_01);
    unsafe {
        SetPropW(hwnd, wide(&settings_mark()).as_ptr(), 1 as HANDLE);
        SetWindowSubclass(hwnd, Some(settings_proc), 1, 0);
        let keep = SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
        SetWindowPos(hwnd, null_mut(), 0, 0, 0, 0, SWP_FRAMECHANGED | keep);
    }
    set_icons(hwnd);
}

/// Gives the taskbar and Alt+Tab the icon in exactly the size they show, straight from the exe.
fn set_icons(hwnd: HWND) {
    unsafe {
        let (dpi, icon) = (GetDpiForWindow(hwnd), 1usize);
        for (kind, points) in [(ICON_SMALL, 16), (ICON_BIG, 24)] {
            let px = (points * dpi as i32 + 48) / 96;
            let icon = LoadImageW(GetModuleHandleW(null()), icon as *const u16, IMAGE_ICON, px, px, LR_SHARED);
            SendMessageW(hwnd, WM_SETICON, kind as usize, icon as isize);
        }
    }
}

unsafe extern "system" fn settings_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    match msg {
        // The whole window is ours to draw, up to the very edge.
        WM_NCCALCSIZE if wparam != 0 => return 0,
        // The top bar is a title bar: Windows moves the window by it (so allineo catches it too).
        WM_NCHITTEST if on_handle(hwnd, lparam) => return HTCAPTION as LRESULT,
        WM_NCRBUTTONUP if wparam == HTCAPTION as WPARAM => {
            window_menu(hwnd, lparam);
            return 0;
        }
        WM_SETTINGS_CHANGED => signal(Signal::Changed),
        WM_SETTINGS_UNINSTALL => signal(Signal::Uninstall),
        WM_SETTINGCHANGE => signal(Signal::Look),
        WM_NCDESTROY => unsafe {
            RemovePropW(hwnd, wide(&settings_mark()).as_ptr());
        },
        _ => {}
    }
    let result = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
    if msg == WM_DPICHANGED {
        set_icons(hwnd);
    }
    result
}

/// The part of the window you can move it by, in pixels: (left, top, right, bottom), and the holes in it.
type Handle = ([i32; 4], Vec<[i32; 4]>);
static HANDLE_AREA: Mutex<Handle> = Mutex::new(([0; 4], Vec::new()));

pub fn set_handle(bar: egui::Rect, except: &[egui::Rect], scale: f32) {
    let px = |r: &egui::Rect| [r.left(), r.top(), r.right(), r.bottom()].map(|v| (v * scale).round() as i32);
    *HANDLE_AREA.lock().unwrap() = (px(&bar), except.iter().map(px).collect());
}

fn on_handle(hwnd: HWND, at: LPARAM) -> bool {
    let mut p = POINT { x: at as i16 as i32, y: (at >> 16) as i16 as i32 };
    unsafe { ScreenToClient(hwnd, &mut p) };
    let inside = |r: &[i32; 4]| (r[0]..r[2]).contains(&p.x) && (r[1]..r[3]).contains(&p.y);
    let handle = HANDLE_AREA.lock().unwrap();
    inside(&handle.0) && !handle.1.iter().any(inside)
}

/// Right click on the top bar, in the same style as the tray menu.
fn window_menu(hwnd: HWND, at: LPARAM) {
    let hwnd = hwnd as usize;
    let at = (at as i16 as i32, (at >> 16) as i16 as i32);
    menu::open(at, &["move", LINE, "close"], move |row| {
        let hwnd = hwnd as HWND;
        if row != 0 {
            unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) };
            return;
        }
        // Moving stops at once if the window only comes to the front after it started.
        let hwnd = hwnd as usize;
        std::thread::spawn(move || {
            let hwnd = hwnd as HWND;
            for _ in 0..50 {
                std::thread::sleep(Duration::from_millis(20));
                if unsafe { GetForegroundWindow() } == hwnd {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(20));
            unsafe { PostMessageW(hwnd, WM_SYSCOMMAND, SC_MOVE as WPARAM, 0) };
        });
    });
}

/// What others tell the open settings window.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Signal {
    /// Paused or resumed from the tray.
    Changed,
    /// Uninstall was pressed in Windows Settings.
    Uninstall,
    /// Something in Windows' own settings, maybe its animations.
    Look,
}

type Listener = Box<dyn Fn(Signal) + Send + Sync>;
static LISTENER: OnceLock<Listener> = OnceLock::new();

pub fn listen(f: impl Fn(Signal) + Send + Sync + 'static) {
    let _ = LISTENER.set(Box::new(f));
}

fn signal(s: Signal) {
    if let Some(f) = LISTENER.get() {
        f(s);
    }
}

/// Tells the settings window, if one is open.
pub fn tell_settings(s: Signal) {
    let msg = match s {
        Signal::Changed => WM_SETTINGS_CHANGED,
        Signal::Uninstall => WM_SETTINGS_UNINSTALL,
        Signal::Look => return,
    };
    if let Some(hwnd) = settings_window() {
        unsafe { PostMessageW(hwnd, msg, 0, 0) };
    }
}

// ---------------------------------------------------------------------------------------------
// The background agent
// ---------------------------------------------------------------------------------------------

fn agent_window() -> HWND {
    unsafe { FindWindowW(wide(&agent_class()).as_ptr(), null()) }
}

pub fn agent_running() -> bool {
    !agent_window().is_null()
}

/// Tells a running agent to pick up new settings.
pub fn reload_agent() {
    let hwnd = agent_window();
    if !hwnd.is_null() {
        unsafe { PostMessageW(hwnd, WM_AGENT_RELOAD, 0, 0) };
    }
}

/// Asks the agent to exit and waits until its process is gone (so its exe can be replaced).
pub fn stop_agent() {
    let hwnd = agent_window();
    if hwnd.is_null() {
        return;
    }
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        PostMessageW(hwnd, WM_AGENT_QUIT, 0, 0);
        if !process.is_null() {
            let _ = WaitForSingleObject(process, 3000) == WAIT_OBJECT_0;
            CloseHandle(process);
        } else {
            for _ in 0..30 {
                if !agent_running() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

pub fn start_agent(exe: &Path) -> std::io::Result<()> {
    use std::process::{Command, Stdio};
    // Null stdio: the agent outlives us and mustn't hold on to our parent's pipes.
    Command::new(exe)
        .arg("agent")
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
}

// ---------------------------------------------------------------------------------------------
// One settings window at a time
// ---------------------------------------------------------------------------------------------

pub struct SingleSettings(HANDLE);

impl SingleSettings {
    pub fn acquire() -> Option<Self> {
        unsafe {
            let h = CreateMutexW(null(), 0, wide(&format!("Local\\{ID}.settings")).as_ptr());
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

impl Drop for SingleSettings {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

/// The mark on the settings window that others find it by.
fn settings_mark() -> String {
    format!("{ID}.settings")
}

fn settings_window() -> Option<HWND> {
    unsafe extern "system" fn each(hwnd: HWND, found: LPARAM) -> BOOL {
        unsafe {
            if GetPropW(hwnd, wide(&settings_mark()).as_ptr()).is_null() {
                return 1;
            }
            *(found as *mut HWND) = hwnd;
        }
        0
    }
    let mut found: HWND = null_mut();
    unsafe { EnumWindows(Some(each), &mut found as *mut HWND as LPARAM) };
    (!found.is_null()).then_some(found)
}

/// Brings the already open settings window to the front.
pub fn focus_settings() {
    if let Some(hwnd) = settings_window() {
        unsafe {
            ShowWindow(hwnd, SW_RESTORE);
            SetForegroundWindow(hwnd);
        }
    }
}
/// The exe process `pid` runs.
pub fn process_path(pid: u32) -> Option<PathBuf> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) != 0;
        CloseHandle(process);
        ok.then(|| PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])))
    }
}
