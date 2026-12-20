//! Shared setup for end-to-end tests. See docs/adrs/0020-e2e-testing-strategy.md.
#![allow(dead_code)] // Each test binary uses a different subset of these helpers.

use std::cell::RefCell;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

use chrono::{Local, NaiveTime, TimeZone};
use gpui::{
    Entity, Global, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Point, Subscription,
    TestAppContext, VisualTestContext,
};
use scratchpad::editor_view::EditorView;
use scratchpad::notes::{DraftId, Notes, NotesEvent, NotesLocation};
use scratchpad::session::Session;
use scratchpad::{AppWindow, Storage};
use scratchpad_core::Config;
use tempfile::TempDir;

/// Keeps the temp folders of a test (notes, config, recovery) alive as long as the app.
#[derive(Default)]
struct TempDirs(#[allow(dead_code)] Vec<TempDir>);

impl Global for TempDirs {}

fn keep_alive(dir: TempDir, cx: &mut TestAppContext) {
    if !cx.has_global::<TempDirs>() {
        cx.set_global(TempDirs::default());
    }
    cx.update_global(|dirs: &mut TempDirs, _| dirs.0.push(dir));
}

/// Marks that `scratchpad::init` ran, so reopening the app in a test does not run it twice.
struct Initialized;

impl Global for Initialized {}

/// Initialises the app exactly as `main` does and opens the real main window in GPUI's
/// headless test platform, on an empty temporary notes folder.
///
/// Returns the root view and a window-bound context for simulating input
/// (`simulate_keystrokes`, `simulate_input`, `dispatch_action`, ...). The context lives until
/// the end of the test.
pub fn open_main_window(cx: &mut TestAppContext) -> (Entity<AppWindow>, &mut VisualTestContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_owned();
    keep_alive(dir, cx);
    open_main_window_in(&path, cx)
}

/// Like [`open_main_window`] but on the notes in `dir`. Deleted notes go to [`trash_dir`]
/// instead of the real recycle bin; config and recovery data go to a fresh temp folder.
/// Waits until the notes have been listed.
pub fn open_main_window_in<'a>(
    dir: &Path,
    cx: &'a mut TestAppContext,
) -> (Entity<AppWindow>, &'a mut VisualTestContext) {
    let data = tempfile::tempdir().unwrap();
    let storage = storage(dir, data.path());
    keep_alive(data, cx);
    open_with(storage, cx)
}

/// Where the app keeps its files in a test: notes in `notes_dir`, the config and recovery
/// snapshots in `data_dir`, and no real file watcher (tests pass events to
/// [`Session::disk_events`] themselves).
pub fn storage(notes_dir: &Path, data_dir: &Path) -> Storage {
    Storage {
        notes: location(notes_dir),
        notes_dir_overridden: false,
        config_path: Some(data_dir.join("config.json")),
        recovery_dir: Some(data_dir.join("recovery")),
        // Never the user's own Notepad tabs.
        notepad_tab_dir: None,
        watch: false,
        file_limits: Default::default(),
        image_cache_dir: Some(data_dir.join("image-cache")),
    }
}

/// Opens the main window on `storage` with the config saved there, as the app does at launch.
/// Opening again with the same storage is how tests restart the app.
pub fn open_with(
    storage: Storage,
    cx: &mut TestAppContext,
) -> (Entity<AppWindow>, &mut VisualTestContext) {
    if !cx.has_global::<Initialized>() {
        cx.update(scratchpad::init);
        cx.set_global(Initialized);
    }
    let config = storage
        .config_path
        .as_deref()
        .map(Config::load)
        .unwrap_or_default();
    let opening = cx.update(|cx| scratchpad::open_main_window(storage, config, cx));
    let window = cx
        .foreground_executor()
        .block_test(opening)
        .expect("open window");
    let root = window.root(cx).expect("main window root view");
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    // Like the real app's window after launch; focus-out events need an active window.
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    // Every test can run with a screen reader connected, which builds the accessibility tree
    // each frame and checks it (GPUI panics on duplicate nodes in debug builds).
    if std::env::var_os("SCRATCHPAD_TEST_SCREEN_READER").is_some() {
        connect_screen_reader(cx);
    }
    (root, cx)
}

