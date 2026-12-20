//! The note as a screen reader sees it (ADR 0196): a multiline text field whose text runs are
//! the lines around the viewport, with the caret and selection in them.
//!
//! Only the lines on screen, a margin around them and the caret's line are exposed, not the
//! whole note: AccessKit gets the whole set again every frame and compares it with the last one,
//! so the cost must not grow with the note (a 10 MB note has ~200,000 lines). The caret moves
//! the view, and so the exposed lines, with it; that is how screen readers read an edit field
//! (by line, word and character at the caret, and Say All by moving the caret).

use gpui::accesskit::ActionData;
use gpui::{Context, Window};
use scratchpad_editor::{Bias, ByteOffset, Selection};

use super::scroll::LineHeights;
use super::{Autoscroll, EditorView};
use crate::a11y::{LineGeometry, TextRuns};

/// Lines exposed above and below the screen, for reading ahead...
const MARGIN_LINES: usize = 40;
/// ...as long as they add up to no more than this many bytes on each side.
const MARGIN_BYTES: usize = 16 * 1024;
/// At most this much of one row is exposed, around the caret or from the row's start: an
/// unwrapped line can be megabytes long.
const ROW_BYTES: usize = 8 * 1024;

impl EditorView {
    /// Fills the accessible text from the frame just laid out. Runs only while an assistive
    /// technology is active.
    pub(super) fn update_accessible_text(&mut self, window: &Window) {
        let shared = self.accessible_text.clone();
        let mut text = shared.borrow_mut();
        text.clear();
        let Some(bounds) = self.bounds else {
            return;
        };
        let scale = window.scale_factor();
        let (left, _) = self.text_column(bounds);
        let viewport = bounds.size.height;
        // Rows this far above or below the screen are left out, of a line taller than it.
        let (near_top, near_bottom) = (bounds.top() - viewport, bounds.bottom() + viewport);
        let selection = self.editor.selection();
        let head = selection.head.0;
        let first_visible = self.scroll.line;
        let top = bounds.top() - self.scroll.offset;
        let visible_end = self.visible_lines.end;
        let (mut lines, _) = self.lines(window);
        let buffer = lines.buffer;
        let last_line = buffer.line_count() - 1;
        let head_line = buffer.line_of(selection.head);
        let snap = |offset: usize| buffer.clip_offset(ByteOffset(offset), Bias::Left).0;
        // A line (or part of one) without its geometry.
        let push_plain = |text: &mut TextRuns, line: usize, range: (usize, usize), key: usize| {
            let line_end = buffer.line_end(line).0;
            let content = buffer.text_for_range(ByteOffset(range.0)..ByteOffset(range.1));
            let newline = line < last_line && range.1 == line_end;
            text.push_line((line, key), range.0, &content, newline, None);
        };

        let first_layout = lines.layout(first_visible);
        let first_whole = top + first_layout.row_top(0) + first_layout.line_height() > near_top;
        let line_len = |line: usize| buffer.line_end(line).0 - buffer.line_start(line).0;
        let above = if first_whole {
            let first = lines.prev_line(first_visible);
            margin(first, |line| lines.prev_line(line), line_len)
        } else {
            Vec::new()
        };
        let first_exposed = above.last().copied().unwrap_or(first_visible);
        if head_line < first_exposed {
            let range = (buffer.line_start(head_line).0, buffer.line_end(head_line).0);
            push_plain(&mut text, head_line, clip_around(range, head, snap), 0);
        }
        for &line in above.iter().rev() {
            let range = (buffer.line_start(line).0, buffer.line_end(line).0);
            push_plain(&mut text, line, range, 0);
        }

        let mut y = top;
        let mut line = first_visible;
        let mut last_whole = true;
        while line < visible_end && line <= last_line {
            let layout = lines.layout(line);
            let line_start = buffer.line_start(line).0;
            let len = buffer.line_end(line).0 - line_start;
            let rows = layout.row_count();
            let mut row_start = 0;
            for row in 0..rows {
                let row_end = if row + 1 < rows {
                    layout.row_start(row + 1).clamp(row_start, len)
                } else {
                    len
                };
                let row_top = y + layout.row_top(row);
                if row_top + layout.line_height() > near_top && row_top < near_bottom {
                    let (from, to) =
                        clip_around((line_start + row_start, line_start + row_end), head, snap);
                    let x_of = |offset: usize| layout.x_for(from - line_start + offset);
                    let geometry = LineGeometry {
                        origin: gpui::point(left, y),
                        top: layout.row_top(row),
                        height: layout.line_height(),
                        x_of: &x_of,
                        scale,
                    };
                    let content = buffer.text_for_range(ByteOffset(from)..ByteOffset(to));
                    let newline = line < last_line && to == line_start + len;
                    text.push_line((line, row), from, &content, newline, Some(&geometry));
                } else if line != first_visible {
                    last_whole = false;
                }
                row_start = row_end;
            }
            // Pictures the line shows (ADR 0198), named by their alt text.
            for (ix, (image, columns)) in layout.image_spans().enumerate() {
                let image = image + gpui::point(left, y);
                if image.bottom() > near_top && image.top() < near_bottom {
                    let source = buffer.text_for_range(
                        ByteOffset(line_start + columns.start)
                            ..ByteOffset(line_start + columns.end),
                    );
                    text.push_image((line, ix), &image_label(&source), image, scale);
                }
            }
            y += layout.height();
            line = lines.next_line(line);
        }

        let below = if last_whole {
            let next = |line: usize| Some(lines.next_line(line)).filter(|&next| next <= last_line);
            margin(Some(line).filter(|&line| line <= last_line), next, line_len)
        } else {
            Vec::new()
        };
        for &line in &below {
            let range = (buffer.line_start(line).0, buffer.line_end(line).0);
            push_plain(&mut text, line, range, 0);
        }
        let last_exposed = below.last().copied().unwrap_or(line.saturating_sub(1));
        if head_line > last_exposed && head_line >= line {
            let range = (buffer.line_start(head_line).0, buffer.line_end(head_line).0);
            push_plain(&mut text, head_line, clip_around(range, head, snap), 0);
        }
        text.set_selection(selection.anchor.0, head);
    }

