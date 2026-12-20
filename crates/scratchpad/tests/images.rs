//! End-to-end tests of local images shown inline in live preview (ADR 0198).
//!
//! The test window has a display scale of 2: a bitmap 200 pixels wide is drawn 100 px wide. Its
//! text column is about 1,000 px wide at 1100 × 720. Images are real files in a temp folder, read
//! and decoded by the app's own loader.

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::{days_ago, write_note};
use gpui::{
    Bounds, Entity, EntityInputHandler, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent,
    Pixels, Point, ScrollDelta, ScrollEvent, ScrollSource, TestAppContext, TouchPhase,
    VisualTestContext, point, px, size,
};
use scratchpad::actions::editor::{FoldAll, ToggleSourceMode, UnfoldAll};
use scratchpad::editor_view::EditorView;

/// The test platform's body line height: 1.5 × 15 px.
const LINE_HEIGHT: f32 = 22.5;

/// Opens the app on `dir` as its notes folder, with `text` in the editor: a new note, whose images
/// are found in that folder.
fn open_editor<'a>(
    cx: &'a mut TestAppContext,
    dir: &Path,
    text: &str,
) -> (Entity<EditorView>, &'a mut VisualTestContext) {
    let (root, cx) = common::open_main_window_in(dir, cx);
    cx.simulate_resize(size(px(1100.), px(720.)));
    let editor = common::editor(&root, cx);
    editor.update(cx, |editor, cx| {
        editor.set_document_dir(Some(dir.to_owned()), cx);
        editor.set_text(text, cx);
    });
    settle(cx);
    (editor, cx)
}

/// Lets the images asked for load, and the frames after them draw.
fn settle(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
    }
    cx.run_until_parked();
}

/// The images drawn, in window coordinates, with their files.
fn painted(
    editor: &Entity<EditorView>,
    cx: &mut VisualTestContext,
) -> Vec<(Bounds<Pixels>, PathBuf)> {
    settle(cx);
    editor.read_with(cx, |editor, _| editor.painted_images().to_vec())
}

fn sizes(editor: &Entity<EditorView>, cx: &mut VisualTestContext) -> Vec<(f32, f32)> {
    painted(editor, cx)
        .iter()
        .map(|(bounds, _)| (bounds.size.width.into(), bounds.size.height.into()))
        .collect()
}

/// The screen bounds of the caret at `offset`, which must be on screen.
fn caret(editor: &Entity<EditorView>, offset: usize, cx: &mut VisualTestContext) -> Bounds<Pixels> {
    editor.update_in(cx, |editor, window, cx| {
        editor
            .bounds_for_range(offset..offset, Bounds::default(), window, cx)
            .expect("on screen")
    })
}

fn head(editor: &Entity<EditorView>, cx: &mut VisualTestContext) -> usize {
    editor.read_with(cx, |editor, _| editor.editor().selection().head.0)
}

fn click(position: Point<Pixels>, modifiers: Modifiers, cx: &mut VisualTestContext) {
    cx.simulate_event(MouseDownEvent {
        position,
        modifiers,
        button: MouseButton::Left,
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        position,
        modifiers,
        button: MouseButton::Left,
        click_count: 1,
    });
}

