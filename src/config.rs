//! Settings file: TOML in the OS-standard config directory.
//!
//! Policy (see doc/requirements.md):
//! - Missing keys take defaults; unknown keys are ignored and reported.
//! - Saves are atomic (write temp file, then rename over the target).
//! - At startup a broken file is never overwritten: it is renamed to
//!   `config.toml.broken` and the app starts with defaults.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::filesystem::multi_rename::Rules;
use crate::filesystem::sort::SortOrder;

/// Current settings schema version.
pub const CURRENT_VERSION: u32 = 1;

const FILE_NAME: &str = "config.toml";
const APP_DIR: &str = "rust-pane";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

/// Accent color of both themes; the values are in `app/theme.rs`. No red
/// or orange: those mean errors, warnings and permanent actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Accent {
    #[default]
    Blue,
    Teal,
    Green,
    Violet,
    Magenta,
}

impl Accent {
    /// In the order of the ⚙ menu.
    pub const ALL: [Self; 5] = [
        Self::Blue,
        Self::Teal,
        Self::Green,
        Self::Violet,
        Self::Magenta,
    ];
}

/// UI zoom (`Cmd/Ctrl + +/-/0`) range kept on load.
pub const ZOOM_RANGE: (f32, f32) = (0.5, 3.0);
/// Sidebar width drag range in points.
pub const SIDEBAR_WIDTH_RANGE: (f32, f32) = (160.0, 320.0);
/// Left pane share of the pane area.
pub const SPLIT_RANGE: (f32, f32) = (0.15, 0.85);
/// Width range of a draggable list column (extension, size, modified).
pub const COLUMN_WIDTH_RANGE: (f32, f32) = (32.0, 400.0);
/// Thumbnail side in points (`Cmd/Ctrl+wheel` in the thumbnail view).
pub const THUMBNAIL_SIZE_RANGE: (f32, f32) = (64.0, 256.0);

/// Settings file contents. Paths are stored as UTF-8 strings: a path that
/// is not valid UTF-8 is left out when saving (see [`Settings::storable`]).
///
/// Window position and last paths are device-specific (left out of the
/// M4 export); the rest is preference.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub version: u32,
    pub theme: Theme,
    pub accent: Accent,
    pub show_hidden: bool,
    pub show_sidebar: bool,
    /// Default: on for Windows, off for macOS (the sidebar lists volumes).
    pub show_drive_tabs: bool,
    /// Folder tab bar also with one tab (Total Commander: "Show tab
    /// header also when there is only one tab"). Default on.
    pub show_tab_bar_always: bool,
    /// Ask before moving to the trash (permanent delete always asks).
    pub confirm_trash: bool,
    /// Windows: a right click opens Explorer's menu right away (empty
    /// space: the folder's menu); `Shift+right click` opens the app's.
    /// Default off: the app's menu, Explorer's under "더 보기".
    pub right_click_shell_menu: bool,
    pub zoom: f32,
    pub sidebar_width: f32,
    /// Left pane share of the pane area; double-click on the divider = 0.5.
    pub split: f32,
    /// 0 left, 1 right.
    pub active_pane: usize,
    /// Thumbnail side in points, shared by every thumbnail view.
    pub thumbnail_size: f32,
    /// Make thumbnails on network drives (reads whole image files over
    /// the network). Only Windows tells network drives apart so far.
    pub thumbnails_on_network: bool,
    /// Line numbers in the `F3` text preview.
    pub preview_line_numbers: bool,
    pub favorites: Vec<PathBuf>,
    // Tables last: TOML puts plain values of a table before its sub-tables.
    /// Shared by both panes; the name column takes the rest.
    pub columns: ColumnWidths,
    pub window: Option<WindowGeometry>,
    /// Left, then right. Missing entries start at the home folder.
    pub panes: Vec<PaneSettings>,
    /// `F4` apps (⚙ "F4 연결 앱…", or by hand). Left out of
    /// the M4 export (device-specific program paths).
    pub external_apps: ExternalApps,
    /// `Ctrl+M`: the last rules used and saved presets (in the export).
    pub multi_rename: MultiRenameSettings,
    /// `Alt+F7`: the last searches, newest first, at most
    /// [`SEARCH_HISTORY_MAX`] (2026-12-21, batch 2 item 12). Left out of
    /// the export (device-specific, like the last folders).
    pub search_history: Vec<SavedSearch>,
    /// Commands run from the command field, newest first, at most
    /// [`COMMAND_HISTORY_MAX`]. Left out of the export, like the searches.
    pub command_history: Vec<String>,
}

/// Commands kept in [`Settings::command_history`].
pub const COMMAND_HISTORY_MAX: usize = 20;

/// Searches kept in [`Settings::search_history`].
pub const SEARCH_HISTORY_MAX: usize = 10;

/// One search's fields as typed (not its start folder).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedSearch {
    pub name: String,
    pub name_regex: bool,
    pub name_case: bool,
    pub content: String,
    pub content_regex: bool,
    pub content_case: bool,
    pub subfolders: bool,
    pub depth: String,
    pub hidden: bool,
    pub kind: SearchKind,
    pub min_size: String,
    pub max_size: String,
    pub after: String,
    pub before: String,
}

