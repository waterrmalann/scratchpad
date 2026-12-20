//! End-to-end tests of screen-reader support (ADR 0196): the accessibility tree GPUI builds from
//! the app's views while a screen reader is connected, read the way Narrator or NVDA would.

mod common;

use common::{A11yTree, a11y_tree, connect_screen_reader};
use gpui::accesskit::{ActionData, NodeId, TextPosition, TextSelection};
use gpui::{Focusable, TestAppContext, VisualTestContext, px, size};

fn open_note<'a>(
    text: &str,
    cx: &'a mut TestAppContext,
) -> (
    gpui::Entity<scratchpad::AppWindow>,
    &'a mut VisualTestContext,
) {
    let (root, cx) = common::open_main_window(cx);
    cx.simulate_resize(size(px(1100.), px(720.)));
    let editor = common::editor(&root, cx);
    editor.update(cx, |editor, cx| editor.set_text(text, cx));
    cx.update(|window, cx| window.focus(&editor.focus_handle(cx), cx));
    cx.run_until_parked();
    (root, cx)
}

fn note(tree: &A11yTree) -> common::A11yNode<'_> {
    tree.find("MultilineTextInput", "Note")
}

#[gpui::test]
fn without_a_screen_reader_no_tree_is_built(cx: &mut TestAppContext) {
    if std::env::var_os("SCRATCHPAD_TEST_SCREEN_READER").is_some() {
        return; // Every window has one then.
    }
    let (root, cx) = open_note("Hello", cx);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(
        cx.update(|window, _| window.debug_a11y_tree_json())
            .is_none()
    );
    assert!(!cx.update(|window, _| window.is_a11y_active()));
    // Nor is the note's text gathered for one.
    let editor = common::editor(&root, cx);
    assert_eq!(
        editor.read_with(cx, |editor, _| editor.accessible_text().0),
        ""
    );
}

#[gpui::test]
fn the_note_is_a_text_field_with_its_lines(cx: &mut TestAppContext) {
    let (root, cx) = open_note("First line\nSecond line, longer\n\nLast", cx);
    connect_screen_reader(cx);
    let tree = a11y_tree(cx);
    let note = note(&tree);
    assert!(tree.focused().is(note), "the note has focus");
    assert_eq!(note.text(), "First line\nSecond line, longer\n\nLast");
    let runs: Vec<_> = note.children().iter().map(|run| run.value()).collect();
    assert_eq!(
        runs,
        [
            Some("First line\n"),
            Some("Second line, longer\n"),
            Some("\n"),
            Some("Last")
        ]
    );
    // The caret, mapped into the runs and back.
    let editor = common::editor(&root, cx);
    editor.update(cx, |editor, cx| {
        editor.go_to_line(1, cx);
    });
    cx.run_until_parked();
    let _ = a11y_tree(cx);
    let (_, selection) = editor.read_with(cx, |editor, _| editor.accessible_text());
    assert_eq!(selection, Some((11, 11)));
}

#[gpui::test]
fn a_screen_reader_can_move_the_caret_and_select(cx: &mut TestAppContext) {
    let (root, cx) = open_note("One two\nthree four", cx);
    connect_screen_reader(cx);
    let tree = a11y_tree(cx);
    let runs = note(&tree).children();
    let position = |run: usize, character_index: usize| TextPosition {
        node: NodeId(runs[run].id()),
        character_index,
    };
    // "three" selected, from its end back to its start.
    let selection = TextSelection {
        anchor: position(1, 5),
        focus: position(1, 0),
    };
    let editor = common::editor(&root, cx);
    editor.update(cx, |editor, cx| {
        editor.set_accessible_selection(Some(&ActionData::SetTextSelection(selection)), cx)
    });
    let range = editor.read_with(cx, |editor, _| {
        let selection = editor.editor().selection();
        (selection.anchor.0, selection.head.0)
    });
    assert_eq!(range, (13, 8));
}

