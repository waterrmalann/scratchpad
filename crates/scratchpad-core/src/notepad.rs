//! Unsaved tabs of Windows Notepad, brought into the notes folder as notes (ADR 0191).
//!
//! Notepad keeps each open tab in `TabState\<guid>.bin` in its package's local data, including
//! tabs that were never saved and edits not yet written to a tab's file. The format is not
//! documented; it was worked out by others and checked against Notepad 11.2607:
//!
//! ```text
//! "NP"  sequence:uleb  kind:uleb (0 never saved, 1 a file's tab)
//! kind 1: path_len:uleb  path:utf16[path_len]  saved_len:uleb  encoding:u8  line_ending:u8
//!         timestamp:uleb  hash:[32]  unknown:[2]
//! kind 0: unknown:u8
//! selection_start:uleb  selection_end:uleb  word_wrap:u8  right_to_left:u8  show_unicode:u8
//! options_len:uleb  options:[options_len]  text_len:uleb  text:utf16[text_len]  unsaved:u8
//! crc32:be32 (of everything after the sequence number)
//! then any number of edits made since: position:uleb  deleted:uleb  added_len:uleb
//!         added:utf16[added_len]  crc32:be32 (of the edit)
//! ```
//!
//! Anything that does not match, including a failed checksum, is skipped and never guessed at.
//! Notepad's own files are only ever read.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::{Error, Result};
use crate::naming::title_from_content;
use crate::note::Note;
use crate::store::{NoteStore, read_note};

/// A Notepad tab whose text is not saved anywhere else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotepadTab {
    /// The tab's id: its file name in Notepad's `TabState` folder, without `.bin`.
    pub id: String,
    /// What the tab shows, with `\n` line breaks.
    pub text: String,
    /// The file the tab was opened from or saved to, when it has one; its edits are not saved
    /// there. `None` for a tab that was never saved.
    pub file: Option<PathBuf>,
    /// When Notepad last wrote the tab.
    pub modified_at: SystemTime,
}

impl NotepadTab {
    /// The title its note gets: the name of the tab's file, or else its first meaningful line.
    pub fn title(&self) -> Option<String> {
        let stem = self.file.as_deref().and_then(Path::file_stem);
        match stem {
            Some(stem) => Some(stem.to_string_lossy().into_owned()),
            None => title_from_content(&self.text),
        }
    }
}

/// Notepad's tab folder for the current user,
/// `%LOCALAPPDATA%\Packages\Microsoft.WindowsNotepad_8wekyb3d8bbwe\LocalState\TabState`.
/// `None` off Windows, or without a local data folder. It may not exist: Notepad may never
/// have run, or be the old one, which keeps no tabs.
pub fn default_notepad_tab_dir() -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    dirs::data_local_dir().map(|dir| {
        dir.join("Packages")
            .join("Microsoft.WindowsNotepad_8wekyb3d8bbwe")
            .join("LocalState")
            .join("TabState")
    })
}

/// The tabs in Notepad's tab folder `dir` whose text is not saved anywhere: tabs never saved
/// that hold text, and tabs of files with edits not saved to their file. Blank tabs are left
/// out. Oldest first. A
/// folder that does not exist has none; a tab file that cannot be read or does not match the
/// format is skipped with a warning.
pub fn unsaved_notepad_tabs(dir: &Path) -> Vec<NotepadTab> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            if error.kind() != io::ErrorKind::NotFound {
                tracing::warn!(dir = %dir.display(), %error, "cannot list Notepad's tabs");
            }
            return Vec::new();
        }
    };
    let mut tabs = Vec::new();
    for entry in entries.filter_map(|entry| entry.ok()) {
        let path = entry.path();
        // `<guid>.bin`; not `<guid>.0.bin` and `<guid>.1.bin`, which hold only the tab's
        // settings, nor the `.bin.bak` files Notepad leaves.
        let Some(id) = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(".bin"))
            .filter(|id| !id.is_empty() && !id.contains('.'))
        else {
            continue;
        };
        // Notepad holds the file open while it runs; the standard library opens it sharing
        // reads and writes, so that is no obstacle.
        let read = fs::read(&path).and_then(|bytes| {
            let modified = fs::metadata(&path)?.modified().unwrap_or(UNIX_EPOCH);
            Ok((bytes, modified))
        });
        let (bytes, modified_at) = match read {
            Ok(read) => read,
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "cannot read Notepad tab");
                continue;
            }
        };
        match parse_tab(&bytes) {
            Ok(Some(tab)) => tabs.push(NotepadTab {
                id: id.to_owned(),
                text: tab.text,
                file: tab.file,
                modified_at,
            }),
            Ok(None) => {}
            Err(problem) => {
                tracing::warn!(path = %path.display(), problem, "skipping unreadable Notepad tab");
            }
        }
    }
    tabs.sort_by(|a, b| a.modified_at.cmp(&b.modified_at).then(a.id.cmp(&b.id)));
    tracing::debug!(count = tabs.len(), dir = %dir.display(), "found unsaved Notepad tabs");
    tabs
}