impl Default for SavedSearch {
    fn default() -> Self {
        Self {
            name: String::new(),
            name_regex: false,
            name_case: false,
            content: String::new(),
            content_regex: false,
            content_case: false,
            subfolders: true,
            depth: String::new(),
            hidden: false,
            kind: SearchKind::Any,
            min_size: String::new(),
            max_size: String::new(),
            after: String::new(),
            before: String::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SearchKind {
    #[default]
    Any,
    Files,
    Folders,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MultiRenameSettings {
    /// Filled in when the window opens.
    pub last: Rules,
    pub presets: Vec<RenamePreset>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RenamePreset {
    pub name: String,
    pub rules: Rules,
}

/// `F4`: which program opens which files.
///
/// ```toml
/// [external_apps]
/// default = { program = "C:/Program Files/Notepad++/notepad++.exe" }
///
/// [[external_apps.apps]]
/// extensions = ["jpg", "png"]
/// program = "C:/Program Files/IrfanView/i_view64.exe"
/// args = ["%P"]
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ExternalApps {
    /// For files no entry of `apps` takes; unset: the OS default app.
    pub default: Option<ExternalApp>,
    /// The first entry listing a file's extension opens it.
    pub apps: Vec<ExternalApp>,
}

/// A program and its arguments. In `args`, `%P` stands for the file
/// paths: an argument that is exactly `%P` becomes one argument per file,
/// one containing `%P` is repeated per file with the path put in. With no
/// `%P` the paths go last. A macOS `.app` runs as `open -a <app> <files>`
/// (`args` not used). An entry without `program` is ignored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExternalApp {
    /// Without the dot, case ignored (`jpg`, `JPG`, `.jpg` all match).
    pub extensions: Vec<String>,
    pub program: PathBuf,
    pub args: Vec<String>,
}

impl Default for ExternalApp {
    fn default() -> Self {
        Self {
            extensions: Vec::new(),
            program: PathBuf::new(),
            args: vec!["%P".into()],
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: CURRENT_VERSION,
            theme: Theme::System,
            accent: Accent::Blue,
            show_hidden: false,
            show_sidebar: true,
            show_drive_tabs: cfg!(windows),
            show_tab_bar_always: true,
            confirm_trash: true,
            right_click_shell_menu: false,
            zoom: 1.0,
            sidebar_width: 200.0,
            split: 0.5,
            active_pane: 0,
            thumbnail_size: 128.0,
            thumbnails_on_network: false,
            preview_line_numbers: false,
            favorites: Vec::new(),
            columns: ColumnWidths::default(),
            window: None,
            panes: Vec::new(),
            external_apps: ExternalApps::default(),
            multi_rename: MultiRenameSettings::default(),
            search_history: Vec::new(),
            command_history: Vec::new(),
        }
    }
}

/// List column widths in points (zoom not applied).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ColumnWidths {
    pub extension: f32,
    pub size: f32,
    pub modified: f32,
}

impl Default for ColumnWidths {
    fn default() -> Self {
        Self {
            extension: 64.0,
            size: 84.0,
            modified: 128.0,
        }
    }
}

/// Window size and position in OS logical points (zoom not applied).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowGeometry {
    pub width: f32,
    pub height: f32,
    /// Outer position; not known on every platform (Wayland).
    pub x: Option<f32>,
    pub y: Option<f32>,
    pub maximized: bool,
}

impl Default for WindowGeometry {
    fn default() -> Self {
        Self {
            width: 1100.0,
            height: 700.0,
            x: None,
            y: None,
            maximized: false,
        }
    }
}

/// One pane's last state. History is per pane (shared by its tabs).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PaneSettings {
    /// The active tab's folder and sort. Also what files from before tabs
    /// hold, and what such an older app reads back.
    pub path: Option<PathBuf>,
    pub sort: SortOrder,
    /// Back stack, oldest first.
    pub back: Vec<PathBuf>,
    /// Forward stack, oldest first.
    pub forward: Vec<PathBuf>,
    /// Recent folders, newest first.
    pub recent: Vec<PathBuf>,
    /// Index into `tabs` of the active tab.
    pub active_tab: usize,
    /// Left to right. Empty: one tab from `path` and `sort`.
    pub tabs: Vec<TabSettings>,
}

/// One tab's last state.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TabSettings {
    pub path: Option<PathBuf>,
    pub sort: SortOrder,
    pub lock: TabLock,
    /// Folder of a free lock (the tab's name, where double click goes).
    pub lock_path: Option<PathBuf>,
    /// Name given with "이름 바꾸기/잠금…" (locked tabs only).
    pub name: Option<String>,
    pub view: ViewMode,
}

/// How a tab shows its folder (`Cmd/Ctrl+1/2/3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ViewMode {
    /// Rows with name, extension, size, date columns.
    #[default]
    Details,
    /// Names only, flowing in columns.
    List,
    /// A grid of pictures (images) and icons.
    Thumbnails,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TabLock {
    #[default]
    None,
    /// Moves open new tabs.
    Fixed,
    /// Moves freely, named after `lock_path`, cannot be closed.
    Free,
}

impl Settings {
    /// Out-of-range or non-finite numbers (hand edits) replaced by the
    /// nearest allowed value, or the default when not a number.
    pub fn sanitized(mut self) -> Self {
        let d = Self::default();
        self.zoom = clamp_or(self.zoom, ZOOM_RANGE, d.zoom);
        self.sidebar_width = clamp_or(self.sidebar_width, SIDEBAR_WIDTH_RANGE, d.sidebar_width);
        self.split = clamp_or(self.split, SPLIT_RANGE, d.split);
        self.thumbnail_size = clamp_or(self.thumbnail_size, THUMBNAIL_SIZE_RANGE, d.thumbnail_size);
        if self.active_pane > 1 {
            self.active_pane = 0;
        }
        let dc = ColumnWidths::default();
        let c = &mut self.columns;
        c.extension = clamp_or(c.extension, COLUMN_WIDTH_RANGE, dc.extension);
        c.size = clamp_or(c.size, COLUMN_WIDTH_RANGE, dc.size);
        c.modified = clamp_or(c.modified, COLUMN_WIDTH_RANGE, dc.modified);
        if let Some(w) = self.window.as_mut() {
            let dw = WindowGeometry::default();
            w.width = clamp_or(w.width, (800.0, 16384.0), dw.width);
            w.height = clamp_or(w.height, (500.0, 16384.0), dw.height);
            w.x = w.x.filter(|v| v.is_finite());
            w.y = w.y.filter(|v| v.is_finite());
        }
        self
    }

