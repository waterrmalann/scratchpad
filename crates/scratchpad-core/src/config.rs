//! The small application configuration file (PLAN §32-33).

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};

use crate::atomic::write_atomic;
use crate::error::{Result, io_context};

const APP_DIR_NAME: &str = "Scratchpad";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

/// Which images a document shows (ADR 0200).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImageMode {
    /// None: every image is a link.
    None,
    /// Images of local files; images from the web are links.
    #[default]
    Local,
    /// Images of local files and from the web.
    Networked,
}

impl ImageMode {
    pub const ALL: [ImageMode; 3] = [ImageMode::None, ImageMode::Local, ImageMode::Networked];

    /// As the settings and the status bar name it.
    pub fn label(self) -> &'static str {
        match self {
            ImageMode::None => "None",
            ImageMode::Local => "Local",
            ImageMode::Networked => "Networked",
        }
    }

    /// The menus' item for following the setting, while the setting is this mode.
    pub fn default_label(self) -> &'static str {
        match self {
            ImageMode::None => "Default (None)",
            ImageMode::Local => "Default (Local)",
            ImageMode::Networked => "Default (Networked)",
        }
    }
}

/// Window geometry in logical pixels. Not validated: the app should clamp it to the available
/// displays, since monitors come and go.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct WindowBounds {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub maximized: bool,
}

/// Everything Scratchpad remembers between runs. `None` means "use the app's default".
///
/// Loading never fails: a field that is missing or has the wrong type falls back to its default
/// without affecting the other fields.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    #[serde(deserialize_with = "or_default")]
    pub window: Option<WindowBounds>,
    #[serde(deserialize_with = "or_default")]
    pub sidebar_width: Option<f32>,
    #[serde(deserialize_with = "or_default")]
    pub last_opened_note: Option<PathBuf>,
    #[serde(deserialize_with = "or_default")]
    pub theme: ThemePreference,
    /// Overrides [`default_notes_dir`].
    #[serde(deserialize_with = "or_default")]
    pub notes_dir: Option<PathBuf>,
    /// The user hid the sidebar. Narrow windows hide it whatever this says.
    #[serde(deserialize_with = "or_default")]
    pub sidebar_collapsed: bool,
    /// The user hid the status bar; it is shown by default.
    #[serde(deserialize_with = "or_default")]
    pub status_bar_hidden: bool,
    /// Size of the note's text in percent of the normal size (View > Zoom).
    #[serde(deserialize_with = "or_default")]
    pub zoom_percent: Option<u16>,
    /// Whether long lines wrap at the window's edge (View > Word wrap); `None` is on.
    #[serde(deserialize_with = "or_default")]
    pub word_wrap: Option<bool>,
    /// Whether the middle mouse button scrolls (View > Middle-click scrolling, ADR 0201); `None`
    /// is on.
    #[serde(deserialize_with = "or_default")]
    pub middle_click_scroll: Option<bool>,
    /// A file from outside the notes folder that was open when the app closed; it is opened
    /// again instead of `last_opened_note` while it exists.
    #[serde(deserialize_with = "or_default")]
    pub last_opened_file: Option<PathBuf>,
    /// Files opened with File > Open lately, most recent first; the sidebar offers them again
    /// (ADR 0192).
    #[serde(deserialize_with = "or_default")]
    pub recent_files: Vec<PathBuf>,
    /// Notes pinned to the top of the sidebar, in every notes folder the user has used.
    #[serde(deserialize_with = "or_default")]
    pub pinned_notes: Vec<PathBuf>,
    /// Whether misspelled words are underlined (View > Spell check); `None` is on.
    #[serde(deserialize_with = "or_default")]
    pub spell_check: Option<bool>,
    /// Whether typos on the system's autocorrect list are corrected as they are typed
    /// (View > Autocorrect); `None` is on.
    #[serde(deserialize_with = "or_default")]
    pub autocorrect: Option<bool>,
    /// Whether sequences such as `->` are replaced by their symbol as they are typed
    /// (View > Auto-replace symbols); `None` is on.
    #[serde(deserialize_with = "or_default")]
    pub auto_replace: Option<bool>,
    /// Optional Markdown syntax (View > Markdown Extensions); `None` is the app's default for each:
    /// callouts, wikilinks, highlights and emoji shortcodes on, the others off.
    #[serde(deserialize_with = "or_default")]
    pub markdown_callouts: Option<bool>,
    #[serde(deserialize_with = "or_default")]
    pub markdown_superscript: Option<bool>,
    #[serde(deserialize_with = "or_default")]
    pub markdown_subscript: Option<bool>,
    #[serde(deserialize_with = "or_default")]
    pub markdown_heading_ids: Option<bool>,
    #[serde(deserialize_with = "or_default")]
    pub markdown_wikilinks: Option<bool>,
    #[serde(deserialize_with = "or_default")]
    pub markdown_highlights: Option<bool>,
    #[serde(deserialize_with = "or_default")]
    pub markdown_math: Option<bool>,
    #[serde(deserialize_with = "or_default")]
    pub markdown_emoji_shortcodes: Option<bool>,
    /// The app has looked for unsaved Notepad tabs to offer, and offered any it found, so it
    /// does not offer them at startup again (ADR 0191). File > Import from Notepad still does.
    #[serde(deserialize_with = "or_default")]
    pub notepad_import_offered: bool,
    /// Which images documents show unless they have their own choice (Settings > Images,
    /// ADR 0200); `None` is [`ImageMode::Local`].
    #[serde(deserialize_with = "or_default")]
    pub images: Option<ImageMode>,
    /// The documents that have their own choice (the status bar's Images menu), by path: notes,
    /// whose entry moves when they are renamed, and other files.
    #[serde(deserialize_with = "document_images")]
    pub document_images: BTreeMap<PathBuf, ImageMode>,
}

