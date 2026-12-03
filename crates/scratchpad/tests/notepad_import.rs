//! Importing Notepad's unsaved tabs (ADR 0191), always from tab files the tests write, never
//! from the user's own Notepad.

mod common;
#[path = "../../scratchpad-core/tests/support/notepad_tabs.rs"]
mod notepad_tabs;

use std::time::{Duration, UNIX_EPOCH};

use gpui::{Entity, TestAppContext, VisualTestContext};
use notepad_tabs::{Tab, write_tab};
use scratchpad::{AppWindow, Storage};
use scratchpad_core::Config;
use tempfile::TempDir;

use common::{answer_prompt, click, titles_on_disk};

/// The notes, config and Notepad tab folders of a test.
struct Folders {
    notes: TempDir,
    data: TempDir,
    tabs: TempDir,
}

impl Folders {
    fn new() -> Self {
        Folders {
            notes: tempfile::tempdir().unwrap(),
            data: tempfile::tempdir().unwrap(),
            tabs: tempfile::tempdir().unwrap(),
        }
    }

    fn storage(&self) -> Storage {
        Storage {
            notepad_tab_dir: Some(self.tabs.path().to_owned()),
            ..common::storage(self.notes.path(), self.data.path())
        }
    }

    fn open<'a>(
        &self,
        cx: &'a mut TestAppContext,
    ) -> (Entity<AppWindow>, &'a mut VisualTestContext) {
        common::open_with(self.storage(), cx)
    }

    fn tab(&self, id: &str, text: &str, secs: u64) {
        let modified = UNIX_EPOCH + Duration::from_secs(secs);
        write_tab(self.tabs.path(), id, &Tab::new(text), modified);
    }

    fn offered(&self) -> bool {
        Config::load(&self.data.path().join("config.json")).notepad_import_offered
    }

    fn notes(&self) -> Vec<String> {
        titles_on_disk(self.notes.path())
    }
}

fn toast(cx: &mut VisualTestContext) -> Option<String> {
    cx.update(|_, cx| scratchpad::toast::current(cx).map(String::from))
}

fn listed(root: &Entity<AppWindow>, cx: &mut VisualTestContext) -> Vec<String> {
    let notes = common::notes(root, cx);
    let mut titles: Vec<String> = notes.read_with(cx, |notes, _| {
        notes
            .notes()
            .iter()
            .map(|note| note.title.clone())
            .collect()
    });
    titles.sort();
    titles
}

fn choose_import(cx: &mut VisualTestContext) {
    click("menu:File", cx);
    click("menu-item:Import from Notepad\u{2026}", cx);
}

fn has_prompt(cx: &mut VisualTestContext) -> bool {
    cx.has_pending_prompt()
}

#[gpui::test]
fn the_first_start_offers_notepads_unsaved_tabs(cx: &mut TestAppContext) {
    let folders = Folders::new();
    folders.tab("a", "# Groceries\nmilk", 1_000);
    folders.tab("b", "call the bank", 2_000);

    let (root, cx) = folders.open(cx);
    assert!(has_prompt(cx), "no offer");
    answer_prompt("Import", cx);

    assert_eq!(folders.notes(), ["Groceries", "call the bank"]);
    assert_eq!(listed(&root, cx), ["Groceries", "call the bank"]);
    assert_eq!(
        std::fs::read_to_string(folders.notes.path().join("Groceries.md")).unwrap(),
        "# Groceries\nmilk"
    );
    assert_eq!(toast(cx).as_deref(), Some("Imported 2 notes from Notepad."));
    assert!(!root.read_with(cx, |root, _| root.is_importing_from_notepad()));

    // Never offered again at startup, even with new tabs.
    common::close(cx);
    assert!(folders.offered());
    folders.tab("c", "later", 3_000);
    let (_root, cx) = folders.open(cx);
    assert!(!has_prompt(cx));
    assert_eq!(folders.notes(), ["Groceries", "call the bank"]);
}

#[gpui::test]
fn not_now_imports_nothing_and_the_menu_offers_it_again(cx: &mut TestAppContext) {
    let folders = Folders::new();
    folders.tab("a", "call the bank", 1_000);

    let (root, cx) = folders.open(cx);
    answer_prompt("Not now", cx);
    assert!(folders.notes().is_empty());
    common::close(cx);
    assert!(folders.offered());

    let (root2, cx) = folders.open(cx);
    drop(root);
    assert!(!has_prompt(cx));
    choose_import(cx);
    assert!(has_prompt(cx), "no question");
    answer_prompt("Import", cx);
    assert_eq!(folders.notes(), ["call the bank"]);
    assert_eq!(listed(&root2, cx), ["call the bank"]);

    // Asked again, the same tab is already a note.
    choose_import(cx);
    answer_prompt("Import", cx);
    assert_eq!(folders.notes(), ["call the bank"]);
    assert_eq!(
        toast(cx).as_deref(),
        Some("Nothing new to import from Notepad; 1 tab was already a note.")
    );
}

#[gpui::test]
fn without_unsaved_tabs_nothing_is_offered(cx: &mut TestAppContext) {
    let folders = Folders::new();
    // Blank: nothing to bring over.
    folders.tab("a", "  \n", 1_000);

    let (_root, cx) = folders.open(cx);
    assert!(!has_prompt(cx));
    assert_eq!(toast(cx), None);
    // Looked once: a later start does not look again.
    common::close(cx);
    assert!(folders.offered());

    let (_root, cx) = folders.open(cx);
    choose_import(cx);
    assert!(!has_prompt(cx));
    assert_eq!(
        toast(cx).as_deref(),
        Some("Notepad has no unsaved tabs to import.")
    );
}

/// The app ends while the question is up: it is asked again on the next start. (The test
/// platform keeps the old window's dialog pending after it closes, so the next start's
/// question cannot be answered here; that it is offered is `offered` staying false.)
#[gpui::test]
fn an_unanswered_offer_is_not_remembered(cx: &mut TestAppContext) {
    let folders = Folders::new();
    folders.tab("a", "call the bank", 1_000);

    let (_root, cx) = folders.open(cx);
    assert!(has_prompt(cx));
    common::close(cx);

    assert!(!folders.offered());
    assert!(folders.notes().is_empty());
}

#[gpui::test]
fn without_notepad_the_menu_says_so(cx: &mut TestAppContext) {
    // As in a trial run with its own config folder: no Notepad folder at all.
    let (_root, cx) = common::open_main_window(cx);
    choose_import(cx);
    assert!(!has_prompt(cx));
    assert_eq!(
        toast(cx).as_deref(),
        Some("Notepad's tabs cannot be read here.")
    );
}
