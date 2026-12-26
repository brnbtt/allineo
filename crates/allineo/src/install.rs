use std::io;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;

use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};

use crate::config::Config;
use crate::paths::{self, APP, ID};
use crate::{icon, win};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

fn uninstall_key() -> String {
    format!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{ID}")
}

pub fn is_installed() -> bool {
    RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(uninstall_key(), KEY_READ).is_ok()
        && paths::installed_exe().is_file()
}

/// What to tell people when a step fails: one sentence that fits the window, with what to do next.
fn sentence(e: &io::Error) -> String {
    let in_use = e.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32);
    let next = match e.kind() {
        // Almost always: the installed exe is still running.
        _ if in_use => "If allineo is open, quit it and try again",
        io::ErrorKind::PermissionDenied => "If allineo is open, quit it and try again",
        io::ErrorKind::StorageFull => "The disk is full, make some room and try again",
        _ => "Restart Windows and try again",
    };
    format!("couldn’t install. {next}")
}

/// Copies the running exe into the install folder, registers everything and starts the magnet.
pub fn install(cfg: &Config) -> Result<(), String> {
    try_install(cfg).map_err(|e| sentence(&e))
}

fn try_install(cfg: &Config) -> io::Result<()> {
    std::fs::create_dir_all(paths::install_dir())?;
    let target = paths::installed_exe();
    let current = std::env::current_exe()?;
    if !paths::same_path(&current, &target) {
        // The installed copy can't be replaced while it runs.
        win::stop_agent();
        std::fs::copy(&current, &target)?;
    }
    let _ = std::fs::write(paths::icon_file(), icon::ico_bytes());
    cfg.save()?;
    register_uninstaller(&target)?;
    set_autostart(cfg.start_with_windows)?;
    create_shortcut(&target);
    if cfg.enabled || cfg.tray_icon {
        if win::agent_running() {
            win::reload_agent();
        } else {
            win::start_agent(&target)?;
        }
    }
    Ok(())
}

/// Starts (or stops starting) the magnet when you sign in.
pub fn set_autostart(on: bool) -> io::Result<()> {
    let (run, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN_KEY)?;
    if on {
        run.set_value(ID, &format!("\"{}\" agent", paths::installed_exe().display()))
    } else {
        match run.delete_value(ID) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

/// A Start menu entry that opens the settings (so "allineo" can be found by searching).
fn create_shortcut(exe: &Path) {
    let q = |p: &Path| p.display().to_string().replace('\'', "''");
    let script = format!(
        "$s = (New-Object -ComObject WScript.Shell).CreateShortcut('{lnk}'); $s.TargetPath = '{exe}'; \
         $s.IconLocation = '{ico}'; $s.Description = 'allineo settings'; $s.Save()",
        lnk = q(&paths::start_menu_shortcut()),
        exe = q(exe),
        ico = q(&paths::icon_file()),
    );
    let _ = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .status();
}

fn register_uninstaller(exe: &Path) -> io::Result<()> {
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(uninstall_key())?;
    let exe_s = exe.display().to_string();
    let icon = paths::icon_file();
    let size_kb = std::fs::metadata(exe).map(|m| m.len() / 1024).unwrap_or(0) as u32;
    key.set_value("DisplayName", &ID)?;
    key.set_value("DisplayVersion", &env!("CARGO_PKG_VERSION"))?;
    key.set_value("Publisher", &format!("{APP} (open source)"))?;
    key.set_value("DisplayIcon", &if icon.is_file() { icon.display().to_string() } else { exe_s.clone() })?;
    key.set_value("InstallLocation", &paths::install_dir().display().to_string())?;
    key.set_value("URLInfoAbout", &env!("CARGO_PKG_REPOSITORY"))?;
    key.set_value("UninstallString", &format!("\"{exe_s}\" uninstall"))?;
    key.set_value("QuietUninstallString", &format!("\"{exe_s}\" uninstall --quiet"))?;
    key.set_value("NoModify", &1u32)?;
    key.set_value("NoRepair", &1u32)?;
    key.set_value("EstimatedSize", &size_kb)?;
    Ok(())
}

/// Stops the magnet and removes everything, except the exe while it is running us: that goes last,
/// with [`delete_folder`].
pub fn uninstall() {
    win::stop_agent();
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let _ = set_autostart(false);
    let _ = hkcu.delete_subkey_all(uninstall_key());
    let _ = std::fs::remove_file(paths::start_menu_shortcut());
    // Copies of the hook still loaded by running apps stay until they exit; Windows cleans %TEMP%.
    let _ = std::fs::remove_dir_all(paths::hook_dir());
    for file in std::fs::read_dir(paths::install_dir()).into_iter().flatten().flatten() {
        let _ = std::fs::remove_file(file.path());
    }
}

/// The very last step of uninstalling, right before we exit.
pub fn delete_folder() {
    let dir = paths::install_dir();
    if paths::running_from_install_dir() {
        // Our exe is locked while we run, so retry the delete for a while after we exit.
        let d = dir.display();
        let _ = Command::new("cmd.exe")
            .raw_arg(format!(
                "/C for /L %i in (1,1,60) do (ping -n 2 127.0.0.1 >NUL & rmdir /S /Q \"{d}\" 2>NUL & if not exist \"{d}\" exit)"
            ))
            .current_dir(std::env::temp_dir())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    } else {
        let _ = std::fs::remove_dir_all(&dir);
    }
}
