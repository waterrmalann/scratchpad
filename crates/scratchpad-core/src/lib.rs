//! Notes, filesystem storage, search and configuration. Free of any UI framework.

mod atomic;
mod config;
mod error;
mod grouping;
mod naming;
mod note;
mod notepad;
mod pages;
mod recovery;
mod search;
mod store;
mod watcher;

pub use config::{
    Config, ImageMode, ThemePreference, WindowBounds, default_config_path, default_notes_dir,
};
pub use error::{Error, Result};
pub use grouping::{DateGroup, NaiveDate, local_date};
pub use naming::{UNTITLED, sanitize_file_stem, title_from_content};
pub use note::{Note, is_note_path};
pub use notepad::{
    NotepadImport, NotepadTab, default_notepad_tab_dir, import_notepad_tabs, unsaved_notepad_tabs,
};
pub use pages::{PAGE_EXTENSIONS, PageIndex, fold_case, is_page_path};
pub use recovery::{RecoveryStore, Snapshot};
pub use search::{NoteSearch, SearchHit};
pub use store::{FileLimits, MAX_EDITABLE_BYTES, MAX_VIEWED_BYTES, NoteStore, NoteText};
pub use watcher::{NoteEvent, NoteWatcher};