#[gpui::test]
fn a_long_note_exposes_the_lines_around_the_view(cx: &mut TestAppContext) {
    let text: String = (0..20_000).map(|n| format!("Line {n}\n")).collect();
    let (root, cx) = open_note(&text, cx);
    connect_screen_reader(cx);
    let tree = a11y_tree(cx);
    let shown = note(&tree).text();
    assert!(shown.starts_with("Line 0\nLine 1\n"));
    let lines = shown.lines().count();
    assert!((40..200).contains(&lines), "{lines} lines exposed");
    // The caret goes to the end: the view and what is exposed go with it.
    let editor = common::editor(&root, cx);
    editor.update(cx, |editor, cx| editor.go_to_line(15_000, cx));
    cx.run_until_parked();
    let tree = a11y_tree(cx);
    let shown = note(&tree).text();
    assert!(shown.contains("Line 15000\n") && !shown.contains("Line 0\n"));
    let (_, selection) = editor.read_with(cx, |editor, _| editor.accessible_text());
    let offset = text.find("Line 15000\n").unwrap();
    assert_eq!(selection, Some((offset, offset)));
}

#[gpui::test]
fn the_menus_are_a_menu_bar_with_menus_and_items(cx: &mut TestAppContext) {
    let (_root, cx) = open_note("Hello", cx);
    connect_screen_reader(cx);
    let tree = a11y_tree(cx);
    let bars = tree.all("MenuBar");
    assert_eq!(bars.len(), 1);
    let file = bars[0].find("MenuItem", "File");
    assert_eq!(file.expanded(), Some(false));
    assert_eq!(file.keyboard_shortcut(), Some("Alt+F"));
    assert!(file.actions().contains(&"Click"));

    // Alt+F opens File with its first item highlighted, which the screen reader reads.
    cx.simulate_keystrokes("alt-f");
    let tree = a11y_tree(cx);
    assert_eq!(tree.find("MenuItem", "File").expanded(), Some(true));
    let menu = tree.find("Menu", "File");
    let new_note = menu.find("MenuItem", "New note");
    assert_eq!(new_note.keyboard_shortcut(), Some("Ctrl+N"));
    assert!(tree.focused().is(new_note));
    cx.simulate_keystrokes("down");
    let tree = a11y_tree(cx);
    assert_eq!(tree.focused().label(), Some("Open\u{2026}"));

    // View has items that are ticked, and a submenu.
    cx.simulate_keystrokes("escape alt-v");
    let tree = a11y_tree(cx);
    let menu = tree.find("Menu", "View");
    let wrap = menu.find("MenuItemCheckBox", "Word wrap");
    assert_eq!(wrap.toggled(), Some("True"));
    let zoom = menu.find("MenuItem", "Zoom");
    assert_eq!(zoom.expanded(), Some(false));
    cx.simulate_keystrokes("right");
    let tree = a11y_tree(cx);
    assert_eq!(tree.find("MenuItem", "Zoom").expanded(), Some(true));
    let zoom_in = tree.find("Menu", "Zoom").find("MenuItem", "Zoom in");
    assert!(tree.focused().is(zoom_in));
}

#[gpui::test]
fn the_context_menu_reads_its_highlighted_item(cx: &mut TestAppContext) {
    let (_root, cx) = open_note("Hello", cx);
    connect_screen_reader(cx);
    cx.simulate_keystrokes("shift-f10");
    let tree = a11y_tree(cx);
    let menu = tree.find("Menu", "Context");
    assert!(menu.descendants("MenuItem").len() >= 5);
    assert!(tree.focused().role() == "MenuItem");
    assert_eq!(menu.find("MenuItem", "Formatting").expanded(), Some(false));
}

