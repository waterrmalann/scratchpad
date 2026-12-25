//! A coarse performance guard for scrolling (PLAN §55, ADR 0114): it fails when a frame gets many
//! times slower than measured (docs/performance.md). The test platform shapes text without a font
//! and paints nothing, so the time is the app's own share of a frame, not GPUI's or the driver's.
//!
//! Timings mean nothing in debug builds, so it runs with `--release` only:
//! `cargo test --release -p scratchpad --test perf`.

mod common;

use std::time::{Duration, Instant};

use gpui::{
    Modifiers, MouseButton, MouseMoveEvent, ScrollDelta, ScrollEvent, ScrollSource, TestAppContext,
    TouchPhase, VisualTestContext, point, px, size,
};

/// Input to paint has 16 ms (PLAN §37), for a wheel step and for a frame of autoscrolling.
const BUDGET: Duration = Duration::from_millis(16);
const FRAMES: usize = 200;

/// Markdown of about `size` bytes: headings, lists with emphasis and links, prose, code blocks.
fn markdown(size: usize) -> String {
    let blocks = [
        "## Section heading\n\n",
        "- a list item with **bold** text and a [link](https://example.com)\n",
        "Plain prose that goes on for a while, much like a real note would, with café in it.\n",
        "\n",
        "```rust\nfn main() { println!(\"hello\"); }\n```\n",
    ];
    let mut text = String::with_capacity(size + 128);
    for block in blocks.iter().cycle() {
        if text.len() >= size {
            break;
        }
        text.push_str(block);
    }
    text
}

/// The median time of [`FRAMES`] calls of `frame`.
fn median(cx: &mut VisualTestContext, mut frame: impl FnMut(&mut VisualTestContext)) -> Duration {
    let mut times: Vec<Duration> = (0..FRAMES)
        .map(|_| {
            let start = Instant::now();
            frame(cx);
            start.elapsed()
        })
        .collect();
    times.sort();
    times[FRAMES / 2]
}

#[gpui::test]
#[cfg_attr(debug_assertions, ignore = "timing limits are for release builds")]
fn a_frame_of_middle_button_scrolling_in_a_10mb_note(cx: &mut TestAppContext) {
    let (root, cx) = common::open_main_window(cx);
    cx.simulate_resize(size(px(1100.), px(720.)));
    let editor = common::editor(&root, cx);
    editor.update(cx, |editor, cx| {
        editor.set_text(&markdown(10 * 1024 * 1024), cx)
    });
    cx.run_until_parked();
    // Over the note. (GPUI does not record where elements are in release builds.)
    let anchor = point(px(680.), px(200.));
    let top_line =
        |cx: &mut VisualTestContext| editor.read_with(cx, |editor, _| editor.visible_lines().start);

    let wheel = median(cx, |cx| {
        cx.simulate_event(ScrollEvent {
            position: anchor,
            delta: ScrollDelta::Pixels(point(px(0.), px(-120.))),
            modifiers: Modifiers::none(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        });
        cx.run_until_parked();
    });

    let from = top_line(cx);
    cx.simulate_mouse_down(anchor, MouseButton::Middle, Modifiers::none());
    cx.simulate_mouse_up(anchor, MouseButton::Middle, Modifiers::none());
    // About 120 px a frame.
    cx.simulate_event(MouseMoveEvent {
        position: anchor + point(px(0.), px(500.)),
        pressed_button: None,
        modifiers: Modifiers::none(),
    });
    let autoscroll = median(cx, |cx| {
        cx.executor().advance_clock(Duration::from_millis(16));
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
    });
    assert!(top_line(cx) > from + FRAMES, "it scrolled");

    // Shown with `--nocapture`, so the numbers are visible long before they reach the limit.
    eprintln!("a wheel step: {wheel:?}, a frame of autoscrolling: {autoscroll:?}");
    assert!(autoscroll < BUDGET, "{autoscroll:?}, limit {BUDGET:?}");
}
