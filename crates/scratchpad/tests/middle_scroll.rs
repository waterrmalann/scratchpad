//! End-to-end tests of scrolling with the middle mouse button (ADR 0201): over the note and over
//! the sidebar's list, by a click or by holding the button, and everything that ends it.
//!
//! The test platform has no frame loop: [`frames`] delivers frames 10 ms apart.

mod common;

use std::ops::Range;
use std::time::Duration;

use gpui::{
    Entity, Focusable, Modifiers, MouseButton, MouseMoveEvent, Pixels, Point, ScrollDelta,
    ScrollEvent, ScrollSource, TestAppContext, TouchPhase, VisualTestContext, point, px, size,
};
use scratchpad::AppWindow;
use scratchpad::actions::view::ToggleWordWrap;
use scratchpad::editor_view::EditorView;
use scratchpad::middle_scroll::Axes;
use scratchpad::notes::Selection;
use scratchpad_core::Config;

use common::{EventLog, days_ago, is_rendered, write_note};

const FRAME: Duration = Duration::from_millis(10);
const VERTICAL: Axes = Axes {
    horizontal: false,
    vertical: true,
};

struct App<'a> {
    root: Entity<AppWindow>,
    editor: Entity<EditorView>,
    cx: &'a mut VisualTestContext,
}

/// The app with `text` in the note, in a window whose editor pane is 840 px wide.
fn open<'a>(cx: &'a mut TestAppContext, text: &str) -> App<'a> {
    let (root, cx) = common::open_main_window(cx);
    cx.simulate_resize(size(px(1100.), px(720.)));
    let editor = common::editor(&root, cx);
    editor.update(cx, |editor, cx| editor.set_text(text, cx));
    cx.run_until_parked();
    App { root, editor, cx }
}

/// The app on a folder of `count` notes, N0 (the newest) to N<count - 1>.
fn open_with_notes(cx: &mut TestAppContext, count: u64) -> (tempfile::TempDir, App<'_>) {
    let dir = tempfile::tempdir().unwrap();
    for i in 0..count {
        write_note(dir.path(), &format!("N{i}"), "", days_ago(i + 60, 12));
    }
    let (root, cx) = common::open_main_window_in(dir.path(), cx);
    cx.simulate_resize(size(px(1100.), px(720.)));
    let editor = common::editor(&root, cx);
    (dir, App { root, editor, cx })
}

fn numbered_lines(count: usize) -> String {
    (0..count).map(|i| format!("line {i}\n")).collect()
}

impl App<'_> {
    fn axes(&mut self) -> Option<Axes> {
        let scroll = self
            .root
            .read_with(self.cx, |root, _| root.middle_scroll().clone());
        let axes = scroll.read_with(self.cx, |scroll, _| scroll.axes());
        assert_eq!(is_rendered("middle-scroll-icon", self.cx), axes.is_some());
        axes
    }

    fn center(&mut self) -> Point<Pixels> {
        common::center_of("note-area", self.cx)
    }

    fn list_center(&mut self) -> Point<Pixels> {
        common::center_of("note-list", self.cx)
    }

    fn press(&mut self, position: Point<Pixels>) {
        self.cx
            .simulate_mouse_down(position, MouseButton::Middle, Modifiers::none());
    }

    fn release(&mut self, position: Point<Pixels>) {
        self.cx
            .simulate_mouse_up(position, MouseButton::Middle, Modifiers::none());
    }

    fn middle_click(&mut self, position: Point<Pixels>) {
        self.press(position);
        self.release(position);
    }

    fn move_to(&mut self, position: Point<Pixels>, pressed_button: Option<MouseButton>) {
        self.cx.simulate_event(MouseMoveEvent {
            position,
            pressed_button,
            modifiers: Modifiers::none(),
        });
    }

    /// Delivers `count` frames, `every` apart; returns whether another one was asked for.
    fn frames_every(&mut self, every: Duration, count: usize) -> bool {
        for _ in 0..count {
            self.cx.executor().advance_clock(every);
            self.cx.update(|window, cx| window.simulate_next_frame(cx));
            self.cx.run_until_parked();
        }
        self.cx
            .update(|window, cx| window.simulate_next_frame(cx) > 0)
    }

    fn frames(&mut self, count: usize) -> bool {
        self.frames_every(FRAME, count)
    }

    fn visible(&mut self) -> Range<usize> {
        self.editor
            .read_with(self.cx, |editor, _| editor.visible_lines())
    }

    /// Whether the note moves in the next frames.
    fn note_moves(&mut self) -> bool {
        let before = self.visible();
        self.frames(20);
        self.visible() != before
    }
}

