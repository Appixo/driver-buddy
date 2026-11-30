//! Small things Driver Buddy remembers between runs, in %LOCALAPPDATA%\Driver Buddy\settings.json.

use serde::{Deserialize, Serialize};

use crate::engine;

#[derive(Default, Serialize, Deserialize)]
pub struct Settings {
    /// The version whose update popup the user closed with "Later"; that version won't pop up again.
    #[serde(default)]
    pub dismissed_update: Option<String>,
    /// The user said "Not now" to installing Driver Buddy on this PC.
    #[serde(default)]
    pub install_prompt_dismissed: bool,
    /// Where the window was last time (monitor, size, maximized), so it reopens there.
    #[serde(default)]
    pub window: Option<crate::window::Placement>,
}

fn path() -> std::path::PathBuf {
    engine::data_dir().join("settings.json")
}

impl Settings {
    pub fn load() -> Self {
        std::fs::read_to_string(path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let _ = std::fs::create_dir_all(engine::data_dir());
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path(), json);
        }
    }
}
