//! End-to-end tests of folding sections under their headings (ADR 0194).
//!
//! The window is 1100 × 720; the text starts 42 px (2.8 em) right of the editor pane's left edge,
//! and fold chevrons are drawn in that room.

mod common;

use gpui::{
    Bounds, Entity, EntityInputHandler, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Point, TestAppContext, VisualTestContext, point, px, size,
};
use scratchpad::actions::editor::{FoldAll, SelectAll, UnfoldAll};
use scratchpad::editor_view::EditorView;

fn open_editor<'a>(
    cx: &'a mut TestAppContext,
    text: &str,
) -> (Entity<EditorView>, &'a mut VisualTestContext) {
    let (root, cx) = common::open_main_window(cx);
    cx.simulate_resize(size(px(1100.), px(720.)));
    let editor = common::editor(&root, cx);
    editor.update(cx, |editor, cx| editor.set_text(text, cx));
    cx.run_until_parked();
    (editor, cx)
}

/// `# A` with `body` lines under it, then `# B` with one.
fn note(body: usize) -> String {
    let lines: String = (0..body).map(|i| format!("a {i}\n")).collect();
    format!("# A\n{lines}# B\nb\n")
}

fn head(editor: &Entity<EditorView>, cx: &mut VisualTestContext) -> usize {
    editor.read_with(cx, |editor, _| editor.editor().selection().head.0)
}

fn hidden(editor: &Entity<EditorView>, line: usize, cx: &mut VisualTestContext) -> bool {
    cx.run_until_parked();
    editor.read_with(cx, |editor, _| editor.is_line_hidden(line))
}

fn folded(editor: &Entity<EditorView>, line: usize, cx: &mut VisualTestContext) -> bool {
    editor.read_with(cx, |editor, _| editor.is_folded(line))
}

/// The screen bounds of the caret at `offset`, which must be on screen.
fn caret(editor: &Entity<EditorView>, offset: usize, cx: &mut VisualTestContext) -> Bounds<Pixels> {
    editor.update_in(cx, |editor, window, cx| {
        editor
            .bounds_for_range(offset..offset, Bounds::default(), window, cx)
            .expect("on screen")
    })
}

fn hover(position: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_event(MouseMoveEvent {
        position,
        pressed_button: None,
        modifiers: Modifiers::none(),
    });
}

fn click(position: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_event(MouseDownEvent {
        position,
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        position,
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 1,
    });
}

fn pane(cx: &mut VisualTestContext) -> Bounds<Pixels> {
    cx.debug_bounds("editor-pane").unwrap()
}

#[gpui::test]
fn ctrl_shift_brackets_fold_the_section_around_the_cursor_and_unfold_it(cx: &mut TestAppContext) {
    let (editor, cx) = open_editor(cx, &note(3));
    // On `a 1`, in A's section.
    cx.simulate_keystrokes("down down");
    cx.simulate_keystrokes("ctrl-{");
    assert!(folded(&editor, 0, cx));
    assert!((1..4).all(|line| hidden(&editor, line, cx)));
    assert!(!hidden(&editor, 4, cx), "the next heading shows");
    assert_eq!(
        head(&editor, cx),
        3,
        "the cursor goes to the end of the heading"
    );

    // Down goes past the folded lines, Up back over them.
    cx.simulate_keystrokes("down");
    assert_eq!(head(&editor, cx), "# A\na 0\na 1\na 2\n# B".len());
    cx.simulate_keystrokes("up");
    assert_eq!(head(&editor, cx), 3);

    cx.simulate_keystrokes("ctrl-}");
    assert!(!folded(&editor, 0, cx));
    assert!(!hidden(&editor, 1, cx));
}

#[gpui::test]
fn left_and_right_step_over_a_folded_section(cx: &mut TestAppContext) {
    let (editor, cx) = open_editor(cx, &note(3));
    cx.simulate_keystrokes("ctrl-{ end");
    let b = "# A\na 0\na 1\na 2\n".len();
    cx.simulate_keystrokes("right");
    assert_eq!(head(&editor, cx), b, "to the start of the next line shown");
    cx.simulate_keystrokes("left");
    assert_eq!(head(&editor, cx), 3, "back to the end of the heading");
    cx.simulate_keystrokes("shift-right");
    assert_eq!(head(&editor, cx), b);
    assert!(
        folded(&editor, 0, cx),
        "selecting over a fold keeps it folded"
    );
}