fn below(position: Point<Pixels>, distance: f32) -> Point<Pixels> {
    position + point(px(0.), px(distance))
}

#[gpui::test]
fn a_middle_click_scrolls_the_note_towards_the_pointer(cx: &mut TestAppContext) {
    let mut app = open(cx, &numbered_lines(1000));
    let anchor = app.center();
    let cursor = |app: &mut App| {
        app.editor
            .read_with(app.cx, |editor, _| editor.editor().selection())
    };
    let selection = cursor(&mut app);

    app.middle_click(anchor);
    assert_eq!(app.axes(), Some(VERTICAL));
    assert_eq!(common::center_of("middle-scroll-icon", app.cx), anchor);
    assert_eq!(app.visible().start, 0);

    // Nothing moves, and no frames are asked for, in the dead zone.
    app.move_to(below(anchor, 10.), None);
    assert!(!app.frames(20));
    assert_eq!(app.visible().start, 0);

    app.move_to(below(anchor, 200.), None);
    assert!(app.frames(50));
    let down = app.visible().start;
    assert!(down > 5, "at line {down}");

    // Back in the dead zone it stops, without ending.
    app.move_to(anchor, None);
    app.frames(2);
    assert!(!app.note_moves());
    assert_eq!(app.axes(), Some(VERTICAL));

    app.move_to(below(anchor, -200.), None);
    app.frames(20);
    let up = app.visible().start;
    assert!(up < down, "at line {up}");
    app.frames(200);
    assert_eq!(app.visible().start, 0);
    assert_eq!(cursor(&mut app), selection, "the caret stays where it was");
}

#[gpui::test]
fn it_goes_faster_further_away_and_as_fast_at_any_frame_rate(cx: &mut TestAppContext) {
    let mut app = open(cx, &numbered_lines(5000));
    let anchor = app.center();
    let mut lines_in_a_second = |distance: f32, frame_ms: u64| {
        app.editor.update(app.cx, |editor, cx| {
            editor.set_text(&numbered_lines(5000), cx)
        });
        app.cx.run_until_parked();
        app.middle_click(anchor);
        app.move_to(below(anchor, distance), None);
        app.frames_every(Duration::from_millis(frame_ms), (1000 / frame_ms) as usize);
        let line = app.visible().start;
        app.cx.simulate_keystrokes("escape");
        line
    };
    let near = lines_in_a_second(100., 10);
    let far = lines_in_a_second(300., 10);
    let far_at_25_hz = lines_in_a_second(300., 40);
    assert!(near > 0 && far > 5 * near, "{near} and {far} lines");
    assert!(far.abs_diff(far_at_25_hz) <= 1, "{far} and {far_at_25_hz}");
}

#[gpui::test]
fn holding_the_button_scrolls_until_it_is_released(cx: &mut TestAppContext) {
    let mut app = open(cx, &numbered_lines(1000));
    let anchor = app.center();
    app.press(anchor);
    app.move_to(below(anchor, 200.), Some(MouseButton::Middle));
    app.frames(50);
    assert!(app.visible().start > 0);
    // Also if the pointer is back at the anchor by then.
    app.move_to(anchor, Some(MouseButton::Middle));
    assert_eq!(app.axes(), Some(VERTICAL));
    app.release(anchor);
    assert_eq!(app.axes(), None);

    // Released outside the window, which never heard of it.
    app.press(anchor);
    app.move_to(below(anchor, 200.), Some(MouseButton::Middle));
    app.move_to(below(anchor, 100.), None);
    assert_eq!(app.axes(), None);
    assert!(!app.note_moves());
}