/// What [`import_notepad_tabs`] did.
#[derive(Debug, Default)]
pub struct NotepadImport {
    /// The notes made, in the order of the tabs.
    pub imported: Vec<Note>,
    /// Tabs whose text a note of the folder already holds, from an earlier import say.
    pub already_there: usize,
    /// Tabs that could not be written as notes.
    pub failed: Vec<Error>,
}

/// Writes each tab as a new note in `store`, named after [`NotepadTab::title`] and dated when
/// Notepad last wrote the tab, unless a note of the folder already holds exactly its text, as
/// after importing twice. Notepad's files are not touched.
pub fn import_notepad_tabs(store: &NoteStore, tabs: &[NotepadTab]) -> NotepadImport {
    let mut result = NotepadImport::default();
    // Notes by size: only a note of the same size can hold the same text.
    let mut by_len: HashMap<u64, Vec<PathBuf>> = HashMap::new();
    match store.list() {
        Ok(notes) => {
            for note in notes {
                by_len.entry(note.len).or_default().push(note.path);
            }
        }
        Err(error) => {
            result.failed.push(error);
            return result;
        }
    }
    for tab in tabs {
        let len = tab.text.len() as u64;
        let holds_text =
            |path: &PathBuf| read_note(path).is_ok_and(|note| !note.lossy && note.text == tab.text);
        if by_len
            .get(&len)
            .is_some_and(|paths| paths.iter().any(holds_text))
        {
            result.already_there += 1;
            continue;
        }
        match import_tab(store, tab) {
            Ok(note) => {
                by_len.entry(len).or_default().push(note.path.clone());
                result.imported.push(note);
            }
            Err(error) => result.failed.push(error),
        }
    }
    tracing::info!(
        imported = result.imported.len(),
        already_there = result.already_there,
        failed = result.failed.len(),
        "imported Notepad tabs"
    );
    result
}

fn import_tab(store: &NoteStore, tab: &NotepadTab) -> Result<Note> {
    let note = store.create(tab.title().as_deref())?;
    if let Err(error) = store.save(&note.path, &tab.text) {
        // Not an empty note left behind.
        let _ = fs::remove_file(&note.path);
        return Err(error);
    }
    let dated = File::options()
        .write(true)
        .open(&note.path)
        .and_then(|file| file.set_modified(tab.modified_at));
    if let Err(error) = dated {
        // The note is there all the same, dated today.
        tracing::warn!(path = %note.path.display(), %error, "cannot date imported note");
    }
    store.note(&note.path)
}

/// A tab file's content.
#[derive(Debug)]
struct ParsedTab {
    text: String,
    file: Option<PathBuf>,
}

