use crate::model::SidebarState;
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const GPUI_PREFS_FILE: &str = "gpui-prefs.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePreference {
    System,
    Light,
    #[default]
    Dark,
}

impl ThemePreference {
    pub const ALL: [(ThemePreference, &'static str); 3] = [
        (ThemePreference::System, "System"),
        (ThemePreference::Light, "Light"),
        (ThemePreference::Dark, "Dark"),
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "system" | "auto" => Some(Self::System),
            "light" => Some(Self::Light),
            "dark" | "ash" | "ash-dark" => Some(Self::Dark),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppPrefs {
    #[serde(default)]
    pub theme: ThemePreference,
    #[serde(default = "default_true")]
    pub left_sidebar_open: bool,
    #[serde(default = "default_true")]
    pub right_sidebar_open: bool,
    #[serde(default = "default_left_width")]
    pub left_sidebar_width: f32,
    #[serde(default = "default_right_width")]
    pub right_sidebar_width: f32,
    #[serde(default)]
    pub last_active_project: Option<String>,
    #[serde(default)]
    pub window_width: Option<f32>,
    #[serde(default)]
    pub window_height: Option<f32>,
}

fn default_true() -> bool {
    true
}

fn default_left_width() -> f32 {
    SidebarState::default().left_width
}

fn default_right_width() -> f32 {
    SidebarState::default().right_width
}

impl Default for AppPrefs {
    fn default() -> Self {
        let s = SidebarState::default();
        Self {
            theme: ThemePreference::default(),
            left_sidebar_open: s.left_open,
            right_sidebar_open: s.right_open,
            left_sidebar_width: s.left_width,
            right_sidebar_width: s.right_width,
            last_active_project: None,
            window_width: None,
            window_height: None,
        }
    }
}

impl AppPrefs {
    pub fn sanitized(mut self) -> Self {
        let mut sb = SidebarState {
            left_open: self.left_sidebar_open,
            right_open: self.right_sidebar_open,
            ..SidebarState::default()
        };
        sb.set_left_width(self.left_sidebar_width);
        sb.set_right_width(self.right_sidebar_width);
        self.left_sidebar_width = sb.left_width;
        self.right_sidebar_width = sb.right_width;

        self.window_width = self
            .window_width
            .filter(|w| w.is_finite())
            .map(|w| w.clamp(640.0, 3840.0));
        self.window_height = self
            .window_height
            .filter(|h| h.is_finite())
            .map(|h| h.clamp(480.0, 2160.0));
        self.last_active_project = self.last_active_project.filter(|id| !id.trim().is_empty());
        self
    }

    pub fn sidebar_state(&self) -> SidebarState {
        let mut s = SidebarState {
            left_open: self.left_sidebar_open,
            right_open: self.right_sidebar_open,
            ..SidebarState::default()
        };
        s.set_left_width(self.left_sidebar_width);
        s.set_right_width(self.right_sidebar_width);
        s
    }

    pub fn apply_sidebar(&mut self, s: SidebarState) {
        self.left_sidebar_open = s.left_open;
        self.right_sidebar_open = s.right_open;
        self.left_sidebar_width = s.left_width;
        self.right_sidebar_width = s.right_width;
    }

    pub fn window_size(&self) -> (f32, f32) {
        let s = self.clone().sanitized();
        (
            s.window_width.unwrap_or(1280.0),
            s.window_height.unwrap_or(820.0),
        )
    }
}

/// Loads persisted GPUI preferences from `path`, falling back to defaults if the file is
/// missing, unreadable, or contains invalid JSON.
pub fn load_prefs(path: &Path) -> AppPrefs {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<AppPrefs>(raw.trim_start_matches('\u{feff}')).ok())
        .map(AppPrefs::sanitized)
        .unwrap_or_default()
}

/// Persists GPUI preferences atomically as formatted JSON at `path`.
pub fn save_prefs(path: &Path, prefs: &AppPrefs) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let clean = prefs.clone().sanitized();
    let json = serde_json::to_string_pretty(&clean)
        .map_err(|e| format!("cannot serialize gpui prefs: {e}"))?;
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, &json).is_ok() {
        if std::fs::rename(&tmp, path).is_ok() {
            return Ok(());
        }
        let _ = std::fs::remove_file(&tmp);
    }
    std::fs::write(path, json).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_preference_parses_and_serializes() {
        assert_eq!(
            ThemePreference::parse("system"),
            Some(ThemePreference::System)
        );
        assert_eq!(
            ThemePreference::parse("LIGHT"),
            Some(ThemePreference::Light)
        );
        assert_eq!(
            ThemePreference::parse("ash-dark"),
            Some(ThemePreference::Dark)
        );
        assert_eq!(ThemePreference::parse("bad"), None);
    }

    #[test]
    fn prefs_round_trip_and_clamp() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(GPUI_PREFS_FILE);
        let prefs = AppPrefs {
            theme: ThemePreference::System,
            left_sidebar_open: false,
            right_sidebar_open: true,
            left_sidebar_width: 310.0,
            right_sidebar_width: 999.0,
            last_active_project: Some("019a4000-0000-7000-8000-000000000011".into()),
            window_width: Some(1440.0),
            window_height: Some(100.0),
        };
        save_prefs(&path, &prefs).unwrap();
        let loaded = load_prefs(&path);
        assert_eq!(loaded.theme, ThemePreference::System);
        assert!(!loaded.left_sidebar_open);
        assert!(loaded.right_sidebar_open);
        assert_eq!(loaded.left_sidebar_width, 310.0);
        assert_eq!(loaded.right_sidebar_width, SidebarState::RIGHT_MAX);
        assert_eq!(
            loaded.last_active_project.as_deref(),
            Some("019a4000-0000-7000-8000-000000000011")
        );
        assert_eq!(loaded.window_width, Some(1440.0));
        assert_eq!(loaded.window_height, Some(480.0));
    }

    #[test]
    fn corrupt_or_missing_prefs_fall_back_to_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.json");
        assert_eq!(load_prefs(&missing), AppPrefs::default());

        let corrupt = dir.path().join(GPUI_PREFS_FILE);
        std::fs::write(&corrupt, "{ broken json").unwrap();
        assert_eq!(load_prefs(&corrupt), AppPrefs::default());
    }
}