/// A PNG of `width` × `height` pixels (RGBA, a gradient), written without compression.
fn png(width: u32, height: u32) -> Vec<u8> {
    let mut raw = Vec::new();
    for y in 0..height {
        raw.push(0); // No filter.
        for x in 0..width {
            raw.extend([(x * 255 / width) as u8, (y * 255 / height) as u8, 128, 255]);
        }
    }
    let mut zlib = vec![0x78, 0x01];
    let blocks = raw.chunks(65_535).count();
    for (i, block) in raw.chunks(65_535).enumerate() {
        zlib.push(u8::from(i + 1 == blocks));
        let len = block.len() as u16;
        zlib.extend(len.to_le_bytes());
        zlib.extend((!len).to_le_bytes());
        zlib.extend(block);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in &raw {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    zlib.extend(((b << 16) | a).to_be_bytes());

    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut header = Vec::new();
    header.extend(width.to_be_bytes());
    header.extend(height.to_be_bytes());
    header.extend([8, 6, 0, 0, 0]); // 8-bit RGBA.
    for (kind, data) in [(b"IHDR", header), (b"IDAT", zlib), (b"IEND", Vec::new())] {
        png.extend((data.len() as u32).to_be_bytes());
        let start = png.len();
        png.extend(kind);
        png.extend(&data);
        let mut crc = !0u32;
        for &byte in &png[start..] {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        png.extend((!crc).to_be_bytes());
    }
    png
}

fn write_png(dir: &Path, name: &str, width: u32, height: u32) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, png(width, height)).unwrap();
    path
}

#[gpui::test]
fn a_local_image_takes_the_place_of_its_line_until_the_cursor_is_on_it(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let pic = write_png(dir.path(), "pic.png", 200, 100);
    let text = "first\n![pic](pic.png)\nlast";
    let (editor, cx) = open_editor(cx, dir.path(), text);

    // Its 200 × 100 pixels at a display scale of 2.
    let images = painted(&editor, cx);
    assert_eq!(images.len(), 1);
    let (image, path) = &images[0];
    assert_eq!(path, &pic);
    assert_eq!(image.size, size(px(100.), px(50.)));
    // In place of the line: from the top of its row, the next line below it.
    let first = caret(&editor, 0, cx);
    let last = caret(&editor, text.len(), cx);
    assert!(image.top() > first.bottom());
    assert!(image.top() - first.top() < px(LINE_HEIGHT + 6.));
    assert!(last.top() > image.bottom(), "the next line is below it");
    assert!(last.top() - image.bottom() < px(LINE_HEIGHT));

    // On its line, the source shows on a row of its own and the image under it.
    cx.simulate_keystrokes("down");
    let source_end = 6 + "![pic](pic.png)".len();
    assert_eq!(head(&editor, cx), 6, "the cursor lands on the line");
    let (moved, _) = painted(&editor, cx)[0].clone();
    assert_eq!(moved.size, image.size);
    assert!(
        moved.top() >= image.top() + px(LINE_HEIGHT),
        "the image moves down a row"
    );
    let end = caret(&editor, source_end, cx);
    assert!(
        end.left() - caret(&editor, 6, cx).left() > px(100.),
        "the source is shown"
    );
    assert!(end.bottom() <= moved.top());
}

#[gpui::test]
fn images_are_found_by_relative_absolute_and_file_url_paths(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let pics = dir.path().join("pics");
    fs::create_dir(&pics).unwrap();
    let relative = write_png(&pics, "a.png", 20, 20);
    let spaced = write_png(dir.path(), "my pic.png", 40, 20);
    let absolute = write_png(dir.path(), "abs.png", 60, 20);
    let url = write_png(dir.path(), "url pic.png", 80, 20);
    let url_text = format!(
        "file:///{}",
        url.to_string_lossy().replace('\\', "/").replace(' ', "%20")
    );
    // With forward slashes: in Markdown a backslash before punctuation escapes it, and the temp
    // folder's name starts with a dot.
    let text = format!(
        "# Pictures\n![a](pics/a.png)\n![b](my%20pic.png)\n![c](<my pic.png>)\n![d]({})\n![e]({url_text})\n",
        absolute.to_string_lossy().replace('\\', "/")
    );
    let (editor, cx) = open_editor(cx, dir.path(), &text);

    let images = painted(&editor, cx);
    let found: Vec<(&Path, f32)> = images
        .iter()
        .map(|(bounds, path)| (path.as_path(), bounds.size.width.into()))
        .collect();
    assert_eq!(
        found,
        [
            (relative.as_path(), 10.),
            (spaced.as_path(), 20.),
            (spaced.as_path(), 20.),
            (absolute.as_path(), 30.),
            (url.as_path(), 40.),
        ]
    );
    // One under another, without overlapping.
    assert!(
        images
            .windows(2)
            .all(|pair| pair[0].0.bottom() < pair[1].0.top())
    );
}

#[gpui::test]
fn missing_and_remote_images_stay_links(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("notes.txt"), "not an image").unwrap();
    fs::write(dir.path().join("broken.png"), "not a png either").unwrap();
    let text = "top\n![gone](missing.png)\n![web](https://example.com/a.png)\n![data](data:image/png;base64,iVBORw0KGgo=)\n![text](notes.txt)\n![broken](broken.png)\nend";
    let (editor, cx) = open_editor(cx, dir.path(), text);

    assert!(painted(&editor, cx).is_empty());
    // Every line one row high, as text.
    let top = caret(&editor, 0, cx).top();
    let end = caret(&editor, text.len(), cx).top();
    assert_eq!(end - top, px(6. * LINE_HEIGHT));
    // Nothing remote was asked for.
    assert_eq!(cx.opened_url(), None);
}