#[gpui::test]
fn jumping_into_a_folded_section_unfolds_it(cx: &mut TestAppContext) {
    let (editor, cx) = open_editor(cx, &note(3));
    cx.simulate_keystrokes("ctrl-{");
    editor.update(cx, |editor, cx| editor.go_to_line(2, cx));
    assert!(!folded(&editor, 0, cx));
    assert!(!hidden(&editor, 2, cx));

    // Undo puts the cursor back in a folded section: it unfolds too.
    cx.simulate_input("x");
    cx.simulate_keystrokes("ctrl-{");
    assert!(folded(&editor, 0, cx));
    assert_eq!(head(&editor, cx), 3);
    cx.simulate_keystrokes("ctrl-z");
    assert!(!folded(&editor, 0, cx));
    assert!(!hidden(&editor, 2, cx));
}

#[gpui::test]
fn editing_the_folded_heading_keeps_the_fold_and_unheading_it_drops_it(cx: &mut TestAppContext) {
    let (editor, cx) = open_editor(cx, &note(3));
    cx.simulate_keystrokes("ctrl-{ end");
    cx.simulate_input("!");
    assert!(folded(&editor, 0, cx) && hidden(&editor, 1, cx));
    // A line typed above moves the fold down with its heading.
    cx.simulate_keystrokes("ctrl-home enter");
    assert!(folded(&editor, 1, cx) && hidden(&editor, 2, cx));
    // Deleting the `#` makes it no heading.
    cx.simulate_keystrokes("delete");
    assert!(!folded(&editor, 1, cx));
    assert!(!hidden(&editor, 2, cx));
}

#[gpui::test]
fn fold_all_folds_every_section_and_select_all_keeps_them_folded(cx: &mut TestAppContext) {
    let (editor, cx) = open_editor(cx, "# A\na\n## A1\na1\n# B\nb");
    cx.simulate_keystrokes("ctrl-end");
    cx.dispatch_action(FoldAll);
    assert!(folded(&editor, 0, cx) && folded(&editor, 2, cx) && folded(&editor, 4, cx));
    assert!((1..4).all(|line| hidden(&editor, line, cx)) && hidden(&editor, 5, cx));
    assert_eq!(head(&editor, cx), "# A\na\n## A1\na1\n# B".len());

    cx.dispatch_action(SelectAll);
    assert!(
        folded(&editor, 4, cx),
        "the cursor at the end does not unfold the last section"
    );

    // Unfolding the outer section shows the inner one still folded.
    cx.simulate_keystrokes("ctrl-home ctrl-}");
    assert!(!hidden(&editor, 2, cx) && hidden(&editor, 3, cx));
    cx.dispatch_action(UnfoldAll);
    assert!((0..6).all(|line| !hidden(&editor, line, cx)));
}

#[gpui::test]
fn the_chevron_shows_on_hover_and_folds_and_the_mark_unfolds(cx: &mut TestAppContext) {
    let (editor, cx) = open_editor(cx, &note(3));
    // Away from the heading, so its markers are hidden and the text starts at the column's edge.
    cx.simulate_keystrokes("ctrl-end");
    let heading = caret(&editor, 2, cx);
    let row_middle = heading.center().y;
    let chevron = point(pane(cx).left() + px(42. - 0.85 * 15.), row_middle);

    // Without hovering the heading there is no chevron to click: the click places the cursor.
    click(chevron, cx);
    assert!(!folded(&editor, 0, cx));
    cx.simulate_keystrokes("ctrl-end");
    hover(point(heading.left(), row_middle), cx);
    click(chevron, cx);
    assert!(folded(&editor, 0, cx));
    assert!(hidden(&editor, 1, cx));
    assert_eq!(
        head(&editor, cx),
        "# A\na 0\na 1\na 2\n# B\nb\n".len(),
        "the cursor stays"
    );

    // The mark after the folded heading's text unfolds it.
    let end = caret(&editor, 3, cx);
    click(point(end.right() + px(0.45 * 15. + 10.), row_middle), cx);
    assert!(!folded(&editor, 0, cx));
}

