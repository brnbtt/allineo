#![windows_subsystem = "windows"]

mod agent;
#[cfg(feature = "capture")]
mod capture;
mod config;
mod hooklib;
mod icon;
mod install;
mod islands;
mod menu;
mod paths;
mod scene;
mod sharedmem;
mod snapshot;
mod theme;
mod tray;
mod ui;
mod win;

use config::Config;
use paths::APP;
use ui::Start;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let quiet = args.iter().any(|a| a == "--quiet");
    win::block_overlay_injection();

    let result = match args.first().map(String::as_str) {
        None | Some("settings") => ui::run(Start::Settings),
        Some("agent") => agent::run(),
        Some("install") if quiet => install::install(&Config::load()),
        Some("install") => ui::run(Start::Install),
        Some("uninstall") if quiet => {
            install::uninstall();
            install::delete_folder();
            Ok(())
        }
        Some("uninstall") => ui::run(Start::Uninstall),
        Some(other) => Err(format!(
            "Unknown command: {other}\n\nUsage:\n  {APP} [settings]\n  {APP} agent\n  {APP} install [--quiet]\n  {APP} uninstall [--quiet]"
        )),
    };

    if let Err(e) = result {
        if !quiet {
            win::error_box(&e);
        }
        std::process::exit(1);
    }
}