#[gpui::test]
fn source_mode_and_plain_text_show_no_images(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    write_png(dir.path(), "pic.png", 200, 100);
    let (editor, cx) = open_editor(cx, dir.path(), "![pic](pic.png)\nnext");
    assert_eq!(painted(&editor, cx).len(), 1);

    cx.dispatch_action(ToggleSourceMode);
    assert!(
        painted(&editor, cx).is_empty(),
        "source mode shows the text"
    );
    cx.dispatch_action(ToggleSourceMode);
    assert_eq!(painted(&editor, cx).len(), 1);

    editor.update(cx, |editor, cx| editor.set_markdown(false, cx));
    assert!(painted(&editor, cx).is_empty(), "plain text shows the text");
}

#[gpui::test]
fn up_and_down_step_over_an_image(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    write_png(dir.path(), "tall.png", 200, 400);
    let text = "above\n![tall](tall.png)\nbelow";
    let (editor, cx) = open_editor(cx, dir.path(), text);
    assert_eq!(sizes(&editor, cx), [(100., 200.)]);

    let line = |offset: usize| text[..offset].matches('\n').count();
    cx.simulate_keystrokes("down");
    assert_eq!(line(head(&editor, cx)), 1, "onto the image's line");
    cx.simulate_keystrokes("down");
    assert_eq!(line(head(&editor, cx)), 2, "past the image in one step");
    cx.simulate_keystrokes("up");
    assert_eq!(line(head(&editor, cx)), 1);
    cx.simulate_keystrokes("up");
    assert_eq!(line(head(&editor, cx)), 0);

    // A click on the image puts the cursor on its line, which shows its source.
    let (image, _) = painted(&editor, cx)[0].clone();
    click(image.center(), Modifiers::none(), cx);
    assert_eq!(line(head(&editor, cx)), 1);
    assert_eq!(cx.opened_path(), None);
}

#[gpui::test]
fn a_folded_section_hides_its_images(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    write_png(dir.path(), "pic.png", 200, 100);
    let text = "# A\n![pic](pic.png)\ntext\n# B\nb";
    let (editor, cx) = open_editor(cx, dir.path(), text);
    assert_eq!(painted(&editor, cx).len(), 1);
    let b = text.find("# B").unwrap();
    let unfolded = caret(&editor, b, cx).top();

    cx.dispatch_action(FoldAll);
    assert!(painted(&editor, cx).is_empty());
    let folded = caret(&editor, b, cx).top();
    // The image's line (the image with 4 px above and below it) and the text line.
    let hidden = f32::from(unfolded - folded);
    assert!(
        (hidden - (4. + 50. + 4. + LINE_HEIGHT)).abs() < 0.01,
        "{hidden}"
    );

    cx.dispatch_action(UnfoldAll);
    assert_eq!(painted(&editor, cx).len(), 1);
    assert_eq!(caret(&editor, b, cx).top(), unfolded);
}

#[gpui::test]
fn images_fit_the_text_column_and_follow_the_zoom(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    write_png(dir.path(), "wide.png", 4000, 200);
    write_png(dir.path(), "tall.png", 100, 4000);
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="60"><rect width="120" height="60" fill="teal"/></svg>"#;
    fs::write(dir.path().join("logo.svg"), svg).unwrap();
    let (editor, cx) = open_editor(
        cx,
        dir.path(),
        "![s](logo.svg)\n![w](wide.png)\n![t](tall.png)\nend",
    );

    let shown = sizes(&editor, cx);
    // An SVG at its own size, rendered for the display's scale.
    assert_eq!(shown[0], (120., 60.));
    let column = shown[1].0;
    assert!(
        (700. ..1100.).contains(&column),
        "the column's width: {column}"
    );
    assert_eq!(
        shown[1].1,
        (column * 100. / 2000.).round(),
        "aspect ratio kept"
    );
    // 40 em high at most.
    assert_eq!(shown[2], (15., 600.));

    // Smaller with the text; never larger than its own size.
    editor.update(cx, |editor, cx| editor.set_zoom_percent(50, cx));
    assert_eq!(sizes(&editor, cx)[0], (60., 30.));
    editor.update(cx, |editor, cx| editor.set_zoom_percent(200, cx));
    assert_eq!(sizes(&editor, cx)[0], (120., 60.));
}