#[gpui::test]
fn a_huge_folded_section_is_never_laid_out(cx: &mut TestAppContext) {
    let (editor, cx) = open_editor(cx, &note(100_000));
    cx.simulate_keystrokes("ctrl-{");
    cx.run_until_parked();
    let shaped = editor.read_with(cx, |editor, _| editor.shaped_line_count());
    // Scroll to the end and back: only the lines shown are shaped.
    cx.simulate_keystrokes("ctrl-end");
    cx.simulate_keystrokes("ctrl-home");
    cx.run_until_parked();
    let after = editor.read_with(cx, |editor, _| editor.shaped_line_count());
    assert!(after - shaped < 20, "shaped {} more lines", after - shaped);
    assert_eq!(
        editor.read_with(cx, |editor, _| editor.visible_lines()),
        0..100_004,
        "the heading, the next one and its lines are all there is to show"
    );
}

#[gpui::test]
fn editing_a_note_with_every_section_folded_keeps_the_folds_right(cx: &mut TestAppContext) {
    // `# T`, then 2,000 sections `## S{i}`, each a line of text and a blank line: S{i} heads line 1 + 3i.
    let sections: String = (0..2_000)
        .map(|i| format!("## S{i}\nbody {i}\n\n"))
        .collect();
    let (editor, cx) = open_editor(cx, &format!("# T\n{sections}"));
    let heading = |i: usize| 1 + 3 * i;
    let replace =
        |editor: &Entity<EditorView>, at: usize, text: &str, cx: &mut VisualTestContext| {
            editor.update_in(cx, |editor, window, cx| {
                editor.replace_text_in_range(Some(at..at), text, window, cx)
            });
            cx.run_until_parked();
        };
    let line_start = |editor: &Entity<EditorView>, line: usize, cx: &mut VisualTestContext| {
        editor.read_with(cx, |editor, _| editor.editor().buffer().line_start(line).0)
    };
    cx.dispatch_action(FoldAll);
    // The cursor went to the end of the title, which hides the rest: open it to show the sections.
    cx.simulate_keystrokes("ctrl-}");
    assert!(!hidden(&editor, heading(1_000), cx));
    assert!(folded(&editor, heading(1_000), cx));
    assert!(hidden(&editor, heading(1_000) + 1, cx));

    // Typing in a folded heading keeps it, and every other fold, as it was.
    let end = line_start(&editor, heading(1_000) + 1, cx) - 1;
    replace(&editor, end, "!", cx);
    for i in [0, 999, 1_000, 1_001, 1_999] {
        assert!(folded(&editor, heading(i), cx), "S{i}");
        assert!(hidden(&editor, heading(i) + 1, cx), "S{i}'s body");
        assert!(
            !hidden(&editor, heading(i) + 2, cx),
            "the blank line after S{i}"
        );
    }

    // A fence opened before S1500 makes the headings below it code: their folds go. The cursor, after
    // the fence, is in S1499's section, which opens; folded again, it runs to the end of the note.
    let at = line_start(&editor, heading(1_500), cx);
    replace(&editor, at, "```\n", cx);
    assert!(!folded(&editor, heading(1_499), cx));
    assert!(!folded(&editor, heading(1_500) + 1, cx));
    assert!(!hidden(&editor, heading(1_999) + 1, cx));
    assert!(folded(&editor, heading(1_000), cx));
    assert!(hidden(&editor, heading(1_000) + 1, cx));
    cx.simulate_keystrokes("ctrl-{");
    assert!(folded(&editor, heading(1_499), cx));
    assert!(hidden(&editor, heading(1_999) + 2, cx));
    assert!(folded(&editor, heading(1_498), cx));
}
