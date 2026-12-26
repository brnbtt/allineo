use std::path::{Path, PathBuf};

/// The app's name, as people see it.
pub const APP: &str = "allineo";
/// What the install folder, registry entries, mutexes and window titles are named after: the same,
/// except in a preview build.
pub use allineo_core::ID;

fn local_appdata() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("AppData").join("Local")))
        .unwrap_or_else(std::env::temp_dir)
}

/// Everything the app owns lives here, so uninstalling is a single folder delete.
pub fn install_dir() -> PathBuf {
    local_appdata().join("Programs").join(ID)
}

pub fn installed_exe() -> PathBuf {
    install_dir().join(format!("{ID}.exe"))
}

pub fn icon_file() -> PathBuf {
    install_dir().join(format!("{ID}.ico"))
}

pub fn config_file() -> PathBuf {
    install_dir().join("config.json")
}

/// The hook DLL is unpacked here. Apps that used it keep it loaded until they exit, so it can't
/// live in the install folder (it would block uninstalling and updating).
pub fn hook_dir() -> PathBuf {
    std::env::temp_dir().join(ID)
}

pub fn start_menu_shortcut() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| local_appdata().join("..").join("Roaming"))
        .join(r"Microsoft\Windows\Start Menu\Programs")
        .join(format!("{ID}.lnk"))
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()).to_string_lossy().to_lowercase();
    norm(a) == norm(b)
}

pub fn running_from_install_dir() -> bool {
    std::env::current_exe().map(|exe| same_path(&exe, &installed_exe())).unwrap_or(false)
}