#[gpui::test]
fn the_note_list_is_a_list_with_headings_and_the_open_note_selected(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    common::write_note(dir.path(), "Ideas", "", common::days_ago(0, 9));
    common::write_note(dir.path(), "Meeting", "", common::days_ago(0, 10));
    common::write_note(dir.path(), "Old", "", common::days_ago(40, 10));
    let (root, cx) = common::open_main_window_in(dir.path(), cx);
    connect_screen_reader(cx);
    let tree = a11y_tree(cx);
    let list = tree.find("ListBox", "Notes");
    let headings: Vec<_> = list
        .descendants("Heading")
        .iter()
        .map(|heading| heading.label().unwrap())
        .collect();
    assert_eq!(headings[0], "Today");
    let options = list.descendants("ListBoxOption");
    let labels: Vec<_> = options
        .iter()
        .map(|option| option.label().unwrap())
        .collect();
    assert_eq!(labels, ["Meeting", "Ideas", "Old"]);
    let positions: Vec<_> = options
        .iter()
        .map(|option| (option.position_in_set(), option.size_of_set()))
        .collect();
    assert_eq!(
        positions,
        [(Some(1), Some(3)), (Some(2), Some(3)), (Some(3), Some(3))]
    );
    // The latest note is open, so selected; with the list focused, it is what is read.
    assert_eq!(options[0].selected(), Some(true));
    assert_eq!(options[1].selected(), Some(false));
    assert!(options[0].description().is_some());
    let sidebar = root.read_with(cx, |root, _| root.sidebar().clone());
    cx.update(|window, cx| sidebar.update(cx, |sidebar, cx| sidebar.focus_list(window, cx)));
    let tree = a11y_tree(cx);
    assert_eq!(tree.focused().label(), Some("Meeting"));
    cx.simulate_keystrokes("down");
    let tree = a11y_tree(cx);
    assert_eq!(tree.focused().label(), Some("Ideas"));
    assert_eq!(tree.focused().selected(), Some(true));
    // The sidebar's own controls.
    assert!(tree.has("Button", "New Note"));
    assert!(tree.has("Button", "Hide sidebar"));
    let search = tree.find("TextInput", "Search notes");
    assert_eq!(search.placeholder(), Some("Search"));
}

#[gpui::test]
fn the_find_bar_has_labelled_fields_buttons_and_a_count(cx: &mut TestAppContext) {
    let (_root, cx) = open_note("one two one", cx);
    connect_screen_reader(cx);
    cx.simulate_keystrokes("ctrl-f");
    cx.simulate_input("one");
    common::wait(scratchpad::editor_view::SEARCH_DEBOUNCE, cx);
    let tree = a11y_tree(cx);
    let bar = tree.find("Search", "Find and replace");
    let field = bar.find("TextInput", "Find in note");
    assert!(tree.focused().is(field));
    assert_eq!(field.text(), "one");
    let count = bar.descendants("Status");
    assert_eq!(count[0].label(), Some("1 of 2"));
    let match_case = bar.find("Button", "Match case");
    assert_eq!(match_case.toggled(), Some("False"));
    assert_eq!(match_case.keyboard_shortcut(), Some("Alt+C"));
    for label in ["Previous match", "Next match", "Close"] {
        assert!(bar.find("Button", label).actions().contains(&"Click"));
    }
    assert_eq!(bar.find("Button", "Toggle replace").expanded(), Some(false));

    cx.simulate_keystrokes("alt-c ctrl-h");
    let tree = a11y_tree(cx);
    let bar = tree.find("Search", "Find and replace");
    assert_eq!(bar.find("Button", "Match case").toggled(), Some("True"));
    assert_eq!(bar.find("Button", "Toggle replace").expanded(), Some(true));
    assert!(tree.focused().is(bar.find("TextInput", "Replace with")));
    assert!(
        bar.find("Button", "Replace all")
            .actions()
            .contains(&"Click")
    );

    // A regular expression that does not compile is read out.
    let regex = bar.find("Button", "Use regular expression");
    assert_eq!(regex.toggled(), Some("False"));
    assert_eq!(regex.keyboard_shortcut(), Some("Alt+R"));
    cx.simulate_keystrokes("shift-tab alt-r");
    cx.simulate_input("(");
    common::wait(scratchpad::editor_view::SEARCH_DEBOUNCE, cx);
    let tree = a11y_tree(cx);
    let bar = tree.find("Search", "Find and replace");
    assert_eq!(
        bar.find("Button", "Use regular expression").toggled(),
        Some("True")
    );
    let alert = &bar.descendants("Alert")[0];
    assert!(
        alert
            .label()
            .is_some_and(|label| label.starts_with("Invalid regular expression")),
        "{:?}",
        alert.label()
    );
}