#[gpui::test]
fn a_click_a_key_the_wheel_or_leaving_the_window_ends_it(cx: &mut TestAppContext) {
    let mut app = open(cx, &numbered_lines(1000));
    let anchor = app.center();
    let start = |app: &mut App| {
        app.middle_click(anchor);
        assert_eq!(app.axes(), Some(VERTICAL));
        app.move_to(below(anchor, 100.), None);
        app.frames(5);
    };
    let text = |app: &mut App| common::editor_text(&app.root, app.cx);
    let head = |app: &mut App| {
        app.editor
            .read_with(app.cx, |editor, _| editor.editor().selection().head.0)
    };

    // The click does nothing else, whichever button it is.
    for button in [MouseButton::Left, MouseButton::Middle, MouseButton::Right] {
        start(&mut app);
        let position = below(anchor, 100.);
        app.cx
            .simulate_mouse_down(position, button, Modifiers::none());
        app.cx
            .simulate_mouse_up(position, button, Modifiers::none());
        assert_eq!(app.axes(), None, "{button:?}");
        assert!(!app.note_moves());
        assert_eq!(head(&mut app), 0);
        assert!(!is_rendered("context-menu", app.cx));
    }

    // Escape leaves the find bar open; it closes it the next time.
    app.cx.simulate_keystrokes("ctrl-f");
    assert!(is_rendered("find-bar", app.cx));
    start(&mut app);
    app.cx.simulate_keystrokes("escape");
    assert_eq!(app.axes(), None);
    assert!(is_rendered("find-bar", app.cx));
    app.cx.simulate_keystrokes("escape");
    assert!(!is_rendered("find-bar", app.cx));

    start(&mut app);
    let before = app.visible().start;
    app.cx.simulate_event(ScrollEvent {
        position: anchor,
        delta: ScrollDelta::Pixels(point(px(0.), px(-500.))),
        modifiers: Modifiers::none(),
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    });
    assert_eq!(app.axes(), None);
    assert!(app.visible().start > before + 10, "the wheel scrolls too");

    // Typing is not lost.
    start(&mut app);
    app.cx.simulate_keystrokes("x");
    assert_eq!(app.axes(), None);
    assert!(text(&mut app).starts_with("xline 0"));

    start(&mut app);
    app.cx.deactivate_window();
    assert_eq!(app.axes(), None);
}

#[gpui::test]
fn another_text_in_the_note_ends_it(cx: &mut TestAppContext) {
    let mut app = open(cx, &numbered_lines(1000));
    let anchor = app.center();
    app.middle_click(anchor);
    app.move_to(below(anchor, 200.), None);
    app.editor.update(app.cx, |editor, cx| {
        editor.set_text(&numbered_lines(500), cx)
    });
    app.cx.run_until_parked();
    assert_eq!(app.axes(), None);
    assert!(!app.note_moves());
}