impl Config {
    /// Reads the config at `path`. A missing file, unreadable file or malformed JSON yields the
    /// defaults and is logged; startup must never fail because of this file.
    pub fn load(path: &Path) -> Config {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                tracing::debug!(path = %path.display(), "no config file yet, using defaults");
                return Config::default();
            }
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "cannot read config, using defaults");
                return Config::default();
            }
        };
        let json = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
        // Going through `Value` first: serde would also accept a JSON array for this struct.
        let parsed = match serde_json::from_slice::<serde_json::Value>(json) {
            Ok(value @ serde_json::Value::Object(_)) => {
                Config::deserialize(value).map_err(|error| error.to_string())
            }
            Ok(_) => Err("expected a JSON object".to_owned()),
            Err(error) => Err(error.to_string()),
        };
        parsed.unwrap_or_else(|error| {
            tracing::warn!(path = %path.display(), %error, "invalid config, using defaults");
            Config::default()
        })
    }

    /// Writes the config to `path` atomically, creating its folder if needed.
    pub fn save(&self, path: &Path) -> Result<()> {
        let json = serde_json::to_vec_pretty(self)
            .map_err(io::Error::other)
            .map_err(io_context("encode config", path))?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(io_context("create config folder", parent))?;
        }
        write_atomic(path, &json).map_err(io_context("save config", path))
    }

    /// The configured notes folder, or the default one.
    pub fn notes_dir_or_default(&self) -> PathBuf {
        self.notes_dir.clone().unwrap_or_else(default_notes_dir)
    }
}

/// `<platform config dir>/Scratchpad/config.json`, e.g. `%APPDATA%\Scratchpad\config.json`.
/// `None` when the platform has no config directory; the app then runs without persistence.
pub fn default_config_path() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join(APP_DIR_NAME).join("config.json"))
}

/// `<Documents>/Scratchpad`, falling back to `~/Documents/Scratchpad` and finally to a
/// `Scratchpad` folder in the working directory.
pub fn default_notes_dir() -> PathBuf {
    dirs::document_dir()
        .or_else(|| dirs::home_dir().map(|home| home.join("Documents")))
        .unwrap_or_default()
        .join(APP_DIR_NAME)
}

/// Deserializes [`Config::document_images`] entry by entry: an entry that a later version wrote
/// with a mode this one does not know is left out, rather than all of them.
fn document_images<'de, D>(
    deserializer: D,
) -> std::result::Result<BTreeMap<PathBuf, ImageMode>, D::Error>
where
    D: Deserializer<'de>,
{
    let serde_json::Value::Object(entries) = serde_json::Value::deserialize(deserializer)? else {
        tracing::warn!("ignoring invalid config value");
        return Ok(BTreeMap::new());
    };
    Ok(entries
        .into_iter()
        .filter_map(|(path, mode)| Some((PathBuf::from(path), ImageMode::deserialize(mode).ok()?)))
        .collect())
}

/// Deserializes a field, substituting its default (and logging) instead of failing the whole
/// file when the value has the wrong shape.
fn or_default<'de, D, T>(deserializer: D) -> std::result::Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned + Default,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(T::deserialize(value).unwrap_or_else(|error| {
        tracing::warn!(%error, "ignoring invalid config value");
        T::default()
    }))
}
