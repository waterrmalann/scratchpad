//! Cursor motions over logical lines, grapheme clusters and words.

use std::borrow::Cow;
use std::ops::Range;

use crate::buffer::Buffer;
use crate::coords::ByteOffset;
use crate::segmentation::{self, WordKind};
use crate::selection::{Goal, Selection};

/// A keyboard cursor motion. Vertical motions move by logical (unwrapped) lines; the view implements movement by
/// wrapped visual lines itself with [`Editor::move_to_with_goal`](crate::Editor::move_to_with_goal).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    /// One grapheme cluster left. Without extend, a selection collapses to its start instead.
    Left,
    /// One grapheme cluster right. Without extend, a selection collapses to its end instead.
    Right,
    WordLeft,
    WordRight,
    LineStart,
    LineEnd,
    DocumentStart,
    DocumentEnd,
    Up,
    Down,
    /// Up by the given number of lines.
    PageUp(usize),
    /// Down by the given number of lines.
    PageDown(usize),
}

/// Applies `motion` to `selection`, returning the new selection and goal.
pub(crate) fn apply(
    buffer: &Buffer,
    selection: Selection,
    goal: Goal,
    motion: Motion,
    extend: bool,
) -> (Selection, Goal) {
    let head = selection.head;
    let (new_head, new_goal) = match motion {
        Motion::Left if !extend && !selection.is_empty() => (selection.start(), Goal::None),
        Motion::Right if !extend && !selection.is_empty() => (selection.end(), Goal::None),
        Motion::Left => (buffer.prev_grapheme_boundary(head), Goal::None),
        Motion::Right => (buffer.next_grapheme_boundary(head), Goal::None),
        Motion::WordLeft => (word_left(buffer, head), Goal::None),
        Motion::WordRight => (word_right(buffer, head), Goal::None),
        Motion::LineStart => (buffer.line_start(buffer.line_of(head)), Goal::None),
        Motion::LineEnd => (buffer.line_end(buffer.line_of(head)), Goal::None),
        Motion::DocumentStart => (ByteOffset(0), Goal::None),
        Motion::DocumentEnd => (buffer.end(), Goal::None),
        Motion::Up => vertical(buffer, head, goal, -1),
        Motion::Down => vertical(buffer, head, goal, 1),
        Motion::PageUp(lines) => vertical(buffer, head, goal, -saturating_isize(lines)),
        Motion::PageDown(lines) => vertical(buffer, head, goal, saturating_isize(lines)),
    };
    let anchor = if extend { selection.anchor } else { new_head };
    (Selection::new(anchor, new_head), new_goal)
}

fn saturating_isize(n: usize) -> isize {
    isize::try_from(n).unwrap_or(isize::MAX)
}

/// Moves `line_delta` logical lines, keeping the grapheme column of the goal. Moving past the first or last line
/// goes to the start or end of the document.
fn vertical(
    buffer: &Buffer,
    head: ByteOffset,
    goal: Goal,
    line_delta: isize,
) -> (ByteOffset, Goal) {
    let column = match goal {
        Goal::Column(column) => column,
        Goal::None | Goal::Horizontal(_) => grapheme_column(buffer, head),
    };
    let line = buffer.line_of(head);
    let target = match line.checked_add_signed(line_delta) {
        None => ByteOffset(0),
        Some(target) if target >= buffer.line_count() => buffer.end(),
        Some(target) => offset_at_grapheme_column(buffer, target, column),
    };
    (target, Goal::Column(column))
}

fn grapheme_column(buffer: &Buffer, offset: ByteOffset) -> usize {
    let mut graphemes = buffer.graphemes(buffer.line_start(buffer.line_of(offset)));
    let mut column = 0;
    while graphemes.offset() < offset.0 && graphemes.next().is_some() {
        column += 1;
    }
    column
}

fn offset_at_grapheme_column(buffer: &Buffer, line: usize, column: usize) -> ByteOffset {
    let end = buffer.line_end(line);
    let mut graphemes = buffer.graphemes(buffer.line_start(line));
    for _ in 0..column {
        if graphemes.offset() >= end.0 || graphemes.next().is_none() {
            break;
        }
    }
    ByteOffset(graphemes.offset())
}