#[gpui::test]
fn ctrl_click_opens_a_local_image_in_its_viewer(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let pic = write_png(dir.path(), "pic.png", 200, 100);
    fs::write(dir.path().join("tool.exe"), "MZ").unwrap();
    let text = "![pic](pic.png)\n[tool](tool.exe) [pic](pic.png) [gone](gone.png)\nend";
    let (editor, cx) = open_editor(cx, dir.path(), text);
    cx.simulate_keystrokes("ctrl-end");
    let secondary = cx.update(|_, cx| Modifiers::secondary_key(cx));

    // A plain click edits.
    let (image, _) = painted(&editor, cx)[0].clone();
    let end = head(&editor, cx);
    click(image.center(), Modifiers::none(), cx);
    assert_eq!(cx.opened_path(), None);
    cx.simulate_keystrokes("ctrl-end");
    assert_eq!(head(&editor, cx), end);

    let (image, _) = painted(&editor, cx)[0].clone();
    click(image.center(), secondary, cx);
    assert_eq!(cx.opened_path(), Some(pic.clone()));
    assert_eq!(head(&editor, cx), end, "opening it leaves the cursor");

    // A link to a program never opens; a link to an image file does, a missing one does not.
    // Displayed "tool pic gone", 9 px per char.
    let second_line = caret(&editor, text.find('\n').unwrap() + 1, cx);
    let at = |column: f32| {
        point(
            second_line.left() + px(column * 9. + 4.),
            second_line.center().y,
        )
    };
    test_opened(cx, at(1.), secondary, None);
    test_opened(cx, at(6.), secondary, Some(pic.clone()));
    test_opened(cx, at(10.), secondary, None);
    assert_eq!(cx.opened_url(), None);
}

/// Ctrl+clicks at `position` and checks what was opened, then forgets it.
fn test_opened(
    cx: &mut VisualTestContext,
    position: Point<Pixels>,
    modifiers: Modifiers,
    expected: Option<PathBuf>,
) {
    let before = cx.opened_path();
    click(position, modifiers, cx);
    let after = cx.opened_path();
    match expected {
        Some(path) => assert_eq!(after, Some(path)),
        None => assert_eq!(after, before, "nothing more opened"),
    }
}

#[gpui::test]
fn a_changed_image_is_loaded_again_when_the_window_is_activated(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let pic = write_png(dir.path(), "pic.png", 200, 100);
    let (editor, cx) = open_editor(cx, dir.path(), "![pic](pic.png)\n![later](later.png)\nend");
    assert_eq!(sizes(&editor, cx), [(100., 50.)]);

    fs::write(&pic, png(100, 100)).unwrap();
    write_png(dir.path(), "later.png", 40, 40);
    editor.update(cx, |editor, cx| editor.check_images(cx));
    assert_eq!(sizes(&editor, cx), [(50., 50.), (20., 20.)]);
}

#[gpui::test]
fn a_note_shows_the_images_in_its_folder(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let pic = write_png(dir.path(), "pic.png", 200, 100);
    write_note(
        dir.path(),
        "Trip",
        "# Trip\n![pic](pic.png)\nend",
        days_ago(0, 9),
    );
    let (root, cx) = common::open_main_window_in(dir.path(), cx);
    cx.simulate_resize(size(px(1100.), px(720.)));
    let editor = common::editor(&root, cx);
    assert_eq!(
        editor.read_with(cx, |editor, _| editor.document_dir().map(Path::to_owned)),
        Some(dir.path().to_owned())
    );
    let images = painted(&editor, cx);
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].1, pic);
}