    /// Sets the node GPUI built for the note: its text runs, selection and read-only state.
    pub(super) fn build_accessible_node(
        read_only: bool,
        text: &mut TextRuns,
        builder: &mut gpui::A11ySubtreeBuilder,
    ) {
        if read_only {
            builder.parent_node().set_read_only();
        }
        text.build(builder);
    }

    /// A screen reader moves the caret or selects text (UI Automation's `Select`).
    pub fn set_accessible_selection(&mut self, data: Option<&ActionData>, cx: &mut Context<Self>) {
        let Some(ActionData::SetTextSelection(selection)) = data else {
            return;
        };
        let Some((anchor, head)) = self.accessible_text.borrow().selection_from(selection) else {
            return;
        };
        self.editor
            .set_selection(Selection::new(ByteOffset(anchor), ByteOffset(head)));
        self.autoscroll = Some(Autoscroll::Cursor);
        self.selection_changed(cx);
    }

    /// The note's text as the screen reader was last given it, and the selection in it as
    /// document offsets (anchor, head), mapped through the text runs.
    #[cfg(feature = "test-support")]
    pub fn accessible_text(&self) -> (String, Option<(usize, usize)>) {
        let text = self.accessible_text.borrow();
        let selection = self.editor.selection();
        let mapped = text
            .position_of(selection.anchor.0)
            .zip(text.position_of(selection.head.0))
            .and_then(|(anchor, focus)| {
                text.selection_from(&gpui::accesskit::TextSelection { anchor, focus })
            });
        (text.text(), mapped)
    }
}

/// Up to [`MARGIN_LINES`] lines from `first` on as `step` goes, as long as their lengths
/// (`len`) add up to at most [`MARGIN_BYTES`].
fn margin(
    first: Option<usize>,
    step: impl Fn(usize) -> Option<usize>,
    len: impl Fn(usize) -> usize,
) -> Vec<usize> {
    let mut lines = Vec::new();
    let mut bytes = 0;
    let mut next = first;
    while let Some(line) = next
        && lines.len() < MARGIN_LINES
    {
        bytes += len(line) + 1;
        if bytes > MARGIN_BYTES {
            break;
        }
        lines.push(line);
        next = step(line).filter(|&after| after != line);
    }
    lines
}

