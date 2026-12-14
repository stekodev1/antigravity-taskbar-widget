use crate::usage::{GroupKind, process_names_default};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub active_group: GroupKind,
    pub poll_interval_seconds: u64,
    pub query_timeout_seconds: u64,
    pub always_poll: bool,
    pub hide_in_fullscreen: bool,
    pub offset_x: i32,
    pub offset_y: i32,
    pub label_5h: String,
    pub label_weekly: String,
    pub background_color: String,
    pub antigravity_process_names: Vec<String>,
    pub debug_logging: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            active_group: GroupKind::Gemini,
            poll_interval_seconds: 60,
            query_timeout_seconds: 30,
            always_poll: false,
            hide_in_fullscreen: true,
            offset_x: 0,
            offset_y: 0,
            label_5h: "5h".to_string(),
            label_weekly: "SEM".to_string(),
            background_color: "auto".to_string(),
            antigravity_process_names: process_names_default(),
            debug_logging: true,
        }
    }
}

impl Config {
    pub fn sanitized(mut self) -> Self {
        self.poll_interval_seconds = self.poll_interval_seconds.clamp(15, 3600);
        self.query_timeout_seconds = self.query_timeout_seconds.clamp(5, 120);
        self.offset_x = self.offset_x.clamp(-500, 500);
        self.offset_y = self.offset_y.clamp(-100, 100);
        if self.label_5h.trim().is_empty() {
            self.label_5h = "5h".to_string();
        }
        if self.label_weekly.trim().is_empty() {
            self.label_weekly = "SEM".to_string();
        }
        if self.antigravity_process_names.is_empty() {
            self.antigravity_process_names = process_names_default();
        }
        self.antigravity_process_names = self
            .antigravity_process_names
            .into_iter()
            .map(|name| name.trim().to_ascii_lowercase())
            .filter(|name| !name.is_empty())
            .collect();
        self
    }
}

pub fn executable_directory() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(|parent| parent.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn config_path() -> PathBuf {
    executable_directory().join("config.json")
}

pub fn debug_log_path() -> PathBuf {
    executable_directory().join("antigravity-taskbar-debug.log")
}

pub fn load_config(path: &Path) -> Config {
    match fs::read_to_string(path) {
        Ok(content) => serde_json::from_str::<Config>(&content)
            .unwrap_or_default()
            .sanitized(),
        Err(_) => {
            let config = Config::default().sanitized();
            let _ = save_config(path, &config);
            config
        }
    }
}

pub fn save_config(path: &Path, config: &Config) -> Result<(), String> {
    let content = serde_json::to_string_pretty(config)
        .map_err(|error| format!("failed to serialize config: {error}"))?;
    fs::write(path, format!("{content}\n"))
        .map_err(|error| format!("failed to write {}: {error}", path.display()))
}
