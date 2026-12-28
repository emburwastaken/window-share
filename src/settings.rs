// User settings: streaming quality, where received files land, what a friend may do,
// the app theme, and whether onboarding has run. Persisted to %LOCALAPPDATA% so choices
// stick. Shared (Arc<Mutex<_>>) between the capture loop, the server and the UI.
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub fps_cap: u32,            // frames per second ceiling while something moves
    pub quality: u8,            // JPEG quality 1..=100
    pub max_width: u32,         // downscale wider captures to this many pixels
    pub paste_into_window: bool, // received files/text auto-paste into the shared window
    pub recv_dir: PathBuf,      // where received files are saved
    pub allow_control: bool,    // friend may click/type (off = view-only)
    pub allow_files: bool,      // friend may send files/text
    pub share_audio: bool,      // stream this PC's sound to the friend
    pub auto_quality: bool,     // auto-lower resolution/quality on a slow link
    pub theme: String,          // one of THEMES below
    pub seen_onboarding: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            fps_cap: 60,
            quality: 60,
            max_width: 1600,
            paste_into_window: true,
            recv_dir: default_recv_dir(),
            allow_control: true,
            allow_files: true,
            share_audio: true,
            auto_quality: true,
            theme: "Midnight".into(),
            seen_onboarding: false,
        }
    }
}

/// Default drop folder: Desktop\Window Share.
pub fn default_recv_dir() -> PathBuf {
    let base = std::env::var("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    base.join("Desktop").join("Window Share")
}

fn config_path() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    base.join("WindowShare").join("settings.json")
}

pub fn load() -> Settings {
    std::fs::read_to_string(config_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save(s: &Settings) {
    let p = config_path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(j) = serde_json::to_string_pretty(s) {
        let _ = std::fs::write(&p, j);
    }
}
