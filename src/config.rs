use std::fs;
use std::path::PathBuf;

use crate::rig::CoatKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorMode {
    /// Swap arrow/hand to a tiny precision dot (default: clean cooperation with cat).
    ReplaceDot,
    /// Hide arrow/hand completely so only the cat is visible (like the web playground).
    HideCursor,
    /// Keep the full standard Windows cursor visible and have the cat chase beside it.
    Follow,
}

impl CursorMode {
    pub fn id(self) -> &'static str {
        match self {
            CursorMode::ReplaceDot => "replace_dot",
            CursorMode::HideCursor => "hide_cursor",
            CursorMode::Follow => "follow",
        }
    }

    pub fn from_id(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "hide_cursor" | "hide" | "hidden" => CursorMode::HideCursor,
            "follow" | "keep" => CursorMode::Follow,
            _ => CursorMode::ReplaceDot,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub scale: f32,
    pub coat: CoatKind,
    pub cursor_mode: CursorMode,
    pub click_ripple: bool,
    pub sound_enabled: bool,
    pub pause_in_fullscreen: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            scale: 1.0,
            coat: CoatKind::Black,
            cursor_mode: CursorMode::ReplaceDot,
            click_ripple: true,
            sound_enabled: true,
            pause_in_fullscreen: true,
        }
    }
}

impl AppConfig {
    pub fn config_path() -> Option<PathBuf> {
        #[cfg(windows)]
        {
            std::env::var_os("APPDATA")
                .map(PathBuf::from)
                .map(|p| p.join("cat-cursor").join("config.ini"))
        }
        #[cfg(not(windows))]
        {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .map(|p| p.join(".config").join("cat-cursor").join("config.ini"))
        }
    }

    pub fn load() -> Self {
        let mut cfg = Self::default();
        let Some(path) = Self::config_path() else {
            return cfg;
        };
        let Ok(content) = fs::read_to_string(path) else {
            return cfg;
        };
        for line in content.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                let k = k.trim();
                let v = v.trim();
                match k {
                    "scale" => {
                        if let Ok(s) = v.parse::<f32>() {
                            cfg.scale = s.clamp(0.5, 2.5);
                        }
                    }
                    "coat" => cfg.coat = CoatKind::from_id(v),
                    "cursor_mode" => cfg.cursor_mode = CursorMode::from_id(v),
                    "click_ripple" => cfg.click_ripple = parse_bool(v, true),
                    "sound_enabled" => cfg.sound_enabled = parse_bool(v, true),
                    "pause_in_fullscreen" => cfg.pause_in_fullscreen = parse_bool(v, true),
                    _ => {}
                }
            }
        }
        cfg
    }

    pub fn save(&self) {
        let Some(path) = Self::config_path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let body = format!(
            "# Cat Cursor v0.5 configuration\nscale={:.2}\ncoat={}\ncursor_mode={}\nclick_ripple={}\nsound_enabled={}\npause_in_fullscreen={}\n",
            self.scale,
            self.coat.id(),
            self.cursor_mode.id(),
            self.click_ripple,
            self.sound_enabled,
            self.pause_in_fullscreen,
        );
        let _ = fs::write(path, body);
    }
}

fn parse_bool(v: &str, default: bool) -> bool {
    match v.to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => true,
        "0" | "false" | "no" | "off" => false,
        _ => default,
    }
}
