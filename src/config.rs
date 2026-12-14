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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub version: u32,
    pub theme: Theme,
    pub show_hidden: bool,
    pub show_sidebar: bool,
    pub show_drive_tabs: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: CURRENT_VERSION,
            theme: Theme::System,
            show_hidden: false,
            show_sidebar: true,
            show_drive_tabs: true,
        }
    }
}

/// Result of a successful parse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parsed {
    pub settings: Settings,
    /// Top-level keys the current version does not know, sorted.
    pub unknown_keys: Vec<String>,
}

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
    let table: toml::Table = toml::from_str(text).map_err(ConfigError::Parse)?;
    let known = known_keys();
    let mut unknown_keys: Vec<String> = table
        .keys()
        .filter(|k| !known.contains(k))
        .cloned()
        .collect();
    unknown_keys.sort();
    let settings = Settings::deserialize(table).map_err(ConfigError::Parse)?;
    Ok(Parsed {
        settings,
        unknown_keys,
    })
}

pub fn to_toml(settings: &Settings) -> String {
    toml::to_string(settings).expect("Settings always serializes to TOML")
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
    let tmp = sibling(path, ".tmp");
    fs::write(&tmp, to_toml(settings))?;
    fs::rename(&tmp, path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// What happened while loading settings at startup.
#[derive(Debug)]
pub struct Startup {
    pub settings: Settings,
    pub unknown_keys: Vec<String>,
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
        moved_broken_to: moved,
        warning,
    };
    match load(path) {
        Ok(Some(parsed)) => Startup {
            settings: parsed.settings,
            unknown_keys: parsed.unknown_keys,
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
    let table: toml::Table =
        toml::from_str(&to_toml(&Settings::default())).expect("default settings round-trip");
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
    fn default_path_ends_with_app_file() {
        if let Some(p) = default_path() {
            assert!(p.ends_with(Path::new(APP_DIR).join(FILE_NAME)));
        }
    }
}