#[gpui::test]
fn the_icon_shows_the_directions_the_note_scrolls_in(cx: &mut TestAppContext) {
    let long = "0123456789".repeat(50);
    let mut app = open(cx, "short");
    let anchor = app.center();
    let horizontal = Axes {
        horizontal: true,
        vertical: false,
    };
    let both = Axes {
        horizontal: true,
        vertical: true,
    };
    app.middle_click(anchor);
    assert_eq!(app.axes(), None, "nothing to scroll");

    let set_text = |app: &mut App, text: &str| {
        app.editor
            .update(app.cx, |editor, cx| editor.set_text(text, cx));
        app.cx.run_until_parked();
    };
    set_text(&mut app, &long);
    app.middle_click(anchor);
    assert_eq!(app.axes(), None, "it wraps");

    app.cx.dispatch_action(ToggleWordWrap);
    app.middle_click(anchor);
    assert_eq!(app.axes(), Some(horizontal));
    app.cx.simulate_keystrokes("escape");

    set_text(&mut app, &format!("{long}\n").repeat(100));
    app.middle_click(anchor);
    assert_eq!(app.axes(), Some(both));
    let left = |app: &mut App| {
        app.editor.update_in(app.cx, |editor, window, cx| {
            use gpui::EntityInputHandler;
            editor
                .bounds_for_range(0..1, Default::default(), window, cx)
                .map(|bounds| bounds.left())
        })
    };
    // Straight to the right: a few pixels up or down do not count.
    let before = left(&mut app).unwrap();
    app.move_to(anchor + point(px(150.), px(8.)), None);
    app.frames(20);
    assert_eq!(app.visible().start, 0);
    assert!(left(&mut app).unwrap() < before);
    app.move_to(anchor + point(px(150.), px(200.)), None);
    app.frames(50);
    assert!(app.visible().start > 0);
}

#[gpui::test]
fn a_middle_click_on_a_link_or_a_scrollbar_does_not_start_it(cx: &mut TestAppContext) {
    let mut app = open(
        cx,
        &format!(
            "text\n\nhttps://example.com/a/long/address\n{}",
            numbered_lines(1000)
        ),
    );
    let link = app.editor.update_in(app.cx, |editor, window, cx| {
        use gpui::EntityInputHandler;
        editor
            .bounds_for_range(16..17, Default::default(), window, cx)
            .unwrap()
            .center()
    });
    app.middle_click(link);
    assert_eq!(app.axes(), None);
    let pane = app.cx.debug_bounds("note-area").unwrap();
    app.middle_click(point(pane.right() - px(6.), pane.center().y));
    assert_eq!(app.axes(), None);
    app.middle_click(link + point(px(500.), px(0.)));
    assert_eq!(app.axes(), Some(VERTICAL), "beside the link");
}

#[gpui::test]
fn it_scrolls_the_note_list_and_opens_nothing(cx: &mut TestAppContext) {
    let (_dir, mut app) = open_with_notes(cx, 100);
    let notes = common::notes(&app.root, app.cx);
    let events = EventLog::new(&notes, app.cx);
    let focused = app.cx.update(|window, cx| window.focused(cx));
    assert_eq!(
        focused,
        Some(
            app.editor
                .read_with(app.cx, |editor, cx| editor.focus_handle(cx))
        )
    );
    let anchor = common::center_of("note:N3", app.cx);

    app.middle_click(anchor);
    assert_eq!(app.axes(), Some(VERTICAL));
    app.move_to(below(anchor, 400.), None);
    app.frames(30);
    assert!(!is_rendered("note:N0", app.cx));
    app.frames(300);
    assert!(is_rendered("note:N99", app.cx), "at the end");

    app.move_to(below(anchor, -250.), None);
    app.frames(500);
    assert!(is_rendered("note:N3", app.cx));

    // The click that ends it opens nothing either.
    let position = common::center_of("note:N3", app.cx);
    app.cx.simulate_click(position, Modifiers::none());
    assert_eq!(app.axes(), None);
    assert_eq!(events.take(), []);
    assert_eq!(app.cx.update(|window, cx| window.focused(cx)), focused);
}

