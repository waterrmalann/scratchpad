mod common;

use common::{EventLog, click, days_ago, is_rendered, write_note};
use gpui::{
    Bounds, Modifiers, MouseButton, Pixels, ScrollDelta, ScrollEvent, ScrollSource, TestAppContext,
    TouchPhase, VisualTestContext, point, px, size,
};
use scratchpad::notes::{NotesEvent, Selection};

/// Asserts the elements tagged with these selectors are rendered top to bottom in this order.
fn assert_rendered_in_order(selectors: &[&str], cx: &mut VisualTestContext) {
    let tops: Vec<_> = selectors
        .iter()
        .map(|selector| common::center_of(selector, cx).y)
        .collect();
    for (pair, top) in selectors.windows(2).zip(tops.windows(2)) {
        assert!(top[0] < top[1], "{} is not above {}", pair[0], pair[1]);
    }
}

#[gpui::test]
fn window_renders_before_the_notes_are_listed(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    write_note(dir.path(), "Ideas", "", days_ago(0, 9));
    let data = tempfile::tempdir().unwrap();
    let storage = common::storage(dir.path(), data.path());
    cx.update(scratchpad::init);
    let opening = cx.update(|cx| scratchpad::open_main_window(storage, Default::default(), cx));
    let window = cx.foreground_executor().block_test(opening).unwrap();
    let root = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    let notes = common::notes(&root, cx);

    assert!(cx.debug_bounds("sidebar").is_some(), "first frame drawn");
    assert!(!notes.read_with(cx, |notes, _| notes.is_loaded()));

    cx.run_until_parked();
    let titles = notes.read_with(cx, |notes, _| {
        notes
            .notes()
            .iter()
            .map(|n| n.title.clone())
            .collect::<Vec<_>>()
    });
    assert_eq!(titles, ["Ideas"]);
    common::center_of("note:Ideas", cx);
}

#[gpui::test]
fn notes_are_grouped_by_date_and_newest_first(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let notes = [
        ("Old", days_ago(100, 12)),
        ("Todo", days_ago(0, 9)),
        ("Plan", days_ago(20, 12)),
        ("Random", days_ago(3, 12)),
        ("Meeting", days_ago(0, 10)),
        ("Ideas", days_ago(1, 12)),
    ];
    for (title, modified) in notes {
        write_note(dir.path(), title, "", modified);
    }
    let (_root, cx) = common::open_main_window_in(dir.path(), cx);

    assert_rendered_in_order(
        &[
            "group:Today",
            "note:Meeting",
            "note:Todo",
            "group:Yesterday",
            "note:Ideas",
            "group:Previous 7 Days",
            "note:Random",
            "group:Previous 30 Days",
            "note:Plan",
            "group:Older",
            "note:Old",
        ],
        cx,
    );
}

#[gpui::test]
fn clicking_a_note_opens_it_once(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    write_note(dir.path(), "Meeting", "", days_ago(0, 10));
    let ideas = write_note(dir.path(), "Ideas", "", days_ago(1, 10));
    let (root, cx) = common::open_main_window_in(dir.path(), cx);
    let notes = common::notes(&root, cx);
    let events = EventLog::new(&notes, cx);

    click("note:Ideas", cx);
    assert_eq!(events.take(), [NotesEvent::OpenNote(ideas.clone())]);
    assert_eq!(
        notes.read_with(cx, |notes, _| notes.selection().clone()),
        Selection::Note(ideas)
    );

    // Clicking the open note again must not reload it (and lose the editor's state).
    click("note:Ideas", cx);
    assert_eq!(events.take(), []);
}