#[gpui::test]
fn typing_on_a_line_with_an_image_keeps_the_image(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    write_png(dir.path(), "pic.png", 200, 100);
    let (editor, cx) = open_editor(cx, dir.path(), "intro\n![pic](pic.png) caption");
    // Text beside it: the image goes under the line's text.
    let (image, _) = painted(&editor, cx)[0].clone();
    let line = caret(&editor, 6, cx);
    assert!(image.top() >= line.bottom());
    let decoded = editor.read_with(cx, |editor, _| editor.decoded_image_bytes());
    assert_eq!(decoded, 200 * 100 * 4);

    cx.simulate_keystrokes("ctrl-end");
    cx.simulate_input(" more");
    let images = painted(&editor, cx);
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].0.size, image.size);
    // Decoded once.
    assert_eq!(
        editor.read_with(cx, |editor, _| editor.decoded_image_bytes()),
        decoded
    );
    // Removing the image's text removes the image.
    cx.simulate_keystrokes("home shift-end delete");
    assert!(painted(&editor, cx).is_empty());
}

#[gpui::test]
fn an_image_at_the_top_that_loads_late_grows_out_of_view(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let lines =
        |from: usize| -> String { (from..from + 40).map(|i| format!("line {i}\n")).collect() };
    let text = format!("{}![pic](pic.png)\n{}", lines(0), lines(41));
    let (editor, cx) = open_editor(cx, dir.path(), &text);
    // The image's line at the top of the view, 10 px of it scrolled out above.
    let pane = cx.debug_bounds("editor-pane").unwrap();
    cx.simulate_event(ScrollEvent {
        position: pane.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(-(32. + 40. * LINE_HEIGHT + 10.)))),
        modifiers: Modifiers::none(),
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    });
    settle(cx);
    assert_eq!(
        editor.read_with(cx, |editor, _| editor.visible_lines().start),
        40
    );
    let below = text.find("line 41").unwrap();
    let before = caret(&editor, below, cx).top();

    // The file appears, and is found when the window is next activated.
    write_png(dir.path(), "pic.png", 200, 400);
    editor.update(cx, |editor, cx| editor.check_images(cx));
    assert_eq!(sizes(&editor, cx), [(100., 200.)]);
    assert_eq!(
        caret(&editor, below, cx).top(),
        before,
        "the text below stays put"
    );
}

#[gpui::test]
fn images_line_up_with_the_text_of_quotes_and_list_items(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    write_png(dir.path(), "pic.png", 40, 40);
    let text = "![a](pic.png)\n\n> ![b](pic.png)\n\n- ![c](pic.png)\n- item ![d](pic.png)\n\nend";
    let (editor, cx) = open_editor(cx, dir.path(), text);
    let images = painted(&editor, cx);
    assert_eq!(images.len(), 4);
    let left = |i: usize| images[i].0.left();
    let column = caret(&editor, 0, cx).left();
    assert_eq!(left(0), column);
    assert!(left(1) > left(0) + px(10.), "after the quote's bar");
    assert!(left(2) > left(0) + px(10.), "after the bullet");
    // Under the item's text, where its wrapped rows start.
    let item = text.find("item").unwrap();
    assert_eq!(left(3), caret(&editor, item, cx).left());
    assert!(images[3].0.top() >= caret(&editor, item, cx).bottom());
}

/// Screen readers find each picture shown, named by its alt text or else its file (ADR 0196).
#[gpui::test]
fn screen_readers_read_an_image_by_its_alt_text(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    write_png(dir.path(), "pic.png", 200, 100);
    write_png(dir.path(), "chart.png", 40, 20);
    let text = "first\n![A red barn](pic.png)\n![](chart.png)\nlast";
    let (editor, cx) = open_editor(cx, dir.path(), text);
    common::connect_screen_reader(cx);
    settle(cx);
    assert_eq!(painted(&editor, cx).len(), 2);
    let tree = common::a11y_tree(cx);
    let note = tree.find("MultilineTextInput", "Note");
    let images: Vec<_> = note
        .descendants("Image")
        .iter()
        .map(|image| image.label().unwrap())
        .collect();
    assert_eq!(images, ["A red barn", "chart.png"]);
    // The text is still the note's, sources and all.
    assert_eq!(note.text(), text);
}