#[gpui::test]
fn it_ends_when_the_note_list_changes_or_goes(cx: &mut TestAppContext) {
    let (dir, mut app) = open_with_notes(cx, 100);
    let notes = common::notes(&app.root, app.cx);
    let anchor = app.list_center();

    app.middle_click(anchor);
    assert_eq!(app.axes(), Some(VERTICAL));
    notes.update(app.cx, |notes, cx| notes.set_query("N1", cx));
    app.cx.run_until_parked();
    assert_eq!(app.axes(), None);
    notes.update(app.cx, |notes, cx| notes.set_query("", cx));
    app.cx.run_until_parked();

    // Opening a note leaves the rows as they are.
    app.middle_click(anchor);
    let path = dir.path().join("N50.md");
    notes.update(app.cx, |notes, cx| notes.select(&path, cx));
    app.cx.run_until_parked();
    assert_eq!(
        notes.read_with(app.cx, |notes, _| notes.selection().clone()),
        Selection::Note(path)
    );
    assert_eq!(app.axes(), Some(VERTICAL));

    // Too narrow a window hides the list.
    app.cx.simulate_resize(size(px(600.), px(720.)));
    assert_eq!(app.axes(), None);
}

#[gpui::test]
fn a_note_list_that_fits_does_not_start_it(cx: &mut TestAppContext) {
    let (_dir, mut app) = open_with_notes(cx, 3);
    let position = common::center_of("note:N1", app.cx);
    app.middle_click(position);
    assert_eq!(app.axes(), None);
    let anchor = app.list_center();
    app.middle_click(anchor);
    assert_eq!(app.axes(), None);
}

#[gpui::test]
fn it_can_be_turned_off_in_the_view_menu_and_that_is_remembered(cx: &mut TestAppContext) {
    let notes_dir = tempfile::tempdir().unwrap();
    let data_dir = tempfile::tempdir().unwrap();
    for i in 0..100 {
        write_note(
            notes_dir.path(),
            &format!("N{i}"),
            &numbered_lines(200),
            days_ago(i + 60, 12),
        );
    }
    let storage = common::storage(notes_dir.path(), data_dir.path());
    let config_path = storage.config_path.clone().unwrap();
    let starts = |root: &Entity<AppWindow>, cx: &mut VisualTestContext| {
        cx.simulate_resize(size(px(1100.), px(720.)));
        ["note-area", "note-list"].map(|pane| {
            let position = common::center_of(pane, cx);
            cx.simulate_mouse_down(position, MouseButton::Middle, Modifiers::none());
            cx.simulate_mouse_up(position, MouseButton::Middle, Modifiers::none());
            let scroll = root.read_with(cx, |root, _| root.middle_scroll().clone());
            let started = scroll.read_with(cx, |scroll, _| scroll.axes().is_some());
            cx.simulate_keystrokes("escape");
            started
        })
    };

    let (root, cx) = common::open_with(storage.clone(), cx);
    assert_eq!(starts(&root, cx), [true, true]);
    common::click("menu:View", cx);
    common::click("menu-item:Middle-click scrolling", cx);
    assert_eq!(starts(&root, cx), [false, false]);
    common::close(cx);
    assert_eq!(Config::load(&config_path).middle_click_scroll, Some(false));

    let (root, cx) = common::open_with(storage, cx);
    assert_eq!(starts(&root, cx), [false, false]);
    common::click("menu:View", cx);
    common::click("menu-item:Middle-click scrolling", cx);
    assert_eq!(starts(&root, cx), [true, true]);
}

/// A frame costs what a wheel step over the same distance does: it shapes the lines that come into
/// view and no others (`tests/perf.rs` times it).
#[gpui::test]
fn a_frame_shapes_no_more_lines_than_the_wheel(cx: &mut TestAppContext) {
    let mut app = open(cx, &numbered_lines(100_000));
    let anchor = app.center();
    let shaped = |app: &mut App| {
        app.editor
            .read_with(app.cx, |editor, _| editor.shaped_line_count())
    };
    app.middle_click(anchor);
    app.move_to(below(anchor, 300.), None);
    let before = shaped(&mut app);
    app.frames(200);
    let by_frames = shaped(&mut app) - before;
    let lines = app.visible().start;
    assert!(lines > 100, "at line {lines}");
    assert!(
        by_frames <= lines as u64 + 10,
        "{by_frames} lines shaped to scroll {lines}"
    );
}
