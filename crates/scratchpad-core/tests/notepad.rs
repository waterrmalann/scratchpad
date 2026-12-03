mod common;
#[path = "support/notepad_tabs.rs"]
mod notepad_tabs;

use std::fs;
use std::path::PathBuf;

use common::{at, file_names, set_modified, temp_store};
use notepad_tabs::{Tab, encode, write_raw, write_tab};
use scratchpad_core::{NotepadTab, import_notepad_tabs, unsaved_notepad_tabs};

/// The texts of `tabs`, in order.
fn texts(tabs: &[NotepadTab]) -> Vec<&str> {
    tabs.iter().map(|tab| tab.text.as_str()).collect()
}

#[test]
fn reads_tabs_that_were_never_saved_oldest_first() {
    let dir = tempfile::tempdir().unwrap();
    write_tab(
        dir.path(),
        "b",
        &Tab::new("# Groceries\nmilk\neggs"),
        at(2_000),
    );
    write_tab(dir.path(), "a", &Tab::new("call the bank"), at(1_000));

    let tabs = unsaved_notepad_tabs(dir.path());

    assert_eq!(
        tabs,
        [
            NotepadTab {
                id: "a".into(),
                text: "call the bank".into(),
                file: None,
                modified_at: at(1_000),
            },
            NotepadTab {
                id: "b".into(),
                // Notepad's `\r` line breaks become `\n`.
                text: "# Groceries\nmilk\neggs".into(),
                file: None,
                modified_at: at(2_000),
            },
        ]
    );
    assert_eq!(tabs[1].title().as_deref(), Some("Groceries"));
}

#[test]
fn a_files_tab_counts_only_with_unsaved_changes() {
    let dir = tempfile::tempdir().unwrap();
    let file = |unsaved| Tab {
        text: "edited",
        file: Some(r"C:\Users\me\todo.txt"),
        unsaved,
        ..Tab::default()
    };
    write_tab(dir.path(), "saved", &file(false), at(1));
    write_tab(dir.path(), "edited", &file(true), at(2));

    let tabs = unsaved_notepad_tabs(dir.path());

    assert_eq!(texts(&tabs), ["edited"]);
    assert_eq!(tabs[0].file, Some(PathBuf::from(r"C:\Users\me\todo.txt")));
    // Named after its file, whatever its first line says.
    assert_eq!(tabs[0].title().as_deref(), Some("todo"));
}

#[test]
fn edits_appended_to_a_tab_are_applied() {
    let dir = tempfile::tempdir().unwrap();
    let tab = Tab {
        // "hello world" -> "hello there world" -> "hello there world!" -> "hi there world!"
        edits: vec![(6, 0, "there "), (17, 0, "!"), (0, 5, "hi")],
        ..Tab::new("hello world")
    };
    write_tab(dir.path(), "edited", &tab, at(1));
    // A file's tab whose only unsaved changes are such edits.
    let file = Tab {
        file: Some(r"D:\notes.txt"),
        unsaved: false,
        edits: vec![(4, 0, " more")],
        ..Tab::new("some\ntext")
    };
    write_tab(dir.path(), "file", &file, at(2));

    let tabs = unsaved_notepad_tabs(dir.path());

    assert_eq!(texts(&tabs), ["hi there world!", "some more\ntext"]);
}

#[test]
fn an_incomplete_last_edit_is_left_out() {
    let dir = tempfile::tempdir().unwrap();
    let tab = Tab {
        edits: vec![(3, 0, "d"), (4, 0, " and more")],
        ..Tab::new("abc")
    };
    let bytes = encode(&tab);
    // Notepad was writing the last edit: its checksum is missing.
    write_raw(dir.path(), "tab", &bytes[..bytes.len() - 4], at(1));

    assert_eq!(texts(&unsaved_notepad_tabs(dir.path())), ["abcd"]);
}

#[test]
fn files_that_do_not_match_the_format_are_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let good = encode(&Tab::new("good"));
    write_raw(dir.path(), "good", &good, at(1));
    let mut flipped = good.clone();
    flipped[good.len() - 6] ^= 1; // in the text
    write_raw(dir.path(), "checksum", &flipped, at(1));
    write_raw(dir.path(), "truncated", &good[..good.len() / 2], at(1));
    write_raw(dir.path(), "signature", b"XX\x00\x00", at(1));
    write_raw(dir.path(), "empty-file", b"", at(1));
    let mut unknown_kind = good.clone();
    unknown_kind[3] = 7;
    write_raw(dir.path(), "kind", &unknown_kind, at(1));
    // An edit outside the text means the tab is not what it seems.
    let out_of_range = Tab {
        edits: vec![(50, 0, "x")],
        ..Tab::new("short")
    };
    write_tab(dir.path(), "edit", &out_of_range, at(1));

    assert_eq!(texts(&unsaved_notepad_tabs(dir.path())), ["good"]);
}