/// The notes in `dir`, deleted into [`trash_dir`] instead of the real recycle bin.
pub fn location(dir: &Path) -> NotesLocation {
    NotesLocation {
        dir: dir.to_owned(),
        deleter: Some(move_to_test_trash),
    }
}

/// Where [`open_main_window_in`] puts deleted notes: a `.trash` folder that the note list
/// ignores, next to the note.
pub fn trash_dir(notes_dir: &Path) -> PathBuf {
    notes_dir.join(".trash")
}

fn move_to_test_trash(path: &Path) -> io::Result<()> {
    let trash = trash_dir(path.parent().unwrap());
    fs::create_dir_all(&trash)?;
    fs::rename(path, trash.join(path.file_name().unwrap()))
}

pub fn notes(root: &Entity<AppWindow>, cx: &mut VisualTestContext) -> Entity<Notes> {
    root.read_with(cx, |root, _| root.notes().clone())
}

pub fn session(root: &Entity<AppWindow>, cx: &mut VisualTestContext) -> Entity<Session> {
    root.read_with(cx, |root, _| root.session().clone())
}

pub fn editor(root: &Entity<AppWindow>, cx: &mut VisualTestContext) -> Entity<EditorView> {
    root.read_with(cx, |root, cx| root.editor_pane().read(cx).editor().clone())
}

/// The text in the editor.
pub fn editor_text(root: &Entity<AppWindow>, cx: &mut VisualTestContext) -> String {
    editor(root, cx).read_with(cx, |editor, _| editor.text())
}

/// Ends the app the way a crash would: no flush, no tasks run afterwards. Its views go as they
/// would with the process, releasing its recovery folder for the next start (ADR 0155), so the
/// test must hold no other handles to them.
pub fn crash(root: Entity<AppWindow>, cx: &mut VisualTestContext) {
    drop(root);
    cx.update(|window, _| window.remove_window());
    cx.run_until_parked();
}

/// Closes the window as the close button does: the app gets to save, then the window goes.
pub fn close(cx: &mut VisualTestContext) {
    assert!(cx.simulate_close());
    cx.update(|window, _| window.remove_window());
    cx.run_until_parked();
}

/// Lets simulated time pass, firing timers (autosave, debounces) that come due.
pub fn wait(duration: std::time::Duration, cx: &mut VisualTestContext) {
    cx.executor().advance_clock(duration);
    cx.run_until_parked();
}

/// Collects every event the notes model emits from now on.
pub struct EventLog {
    events: Rc<RefCell<Vec<NotesEvent>>>,
    _subscription: Subscription,
}

impl EventLog {
    pub fn new(notes: &Entity<Notes>, cx: &mut VisualTestContext) -> Self {
        let events = Rc::new(RefCell::new(Vec::new()));
        let log = events.clone();
        let subscription = cx.update(|_, cx| {
            cx.subscribe(notes, move |_, event: &NotesEvent, _| {
                log.borrow_mut().push(event.clone())
            })
        });
        Self {
            events,
            _subscription: subscription,
        }
    }

    /// The events since the last call.
    pub fn take(&self) -> Vec<NotesEvent> {
        self.events.take()
    }

    /// The draft opened since the last call, which must be the only event.
    pub fn take_draft(&self) -> DraftId {
        match self.take()[..] {
            [NotesEvent::OpenDraft(draft)] => draft,
            ref events => panic!("expected a single OpenDraft, got {events:?}"),
        }
    }
}

/// Writes `<title>.md` with the given modification time (see [`days_ago`]).
pub fn write_note(dir: &Path, title: &str, text: &str, modified: SystemTime) -> PathBuf {
    let path = dir.join(format!("{title}.md"));
    fs::write(&path, text).unwrap();
    File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    path
}

/// The given hour (local time) `days` days before today.
pub fn days_ago(days: u64, hour: u32) -> SystemTime {
    let date = Local::now().date_naive() - chrono::Days::new(days);
    let time = date.and_time(NaiveTime::from_hms_opt(hour, 0, 0).unwrap());
    Local.from_local_datetime(&time).earliest().unwrap().into()
}