#[gpui::test]
fn go_to_line_and_the_settings_are_labelled(cx: &mut TestAppContext) {
    let (_root, cx) = open_note("a\nb\nc", cx);
    connect_screen_reader(cx);
    cx.simulate_keystrokes("ctrl-g");
    let tree = a11y_tree(cx);
    let group = tree.find("Group", "Go to line");
    assert_eq!(group.description(), Some("of 3"));
    let field = group.find("TextInput", "Line number");
    assert!(tree.focused().is(field));
    assert_eq!(field.text(), "1");
    assert!(group.find("Button", "Go to").actions().contains(&"Click"));
    cx.simulate_keystrokes("escape");

    cx.dispatch_action(scratchpad::actions::OpenSettings);
    let tree = a11y_tree(cx);
    let dialog = tree.find("Dialog", "Settings");
    let themes = dialog.find("RadioGroup", "Theme");
    let toggled: Vec<_> = themes
        .descendants("RadioButton")
        .iter()
        .map(|button| (button.label().unwrap(), button.toggled().unwrap()))
        .collect();
    assert_eq!(
        toggled,
        [("System", "True"), ("Light", "False"), ("Dark", "False")]
    );
    assert!(
        dialog
            .find("Button", "Close settings")
            .actions()
            .contains(&"Focus")
    );
    assert_eq!(dialog.find("Heading", "Theme").level(), Some(2));
}

#[gpui::test]
fn messages_notices_and_the_status_bar_are_read_out(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("Latin1.md"), b"Menu\ncaf\xE9").unwrap();
    let (_root, cx) = common::open_main_window_in(dir.path(), cx);
    connect_screen_reader(cx);
    let tree = a11y_tree(cx);
    let notice = &tree.all("Alert")[0];
    assert!(notice.label().unwrap().contains("not valid UTF-8"));
    assert!(
        notice
            .find("Button", "Edit Anyway")
            .actions()
            .contains(&"Click")
    );
    let status = &tree.all("Status")[0];
    assert!(
        status.label().unwrap().starts_with("Ln 1, Col 1, "),
        "{:?}",
        status.label()
    );

    cx.update(|_, cx| scratchpad::toast::show_error("Could not save \"Ideas\".", cx));
    let tree = a11y_tree(cx);
    assert!(tree.has("Status", "Could not save \"Ideas\"."));
}

#[gpui::test]
fn every_button_has_a_name(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    common::write_note(dir.path(), "Ideas", "one", common::days_ago(0, 9));
    let (_root, cx) = common::open_main_window_in(dir.path(), cx);
    connect_screen_reader(cx);
    cx.simulate_keystrokes("ctrl-h");
    let tree = a11y_tree(cx);
    let buttons = tree.all("Button");
    assert!(buttons.len() >= 8, "{} buttons", buttons.len());
    for button in buttons {
        assert!(
            button.label().is_some_and(|label| !label.is_empty()),
            "a button without a name: {:?}",
            button.description()
        );
    }
}

/// Typing in a 10 MB note with and without a screen reader connected. Not a pass/fail test:
/// run it optimised and read the times (ADR 0196, docs/performance.md):
/// `CARGO_PROFILE_DEV_OPT_LEVEL=2 cargo test -p scratchpad --test accessibility -- --ignored --nocapture`
#[gpui::test]
#[ignore]
fn typing_in_a_10_mb_note_with_a_screen_reader(cx: &mut TestAppContext) {
    let line = "The quick brown fox jumps over the lazy dog, again and again.\n";
    let text = line.repeat(10 * 1024 * 1024 / line.len());
    let (root, cx) = open_note(&text, cx);
    let editor = common::editor(&root, cx);
    editor.update(cx, |editor, cx| editor.go_to_line(80_000, cx));
    cx.run_until_parked();
    let type_keys = |label: &str, cx: &mut VisualTestContext| {
        const KEYS: u32 = 200;
        let started = std::time::Instant::now();
        for _ in 0..KEYS {
            cx.simulate_input("x");
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        let each = started.elapsed() / KEYS;
        println!("{label}: {each:?} per keystroke, frame included");
    };
    type_keys("no screen reader", cx);
    connect_screen_reader(cx);
    type_keys("screen reader", cx);
    let tree = a11y_tree(cx);
    let runs = tree.all("TextRun").len();
    let bytes = note(&tree).text().len();
    println!(
        "exposed: {runs} text runs, {bytes} bytes of {} MB",
        text.len() / 1_000_000
    );
}