#[test]
fn only_tab_files_with_text_are_read() {
    let dir = tempfile::tempdir().unwrap();
    write_tab(dir.path(), "tab", &Tab::new("text"), at(1));
    write_tab(dir.path(), "empty", &Tab::new(""), at(1));
    write_tab(dir.path(), "blank", &Tab::new(" \n\t\n"), at(1));
    // The tab's settings, and the backups Notepad leaves.
    write_tab(dir.path(), "tab.0", &Tab::new("not a tab"), at(1));
    write_tab(dir.path(), "tab.1", &Tab::new("not a tab"), at(1));
    let backup = dir.path().join("old.bin.bak");
    fs::write(&backup, encode(&Tab::new("not a tab"))).unwrap();
    fs::create_dir(dir.path().join("folder.bin")).unwrap();

    assert_eq!(texts(&unsaved_notepad_tabs(dir.path())), ["text"]);
}

#[test]
fn a_missing_folder_has_no_tabs() {
    let dir = tempfile::tempdir().unwrap();
    assert!(unsaved_notepad_tabs(&dir.path().join("TabState")).is_empty());
}

#[test]
fn importing_writes_a_note_per_tab_dated_like_the_tab() {
    let tabs_dir = tempfile::tempdir().unwrap();
    write_tab(
        tabs_dir.path(),
        "a",
        &Tab::new("# Plans\nsee the sea"),
        at(1_000),
    );
    // No line makes a title.
    write_tab(tabs_dir.path(), "b", &Tab::new("---"), at(2_000));
    write_tab(tabs_dir.path(), "c", &Tab::new("***"), at(3_000));
    let file = Tab {
        file: Some(r"C:\work\Report.txt"),
        ..Tab::new("draft")
    };
    write_tab(tabs_dir.path(), "d", &file, at(4_000));
    let (notes_dir, store) = temp_store();

    let tabs = unsaved_notepad_tabs(tabs_dir.path());
    let import = import_notepad_tabs(&store, &tabs);

    assert!(import.failed.is_empty(), "{:?}", import.failed);
    assert_eq!(import.already_there, 0);
    let titles: Vec<&str> = import.imported.iter().map(|n| n.title.as_str()).collect();
    assert_eq!(titles, ["Plans", "Untitled", "Untitled 2", "Report"]);
    assert_eq!(
        fs::read_to_string(notes_dir.path().join("Plans.md")).unwrap(),
        "# Plans\nsee the sea"
    );
    assert_eq!(
        fs::read_to_string(notes_dir.path().join("Report.md")).unwrap(),
        "draft"
    );
    let dates: Vec<_> = import.imported.iter().map(|n| n.modified_at).collect();
    assert_eq!(dates, [at(1_000), at(2_000), at(3_000), at(4_000)]);
    // Notepad's files are as they were.
    assert_eq!(
        file_names(tabs_dir.path()),
        ["a.bin", "b.bin", "c.bin", "d.bin"]
    );
}

#[test]
fn importing_again_skips_tabs_a_note_already_holds() {
    let tabs_dir = tempfile::tempdir().unwrap();
    write_tab(tabs_dir.path(), "a", &Tab::new("one"), at(1_000));
    write_tab(tabs_dir.path(), "b", &Tab::new("two"), at(2_000));
    // The same text in two tabs makes one note.
    write_tab(tabs_dir.path(), "c", &Tab::new("two"), at(3_000));
    let (notes_dir, store) = temp_store();
    let first = import_notepad_tabs(&store, &unsaved_notepad_tabs(tabs_dir.path()));
    assert_eq!((first.imported.len(), first.already_there), (2, 1));

    // A note the user changed since no longer holds its tab's text.
    fs::write(notes_dir.path().join("one.md"), "one, edited").unwrap();
    set_modified(&notes_dir.path().join("one.md"), at(5_000));
    write_tab(tabs_dir.path(), "d", &Tab::new("three"), at(4_000));
    let second = import_notepad_tabs(&store, &unsaved_notepad_tabs(tabs_dir.path()));

    let titles: Vec<&str> = second.imported.iter().map(|n| n.title.as_str()).collect();
    assert_eq!(titles, ["one 2", "three"]);
    assert_eq!(second.already_there, 2);
    assert_eq!(
        file_names(notes_dir.path()),
        ["one 2.md", "one.md", "three.md", "two.md"]
    );
}