    /// A copy without paths TOML cannot hold (not valid UTF-8): a pane
    /// whose path is dropped starts at home next time.
    pub fn storable(&self) -> Self {
        let mut s = self.clone();
        s.favorites.retain(|p| is_storable(p));
        for pane in &mut s.panes {
            pane.path = pane.path.take().filter(|p| is_storable(p));
            for list in [&mut pane.back, &mut pane.forward, &mut pane.recent] {
                list.retain(|p| is_storable(p));
            }
            // A tab whose folder cannot be written is left out; the active
            // index follows the tabs that stay.
            let active = pane.active_tab;
            let mut kept = 0;
            let mut new_active = 0;
            let mut tabs = Vec::new();
            for (i, mut tab) in std::mem::take(&mut pane.tabs).into_iter().enumerate() {
                if !tab.path.as_deref().is_some_and(is_storable) {
                    continue;
                }
                if i <= active {
                    new_active = kept;
                }
                if !tab.lock_path.as_deref().is_none_or(is_storable) {
                    tab.lock = TabLock::None;
                    tab.lock_path = None;
                }
                tabs.push(tab);
                kept += 1;
            }
            pane.active_tab = new_active;
            pane.tabs = tabs;
        }
        s
    }
}

fn clamp_or(v: f32, (lo, hi): (f32, f32), default: f32) -> f32 {
    if v.is_finite() {
        v.clamp(lo, hi)
    } else {
        default
    }
}

/// Whether `path` can be written to the settings file.
pub fn is_storable(path: &Path) -> bool {
    path.to_str().is_some()
}

/// Result of a successful parse.
#[derive(Debug, Clone, PartialEq)]
pub struct Parsed {
    pub settings: Settings,
    /// Top-level keys the current version does not know, sorted.
    pub unknown_keys: Vec<String>,
    /// Hand-edited sections that did not parse and were left out (their
    /// defaults apply). A typo there must not reset every setting.
    pub invalid_keys: Vec<String>,
}

/// Section only edited by hand: checked on its own, so a mistake in it
/// drops that section instead of the whole file.
const EXTERNAL_APPS: &str = "external_apps";
/// Holds hand-made patterns (presets): a bad one must not cost the rest.
const MULTI_RENAME: &str = "multi_rename";
/// Typed search fields: a bad entry must not cost the rest of the file.
const SEARCH_HISTORY: &str = "search_history";
const COMMAND_HISTORY: &str = "command_history";

#[derive(Debug)]
pub enum ConfigError {
    Io(io::Error),
    Parse(toml::de::Error),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "settings file I/O error: {e}"),
            Self::Parse(e) => write!(f, "settings file is not valid: {e}"),
        }
    }
}

impl std::error::Error for ConfigError {}

impl From<io::Error> for ConfigError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// `<config dir>/rust-pane/config.toml`: `%APPDATA%` on Windows,
/// `~/Library/Application Support` on macOS, `~/.config` on Linux (dev only).
pub fn default_path() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|d| d.config_dir().join(APP_DIR).join(FILE_NAME))
}

pub fn parse(text: &str) -> Result<Parsed, ConfigError> {
    let mut table: toml::Table = toml::from_str(text).map_err(ConfigError::Parse)?;
    let mut invalid_keys = Vec::new();
    type Parses = fn(&toml::Value) -> bool;
    let sections: [(&str, Parses); 4] = [
        (EXTERNAL_APPS, |v| {
            ExternalApps::deserialize(v.clone()).is_ok()
        }),
        (MULTI_RENAME, |v| {
            MultiRenameSettings::deserialize(v.clone()).is_ok()
        }),
        (SEARCH_HISTORY, |v| {
            Vec::<SavedSearch>::deserialize(v.clone()).is_ok()
        }),
        (COMMAND_HISTORY, |v| {
            Vec::<String>::deserialize(v.clone()).is_ok()
        }),
    ];
    for (key, parses) in sections {
        if table.get(key).is_some_and(|v| !parses(v)) {
            table.remove(key);
            invalid_keys.push(key.to_string());
        }
    }
    let known = known_keys();
    let mut unknown_keys: Vec<String> = table
        .keys()
        .filter(|k| !known.contains(k))
        .cloned()
        .collect();
    unknown_keys.sort();
    let settings = Settings::deserialize(table)
        .map_err(ConfigError::Parse)?
        .sanitized();
    Ok(Parsed {
        settings,
        unknown_keys,
        invalid_keys,
    })
}

/// Paths that are not valid UTF-8 are left out (see [`Settings::storable`]).
pub fn to_toml(settings: &Settings) -> String {
    toml::to_string(&settings.storable()).expect("storable settings always serialize to TOML")
}