/// Titles of the notes in the folder (not the app's view of it), sorted.
pub fn titles_on_disk(dir: &Path) -> Vec<String> {
    let mut titles: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
        .map(|path| path.file_stem().unwrap().to_string_lossy().into_owned())
        .collect();
    titles.sort();
    titles
}

/// The centre of the element tagged with `.debug_selector(|| selector)`, which must be rendered
/// in the last frame.
pub fn center_of(selector: &str, cx: &mut VisualTestContext) -> Point<gpui::Pixels> {
    let selector: &'static str = selector.to_owned().leak();
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not rendered"))
        .center()
}

/// Whether the element tagged with `.debug_selector(|| selector)` was drawn in the last frame.
/// GPUI keeps only the last frame's bounds, so this proves an element is gone.
pub fn is_rendered(selector: &str, cx: &mut VisualTestContext) -> bool {
    let selector: &'static str = selector.to_owned().leak();
    cx.debug_bounds(selector).is_some()
}

pub fn click(selector: &str, cx: &mut VisualTestContext) {
    let position = center_of(selector, cx);
    click_at(position, cx);
}

/// Clicks at `position`, e.g. where an element was before it went away.
pub fn click_at(position: Point<gpui::Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_click(position, Modifiers::none());
}

pub fn double_click(selector: &str, cx: &mut VisualTestContext) {
    let position = center_of(selector, cx);
    cx.simulate_click(position, Modifiers::none());
    cx.simulate_event(MouseDownEvent {
        position,
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        position,
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 2,
    });
}

pub fn right_click(selector: &str, cx: &mut VisualTestContext) {
    let position = center_of(selector, cx);
    cx.simulate_mouse_down(position, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(position, MouseButton::Right, Modifiers::none());
}

/// Answers the system dialog the app is showing (e.g. a delete confirmation) by pressing the
/// button labelled `button`.
pub fn answer_prompt(button: &str, cx: &mut VisualTestContext) {
    cx.simulate_prompt_answer(button);
    cx.run_until_parked();
}

// --- The accessibility tree (ADR 0196) ---

/// Connects a screen reader to the window, as Narrator or NVDA starting would: from the next
/// frame on, GPUI builds the accessibility tree.
pub fn connect_screen_reader(cx: &mut VisualTestContext) {
    cx.simulate_accessibility_activation();
    cx.run_until_parked();
}

/// The accessibility tree of the window's last frame, as a screen reader gets it (through
/// GPUI's dump of it). Draws a frame first.
pub fn a11y_tree(cx: &mut VisualTestContext) -> A11yTree {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let json = cx
        .update(|window, _| window.debug_a11y_tree_json())
        .expect("no accessibility tree: call connect_screen_reader first");
    let dump: serde_json::Value = serde_json::from_str(&json).unwrap();
    let nodes = dump["nodes"].as_object().unwrap().clone();
    A11yTree {
        root: dump["root"].as_str().unwrap().to_owned(),
        focus: dump["active_descendant_focus"]
            .as_str()
            .or(dump["gpui_focus"].as_str())
            .map(str::to_owned),
        nodes: nodes.into_iter().collect(),
    }
}

pub struct A11yTree {
    root: String,
    focus: Option<String>,
    nodes: std::collections::HashMap<String, serde_json::Value>,
}

/// A node of an [`A11yTree`].
#[derive(Clone, Copy)]
pub struct A11yNode<'a> {
    tree: &'a A11yTree,
    key: &'a str,
}

impl A11yTree {
    pub fn root(&self) -> A11yNode<'_> {
        self.node(&self.root)
    }

    fn node<'a>(&'a self, key: &'a str) -> A11yNode<'a> {
        A11yNode { tree: self, key }
    }

    /// Every node with `role` (AccessKit's name for it, e.g. `"Button"`), in tree order.
    pub fn all(&self, role: &str) -> Vec<A11yNode<'_>> {
        self.root().descendants(role)
    }

    /// The node with `role` and `label`, which must be the only one.
    pub fn find(&self, role: &str, label: &str) -> A11yNode<'_> {
        let found: Vec<_> = self
            .all(role)
            .into_iter()
            .filter(|node| node.label() == Some(label))
            .collect();
        match found[..] {
            [node] => node,
            [] => panic!(
                "no {role} labelled {label:?}; the {role}s are {:?}",
                self.all(role)
                    .iter()
                    .map(|node| node.label())
                    .collect::<Vec<_>>()
            ),
            _ => panic!("{} {role}s labelled {label:?}", found.len()),
        }
    }

    /// Whether a node with `role` and `label` is in the tree.
    pub fn has(&self, role: &str, label: &str) -> bool {
        self.all(role)
            .iter()
            .any(|node| node.label() == Some(label))
    }

    /// The node a screen reader reads as focused.
    pub fn focused(&self) -> A11yNode<'_> {
        self.node(self.focus.as_deref().expect("nothing is focused"))
    }
}