/// Ctrl+Right: skip whitespace, then the following word or punctuation run (see
/// [`word_runs`](crate::segmentation::word_runs)). A line break is a stop of its own, so the cursor
/// halts at the end of a line before moving onto the next one.
pub(crate) fn word_right(buffer: &Buffer, offset: ByteOffset) -> ByteOffset {
    let line_end = buffer.line_end(buffer.line_of(offset));
    if offset == line_end {
        return buffer.next_grapheme_boundary(offset);
    }
    let (start, text) = word_window(buffer, offset);
    ByteOffset(start + segmentation::next_word_end(&text, offset.0 - start))
}

/// Ctrl+Left: the mirror image of [`word_right`].
pub(crate) fn word_left(buffer: &Buffer, offset: ByteOffset) -> ByteOffset {
    let line_start = buffer.line_start(buffer.line_of(offset));
    if offset == line_start {
        return buffer.prev_grapheme_boundary(offset);
    }
    let (start, text) = word_window(buffer, offset);
    ByteOffset(start + segmentation::previous_word_start(&text, offset.0 - start))
}

/// The word around `offset` if `offset` is inside it, not at its edges.
pub(crate) fn word_around(buffer: &Buffer, offset: ByteOffset) -> Option<Range<ByteOffset>> {
    let (start, text) = word_window(buffer, offset);
    let (run, kind) = segmentation::word_run_at(&text, offset.0 - start)?;
    (kind == WordKind::Word && run.start + start < offset.0 && offset.0 < run.end + start)
        .then(|| ByteOffset(start + run.start)..ByteOffset(start + run.end))
}

/// The word, punctuation run or whitespace run at `offset` (double-click), preferring the one after
/// `offset`. Empty if `offset` is surrounded by line breaks or the document edges.
pub(crate) fn word_range_at(buffer: &Buffer, offset: ByteOffset) -> Range<ByteOffset> {
    let (start, text) = word_window(buffer, offset);
    segmentation::word_run_at(&text, offset.0 - start).map_or(offset..offset, |(run, _)| {
        ByteOffset(start + run.start)..ByteOffset(start + run.end)
    })
}

/// The part of `offset`'s line that word motions and double-click read, and where it starts: from
/// the start of a whitespace-separated token before `offset` (or the line start) to the end of one
/// after it (or the line end).
///
/// UAX #29 finds the same words in it as in the whole line: whitespace followed by a char that is
/// not a mark always starts a segment whatever came before, and the segments of a token never
/// depend on what follows the whitespace after it. So a word motion in a 10 MB line of prose reads
/// a few words; in a 10 MB line without spaces it reads the whole line, as walking it would.
fn word_window(buffer: &Buffer, offset: ByteOffset) -> (usize, Cow<'_, str>) {
    let line = buffer.line_of(offset);
    let (line_start, line_end) = (buffer.line_start(line), buffer.line_end(line));

    let before = buffer.slice(line_start..offset);
    let mut start = offset.0;
    let mut after: Option<char> = None;
    for c in before.chars_at(before.len_chars()).reversed() {
        if let Some(after) = after
            && c.is_whitespace()
            && !after.is_whitespace()
            && segmentation::starts_word_segment(c, after)
        {
            break;
        }
        start -= c.len_utf8();
        after = Some(c);
    }

    let mut end = offset.0;
    let mut last: Option<char> = None;
    for c in buffer.slice(offset..line_end).chars() {
        if end > offset.0 && c.is_whitespace() && last.is_some_and(|last| !last.is_whitespace()) {
            break;
        }
        end += c.len_utf8();
        last = Some(c);
    }
    (
        start,
        buffer.text_for_range(ByteOffset(start)..ByteOffset(end)),
    )
}

/// The whole line containing `offset`, including its line break.
pub(crate) fn line_range_at(buffer: &Buffer, offset: ByteOffset) -> Range<ByteOffset> {
    let line = buffer.line_of(offset);
    let end = if line + 1 < buffer.line_count() {
        buffer.line_start(line + 1)
    } else {
        buffer.end()
    };
    buffer.line_start(line)..end
}