#[gpui::test]
fn new_note_is_kept_in_memory_until_it_is_saved(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    write_note(dir.path(), "Meeting", "", days_ago(0, 10));
    let (root, cx) = common::open_main_window_in(dir.path(), cx);
    let notes = common::notes(&root, cx);
    let events = EventLog::new(&notes, cx);

    cx.simulate_keystrokes("ctrl-n");
    let draft = events.take_draft();
    assert_eq!(
        notes.read_with(cx, |notes, _| notes.selection().clone()),
        Selection::Draft(draft)
    );
    assert_rendered_in_order(&["group:Today", "note:draft", "note:Meeting"], cx);
    assert_eq!(common::titles_on_disk(dir.path()), ["Meeting"]);

    // The editor integration saves the draft once it has content.
    let saved = notes
        .update(cx, |notes, cx| {
            notes.save_draft(draft, Some("Webhook ideas"), cx)
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(saved.path, dir.path().join("Webhook ideas.md"));
    assert_eq!(
        common::titles_on_disk(dir.path()),
        ["Meeting", "Webhook ideas"]
    );
    assert_eq!(
        notes.read_with(cx, |notes, _| notes.selection().clone()),
        Selection::Note(saved.path)
    );
    assert_eq!(events.take(), [], "the saved draft is already open");
    assert_rendered_in_order(&["note:Webhook ideas", "note:Meeting"], cx);
}

#[gpui::test]
fn leaving_an_empty_new_note_discards_it(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let meeting = write_note(dir.path(), "Meeting", "", days_ago(0, 10));
    let (root, cx) = common::open_main_window_in(dir.path(), cx);
    let notes = common::notes(&root, cx);
    let events = EventLog::new(&notes, cx);

    click("new-note-button", cx);
    events.take_draft();
    click("note:Meeting", cx);

    assert_eq!(events.take(), [NotesEvent::OpenNote(meeting)]);
    assert!(!notes.read_with(cx, |notes, _| notes.has_draft()));
    assert_eq!(common::titles_on_disk(dir.path()), ["Meeting"]);
}

#[gpui::test]
fn saving_a_draft_the_user_has_left_keeps_the_newer_draft_open(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (root, cx) = common::open_main_window_in(dir.path(), cx);
    let notes = common::notes(&root, cx);
    let events = EventLog::new(&notes, cx);

    cx.simulate_keystrokes("ctrl-n");
    let first = events.take_draft();
    // Ctrl+N again before the first draft's text was saved...
    cx.simulate_keystrokes("ctrl-n");
    let second = events.take_draft();
    // ...so the editor saves the first draft while switching to the second.
    let saved = notes
        .update(cx, |notes, cx| notes.save_draft(first, Some("First"), cx))
        .unwrap();
    cx.run_until_parked();

    assert_eq!(
        notes.read_with(cx, |notes, _| notes.selection().clone()),
        Selection::Draft(second)
    );
    assert_eq!(common::titles_on_disk(dir.path()), ["First"]);
    assert_rendered_in_order(&["note:draft", "note:First"], cx);
    assert_eq!(saved.path, dir.path().join("First.md"));
}

/// The quads in the last frame, in window coordinates.
fn painted_bounds(cx: &mut VisualTestContext) -> Vec<Bounds<Pixels>> {
    cx.update(|window, _| {
        let scale = window.scale_factor();
        let unscaled = |length: gpui::ScaledPixels| px(length.as_f32() / scale);
        window
            .painted_quads()
            .iter()
            .map(|quad| {
                let (origin, extent) = (quad.bounds.origin, quad.bounds.size);
                Bounds::new(
                    point(unscaled(origin.x), unscaled(origin.y)),
                    size(unscaled(extent.width), unscaled(extent.height)),
                )
            })
            .collect()
    })
}

/// Whether the row has a background in the last frame: it is selected or hovered.
fn is_highlighted(selector: &'static str, cx: &mut VisualTestContext) -> bool {
    let row = cx.debug_bounds(selector).unwrap();
    painted_bounds(cx).iter().any(|quad| {
        quad.size.width > row.size.width * 0.8
            && quad.size.height > row.size.height * 0.8
            && quad.size.height <= row.size.height
            && row.contains(&quad.center())
    })
}

/// The thumb of the list's scrollbar in the last frame.
fn scrollbar_thumb(cx: &mut VisualTestContext) -> Option<Bounds<Pixels>> {
    let list = cx.debug_bounds("note-list").unwrap();
    painted_bounds(cx)
        .into_iter()
        .find(|quad| quad.size.width == px(6.) && list.contains(&quad.center()))
}

fn move_mouse(to: gpui::Point<Pixels>, pressed: Option<MouseButton>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_move(to, pressed, Modifiers::none());
}

/// Notes "N0" (the newest) to "N<count - 1>".
fn write_notes(dir: &std::path::Path, count: u64) {
    let newest = days_ago(0, 0);
    for ix in 0..count {
        let modified = newest - std::time::Duration::from_secs(ix);
        write_note(dir, &format!("N{ix}"), "", modified);
    }
}

#[gpui::test]
fn the_hover_highlight_follows_the_pointer_from_note_to_note(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    write_notes(dir.path(), 4);
    let (_root, cx) = common::open_main_window_in(dir.path(), cx);
    click("note:N0", cx);

    let others = ["note:N1", "note:N2", "note:N3"];
    for hovered in others.into_iter().chain(["note:N1"]) {
        // No time passes, so nothing else (the caret's blink) repaints the window.
        let position = common::center_of(hovered, cx);
        move_mouse(position, None, cx);
        for row in others {
            assert_eq!(
                is_highlighted(row, cx),
                row == hovered,
                "{row} at {hovered}"
            );
        }
    }
}

#[gpui::test]
fn the_list_has_a_scrollbar_only_while_it_does_not_fit(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    write_notes(dir.path(), 8);
    let (_root, cx) = common::open_main_window_in(dir.path(), cx);
    let mut resize = |height: f32| {
        cx.simulate_resize(size(px(1000.), px(height)));
        cx.run_until_parked();
        scrollbar_thumb(cx)
    };
    assert_eq!(resize(900.), None);
    let shorter = resize(400.).expect("a scrollbar");
    let shortest = resize(300.).expect("a scrollbar");
    assert!(shortest.size.height < shorter.size.height);
    assert_eq!(resize(900.), None);
}

#[gpui::test]
fn the_scrollbar_follows_the_wheel(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    write_notes(dir.path(), 100);
    let (_root, cx) = common::open_main_window_in(dir.path(), cx);
    let list = cx.debug_bounds("note-list").unwrap();
    assert_eq!(scrollbar_thumb(cx).unwrap().top(), list.top());

    let wheel = |delta: f32, cx: &mut VisualTestContext| {
        cx.simulate_event(ScrollEvent {
            position: list.center(),
            delta: ScrollDelta::Pixels(point(px(0.), px(delta))),
            modifiers: Modifiers::none(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        });
        scrollbar_thumb(cx).unwrap()
    };
    let scrolled = wheel(-1_000., cx);
    assert!(scrolled.top() > list.top());
    let end = wheel(-1_000_000., cx);
    assert!((end.bottom() - list.bottom()).abs() < px(1.), "{end:?}");
    assert!(is_rendered("note:N99", cx));
}

#[gpui::test]
fn dragging_the_scrollbar_scrolls_the_list_and_nothing_else(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    write_notes(dir.path(), 100);
    let (root, cx) = common::open_main_window_in(dir.path(), cx);
    let notes = common::notes(&root, cx);
    click("note:N0", cx);
    let events = EventLog::new(&notes, cx);
    let focused = cx.update(|window, cx| window.focused(cx));
    let list = cx.debug_bounds("note-list").unwrap();
    let grabbed = scrollbar_thumb(cx).unwrap().center();

    // Grabbing the thumb does not move it.
    cx.simulate_mouse_down(grabbed, MouseButton::Left, Modifiers::none());
    assert_eq!(scrollbar_thumb(cx).unwrap().center(), grabbed);

    // The drag goes on away from the track, without lighting up the notes it passes over.
    let end = point(list.center().x, list.bottom());
    move_mouse(end, Some(MouseButton::Left), cx);
    assert!(is_rendered("note:N99", cx));
    assert!(!is_rendered("note:N0", cx));
    assert!(!is_highlighted("note:N99", cx));
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());

    // Released, the pointer no longer scrolls.
    move_mouse(list.center(), None, cx);
    assert!(is_rendered("note:N99", cx));

    // A press on the track goes there.
    let top = point(grabbed.x, list.top() + px(1.));
    cx.simulate_mouse_down(top, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(top, MouseButton::Left, Modifiers::none());
    assert!(is_rendered("note:N0", cx));

    assert_eq!(events.take(), [], "no note was opened");
    assert_eq!(cx.update(|window, cx| window.focused(cx)), focused);
}

#[gpui::test]
fn a_scrollbar_drag_released_outside_the_window_ends(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    write_notes(dir.path(), 100);
    let (_root, cx) = common::open_main_window_in(dir.path(), cx);
    let list = cx.debug_bounds("note-list").unwrap();
    let grabbed = scrollbar_thumb(cx).unwrap().center();
    cx.simulate_mouse_down(grabbed, MouseButton::Left, Modifiers::none());

    // The button is up when the pointer comes back.
    move_mouse(point(grabbed.x, list.bottom()), None, cx);
    assert!(is_rendered("note:N0", cx));
}
