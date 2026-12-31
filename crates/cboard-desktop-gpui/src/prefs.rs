use crate::{model::SidebarState, narrow::MIN_WINDOW, notebooks_model::InkPresets};
use cboard_graph_layout::GraphFilters;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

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

/// The Graph tab's display settings. The other graph filters are not saved.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct GraphDisplay {
    pub show_arrows: bool,
    pub label_threshold: f64,
    pub node_size_scale: f64,
}

impl Default for GraphDisplay {
    fn default() -> Self {
        let f = GraphFilters::default();
        Self {
            show_arrows: f.show_arrows,
            label_threshold: f.label_threshold,
            node_size_scale: f.node_size_scale,
        }
    }
}

impl GraphDisplay {
    /// A value outside its slider's range, or not finite, goes back to the default.
    pub fn sanitized(mut self) -> Self {
        let def = Self::default();
        if !(0.0..=1.0).contains(&self.label_threshold) {
            self.label_threshold = def.label_threshold;
        }
        if !(0.5..=2.0).contains(&self.node_size_scale) {
            self.node_size_scale = def.node_size_scale;
        }
        self
    }
}

/// Lenient, value by value, so a damaged entry never costs the rest of the prefs file.
impl<'de> Deserialize<'de> for GraphDisplay {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        let saved = Value::deserialize(de)?;
        let def = Self::default();
        let number = |name, fallback| saved.get(name).and_then(Value::as_f64).unwrap_or(fallback);
        Ok(Self {
            show_arrows: saved
                .get("show_arrows")
                .and_then(Value::as_bool)
                .unwrap_or(def.show_arrows),
            label_threshold: number("label_threshold", def.label_threshold),
            node_size_scale: number("node_size_scale", def.node_size_scale),
        }
        .sanitized())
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
    /// Closing the window keeps cboard running in the tray.
    #[serde(default = "default_true")]
    pub close_to_tray: bool,
    #[serde(default)]
    pub last_active_project: Option<String>,
    #[serde(default, deserialize_with = "deserialize_optional_relay_url")]
    pub default_relay_url: Option<String>,
    #[serde(default)]
    pub window_width: Option<f32>,
    #[serde(default)]
    pub window_height: Option<f32>,
    /// The width and eraser sizes of the Notebooks ribbon.
    #[serde(default)]
    pub ink_presets: InkPresets,
    /// The sizes of Annotate (margin ink) on Documents; nothing is shared with `ink_presets`.
    #[serde(default)]
    pub annotate_ink_presets: InkPresets,
    #[serde(default)]
    pub graph_display: GraphDisplay,
    /// By project, the graph revision last seen in "Changes"; the latest looked at is last.
    #[serde(default, deserialize_with = "deserialize_graph_seen")]
    pub graph_seen: Vec<(String, i64)>,
    /// Ask at start and once a day whether a newer release exists.
    #[serde(
        default = "default_true",
        deserialize_with = "deserialize_on_unless_false"
    )]
    pub check_for_updates: bool,
    /// On a touch screen, one finger draws instead of moving the page: for people without a pen.
    #[serde(default)]
    pub draw_with_finger: bool,
    /// The `cboard` command the user asked the app to keep up to date.
    #[serde(default, deserialize_with = "deserialize_optional_path")]
    pub cli_tool: Option<PathBuf>,
}

const GRAPH_SEEN_CAP: usize = 100;

/// A damaged entry is dropped, and costs nothing else in the file.
fn deserialize_graph_seen<'de, D: serde::Deserializer<'de>>(
    de: D,
) -> Result<Vec<(String, i64)>, D::Error> {
    let entries = match Value::deserialize(de)? {
        Value::Array(entries) => entries,
        _ => Vec::new(),
    };
    Ok(entries
        .into_iter()
        .filter_map(|e| serde_json::from_value(e).ok())
        .collect())
}

fn default_true() -> bool {
    true
}

/// A damaged switch is on, and costs nothing else in the file.
fn deserialize_on_unless_false<'de, D: serde::Deserializer<'de>>(de: D) -> Result<bool, D::Error> {
    Ok(Value::deserialize(de)?.as_bool().unwrap_or(true))
}