/// `range` cut to at most [`ROW_BYTES`] around `focus` (or from its start if `focus` is
/// outside), with `snap` moving the cuts onto character boundaries.
fn clip_around(
    range: (usize, usize),
    focus: usize,
    snap: impl Fn(usize) -> usize,
) -> (usize, usize) {
    let (start, end) = range;
    if end - start <= ROW_BYTES {
        return range;
    }
    let center = if (start..=end).contains(&focus) {
        focus
    } else {
        start
    };
    let to = (center.saturating_sub(ROW_BYTES / 2).max(start) + ROW_BYTES).min(end);
    let from = to - ROW_BYTES;
    (snap(from).max(start), snap(to).max(start))
}

/// What a screen reader calls the picture of `![alt](source)`: its alt text, or else the name of
/// its file.
fn image_label(markdown: &str) -> String {
    let inner = markdown.strip_prefix("![").unwrap_or(markdown);
    // The alt text ends at the `]` that closes the `![`; it may hold brackets of its own.
    let mut depth = 0usize;
    let end = inner.char_indices().find_map(|(ix, c)| match c {
        '[' => {
            depth += 1;
            None
        }
        ']' if depth == 0 => Some(ix),
        ']' => {
            depth -= 1;
            None
        }
        _ => None,
    });
    let Some(end) = end else {
        return markdown.to_owned();
    };
    let alt = inner[..end].trim();
    if !alt.is_empty() {
        return alt.to_owned();
    }
    let destination = inner[end + 1..].trim_start_matches('(').trim_start();
    // `<path with spaces>`, or a path up to the title.
    let source = match destination.strip_prefix('<') {
        Some(rest) => rest.split('>').next(),
        None => destination.split([' ', ')']).next(),
    }
    .unwrap_or_default();
    match source.rsplit(['/', '\\']).next() {
        Some(name) if !name.is_empty() => name.to_owned(),
        _ => "Image".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_ranges_are_kept() {
        assert_eq!(clip_around((10, 20), 15, |x| x), (10, 20));
    }

    #[test]
    fn long_ranges_are_cut_around_the_caret() {
        let (from, to) = clip_around((0, 100_000), 50_000, |x| x);
        assert_eq!((from, to), (50_000 - ROW_BYTES / 2, 50_000 + ROW_BYTES / 2));
        // Near the end, the cut ends there.
        assert_eq!(
            clip_around((0, 100_000), 99_999, |x| x),
            (100_000 - ROW_BYTES, 100_000)
        );
        // Without the caret in it, from the start.
        assert_eq!(clip_around((0, 100_000), 200_000, |x| x), (0, ROW_BYTES));
    }

    #[test]
    fn margins_stop_at_their_line_count_or_size() {
        let step = |line: usize| Some(line + 1);
        assert_eq!(margin(Some(0), step, |_| 10).len(), MARGIN_LINES);
        assert_eq!(margin(Some(0), step, |_| MARGIN_BYTES / 2), [0]);
        // Nowhere to go.
        assert_eq!(margin(Some(5), |_| None, |_| 10), [5]);
        assert!(margin(None, step, |_| 10).is_empty());
    }

    #[test]
    fn an_image_is_named_by_its_alt_text_or_its_file() {
        assert_eq!(image_label("![A cat](cat.png)"), "A cat");
        assert_eq!(image_label("![The [best] cat](cat.png)"), "The [best] cat");
        assert_eq!(image_label("![](pictures/cat.png)"), "cat.png");
        assert_eq!(
            image_label("![ ](<my pictures\\cat 2.png> \"Title\")"),
            "cat 2.png"
        );
        assert_eq!(image_label("![](file:///C:/a/b.png)"), "b.png");
        assert_eq!(image_label("![]()"), "Image");
    }
}
