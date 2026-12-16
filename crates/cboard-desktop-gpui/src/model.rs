use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    Home,
    Canvas,
    Notebooks,
    Documents,
    Graph,
    Settings,
}

impl Surface {
    pub const PROJECT_TABS: [(Surface, &'static str); 4] = [
        (Surface::Canvas, "Canvas"),
        (Surface::Notebooks, "Notebooks"),
        (Surface::Documents, "Documents"),
        (Surface::Graph, "Graph"),
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Home => "Home",
            Self::Canvas => "Canvas",
            Self::Notebooks => "Notebooks",
            Self::Documents => "Documents",
            Self::Graph => "Graph",
            Self::Settings => "Settings",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "home" => Some(Self::Home),
            "canvas" => Some(Self::Canvas),
            "notebooks" => Some(Self::Notebooks),
            "documents" => Some(Self::Documents),
            "graph" => Some(Self::Graph),
            "settings" => Some(Self::Settings),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsSection {
    #[default]
    General,
    Workspace,
    Appearance,
    MobileLan,
    RemoteRelay,
    Shortcuts,
    ServerMcp,
}

impl SettingsSection {
    pub const ALL: [(SettingsSection, &'static str); 7] = [
        (SettingsSection::General, "General"),
        (SettingsSection::Workspace, "Workspace"),
        (SettingsSection::Appearance, "Appearance"),
        (SettingsSection::MobileLan, "Mobile / LAN"),
        (SettingsSection::RemoteRelay, "Remote / Relay"),
        (SettingsSection::Shortcuts, "Keyboard shortcuts"),
        (SettingsSection::ServerMcp, "Server & MCP"),
    ];
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ProjectEntry {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub visibility: String,
    #[serde(default)]
    pub owner_id: String,
    #[serde(default)]
    pub archived: bool,
}

impl ProjectEntry {
    pub fn is_public(&self) -> bool {
        self.visibility == "public"
    }

    pub fn name(&self) -> &str {
        if self.title.trim().is_empty() {
            "Untitled project"
        } else {
            &self.title
        }
    }

    pub fn short_id(&self) -> &str {
        self.id.get(..8).unwrap_or(&self.id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProjectScope {
    #[default]
    All,
    Active,
    Public,
    Archived,
}

impl ProjectScope {
    pub const ALL: [(ProjectScope, &'static str); 4] = [
        (ProjectScope::All, "All"),
        (ProjectScope::Active, "Active"),
        (ProjectScope::Public, "Public"),
        (ProjectScope::Archived, "Archived"),
    ];
}

pub fn filter_projects<'a>(
    list: &'a [ProjectEntry],
    query: &str,
    scope: ProjectScope,
) -> Vec<&'a ProjectEntry> {
    let q = query.trim().to_ascii_lowercase();
    list.iter()
        .filter(|p| match scope {
            ProjectScope::All => !p.archived,
            ProjectScope::Active => !p.archived,
            ProjectScope::Public => !p.archived && p.is_public(),
            ProjectScope::Archived => p.archived,
        })
        .filter(|p| {
            q.is_empty()
                || p.name().to_ascii_lowercase().contains(&q)
                || p.id.to_ascii_lowercase().contains(&q)
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConnState {
    #[default]
    Connecting,
    Live,
    ReadOnly,
    Reconnecting,
    Offline,
}

impl ConnState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Connecting => "Connecting",
            Self::Live => "Live",
            Self::ReadOnly => "Read only",
            Self::Reconnecting => "Reconnecting",
            Self::Offline => "Offline",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SidebarState {
    pub left_open: bool,
    pub right_open: bool,
    pub left_width: f32,
    pub right_width: f32,
}

impl Default for SidebarState {
    fn default() -> Self {
        Self {
            left_open: true,
            right_open: true,
            left_width: 240.0,
            right_width: 260.0,
        }
    }
}

impl SidebarState {
    pub const LEFT_MIN: f32 = 180.0;
    pub const LEFT_MAX: f32 = 420.0;
    pub const RIGHT_MIN: f32 = 200.0;
    pub const RIGHT_MAX: f32 = 420.0;

    /// `Ctrl+\`: if either sidebar is open, collapse both; otherwise open both.
    pub fn toggle_both(&mut self) {
        let open = !(self.left_open || self.right_open);
        self.left_open = open;
        self.right_open = open;
    }

    pub fn set_left_width(&mut self, w: f32) {
        if w.is_finite() {
            self.left_width = w.clamp(Self::LEFT_MIN, Self::LEFT_MAX);
        }
    }

    pub fn set_right_width(&mut self, w: f32) {
        if w.is_finite() {
            self.right_width = w.clamp(Self::RIGHT_MIN, Self::RIGHT_MAX);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandKind {
    OpenProject(String),
    GoSurface(Surface),
    NewProject,
    NewPage,
    ToggleTheme,
    ToggleSidebars,
    ZoomFit,
    ZoomReset,
    ZoomIn,
    ZoomOut,
    Undo,
    Redo,
    RefreshProjects,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteCommand {
    pub id: String,
    pub group: &'static str,
    pub title: String,
    pub hint: &'static str,
    pub kind: CommandKind,
}

pub fn build_commands(
    projects: &[ProjectEntry],
    has_active_project: bool,
    is_dark: bool,
) -> Vec<PaletteCommand> {
    let mut cmds = vec![
        PaletteCommand {
            id: "nav:home".into(),
            group: "Navigate",
            title: "Go to Home (Projects)".into(),
            hint: "Hub",
            kind: CommandKind::GoSurface(Surface::Home),
        },
        PaletteCommand {
            id: "nav:settings".into(),
            group: "Navigate",
            title: "Open Settings".into(),
            hint: "Preferences",
            kind: CommandKind::GoSurface(Surface::Settings),
        },
        PaletteCommand {
            id: "action:new-project".into(),
            group: "Projects",
            title: "New Project…".into(),
            hint: "Create",
            kind: CommandKind::NewProject,
        },
        PaletteCommand {
            id: "action:theme".into(),
            group: "Appearance",
            title: if is_dark {
                "Switch to Neutral Light Theme".into()
            } else {
                "Switch to Ash Dark Theme".into()
            },
            hint: "Theme",
            kind: CommandKind::ToggleTheme,
        },
        PaletteCommand {
            id: "action:refresh".into(),
            group: "Workspace",
            title: "Refresh Projects".into(),
            hint: "Sync",
            kind: CommandKind::RefreshProjects,
        },
    ];

    if has_active_project {
        cmds.push(PaletteCommand {
            id: "action:new-page".into(),
            group: "Canvas",
            title: "New Canvas Page".into(),
            hint: "Create",
            kind: CommandKind::NewPage,
        });
        for (surface, label) in Surface::PROJECT_TABS {
            cmds.push(PaletteCommand {
                id: format!("surface:{label}"),
                group: "Surface",
                title: format!("Open {label}"),
                hint: label,
                kind: CommandKind::GoSurface(surface),
            });
        }
        cmds.push(PaletteCommand {
            id: "view:sidebars".into(),
            group: "Canvas",
            title: "Toggle Left & Right Sidebars".into(),
            hint: "Ctrl+\\",
            kind: CommandKind::ToggleSidebars,
        });
        cmds.push(PaletteCommand {
            id: "edit:undo".into(),
            group: "Canvas",
            title: "Undo".into(),
            hint: "Ctrl+Z",
            kind: CommandKind::Undo,
        });
        cmds.push(PaletteCommand {
            id: "edit:redo".into(),
            group: "Canvas",
            title: "Redo".into(),
            hint: "Ctrl+Shift+Z",
            kind: CommandKind::Redo,
        });
        cmds.push(PaletteCommand {
            id: "view:zoom-fit".into(),
            group: "Canvas",
            title: "Zoom to Fit Scene".into(),
            hint: "Shift+1",
            kind: CommandKind::ZoomFit,
        });
        cmds.push(PaletteCommand {
            id: "view:zoom-reset".into(),
            group: "Canvas",
            title: "Zoom to 100%".into(),
            hint: "Ctrl+0",
            kind: CommandKind::ZoomReset,
        });
        cmds.push(PaletteCommand {
            id: "view:zoom-in".into(),
            group: "Canvas",
            title: "Zoom In".into(),
            hint: "Ctrl++",
            kind: CommandKind::ZoomIn,
        });
        cmds.push(PaletteCommand {
            id: "view:zoom-out".into(),
            group: "Canvas",
            title: "Zoom Out".into(),
            hint: "Ctrl+-",
            kind: CommandKind::ZoomOut,
        });
    }

    for p in projects.iter().filter(|p| !p.archived) {
        cmds.push(PaletteCommand {
            id: format!("project:{}", p.id),
            group: "Projects",
            title: format!("Open project: {}", p.name()),
            hint: if p.is_public() { "Public" } else { "Private" },
            kind: CommandKind::OpenProject(p.id.clone()),
        });
    }

    cmds
}

pub fn filter_commands<'a>(commands: &'a [PaletteCommand], query: &str) -> Vec<&'a PaletteCommand> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return commands.iter().collect();
    }
    let terms: Vec<&str> = q.split_whitespace().collect();
    let mut scored: Vec<(u8, &'a PaletteCommand)> = commands
        .iter()
        .filter_map(|cmd| {
            let title = cmd.title.to_ascii_lowercase();
            let group = cmd.group.to_ascii_lowercase();
            let matches_all = terms.iter().all(|t| title.contains(t) || group.contains(t));
            if !matches_all {
                return None;
            }
            let rank = if title.starts_with(&q) {
                0
            } else if title.contains(&q) {
                1
            } else {
                2
            };
            Some((rank, cmd))
        })
        .collect();
    scored.sort_by_key(|(rank, _)| *rank);
    scored.into_iter().map(|(_, cmd)| cmd).collect()
}

pub fn step_selection(current: usize, count: usize, down: bool) -> usize {
    match (count, down) {
        (0, _) => 0,
        (_, true) => (current + 1) % count,
        (_, false) => (current + count - 1) % count,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_projects() -> Vec<ProjectEntry> {
        vec![
            ProjectEntry {
                id: "019a4000-0000-7000-8000-000000000001".into(),
                title: "Design System".into(),
                visibility: "private".into(),
                owner_id: "u1".into(),
                archived: false,
            },
            ProjectEntry {
                id: "019a4000-0000-7000-8000-000000000002".into(),
                title: "Public Roadmap".into(),
                visibility: "public".into(),
                owner_id: "u1".into(),
                archived: false,
            },
            ProjectEntry {
                id: "019a4000-0000-7000-8000-000000000003".into(),
                title: "Old Draft".into(),
                visibility: "private".into(),
                owner_id: "u1".into(),
                archived: true,
            },
        ]
    }

    #[test]
    fn filters_projects_by_scope_and_query() {
        let list = sample_projects();
        assert_eq!(filter_projects(&list, "", ProjectScope::All).len(), 2);
        assert_eq!(filter_projects(&list, "", ProjectScope::Public).len(), 1);
        assert_eq!(filter_projects(&list, "", ProjectScope::Archived).len(), 1);
        let hits = filter_projects(&list, "road", ProjectScope::All);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "Public Roadmap");
    }

    #[test]
    fn sidebar_toggle_both_and_clamping() {
        let mut s = SidebarState::default();
        assert!(s.left_open && s.right_open);
        s.toggle_both();
        assert!(!s.left_open && !s.right_open);
        s.toggle_both();
        assert!(s.left_open && s.right_open);

        s.left_open = false;
        s.toggle_both();
        assert!(!s.left_open && !s.right_open);

        s.set_left_width(50.0);
        assert_eq!(s.left_width, SidebarState::LEFT_MIN);
        s.set_left_width(900.0);
        assert_eq!(s.left_width, SidebarState::LEFT_MAX);
        s.set_right_width(f32::NAN);
        assert_eq!(s.right_width, 260.0);
    }

    #[test]
    fn command_palette_builds_and_filters() {
        let list = sample_projects();
        let cmds = build_commands(&list, true, true);
        let theme_hits = filter_commands(&cmds, "light");
        assert_eq!(theme_hits.len(), 1);
        assert_eq!(theme_hits[0].kind, CommandKind::ToggleTheme);

        let proj_hits = filter_commands(&cmds, "design");
        assert!(proj_hits
            .iter()
            .any(|c| c.kind == CommandKind::OpenProject(list[0].id.clone())));
        assert!(!proj_hits
            .iter()
            .any(|c| c.kind == CommandKind::OpenProject(list[2].id.clone())));
    }
}