fn default_left_width() -> f32 {
    SidebarState::default().left_width
}

fn default_right_width() -> f32 {
    SidebarState::default().right_width
}

fn sanitize_relay_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn deserialize_optional_relay_url<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let val = Value::deserialize(deserializer)?;
    Ok(match val {
        Value::String(s) => sanitize_relay_url(&s),
        _ => None,
    })
}

fn deserialize_optional_path<'de, D>(deserializer: D) -> Result<Option<PathBuf>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let path = Value::deserialize(deserializer)?
        .as_str()
        .map(PathBuf::from);
    Ok(path.filter(|p| p.is_absolute()))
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
            close_to_tray: true,
            last_active_project: None,
            default_relay_url: None,
            window_width: None,
            window_height: None,
            ink_presets: InkPresets::default(),
            annotate_ink_presets: InkPresets::default(),
            graph_display: GraphDisplay::default(),
            graph_seen: Vec::new(),
            check_for_updates: true,
            draw_with_finger: false,
            cli_tool: None,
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
            .map(|w| w.clamp(MIN_WINDOW.0, 3840.0));
        self.window_height = self
            .window_height
            .filter(|h| h.is_finite())
            .map(|h| h.clamp(MIN_WINDOW.1, 2160.0));
        self.ink_presets = self.ink_presets.sanitized();
        self.annotate_ink_presets = self.annotate_ink_presets.sanitized();
        self.graph_display = self.graph_display.sanitized();
        self.last_active_project = self.last_active_project.filter(|id| !id.trim().is_empty());
        self.default_relay_url = self
            .default_relay_url
            .as_deref()
            .and_then(sanitize_relay_url);
        self
    }

    pub fn graph_seen(&self, project: &str) -> Option<i64> {
        let found = self.graph_seen.iter().find(|(p, _)| p == project);
        found.map(|(_, revision)| *revision)
    }

    /// Saves what was seen. `projects` are those that exist; an empty list is not known yet.
    pub fn see_graph<'a>(
        &mut self,
        project: &str,
        revision: i64,
        projects: impl Iterator<Item = &'a str>,
    ) {
        let known: Vec<&str> = projects.collect();
        self.graph_seen
            .retain(|(p, _)| p != project && (known.is_empty() || known.contains(&p.as_str())));
        self.graph_seen.push((project.to_owned(), revision));
        let over = self.graph_seen.len().saturating_sub(GRAPH_SEEN_CAP);
        self.graph_seen.drain(..over);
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
            close_to_tray: false,
            last_active_project: Some("019a4000-0000-7000-8000-000000000011".into()),
            default_relay_url: None,
            window_width: Some(1440.0),
            window_height: Some(100.0),
            ink_presets: InkPresets::default(),
            annotate_ink_presets: InkPresets::default(),
            graph_display: GraphDisplay::default(),
            graph_seen: vec![("p".into(), 3)],
            check_for_updates: true,
            draw_with_finger: false,
            cli_tool: None,
        };
        save_prefs(&path, &prefs).unwrap();
        let loaded = load_prefs(&path);
        assert_eq!(loaded.theme, ThemePreference::System);
        assert!(!loaded.left_sidebar_open);
        assert!(!loaded.close_to_tray);
        assert!(loaded.right_sidebar_open);
        assert_eq!(loaded.left_sidebar_width, 310.0);
        assert_eq!(loaded.right_sidebar_width, SidebarState::RIGHT_MAX);
        assert_eq!(
            loaded.last_active_project.as_deref(),
            Some("019a4000-0000-7000-8000-000000000011")
        );
        assert_eq!(loaded.window_width, Some(1440.0));
        assert_eq!(loaded.window_height, Some(MIN_WINDOW.1));
    }

    #[test]
    fn graph_seen_is_capped_and_forgets_projects_that_are_gone() {
        let mut p = AppPrefs::default();
        for i in 0..GRAPH_SEEN_CAP + 2 {
            p.see_graph(&format!("p{i}"), i as i64, std::iter::empty());
        }
        assert_eq!(p.graph_seen.len(), GRAPH_SEEN_CAP);
        assert_eq!((p.graph_seen("p1"), p.graph_seen("p2")), (None, Some(2)));
        // Looked at again: it is now the last to go.
        p.see_graph("p2", 9, std::iter::empty());
        p.see_graph("new", 1, std::iter::empty());
        assert_eq!((p.graph_seen("p2"), p.graph_seen("p3")), (Some(9), None));
        p.see_graph("new", 4, ["p2", "new"].into_iter());
        assert_eq!(p.graph_seen, [("p2".into(), 9), ("new".into(), 4)]);

        let damaged: AppPrefs =
            serde_json::from_str(r#"{"graph_seen": [["a", 3], 7, ["b", "x"]]}"#).unwrap();
        assert_eq!(damaged.graph_seen, [("a".into(), 3)]);
        let old: AppPrefs = serde_json::from_str("{}").unwrap();
        assert!(old.graph_seen.is_empty());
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

    const PEN: [f64; 3] = [2.0, 4.0, 8.0];
    const HIGHLIGHTER: [f64; 3] = [12.0, 24.0, 48.0];
    const ERASER: [f64; 3] = [6.0, 12.0, 24.0];

    /// Loads a prefs file with a light theme, a 310 px sidebar and `ink_presets` as given.
    fn load_with(ink_presets: &str) -> AppPrefs {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(GPUI_PREFS_FILE);
        let text = format!(
            r#"{{"theme": "light", "left_sidebar_width": 310.0{}{ink_presets}}}"#,
            if ink_presets.is_empty() { "" } else { ", " }
        );
        std::fs::write(&path, text).unwrap();
        load_prefs(&path)
    }

    fn others_kept(p: &AppPrefs, what: &str) {
        assert_eq!(p.theme, ThemePreference::Light, "{what}");
        assert_eq!(p.left_sidebar_width, 310.0, "{what}");
    }

    #[test]
    fn ink_presets_round_trip_through_the_prefs_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(GPUI_PREFS_FILE);
        let prefs = AppPrefs {
            theme: ThemePreference::Light,
            ink_presets: InkPresets {
                pen: [1.0, 5.0, 24.0],
                highlighter: [4.0, 30.0, 64.0],
                eraser: [2.0, 17.0, 64.0],
            },
            ..AppPrefs::default()
        };
        save_prefs(&path, &prefs).unwrap();
        assert_eq!(load_prefs(&path), prefs);
    }

    #[test]
    fn a_prefs_file_from_before_the_ink_presets_loads_with_the_defaults() {
        let p = load_with("");
        others_kept(&p, "old file");
        assert!(p.close_to_tray);
        assert_eq!(p.ink_presets.pen, PEN);
        assert_eq!(p.ink_presets.highlighter, HIGHLIGHTER);
        assert_eq!(p.ink_presets.eraser, ERASER);
    }

    #[test]
    fn a_malformed_ink_preset_falls_back_alone_and_keeps_the_other_prefs() {
        for whole in [
            "null",
            "7",
            "\"big\"",
            "[]",
            "[1, 2, 3]",
            "{}",
            r#"{"extra": 1}"#,
        ] {
            let p = load_with(&format!(r#""ink_presets": {whole}"#));
            others_kept(&p, whole);
            assert_eq!(
                (
                    p.ink_presets.pen,
                    p.ink_presets.highlighter,
                    p.ink_presets.eraser
                ),
                (PEN, HIGHLIGHTER, ERASER),
                "{whole}"
            );
        }
        // One bad slot or one bad list: the rest of the file's sizes still count.
        for (pen, want) in [
            ("null", PEN),
            ("5", PEN),
            (r#""wide""#, PEN),
            ("[]", PEN),
            (r#"[3, "wide", 9]"#, [3.0, 4.0, 9.0]),
            // What serde_json writes for NaN and the infinities.
            ("[null, 5, 9]", [2.0, 5.0, 9.0]),
            ("[3, 5, [9]]", [3.0, 5.0, 8.0]),
            ("[true, {}, 9]", [2.0, 4.0, 9.0]),
        ] {
            let p = load_with(&format!(
                r#""ink_presets": {{"pen": {pen}, "highlighter": [16, 32, 40], "eraser": [3, 9, 30]}}"#
            ));
            others_kept(&p, pen);
            assert_eq!(p.ink_presets.pen, want, "{pen}");
            assert_eq!(p.ink_presets.highlighter, [16.0, 32.0, 40.0], "{pen}");
            assert_eq!(p.ink_presets.eraser, [3.0, 9.0, 30.0], "{pen}");
        }
        // A list of the wrong length: each slot is the file's or its default, and a slot the file
        // does not have is the default.
        for (pen, slots) in [("[3, 5]", 2), ("[3, 5, 9, 11]", 3)] {
            let p = load_with(&format!(
                r#""ink_presets": {{"pen": {pen}, "eraser": [3, 9, 30]}}"#
            ));
            others_kept(&p, pen);
            for (i, got) in p.ink_presets.pen.into_iter().enumerate() {
                let from_file = i < slots && got == [3.0, 5.0, 9.0][i];
                assert!(got == PEN[i] || from_file, "{pen} slot {i}: {got}");
            }
            assert_eq!(
                p.ink_presets.highlighter, HIGHLIGHTER,
                "{pen}: missing list"
            );
            assert_eq!(p.ink_presets.eraser, [3.0, 9.0, 30.0], "{pen}");
        }
    }

    #[test]
    fn ink_presets_out_of_range_are_clamped_on_load_and_on_save() {
        let p = load_with(
            r#""ink_presets": {"pen": [0, -3, 500], "highlighter": [1, 24, 65], "eraser": [1, 12, 1e300]}"#,
        );
        others_kept(&p, "out of range");
        assert_eq!(p.ink_presets.pen, [1.0, 1.0, 24.0]);
        assert_eq!(p.ink_presets.highlighter, [4.0, 24.0, 64.0]);
        assert_eq!(p.ink_presets.eraser, [2.0, 12.0, 64.0]);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(GPUI_PREFS_FILE);
        let wild = InkPresets {
            pen: [f64::NAN, 4.0, 99.0],
            ..p.ink_presets
        };
        let prefs = AppPrefs {
            theme: ThemePreference::Light,
            ink_presets: wild,
            ..AppPrefs::default()
        };
        save_prefs(&path, &prefs).unwrap();
        let back = load_prefs(&path);
        assert_eq!(back.theme, ThemePreference::Light);
        assert_eq!(
            back.ink_presets.pen,
            [2.0, 4.0, 24.0],
            "NaN is the slot's default"
        );
    }

    /// Sizes that differ from the defaults and from [`ANNOTATE`] in every slot.
    const NOTEBOOKS: InkPresets = InkPresets {
        pen: [3.0, 5.0, 9.0],
        highlighter: [16.0, 32.0, 40.0],
        eraser: [4.0, 10.0, 30.0],
    };
    const ANNOTATE: InkPresets = InkPresets {
        pen: [1.0, 7.0, 24.0],
        highlighter: [4.0, 20.0, 64.0],
        eraser: [2.0, 17.0, 50.0],
    };

    fn json_of(p: &InkPresets) -> String {
        serde_json::to_string(p).unwrap()
    }

    #[test]
    fn notebooks_and_annotate_sizes_are_saved_side_by_side() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(GPUI_PREFS_FILE);
        for (ink_presets, annotate_ink_presets) in [
            (NOTEBOOKS, ANNOTATE),
            (NOTEBOOKS, InkPresets::default()),
            (InkPresets::default(), ANNOTATE),
        ] {
            let prefs = AppPrefs {
                theme: ThemePreference::Light,
                ink_presets,
                annotate_ink_presets,
                ..AppPrefs::default()
            };
            save_prefs(&path, &prefs).unwrap();
            assert_eq!(load_prefs(&path), prefs);
        }
    }

    #[test]
    fn a_prefs_file_without_annotate_sizes_gives_them_the_defaults_not_the_notebooks_ones() {
        let p = load_with(&format!(r#""ink_presets": {}"#, json_of(&NOTEBOOKS)));
        others_kept(&p, "no annotate sizes");
        assert_eq!(p.ink_presets, NOTEBOOKS);
        assert_eq!(p.annotate_ink_presets, InkPresets::default());
        // The other way round too.
        let p = load_with(&format!(
            r#""annotate_ink_presets": {}"#,
            json_of(&ANNOTATE)
        ));
        others_kept(&p, "no notebooks sizes");
        assert_eq!(p.ink_presets, InkPresets::default());
        assert_eq!(p.annotate_ink_presets, ANNOTATE);
    }

    #[test]
    fn malformed_annotate_sizes_fall_back_alone_and_keep_the_other_prefs() {
        let load = |annotate: &str| {
            let p = load_with(&format!(
                r#""ink_presets": {}, "annotate_ink_presets": {annotate}"#,
                json_of(&NOTEBOOKS)
            ));
            others_kept(&p, annotate);
            assert_eq!(p.ink_presets, NOTEBOOKS, "{annotate}");
            p.annotate_ink_presets
        };
        for whole in ["null", "7", "\"big\"", "[]", "[1, 2, 3]", "{}"] {
            assert_eq!(load(whole), InkPresets::default(), "{whole}");
        }
        // One bad slot or list costs only itself.
        let got = load(r#"{"pen": [1, "wide", 24], "highlighter": 5, "eraser": [2, 17, 50]}"#);
        assert_eq!(got.pen, [1.0, 4.0, 24.0]);
        assert_eq!(got.highlighter, HIGHLIGHTER);
        assert_eq!(got.eraser, [2.0, 17.0, 50.0]);
    }

    #[test]
    fn malformed_notebooks_sizes_leave_the_annotate_sizes_alone() {
        for whole in ["null", "7", "[1, 2, 3]", r#"{"pen": "wide"}"#] {
            let p = load_with(&format!(
                r#""ink_presets": {whole}, "annotate_ink_presets": {}"#,
                json_of(&ANNOTATE)
            ));
            others_kept(&p, whole);
            assert_eq!(p.ink_presets, InkPresets::default(), "{whole}");
            assert_eq!(p.annotate_ink_presets, ANNOTATE, "{whole}");
        }
    }

    #[test]
    fn annotate_sizes_out_of_range_are_clamped_on_load_and_on_save() {
        let p = load_with(
            r#""annotate_ink_presets": {"pen": [0, -3, 500], "highlighter": [1, 24, 65], "eraser": [1, 12, 1e300]}"#,
        );
        others_kept(&p, "out of range");
        let clamped = InkPresets {
            pen: [1.0, 1.0, 24.0],
            highlighter: [4.0, 24.0, 64.0],
            eraser: [2.0, 12.0, 64.0],
        };
        assert_eq!(p.annotate_ink_presets, clamped);

        // `sanitized` is what the app runs on its launch prefs, so it must cover these as well.
        let wild = AppPrefs {
            annotate_ink_presets: InkPresets {
                pen: [f64::NAN, 4.0, 99.0],
                ..clamped
            },
            ..AppPrefs::default()
        };
        let want = InkPresets {
            pen: [2.0, 4.0, 24.0],
            ..clamped
        };
        assert_eq!(wild.clone().sanitized().annotate_ink_presets, want);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(GPUI_PREFS_FILE);
        save_prefs(&path, &wild).unwrap();
        assert_eq!(load_prefs(&path).annotate_ink_presets, want);
    }

    #[test]
    fn default_relay_url_round_trips_trims_and_sanitizes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(GPUI_PREFS_FILE);

        let prefs = AppPrefs {
            default_relay_url: Some("  https://relay.example.com  ".into()),
            ..AppPrefs::default()
        };
        save_prefs(&path, &prefs).unwrap();
        assert_eq!(
            load_prefs(&path).default_relay_url.as_deref(),
            Some("https://relay.example.com")
        );

        for empty in ["", "   ", "\t\n"] {
            let p = AppPrefs {
                default_relay_url: Some(empty.into()),
                ..AppPrefs::default()
            };
            save_prefs(&path, &p).unwrap();
            assert_eq!(load_prefs(&path).default_relay_url, None, "{empty:?}");
        }
    }

    #[test]
    fn malformed_default_relay_url_falls_back_to_none_keeping_other_prefs() {
        for raw in ["null", "123", "true", "[]", "{}", r#""""#, r#""   ""#] {
            let p = load_with(&format!(r#""default_relay_url": {raw}"#));
            others_kept(&p, raw);
            assert_eq!(p.default_relay_url, None, "{raw}");
        }
    }

    #[test]
    fn graph_display_round_trips_through_the_prefs_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(GPUI_PREFS_FILE);
        let prefs = AppPrefs {
            graph_display: GraphDisplay {
                show_arrows: true,
                label_threshold: 0.25,
                node_size_scale: 1.5,
            },
            ..AppPrefs::default()
        };
        save_prefs(&path, &prefs).unwrap();
        assert_eq!(load_prefs(&path), prefs);
    }

    #[test]
    fn a_bad_graph_display_value_falls_back_alone_and_keeps_the_other_prefs() {
        let def = GraphDisplay::default();
        assert_eq!(
            (def.show_arrows, def.label_threshold, def.node_size_scale),
            (false, 0.60, 1.0)
        );
        for text in ["", r#""graph_display": null"#, r#""graph_display": 7"#] {
            let p = load_with(text);
            others_kept(&p, text);
            assert_eq!(p.graph_display, def, "{text}");
        }
        for bad in ["-0.1", "1.01", "null", "\"big\""] {
            let p = load_with(&format!(
                r#""graph_display": {{"show_arrows": true, "label_threshold": {bad}, "node_size_scale": 2.0}}"#
            ));
            others_kept(&p, bad);
            let kept = GraphDisplay {
                show_arrows: true,
                node_size_scale: 2.0,
                ..def
            };
            assert_eq!(p.graph_display, kept, "{bad}");
        }
        for bad in ["0.4", "2.5", "null", "true"] {
            let p = load_with(&format!(
                r#""graph_display": {{"show_arrows": "yes", "label_threshold": 0.0, "node_size_scale": {bad}}}"#
            ));
            others_kept(&p, bad);
            let kept = GraphDisplay {
                label_threshold: 0.0,
                ..def
            };
            assert_eq!(p.graph_display, kept, "{bad}");
        }
        for bad in [f64::NAN, f64::INFINITY] {
            let prefs = AppPrefs {
                graph_display: GraphDisplay {
                    label_threshold: bad,
                    node_size_scale: bad,
                    ..def
                },
                ..AppPrefs::default()
            };
            assert_eq!(prefs.sanitized().graph_display, def, "{bad}");
        }
    }

    #[test]
    fn the_update_check_switch_round_trips_and_a_bad_value_falls_back_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(GPUI_PREFS_FILE);
        let off = AppPrefs {
            check_for_updates: false,
            ..AppPrefs::default()
        };
        save_prefs(&path, &off).unwrap();
        assert_eq!(load_prefs(&path), off);
        for text in [
            "",
            r#""check_for_updates": null"#,
            r#""check_for_updates": "no""#,
            r#""check_for_updates": 0"#,
            r#""check_for_updates": {}"#,
        ] {
            let p = load_with(text);
            others_kept(&p, text);
            assert!(p.check_for_updates, "{text}");
        }
    }
    #[test]
    fn the_kept_command_round_trips_and_a_bad_value_keeps_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(GPUI_PREFS_FILE);
        let on = AppPrefs {
            cli_tool: Some(dir.path().join("cboard")),
            ..AppPrefs::default()
        };
        save_prefs(&path, &on).unwrap();
        assert_eq!(load_prefs(&path), on);
        for text in [
            "",
            r#""cli_tool": null"#,
            r#""cli_tool": true"#,
            r#""cli_tool": """#,
            r#""cli_tool": "cboard""#,
        ] {
            let p = load_with(text);
            others_kept(&p, text);
            assert_eq!(p.cli_tool, None, "{text}");
        }
    }
}