/// The tab in `bytes`, `None` when its text is saved (or empty), or what does not match.
fn parse_tab(bytes: &[u8]) -> std::result::Result<Option<ParsedTab>, &'static str> {
    let mut reader = Reader::new(bytes);
    if reader.take(2)? != b"NP" {
        return Err("no NP signature");
    }
    reader.uleb()?;
    let checked_from = reader.pos;
    let file = match reader.uleb()? {
        0 => {
            reader.take(1)?;
            None
        }
        1 => {
            let path = reader.utf16()?;
            reader.uleb()?; // saved size
            reader.take(2)?; // encoding, line ending
            reader.uleb()?; // timestamp
            reader.take(32 + 2)?; // hash, unknown
            Some(PathBuf::from(path))
        }
        _ => return Err("unknown tab kind"),
    };
    reader.uleb()?; // selection start
    reader.uleb()?; // selection end
    reader.take(3)?; // word wrap, right to left, show unicode
    let options = usize::try_from(reader.uleb()?).map_err(|_| "too many options")?;
    reader.take(options)?;
    let mut text = reader.utf16_units()?;
    let unsaved = reader.take(1)?[0] != 0;
    reader.check(checked_from)?;
    // Edits made since, which Notepad appends until it next writes the whole tab.
    let mut edits = 0;
    while reader.pos < bytes.len() {
        let start = reader.pos;
        let edit = (|| {
            let position = usize::try_from(reader.uleb()?).map_err(|_| "edit out of range")?;
            let deleted = usize::try_from(reader.uleb()?).map_err(|_| "edit out of range")?;
            let added = reader.utf16_units()?;
            reader.check(start)?;
            Ok::<_, &'static str>((position, deleted, added))
        })();
        let Ok((position, deleted, added)) = edit else {
            // Notepad may be writing it right now: the edits before it are complete.
            tracing::debug!("ignoring an incomplete edit at the end of a Notepad tab");
            break;
        };
        let end = position.checked_add(deleted).ok_or("edit out of range")?;
        if end > text.len() {
            return Err("edit out of range");
        }
        text.splice(position..end, added);
        edits += 1;
    }
    let text = String::from_utf16_lossy(&text);
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    // A blank tab is nothing to keep, saved or not.
    let keep = !text.trim().is_empty()
        && match file {
            None => true,
            Some(_) => unsaved || edits > 0,
        };
    Ok(keep.then_some(ParsedTab { text, file }))
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Reader { bytes, pos: 0 }
    }

    fn take(&mut self, len: usize) -> std::result::Result<&'a [u8], &'static str> {
        let end = self.pos.checked_add(len).ok_or("truncated")?;
        let taken = self.bytes.get(self.pos..end).ok_or("truncated")?;
        self.pos = end;
        Ok(taken)
    }

    /// An unsigned LEB128 number.
    fn uleb(&mut self) -> std::result::Result<u64, &'static str> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = self.take(1)?[0];
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err("number too long")
    }

    /// A length in UTF-16 units, then that many units.
    fn utf16_units(&mut self) -> std::result::Result<Vec<u16>, &'static str> {
        let len = usize::try_from(self.uleb()?).map_err(|_| "text too long")?;
        let bytes = self.take(len.checked_mul(2).ok_or("text too long")?)?;
        // `len * 2` bytes: no remainder.
        let (units, _) = bytes.as_chunks::<2>();
        Ok(units.iter().map(|&unit| u16::from_le_bytes(unit)).collect())
    }

    fn utf16(&mut self) -> std::result::Result<String, &'static str> {
        Ok(String::from_utf16_lossy(&self.utf16_units()?))
    }

    /// Reads the big-endian CRC-32 that follows and checks it against the bytes from `from`.
    fn check(&mut self, from: usize) -> std::result::Result<(), &'static str> {
        let covered = &self.bytes[from..self.pos];
        let stored = self.take(4)?;
        let stored = u32::from_be_bytes([stored[0], stored[1], stored[2], stored[3]]);
        if crc32(covered) == stored {
            Ok(())
        } else {
            Err("checksum mismatch")
        }
    }
}

/// CRC-32 (IEEE 802.3), as zlib computes it.
fn crc32(bytes: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0u32; 256];
        let mut i = 0;
        while i < 256 {
            let mut crc = i as u32;
            let mut bit = 0;
            while bit < 8 {
                crc = if crc & 1 != 0 {
                    0xEDB8_8320 ^ (crc >> 1)
                } else {
                    crc >> 1
                };
                bit += 1;
            }
            table[i] = crc;
            i += 1;
        }
        table
    };
    !bytes.iter().fold(!0u32, |crc, &byte| {
        TABLE[((crc ^ u32::from(byte)) & 0xff) as usize] ^ (crc >> 8)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_matches_zlib() {
        assert_eq!(crc32(b""), 0);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn numbers_are_leb128() {
        let mut reader = Reader::new(&[0x00, 0x7f, 0xe5, 0x8e, 0x26]);
        assert_eq!(reader.uleb(), Ok(0));
        assert_eq!(reader.uleb(), Ok(127));
        assert_eq!(reader.uleb(), Ok(624_485));
        assert_eq!(reader.uleb(), Err("truncated"));
        assert_eq!(Reader::new(&[0xff; 11]).uleb(), Err("number too long"));
    }
}
