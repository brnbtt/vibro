#![windows_subsystem = "windows"]
#![cfg_attr(feature = "demo", allow(dead_code, unused_imports))]

mod agent;
mod audio;
mod chrome;
mod config;
#[cfg(feature = "demo")]
mod demo;
mod dsp;
mod engine;
mod fold;
mod haptics;
mod icon;
mod install;
mod line;
mod menu;
mod music;
mod pad;
mod paths;
mod ring;
mod sounds;
mod state;
mod strings;
mod theme;
mod tray;
mod ui;
mod volume;
mod win;

use config::Config;
use paths::APP;
use ui::Open;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let quiet = args.iter().any(|a| a == "--quiet");
    win::block_overlay_injection();

    let result = match args.first().map(String::as_str) {
        None | Some("settings") => ui::run(Open::Settings),
        #[cfg(feature = "demo")]
        Some("agent") => demo::agent(),
        #[cfg(feature = "demo")]
        Some("menus") => demo::menus(),
        #[cfg(not(feature = "demo"))]
        Some("agent") => agent::run(),
        Some("install") if quiet => install::install(&Config::load()),
        Some("install") => ui::run(Open::Install),
        Some("uninstall") if quiet => {
            install::uninstall();
            Ok(())
        }
        Some("uninstall") => ui::run(Open::Uninstall),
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