impl<'a> A11yNode<'a> {
    fn json(&self) -> &'a serde_json::Value {
        &self.tree.nodes[self.key]
    }

    fn aria(&self, property: &str) -> Option<&'a serde_json::Value> {
        self.json()["aria"].get(property)
    }

    fn aria_str(&self, property: &str) -> Option<&'a str> {
        self.aria(property).and_then(|value| value.as_str())
    }

    pub fn role(&self) -> &'a str {
        self.aria_str("role").unwrap()
    }

    pub fn label(&self) -> Option<&'a str> {
        self.aria_str("label")
    }

    pub fn value(&self) -> Option<&'a str> {
        self.aria_str("value")
    }

    pub fn description(&self) -> Option<&'a str> {
        self.aria_str("description")
    }

    pub fn placeholder(&self) -> Option<&'a str> {
        self.aria_str("placeholder")
    }

    pub fn keyboard_shortcut(&self) -> Option<&'a str> {
        self.aria_str("keyboard_shortcut")
    }

    pub fn selected(&self) -> Option<bool> {
        self.aria("selected").and_then(|value| value.as_bool())
    }

    pub fn expanded(&self) -> Option<bool> {
        self.aria("expanded").and_then(|value| value.as_bool())
    }

    /// `"True"`, `"False"` or `"Mixed"`.
    pub fn toggled(&self) -> Option<&'a str> {
        self.aria_str("toggled")
    }

    pub fn level(&self) -> Option<u64> {
        self.aria("level").and_then(|value| value.as_u64())
    }

    /// 1-based, as screen readers say it ("3 of 10").
    pub fn position_in_set(&self) -> Option<u64> {
        self.aria("position_in_set")
            .and_then(|value| value.as_u64())
    }

    pub fn size_of_set(&self) -> Option<u64> {
        self.aria("size_of_set").and_then(|value| value.as_u64())
    }

    /// The actions it offers, e.g. `"Click"`, `"Focus"`.
    pub fn actions(&self) -> Vec<&'a str> {
        self.aria("on_action")
            .and_then(|value| value.as_array())
            .map(|actions| actions.iter().filter_map(|a| a.as_str()).collect())
            .unwrap_or_default()
    }

    /// Its AccessKit node id, as in the text positions of a text selection.
    pub fn id(&self) -> u64 {
        self.json()["accesskit_id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap()
    }

    pub fn is(&self, other: A11yNode) -> bool {
        self.key == other.key
    }

    pub fn children(&self) -> Vec<A11yNode<'a>> {
        self.json()["children"]
            .as_array()
            .map(|children| {
                children
                    .iter()
                    .map(|child| self.tree.node(child.as_str().unwrap()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Its descendants with `role`, in tree order.
    pub fn descendants(&self, role: &str) -> Vec<A11yNode<'a>> {
        let mut found = Vec::new();
        for child in self.children() {
            if child.role() == role {
                found.push(child);
            }
            found.extend(child.descendants(role));
        }
        found
    }

    /// The child with `role` and `label`, which must be the only one among its descendants.
    pub fn find(&self, role: &str, label: &str) -> A11yNode<'a> {
        let found: Vec<_> = self
            .descendants(role)
            .into_iter()
            .filter(|node| node.label() == Some(label))
            .collect();
        assert_eq!(found.len(), 1, "{role} {label:?} under {:?}", self.label());
        found[0]
    }

    /// The text of its text runs, as a screen reader reads a text field.
    pub fn text(&self) -> String {
        self.descendants("TextRun")
            .iter()
            .filter_map(|run| run.value())
            .collect()
    }
}