/// Reads and parses `path`. `Ok(None)` if the file does not exist.
pub fn load(path: &Path) -> Result<Option<Parsed>, ConfigError> {
    match fs::read_to_string(path) {
        Ok(text) => parse(&text).map(Some),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Writes atomically: a sibling temp file, then rename over `path`.
/// Creates the parent directory if needed.
pub fn save(path: &Path, settings: &Settings) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    write_atomic(path, &to_toml(settings))
}

fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    let tmp = sibling(path, ".tmp");
    fs::write(&tmp, text)?;
    fs::rename(&tmp, path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// Top-level keys left out of an export, and kept from the running app on
/// import: they belong to one device (window place, last folders, tabs
/// and history, active pane, `F4` program paths, the search history).
const DEVICE_KEYS: [&str; 6] = [
    "window",
    "panes",
    "active_pane",
    EXTERNAL_APPS,
    SEARCH_HISTORY,
    COMMAND_HISTORY,
];

/// `settings` without [`DEVICE_KEYS`], as an export file holds it.
pub fn export_toml(settings: &Settings) -> String {
    let mut table =
        toml::Table::try_from(settings.storable()).expect("storable settings always serialize");
    for key in DEVICE_KEYS {
        table.remove(key);
    }
    toml::to_string(&table).expect("a TOML table always serializes")
}

/// Writes [`export_toml`] to `path` (atomic, like [`save`]).
pub fn export(path: &Path, settings: &Settings) -> io::Result<()> {
    write_atomic(path, &export_toml(settings))
}

/// A settings file read for import, ready to apply.
#[derive(Debug, Clone, PartialEq)]
pub struct Import {
    /// The file's settings over `current`'s device keys. Keys the file
    /// leaves out take their defaults: import replaces, it does not merge.
    pub settings: Settings,
    /// Keys this version does not know, ignored.
    pub unknown_keys: Vec<String>,
    /// Sections that did not parse, left at their defaults.
    pub invalid_keys: Vec<String>,
    /// Written by a newer version of the app.
    pub newer_version: bool,
}

#[derive(Debug)]
pub enum ImportError {
    Read(io::Error),
    /// Not valid TOML, or a known key with a wrong value.
    Parse(toml::de::Error),
    /// Valid TOML without any settings key (another app's file): taking
    /// it would reset every setting.
    NotSettings,
}

/// Reads `path` for import over `current` (the running app's settings).
pub fn read_import(path: &Path, current: &Settings) -> Result<Import, ImportError> {
    let text = fs::read_to_string(path).map_err(ImportError::Read)?;
    let table: toml::Table = toml::from_str(&text).map_err(ImportError::Parse)?;
    let known = known_keys();
    let is_preference = |k: &String| k != "version" && !DEVICE_KEYS.contains(&k.as_str());
    if !table.keys().any(|k| is_preference(k) && known.contains(k)) {
        return Err(ImportError::NotSettings);
    }
    let parsed = parse(&text).map_err(|e| match e {
        ConfigError::Parse(e) => ImportError::Parse(e),
        ConfigError::Io(e) => ImportError::Read(e),
    })?;
    let mut settings = parsed.settings;
    let newer_version = settings.version > CURRENT_VERSION;
    settings.version = CURRENT_VERSION;
    settings.window = current.window;
    settings.panes = current.panes.clone();
    settings.active_pane = current.active_pane;
    settings.external_apps = current.external_apps.clone();
    settings.search_history = current.search_history.clone();
    settings.command_history = current.command_history.clone();
    Ok(Import {
        settings,
        unknown_keys: parsed.unknown_keys,
        invalid_keys: parsed
            .invalid_keys
            .into_iter()
            .filter(|k| is_preference(k))
            .collect(),
        newer_version,
    })
}

/// Where [`backup`] copies `path` to.
pub fn backup_path(path: &Path) -> PathBuf {
    sibling(path, ".bak")
}

/// Copies the settings file to [`backup_path`] before an import, over an
/// older backup. `Ok(None)`: there is no file yet, nothing to keep.
pub fn backup(path: &Path) -> io::Result<Option<PathBuf>> {
    if !path.try_exists()? {
        return Ok(None);
    }
    let target = backup_path(path);
    fs::copy(path, &target)?;
    Ok(Some(target))
}

/// What happened while loading settings at startup.
#[derive(Debug)]
pub struct Startup {
    pub settings: Settings,
    pub unknown_keys: Vec<String>,
    /// See [`Parsed::invalid_keys`].
    pub invalid_keys: Vec<String>,
    /// Set when the file was broken and moved aside to this path.
    pub moved_broken_to: Option<PathBuf>,
    /// Problem to show in the status bar, if any.
    pub warning: Option<String>,
}

/// Startup load. Never fails and never overwrites the user's file:
/// - missing file → defaults
/// - unreadable file → defaults + warning, file left in place
/// - broken file → renamed to `config.toml.broken` (or `.broken.N` if taken),
///   defaults + warning
pub fn load_at_startup(path: &Path) -> Startup {
    let defaults = |warning: Option<String>, moved: Option<PathBuf>| Startup {
        settings: Settings::default(),
        unknown_keys: Vec::new(),
        invalid_keys: Vec::new(),
        moved_broken_to: moved,
        warning,
    };
    match load(path) {
        Ok(Some(parsed)) => Startup {
            settings: parsed.settings,
            unknown_keys: parsed.unknown_keys,
            invalid_keys: parsed.invalid_keys,
            moved_broken_to: None,
            warning: None,
        },
        Ok(None) => defaults(None, None),
        Err(e @ ConfigError::Io(_)) => defaults(Some(e.to_string()), None),
        Err(e @ ConfigError::Parse(_)) => match move_aside(path) {
            Ok(moved) => {
                let msg = format!("{e}; moved to {}", moved.display());
                defaults(Some(msg), Some(moved))
            }
            Err(io_err) => defaults(
                Some(format!("{e}; could not move it aside: {io_err}")),
                None,
            ),
        },
    }
}

fn known_keys() -> Vec<String> {
    // Every optional key filled, or `None` fields would count as unknown.
    let sample = Settings {
        window: Some(WindowGeometry::default()),
        ..Settings::default()
    };
    let table: toml::Table = toml::from_str(&to_toml(&sample)).expect("settings round-trip");
    table.keys().cloned().collect()
}

/// `path` with `suffix` appended to the file name (keeps OS string bytes).
fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}

fn move_aside(path: &Path) -> io::Result<PathBuf> {
    let mut target = sibling(path, ".broken");
    let mut n = 2;
    while target.try_exists()? {
        target = sibling(path, &format!(".broken.{n}"));
        n += 1;
    }
    fs::rename(path, &target)?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn temp_config() -> (TempDir, PathBuf) {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join(FILE_NAME);
        (dir, path)
    }

    #[test]
    fn default_round_trips() {
        let s = Settings::default();
        let parsed = parse(&to_toml(&s)).unwrap();
        assert_eq!(parsed.settings, s);
        assert!(parsed.unknown_keys.is_empty());
    }

    fn full_sample() -> Settings {
        use crate::filesystem::sort::SortKey;
        Settings {
            theme: Theme::Dark,
            accent: Accent::Violet,
            zoom: 1.25,
            sidebar_width: 240.0,
            split: 0.4,
            active_pane: 1,
            thumbnail_size: 200.0,
            thumbnails_on_network: true,
            preview_line_numbers: true,
            favorites: vec![PathBuf::from("/home/u/작업"), PathBuf::from("/tmp")],
            columns: ColumnWidths {
                extension: 50.0,
                size: 100.0,
                modified: 140.0,
            },
            window: Some(WindowGeometry {
                width: 1280.0,
                height: 800.0,
                x: Some(-1200.0),
                y: Some(40.0),
                maximized: true,
            }),
            panes: vec![
                PaneSettings {
                    path: Some(PathBuf::from("/home/u/漢字")),
                    sort: SortOrder {
                        key: SortKey::Size,
                        descending: true,
                    },
                    back: vec![PathBuf::from("/a"), PathBuf::from("/b")],
                    forward: vec![PathBuf::from("/c")],
                    recent: vec![PathBuf::from("/home/u/漢字"), PathBuf::from("/b")],
                    active_tab: 1,
                    tabs: vec![
                        TabSettings {
                            path: Some(PathBuf::from("/work")),
                            sort: SortOrder::default(),
                            lock: TabLock::Free,
                            lock_path: Some(PathBuf::from("/work")),
                            name: Some("작업".into()),
                            view: ViewMode::Thumbnails,
                        },
                        TabSettings {
                            path: Some(PathBuf::from("/home/u/漢字")),
                            sort: SortOrder {
                                key: SortKey::Size,
                                descending: true,
                            },
                            lock: TabLock::Fixed,
                            lock_path: None,
                            name: None,
                            view: ViewMode::List,
                        },
                    ],
                },
                PaneSettings::default(),
            ],
            external_apps: ExternalApps {
                default: Some(ExternalApp {
                    program: PathBuf::from("/usr/bin/editor"),
                    ..ExternalApp::default()
                }),
                apps: vec![ExternalApp {
                    extensions: vec!["jpg".into(), "PNG".into()],
                    program: PathBuf::from("/opt/뷰어/view"),
                    args: vec!["--file=%P".into(), "-r".into()],
                }],
            },
            multi_rename: MultiRenameSettings {
                last: Rules {
                    name_mask: "[P]_[C]".into(),
                    search: "(\\d+)".into(),
                    replace: "#$1".into(),
                    regex: true,
                    ..Rules::default()
                },
                presets: vec![RenamePreset {
                    name: "사진 날짜".into(),
                    rules: Rules {
                        name_mask: "[Y]-[M]-[D]_[C]".into(),
                        ext_case: crate::filesystem::multi_rename::Case::Lower,
                        ..Rules::default()
                    },
                }],
            },
            command_history: vec!["git status".into(), "echo \"한글\"".into()],
            search_history: vec![
                SavedSearch {
                    name: "023".into(),
                    content: "본문".into(),
                    content_regex: true,
                    kind: SearchKind::Files,
                    min_size: "1 KB".into(),
                    ..SavedSearch::default()
                },
                SavedSearch {
                    subfolders: false,
                    kind: SearchKind::Folders,
                    ..SavedSearch::default()
                },
            ],
            ..Settings::default()
        }
    }

    #[test]
    fn full_settings_round_trip() {
        let s = full_sample();
        let parsed = parse(&to_toml(&s)).unwrap();
        assert_eq!(parsed.settings, s);
        assert!(parsed.unknown_keys.is_empty());
    }

    #[test]
    fn external_apps_by_hand() {
        let text = "[external_apps]\n\
                    default = { program = \"/bin/ed\" }\n\n\
                    [[external_apps.apps]]\n\
                    extensions = [\"txt\"]\n\
                    program = \"/bin/vi\"\n\
                    args = [\"-R\"]\n\n\
                    [[external_apps.apps]]\n\
                    extensions = [\"md\"]\n";
        let parsed = parse(text).unwrap();
        assert!(parsed.unknown_keys.is_empty());
        let apps = parsed.settings.external_apps;
        let default = apps.default.unwrap();
        assert_eq!(default.program, PathBuf::from("/bin/ed"));
        // Missing `args` means the paths, a missing program is empty.
        assert_eq!(default.args, ["%P"]);
        assert_eq!(apps.apps[0].args, ["-R"]);
        assert_eq!(apps.apps[1].program, PathBuf::new());
    }

    #[test]
    fn bad_external_apps_drop_only_that_section() {
        let text = "theme = \"dark\"\n\n[external_apps]\n\
                    [[external_apps.apps]]\n\
                    extensions = \"jpg\"\n\
                    program = \"/bin/view\"\n";
        let parsed = parse(text).unwrap();
        assert_eq!(parsed.settings.theme, Theme::Dark);
        assert_eq!(parsed.settings.external_apps, ExternalApps::default());
        assert_eq!(parsed.invalid_keys, ["external_apps"]);
        assert!(parsed.unknown_keys.is_empty());
        // At startup the file stays where it is (not moved aside).
        let (_dir, path) = temp_config();
        fs::write(&path, text).unwrap();
        let st = load_at_startup(&path);
        assert!(st.moved_broken_to.is_none());
        assert_eq!(st.invalid_keys, ["external_apps"]);
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
    }

    #[test]
    fn bad_multi_rename_drops_only_that_section() {
        let text = "theme = \"dark\"\n\n[multi_rename]\npresets = \"x\"\n";
        let parsed = parse(text).unwrap();
        assert_eq!(parsed.settings.theme, Theme::Dark);
        assert_eq!(parsed.settings.multi_rename, MultiRenameSettings::default());
        assert_eq!(parsed.invalid_keys, ["multi_rename"]);
    }

    #[test]
    fn bad_command_history_drops_only_that_list() {
        let text = "theme = \"dark\"\ncommand_history = [1, 2]\n";
        let parsed = parse(text).unwrap();
        assert_eq!(parsed.settings.theme, Theme::Dark);
        assert!(parsed.settings.command_history.is_empty());
        assert_eq!(parsed.invalid_keys, ["command_history"]);
    }

    #[test]
    fn search_history_by_hand_and_broken() {
        // Fields left out take their defaults (subfolders on).
        let parsed = parse("[[search_history]]\nname = \"x\"\nkind = \"files\"\n").unwrap();
        assert_eq!(
            parsed.settings.search_history,
            [SavedSearch {
                name: "x".into(),
                kind: SearchKind::Files,
                ..SavedSearch::default()
            }]
        );
        assert!(parsed.settings.search_history[0].subfolders);
        // A bad entry drops the history only.
        let text = "theme = \"dark\"\n\n[[search_history]]\nkind = \"files only\"\n";
        let parsed = parse(text).unwrap();
        assert_eq!(parsed.settings.theme, Theme::Dark);
        assert!(parsed.settings.search_history.is_empty());
        assert_eq!(parsed.invalid_keys, ["search_history"]);
    }

    #[test]
    fn window_and_panes_are_known_keys() {
        let parsed =
            parse("[window]\nwidth = 900.0\nheight = 600.0\n\n[[panes]]\npath = \"/x\"\n").unwrap();
        assert!(parsed.unknown_keys.is_empty());
        assert_eq!(parsed.settings.window.unwrap().width, 900.0);
        assert_eq!(parsed.settings.panes[0].path, Some(PathBuf::from("/x")));
    }

    #[test]
    fn out_of_range_numbers_are_clamped() {
        let text = "zoom = 10.0\nsidebar_width = 5.0\nsplit = nan\nactive_pane = 7\n\
                    [window]\nwidth = 10.0\nheight = inf\nx = nan\n";
        let s = parse(text).unwrap().settings;
        assert_eq!(s.zoom, ZOOM_RANGE.1);
        assert_eq!(s.sidebar_width, SIDEBAR_WIDTH_RANGE.0);
        assert_eq!(s.split, 0.5);
        assert_eq!(s.active_pane, 0);
        let w = s.window.unwrap();
        assert_eq!(w.width, 800.0);
        assert_eq!(w.height, WindowGeometry::default().height);
        assert_eq!(w.x, None);
    }

    #[test]
    fn column_widths_are_clamped_and_partial_table_keeps_defaults() {
        let text = "[columns]\nextension = 1.0\nsize = nan\n";
        let c = parse(text).unwrap().settings.columns;
        assert_eq!(c.extension, COLUMN_WIDTH_RANGE.0);
        assert_eq!(c.size, ColumnWidths::default().size);
        assert_eq!(c.modified, ColumnWidths::default().modified);
        let c = parse("[columns]\nmodified = 9999.0\n")
            .unwrap()
            .settings
            .columns;
        assert_eq!(c.modified, COLUMN_WIDTH_RANGE.1);
    }

    #[test]
    fn bad_sort_key_is_parse_error() {
        assert!(matches!(
            parse("[[panes]]\nsort = { key = \"color\" }\n"),
            Err(ConfigError::Parse(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_paths_are_left_out_when_saving() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let bad = PathBuf::from(OsStr::from_bytes(b"/tmp/\xFF\xFE"));
        let mut s = full_sample();
        s.favorites.push(bad.clone());
        s.panes[0].path = Some(bad.clone());
        s.panes[0].recent.insert(0, bad.clone());

        let back = parse(&to_toml(&s)).unwrap().settings;

        assert_eq!(back.favorites, full_sample().favorites);
        assert_eq!(back.panes[0].path, None);
        assert_eq!(back.panes[0].recent, full_sample().panes[0].recent);
    }

    /// A tab whose folder is not UTF-8 is left out; the active index
    /// still points at the same tab. A free lock whose folder cannot be
    /// written becomes no lock.
    #[cfg(unix)]
    #[test]
    fn non_utf8_tabs_are_left_out_and_active_follows() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let bad = PathBuf::from(OsStr::from_bytes(b"/tmp/\xFF"));
        let tab = |path: &PathBuf| TabSettings {
            path: Some(path.clone()),
            ..TabSettings::default()
        };
        let mut s = Settings::default();
        let mut free = tab(&PathBuf::from("/c"));
        free.lock = TabLock::Free;
        free.lock_path = Some(bad.clone());
        s.panes = vec![PaneSettings {
            tabs: vec![tab(&bad), tab(&PathBuf::from("/b")), free],
            active_tab: 2,
            ..PaneSettings::default()
        }];

        let back = parse(&to_toml(&s)).unwrap().settings;

        let pane = &back.panes[0];
        assert_eq!(pane.tabs.len(), 2);
        assert_eq!(pane.tabs[0].path, Some(PathBuf::from("/b")));
        assert_eq!(pane.active_tab, 1);
        assert_eq!(pane.tabs[1].lock, TabLock::None);
        assert_eq!(pane.tabs[1].lock_path, None);
    }

    /// A file from before tabs: no `tabs`, the pane's `path` and `sort`.
    #[test]
    fn pane_without_tabs_parses() {
        let text = "[[panes]]\npath = \"/home/u\"\nback = []\n";
        let parsed = parse(text).unwrap();
        let pane = &parsed.settings.panes[0];
        assert_eq!(pane.path, Some(PathBuf::from("/home/u")));
        assert!(pane.tabs.is_empty());
        assert_eq!(pane.active_tab, 0);
    }

    #[test]
    fn empty_text_gives_defaults() {
        assert_eq!(parse("").unwrap().settings, Settings::default());
    }

    #[test]
    fn partial_file_fills_defaults() {
        let parsed = parse("theme = \"dark\"\nshow_hidden = true\n").unwrap();
        assert_eq!(parsed.settings.theme, Theme::Dark);
        assert!(parsed.settings.show_hidden);
        assert!(parsed.settings.show_sidebar);
        assert_eq!(parsed.settings.version, CURRENT_VERSION);
    }

    #[test]
    fn unknown_keys_are_reported_and_ignored() {
        let parsed = parse("zeta = 1\nshow_hidden = true\nalpha = \"x\"\n").unwrap();
        assert!(parsed.settings.show_hidden);
        assert_eq!(parsed.unknown_keys, vec!["alpha", "zeta"]);
    }

    #[test]
    fn invalid_syntax_is_parse_error() {
        assert!(matches!(parse("theme = "), Err(ConfigError::Parse(_))));
    }

    #[test]
    fn wrong_type_is_parse_error() {
        assert!(matches!(
            parse("show_hidden = \"yes\""),
            Err(ConfigError::Parse(_))
        ));
        assert!(matches!(
            parse("theme = \"purple\""),
            Err(ConfigError::Parse(_))
        ));
        assert!(matches!(
            parse("accent = \"red\""),
            Err(ConfigError::Parse(_))
        ));
    }

    #[test]
    fn accents_round_trip_and_default_to_blue() {
        // A file from before the setting.
        let old = parse("theme = \"dark\"\n").unwrap();
        assert_eq!(old.settings.accent, Accent::Blue);
        for accent in Accent::ALL {
            let s = Settings {
                accent,
                ..Settings::default()
            };
            assert_eq!(parse(&to_toml(&s)).unwrap().settings.accent, accent);
        }
        let teal = parse("accent = \"teal\"\n").unwrap();
        assert_eq!(teal.settings.accent, Accent::Teal);
        assert!(teal.unknown_keys.is_empty());
    }

    #[test]
    fn load_missing_file_is_none() {
        let (_dir, path) = temp_config();
        assert!(load(&path).unwrap().is_none());
    }

    #[test]
    fn save_then_load() {
        let (dir, _) = temp_config();
        // Nested, not-yet-existing parent with non-ASCII name.
        let path = dir.path().join("설정 漢字").join(FILE_NAME);
        let s = Settings {
            theme: Theme::Light,
            show_hidden: true,
            ..Settings::default()
        };
        save(&path, &s).unwrap();
        assert_eq!(load(&path).unwrap().unwrap().settings, s);
        assert!(!sibling(&path, ".tmp").exists());
    }

    #[test]
    fn save_replaces_existing_file() {
        let (_dir, path) = temp_config();
        save(&path, &Settings::default()).unwrap();
        let s = Settings {
            theme: Theme::Dark,
            ..Settings::default()
        };
        save(&path, &s).unwrap();
        assert_eq!(load(&path).unwrap().unwrap().settings, s);
    }

    #[test]
    fn startup_missing_file_uses_defaults_silently() {
        let (_dir, path) = temp_config();
        let st = load_at_startup(&path);
        assert_eq!(st.settings, Settings::default());
        assert!(st.warning.is_none());
        assert!(!path.exists(), "startup must not create the file");
    }

    #[test]
    fn startup_valid_file_loads() {
        let (_dir, path) = temp_config();
        fs::write(&path, "show_sidebar = false\nfuture_key = 1\n").unwrap();
        let st = load_at_startup(&path);
        assert!(!st.settings.show_sidebar);
        assert_eq!(st.unknown_keys, vec!["future_key"]);
        assert!(st.warning.is_none());
        assert!(path.exists());
    }

    #[test]
    fn startup_broken_file_is_moved_aside_not_overwritten() {
        let (_dir, path) = temp_config();
        let broken = "theme = [unterminated\n";
        fs::write(&path, broken).unwrap();

        let st = load_at_startup(&path);

        assert_eq!(st.settings, Settings::default());
        assert!(st.warning.is_some());
        let moved = st.moved_broken_to.unwrap();
        assert_eq!(moved, sibling(&path, ".broken"));
        assert_eq!(fs::read_to_string(&moved).unwrap(), broken);
        assert!(!path.exists());
    }

    #[test]
    fn startup_broken_file_keeps_earlier_backups() {
        let (_dir, path) = temp_config();
        fs::write(sibling(&path, ".broken"), "first").unwrap();
        fs::write(&path, "= second").unwrap();

        let st = load_at_startup(&path);

        assert_eq!(st.moved_broken_to.unwrap(), sibling(&path, ".broken.2"));
        assert_eq!(
            fs::read_to_string(sibling(&path, ".broken")).unwrap(),
            "first"
        );
    }

    #[cfg(unix)]
    #[test]
    fn startup_unreadable_file_warns_and_leaves_file() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, path) = temp_config();
        fs::write(&path, "show_hidden = true\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
        // Root ignores permission bits; the scenario cannot be produced then.
        if fs::read(&path).is_ok() {
            return;
        }

        let st = load_at_startup(&path);

        assert_eq!(st.settings, Settings::default());
        assert!(st.warning.is_some());
        assert!(st.moved_broken_to.is_none());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(path.exists());
    }

    #[test]
    fn export_leaves_out_device_keys() {
        let text = export_toml(&full_sample());
        let table: toml::Table = toml::from_str(&text).unwrap();
        for key in DEVICE_KEYS {
            assert!(!table.contains_key(key), "{key} exported");
        }
        assert_eq!(table["theme"].as_str(), Some("dark"));
        assert!(table.contains_key("favorites"));
        assert!(table.contains_key("multi_rename"));
        assert!(table.contains_key("columns"));
    }

    /// Export on one device, import on another: preferences come over,
    /// the other device keeps its window, folders, active pane and apps.
    #[test]
    fn export_then_import_keeps_device_keys() {
        let (dir, _) = temp_config();
        let file = dir.path().join("내보내기 設定.toml");
        let source = full_sample();
        export(&file, &source).unwrap();

        let other = Settings {
            window: Some(WindowGeometry::default()),
            panes: vec![PaneSettings {
                path: Some(PathBuf::from("/other")),
                ..PaneSettings::default()
            }],
            active_pane: 0,
            external_apps: ExternalApps {
                default: Some(ExternalApp {
                    program: PathBuf::from("/other/app"),
                    ..ExternalApp::default()
                }),
                apps: Vec::new(),
            },
            search_history: vec![SavedSearch {
                name: "other".into(),
                ..SavedSearch::default()
            }],
            command_history: vec!["ls".into()],
            ..Settings::default()
        };
        let got = read_import(&file, &other).unwrap();

        let expected = Settings {
            window: other.window,
            panes: other.panes.clone(),
            active_pane: other.active_pane,
            external_apps: other.external_apps.clone(),
            search_history: other.search_history.clone(),
            command_history: other.command_history.clone(),
            ..source
        };
        assert_eq!(got.settings, expected);
        assert!(got.unknown_keys.is_empty());
        assert!(got.invalid_keys.is_empty());
        assert!(!got.newer_version);
        assert!(!sibling(&file, ".tmp").exists());
    }

    /// Import replaces: keys the file leaves out go back to defaults.
    #[test]
    fn import_resets_missing_keys() {
        let (_dir, path) = temp_config();
        fs::write(&path, "show_hidden = true\n").unwrap();
        let current = Settings {
            theme: Theme::Dark,
            favorites: vec![PathBuf::from("/x")],
            ..Settings::default()
        };
        let s = read_import(&path, &current).unwrap().settings;
        assert!(s.show_hidden);
        assert_eq!(s.theme, Theme::System);
        assert!(s.favorites.is_empty());
    }

    /// A whole `config.toml` from another device imports too; its window,
    /// folders and apps are not taken.
    #[test]
    fn import_of_full_config_ignores_its_device_keys() {
        let (_dir, path) = temp_config();
        save(&path, &full_sample()).unwrap();
        let current = Settings::default();
        let s = read_import(&path, &current).unwrap().settings;
        assert_eq!(s.theme, Theme::Dark);
        assert_eq!(s.accent, Accent::Violet);
        assert_eq!(s.window, None);
        assert!(s.panes.is_empty());
        assert_eq!(s.active_pane, 0);
        assert_eq!(s.external_apps, ExternalApps::default());
    }

    #[test]
    fn import_newer_file_warns_and_keeps_known_keys() {
        let (_dir, path) = temp_config();
        let text = "version = 99\ntheme = \"light\"\nfuture = 1\n\n\
                    [multi_rename]\npresets = \"x\"\n\n\
                    [external_apps]\napps = 3\n";
        fs::write(&path, text).unwrap();
        let got = read_import(&path, &Settings::default()).unwrap();
        assert!(got.newer_version);
        assert_eq!(got.settings.version, CURRENT_VERSION);
        assert_eq!(got.settings.theme, Theme::Light);
        assert_eq!(got.unknown_keys, ["future"]);
        // `external_apps` is not imported, so its mistake is not reported.
        assert_eq!(got.invalid_keys, ["multi_rename"]);
    }

    #[test]
    fn import_refuses_broken_and_foreign_files() {
        let (dir, path) = temp_config();
        fs::write(&path, "theme = [unterminated\n").unwrap();
        let current = Settings::default();
        assert!(matches!(
            read_import(&path, &current),
            Err(ImportError::Parse(_))
        ));
        fs::write(&path, "theme = \"purple\"\n").unwrap();
        assert!(matches!(
            read_import(&path, &current),
            Err(ImportError::Parse(_))
        ));
        // Another app's TOML, an empty file, or device keys only.
        for text in [
            "[package]\nname = \"x\"\n",
            "",
            "version = 1\n",
            "[window]\nwidth = 900.0\n",
        ] {
            fs::write(&path, text).unwrap();
            assert!(
                matches!(read_import(&path, &current), Err(ImportError::NotSettings)),
                "{text:?}"
            );
        }
        assert!(matches!(
            read_import(&dir.path().join("없음.toml"), &current),
            Err(ImportError::Read(_))
        ));
    }

    #[test]
    fn backup_copies_and_replaces_older_backup() {
        let (_dir, path) = temp_config();
        assert_eq!(backup(&path).unwrap(), None);
        assert!(!backup_path(&path).exists());

        fs::write(&path, "theme = \"dark\"\n").unwrap();
        fs::write(backup_path(&path), "old").unwrap();
        let target = backup(&path).unwrap().unwrap();
        assert_eq!(target, backup_path(&path));
        assert_eq!(fs::read_to_string(&target).unwrap(), "theme = \"dark\"\n");
        assert_eq!(fs::read_to_string(&path).unwrap(), "theme = \"dark\"\n");
    }

    #[cfg(unix)]
    #[test]
    fn backup_of_unreadable_file_fails() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, path) = temp_config();
        fs::write(&path, "x = 1\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read(&path).is_ok() {
            return; // root
        }
        assert!(backup(&path).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    #[test]
    fn export_to_missing_folder_fails() {
        let (dir, _) = temp_config();
        let file = dir.path().join("없는 폴더").join("s.toml");
        assert!(export(&file, &Settings::default()).is_err());
    }

    #[test]
    fn default_path_ends_with_app_file() {
        if let Some(p) = default_path() {
            assert!(p.ends_with(Path::new(APP_DIR).join(FILE_NAME)));
        }
    }
}
