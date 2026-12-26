#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg_attr(not(windows), allow(dead_code))]
mod clips;
#[cfg_attr(not(windows), allow(dead_code))]
mod config;
#[cfg_attr(not(windows), allow(dead_code))]
mod controller;
mod platform;
#[cfg_attr(not(windows), allow(dead_code))]
mod pose;
#[cfg_attr(not(windows), allow(dead_code))]
mod presence;
mod preview;
#[cfg_attr(not(windows), allow(dead_code))]
mod render;
#[cfg_attr(not(windows), allow(dead_code))]
mod rig;
#[cfg_attr(not(windows), allow(dead_code))]
mod sound;
#[cfg_attr(not(windows), allow(dead_code))]
mod state;

use std::path::PathBuf;

use config::AppConfig;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(pos) = args.iter().position(|a| a == "--preview") {
        let out = args
            .get(pos + 1)
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("preview_sheet.png"));
        if let Err(err) = preview::generate_preview_sheet(&out) {
            eprintln!("Error: {err}");
            std::process::exit(1);
        }
        println!("Saved preview sheet to {}", out.display());
        return;
    }

    if let Some(pos) = args.iter().position(|a| a == "--export-ico") {
        let out = args
            .get(pos + 1)
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("assets/cat.ico"));
        if let Err(err) = preview::export_app_ico(&out) {
            eprintln!("Error: {err}");
            std::process::exit(1);
        }
        println!("Saved app icon to {}", out.display());
        return;
    }

    let cfg = AppConfig::load();
    if let Err(err) = platform::run(cfg) {
        eprintln!("cat-cursor error: {err}");
        std::process::exit(1);
    }
}
