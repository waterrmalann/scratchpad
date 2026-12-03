//! Writes Notepad tab files (`TabState\<guid>.bin`) for tests, in the format
//! `scratchpad_core::unsaved_notepad_tabs` reads (see its module documentation), so no test
//! ever reads the user's own Notepad tabs. Shared by the core and app tests.
#![allow(dead_code)] // Each test binary uses a different subset of these helpers.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// A tab to write. Line breaks in `text` are written as Notepad writes them, as `\r`.
#[derive(Clone, Debug, Default)]
pub struct Tab<'a> {
    pub text: &'a str,
    /// The tab's file, for a tab that has one.
    pub file: Option<&'a str>,
    /// For a file's tab: its text differs from the file's.
    pub unsaved: bool,
    /// Edits appended after the tab: position, units deleted, text added.
    pub edits: Vec<(usize, usize, &'a str)>,
}

impl<'a> Tab<'a> {
    /// A tab that was never saved, holding `text`.
    pub fn new(text: &'a str) -> Self {
        Tab {
            text,
            unsaved: true,
            ..Tab::default()
        }
    }
}

/// The bytes of `tab`'s file.
pub fn encode(tab: &Tab) -> Vec<u8> {
    let mut bytes = b"NP".to_vec();
    uleb(&mut bytes, 0); // sequence
    let checked_from = bytes.len();
    match tab.file {
        None => {
            uleb(&mut bytes, 0);
            bytes.push(1);
        }
        Some(path) => {
            uleb(&mut bytes, 1);
            utf16(&mut bytes, path);
            uleb(&mut bytes, 0); // saved size
            bytes.extend([5, 1]); // encoding, line ending
            uleb(&mut bytes, 133_000_000_000_000_000); // timestamp
            bytes.extend([0xAB; 32]); // hash
            bytes.extend([0, 1]);
        }
    }
    uleb(&mut bytes, 0); // selection start
    uleb(&mut bytes, 0); // selection end
    bytes.extend([1, 0, 0]); // word wrap, right to left, show unicode
    uleb(&mut bytes, 3);
    bytes.extend([1, 1, 1]); // options
    utf16(&mut bytes, &tab.text.replace('\n', "\r"));
    bytes.push(u8::from(tab.unsaved));
    let crc = crc32(&bytes[checked_from..]);
    bytes.extend(crc.to_be_bytes());
    for &(position, deleted, added) in &tab.edits {
        let start = bytes.len();
        uleb(&mut bytes, position as u64);
        uleb(&mut bytes, deleted as u64);
        utf16(&mut bytes, &added.replace('\n', "\r"));
        let crc = crc32(&bytes[start..]);
        bytes.extend(crc.to_be_bytes());
    }
    bytes
}

/// Writes `bytes` as the tab file `<id>.bin` in `dir`, last changed at `modified`.
pub fn write_raw(dir: &Path, id: &str, bytes: &[u8], modified: SystemTime) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(format!("{id}.bin"));
    fs::write(&path, bytes).unwrap();
    File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    path
}

/// Writes `tab` as the tab file `<id>.bin` in `dir`, last changed at `modified`.
pub fn write_tab(dir: &Path, id: &str, tab: &Tab, modified: SystemTime) -> PathBuf {
    write_raw(dir, id, &encode(tab), modified)
}

fn uleb(bytes: &mut Vec<u8>, mut value: u64) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            bytes.push(byte);
            return;
        }
        bytes.push(byte | 0x80);
    }
}

fn utf16(bytes: &mut Vec<u8>, text: &str) {
    let units: Vec<u16> = text.encode_utf16().collect();
    uleb(bytes, units.len() as u64);
    bytes.extend(units.iter().flat_map(|unit| unit.to_le_bytes()));
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                0xEDB8_8320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
        }
    }
    !crc
}
