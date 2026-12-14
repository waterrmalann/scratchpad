//! Folded sections (ADR 0194): which headings are folded, and the lines that hides.
//!
//! A fold is kept as its heading's line with its section, renumbered by edits like the layout cache's lines.
//! After an edit, only the sections that meet the text whose Markdown structure changed are worked out again
//! (an opened code fence can end sections far below it); the rest only move. Everything the view asks per line
//! (hidden or not, the next line shown) is a binary search over the hidden ranges, so a fold of a hundred
//! thousand lines costs a scroll or a frame no more than a fold of two, and a keystroke in a note with every
//! section folded works out a few sections, not all of them.

use std::ops::Range;

use gpui::{Context, Pixels, Point, Window};
use scratchpad_editor::markdown::{MarkdownState, Section};
use scratchpad_editor::{Buffer, ByteOffset, TextChange};

use super::{Autoscroll, EditorView};

#[derive(Default)]
pub(crate) struct Folds {
    /// Ascending by heading. A fold inside a folded section stays folded, hidden with it.
    folds: Vec<Fold>,
    /// The buffer version the sections are worked out for, renumbered since by the edits.
    version: Option<u64>,
    /// Whether `hidden` is out of step with `folds`.
    stale: bool,
    /// The lines hidden: ascending, disjoint and not empty, each right after a folded heading that is shown.
    hidden: Vec<Hidden>,
}

struct Fold {
    heading: usize,
    /// `None` until worked out.
    section: Option<Section>,
}

#[derive(Debug, Clone, PartialEq)]
struct Hidden {
    lines: Range<usize>,
    /// How many lines the ranges before this one hide.
    before: usize,
}

impl Folds {
    pub fn is_empty(&self) -> bool {
        self.folds.is_empty()
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Renumbers the folds after `change`. A fold whose heading line was replaced by the change is dropped,
    /// unless the change only inserted lines before it; one whose heading line the change began in is kept
    /// (typing in a folded heading), and dropped later if the line no longer heads a section.
    pub fn apply_change(&mut self, change: &TextChange) {
        if self.folds.is_empty() {
            return;
        }
        let first = change.start_point.line;
        let old_last = change.old_end_point.line;
        let new_last = change.new_end_point.line;
        let inserted_before =
            change.start_point.column == 0 && change.old_end_point == change.start_point;
        // A line in the replaced ones goes to the last new one. A section that meets them is worked out again.
        let moved = |line: usize| match line {
            line if line > old_last => line - old_last + new_last,
            line if line >= first => new_last,
            line => line,
        };
        self.folds.retain_mut(|fold| {
            if fold.heading > old_last || inserted_before && fold.heading == first {
                fold.heading = fold.heading - old_last + new_last;
            } else if fold.heading > first {
                return false;
            }
            if let Some(section) = &mut fold.section {
                section.body = fold.heading + 1..moved(section.body.end).max(fold.heading + 1);
                section.end = moved(section.end);
            }
            true
        });
        self.stale = true;
    }

    /// Works out the hidden lines for the current `buffer`, if not done for its version yet. Folds whose
    /// heading no longer heads a section, or whose section has no lines to hide, are dropped. Without
    /// Markdown nothing folds.
    pub fn update(&mut self, buffer: &Buffer, markdown: Option<&mut MarkdownState>) {
        let version = buffer.version();
        if self.version == Some(version) && !self.stale {
            return;
        }
        let Some(markdown) = markdown.filter(|_| !self.folds.is_empty()) else {
            self.clear();
            return;
        };
        if self.version != Some(version) {
            let since = self.version.unwrap_or(version);
            match markdown.sections_changed_since(buffer, since) {
                Some(changed) if changed.is_empty() => {}
                Some(changed) => {
                    // The end is where the first region the edits left as it was starts.
                    let first = buffer.line_of(changed.start);
                    let last = buffer.line_of(ByteOffset(changed.end.0 - 1));
                    for fold in self
                        .folds
                        .iter_mut()
                        .take_while(|fold| fold.heading <= last)
                    {
                        if fold
                            .section
                            .as_ref()
                            .is_some_and(|section| section.end >= first)
                        {
                            fold.section = None;
                        }
                    }
                }
                None => self.folds.iter_mut().for_each(|fold| fold.section = None),
            }
            self.version = Some(version);
        }
        self.folds.retain_mut(|fold| {
            if fold.section.is_none() {
                fold.section = markdown
                    .section(buffer, fold.heading)
                    .filter(|section| !section.body.is_empty());
            }
            fold.section.is_some()
        });
        self.hidden.clear();
        for fold in &self.folds {
            let Some(section) = &fold.section else {
                continue;
            };
            let before = match self.hidden.last() {
                Some(last) if fold.heading < last.lines.end => continue,
                Some(last) => last.before + last.lines.len(),
                None => 0,
            };
            self.hidden.push(Hidden {
                lines: section.body.clone(),
                before,
            });
        }
        self.stale = false;
    }

    /// The index of the fold of `heading`, or where it would go.
    fn find(&self, heading: usize) -> Result<usize, usize> {
        self.folds
            .binary_search_by_key(&heading, |fold| fold.heading)
    }

    /// Folds the section headed by `heading`. [`update`](Self::update) drops it if there is nothing to fold.
    pub fn fold(&mut self, heading: usize) {
        if let Err(at) = self.find(heading) {
            let section = None;
            self.folds.insert(at, Fold { heading, section });
            self.stale = true;
        }
    }

    pub fn unfold(&mut self, heading: usize) {
        if let Ok(at) = self.find(heading) {
            self.folds.remove(at);
            self.stale = true;
        }
    }

    /// Sets the folded headings at once, e.g. every section of the note.
    pub fn set(&mut self, mut headings: Vec<usize>) {
        headings.sort_unstable();
        headings.dedup();
        self.folds = headings
            .into_iter()
            .map(|heading| Fold {
                heading,
                section: None,
            })
            .collect();
        self.stale = true;
    }

    /// Unfolds every fold that hides `line`, the one shown and those inside it. Returns whether one opened.
    pub fn unfold_around(&mut self, line: usize) -> bool {
        if !self.is_hidden(line) {
            return false;
        }
        self.folds.retain(|fold| {
            !fold
                .section
                .as_ref()
                .is_some_and(|section| section.body.contains(&line))
        });
        self.stale = true;
        true
    }

    /// Whether the section headed by `line` is folded (and its body hidden, once updated).
    pub fn is_folded(&self, line: usize) -> bool {
        self.find(line).is_ok()
    }

    /// The range of hidden lines `line` is in.
    pub fn hidden_range(&self, line: usize) -> Option<Range<usize>> {
        let at = self
            .hidden
            .partition_point(|hidden| hidden.lines.end <= line);
        self.hidden
            .get(at)
            .filter(|hidden| hidden.lines.start <= line)
            .map(|hidden| hidden.lines.clone())
    }

    pub fn is_hidden(&self, line: usize) -> bool {
        self.hidden_range(line).is_some()
    }

    /// The first line after `line` that is shown, which is past the end of the buffer after the last one.
    pub fn next_line(&self, line: usize) -> usize {
        self.hidden_range(line + 1)
            .map_or(line + 1, |range| range.end)
    }

    /// The last line before `line` that is shown. Line 0 is never hidden.
    pub fn prev_line(&self, line: usize) -> Option<usize> {
        let before = line.checked_sub(1)?;
        Some(
            self.hidden_range(before)
                .map_or(before, |range| range.start - 1),
        )
    }

    /// How many lines before `line` are hidden.
    pub fn hidden_before(&self, line: usize) -> usize {
        let at = self
            .hidden
            .partition_point(|hidden| hidden.lines.start < line);
        at.checked_sub(1).map_or(0, |last| {
            let hidden = &self.hidden[last];
            hidden.before + hidden.lines.len().min(line - hidden.lines.start)
        })
    }

    /// The line shown `shown` lines from the top: the inverse of `line - hidden_before(line)`.
    pub fn line_at_shown(&self, shown: usize) -> usize {
        // Lines shown before a range: its start less the lines hidden before it, ascending.
        let at = self
            .hidden
            .partition_point(|hidden| hidden.lines.start - hidden.before <= shown);
        at.checked_sub(1).map_or(shown, |last| {
            let hidden = &self.hidden[last];
            shown + hidden.before + hidden.lines.len()
        })
    }
}

impl EditorView {
    /// Unfolds the sections hiding the cursor, after it jumped into one (a search match, Go to
    /// line, undo).
    pub(super) fn reveal_cursor(&mut self) {
        if !self.folds.is_empty() {
            self.sync_folds();
            let line = self.editor.buffer().line_of(self.editor.selection().head);
            self.folds.unfold_around(line);
        }
    }

    /// After Left, Right or a word motion from `from` moved the cursor into a folded section:
    /// moves it on over the section, to the next line shown or back to the end of the heading.
    pub(super) fn step_over_fold(&mut self, from: ByteOffset, extend: bool) {
        if self.folds.is_empty() {
            return;
        }
        self.sync_folds();
        let buffer = self.editor.buffer();
        let head = self.editor.selection().head;
        let Some(hidden) = self.folds.hidden_range(buffer.line_of(head)) else {
            return;
        };
        let target = if head > from && hidden.end < buffer.line_count() {
            buffer.line_start(hidden.end)
        } else {
            buffer.line_end(hidden.start - 1)
        };
        self.editor.move_to(target, extend);
    }

    /// Whether the section headed by `line` is folded.
    pub fn is_folded(&self, line: usize) -> bool {
        self.folds.is_folded(line)
    }

    /// Whether `line` is hidden in a folded section, as of the last frame or edit.
    pub fn is_line_hidden(&self, line: usize) -> bool {
        self.folds.is_hidden(line)
    }

    /// Folds or unfolds the section headed by `line` (a chevron or a fold mark was clicked).
    pub(super) fn toggle_fold(&mut self, line: usize, cx: &mut Context<Self>) {
        if self.folds.is_folded(line) {
            self.folds.unfold(line);
        } else {
            self.folds.fold(line);
            self.cursor_out_of_folds();
        }
        cx.notify();
    }

    /// Folds the section the cursor is in (Ctrl+Shift+[). The cursor moves to the end of its
    /// heading.
    pub(super) fn fold_at_cursor(&mut self, cx: &mut Context<Self>) {
        if self.plain {
            return;
        }
        self.sync_folds();
        let buffer = self.editor.buffer();
        let line = buffer.line_of(self.editor.selection().head);
        if let Some(heading) = self.markdown.section_around(buffer, line) {
            self.folds.fold(heading);
            self.cursor_out_of_folds();
            cx.notify();
        }
    }

    /// Unfolds the section whose heading the cursor is on (Ctrl+Shift+]).
    pub(super) fn unfold_at_cursor(&mut self, cx: &mut Context<Self>) {
        let line = self.editor.buffer().line_of(self.editor.selection().head);
        if self.folds.is_folded(line) {
            self.folds.unfold(line);
            cx.notify();
        }
    }

    /// Folds every section of the note.
    pub(super) fn fold_all(&mut self, cx: &mut Context<Self>) {
        if self.plain {
            return;
        }
        self.sync_folds();
        let headings = self.markdown.section_headings(self.editor.buffer());
        self.folds.set(headings);
        self.cursor_out_of_folds();
        cx.notify();
    }

    pub(super) fn unfold_all(&mut self, cx: &mut Context<Self>) {
        if !self.folds.is_empty() {
            self.folds.clear();
            cx.notify();
        }
    }

    /// After folding: a cursor or selection end now hidden goes to the end of the heading that
    /// hides it, rather than unfolding the section again.
    fn cursor_out_of_folds(&mut self) {
        self.sync_folds();
        let buffer = self.editor.buffer();
        let selection = self.editor.selection();
        let hidden = [selection.head, selection.anchor]
            .into_iter()
            .find_map(|end| self.folds.hidden_range(buffer.line_of(end)));
        if let Some(hidden) = hidden {
            self.editor
                .move_to(buffer.line_end(hidden.start - 1), false);
            self.autoscroll = Some(Autoscroll::Cursor);
        }
    }

    /// Keeps the section heading under the pointer, whose chevron shows, as the pointer moves
    /// (`None` once it leaves the text).
    pub(super) fn hover(
        &mut self,
        position: Option<Point<Pixels>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let heading = position.filter(|_| !self.plain).and_then(|position| {
            let hit = self.line_at(position, window)?;
            let y = hit.position.y;
            if y < gpui::px(0.) || y >= hit.layout.height() {
                return None;
            }
            self.markdown
                .section_level(self.editor.buffer(), hit.line)
                .map(|_| hit.line)
        });
        if heading != self.hovered_heading {
            self.hovered_heading = heading;
            cx.notify();
        }
    }

    /// The heading line whose fold chevron or fold mark the last frame drew at `position`.
    pub(super) fn fold_target_at(&self, position: Point<Pixels>) -> Option<usize> {
        self.fold_targets
            .iter()
            .find(|(bounds, _)| bounds.contains(&position))
            .map(|&(_, line)| line)
    }
}

#[cfg(test)]
#[allow(clippy::single_range_in_vec_init)] // Lists of hidden ranges, one long.
mod tests {
    use super::*;
    use scratchpad_editor::{ByteOffset, Editor};

    impl Folds {
        fn headings(&self) -> Vec<usize> {
            self.folds.iter().map(|fold| fold.heading).collect()
        }

        fn hidden_lines(&self) -> Vec<Range<usize>> {
            self.hidden
                .iter()
                .map(|hidden| hidden.lines.clone())
                .collect()
        }
    }

    const NOTE: &str = "# A\na\n## B\nb\nb\n## C\nc\n# D\nd\n";

    fn folds(buffer: &Buffer, markdown: &mut MarkdownState, headings: &[usize]) -> Folds {
        let mut folds = Folds::default();
        folds.set(headings.to_vec());
        folds.update(buffer, Some(markdown));
        folds
    }

    #[test]
    fn folded_sections_hide_their_bodies_and_nested_folds_stay_folded() {
        let buffer = Buffer::from_text(NOTE);
        let mut markdown = MarkdownState::new(&buffer);
        let folds = folds(&buffer, &mut markdown, &[2, 0]);
        assert_eq!(folds.hidden_lines(), [1..7]);
        assert!(folds.is_folded(2));
        assert_eq!(folds.next_line(0), 7);
        assert_eq!(folds.prev_line(7), Some(0));
        assert_eq!(folds.prev_line(0), None);
        assert_eq!(folds.hidden_before(9), 6);

        let folds = self::folds(&buffer, &mut markdown, &[2, 5]);
        assert_eq!(folds.hidden_lines(), [3..5, 6..7]);
        assert_eq!(folds.hidden_before(4), 1);
        assert_eq!(folds.hidden_before(7), 3);
        assert_eq!(
            (0..7)
                .map(|shown| folds.line_at_shown(shown))
                .collect::<Vec<_>>(),
            [0, 1, 2, 5, 7, 8, 9]
        );
        for line in [0, 1, 2, 5, 7, 8, 9] {
            assert_eq!(folds.line_at_shown(line - folds.hidden_before(line)), line);
        }
    }

    #[test]
    fn unfolding_around_a_line_opens_every_fold_that_hides_it() {
        let buffer = Buffer::from_text(NOTE);
        let mut markdown = MarkdownState::new(&buffer);
        let mut folds = folds(&buffer, &mut markdown, &[0, 2, 7]);
        assert!(!folds.unfold_around(7));
        assert!(folds.unfold_around(3));
        folds.update(&buffer, Some(&mut markdown));
        assert_eq!(folds.headings(), [7]);
        assert_eq!(folds.hidden_lines(), [8..9]);
    }

    #[test]
    fn folds_kept_across_edits_hide_what_folds_worked_out_afresh_would() {
        let note = "# A\na\n\n## B\nb\n\n## C\nc\n\n# D\nd\n\n## E\ne\n\n# F\nf\n";
        let mut editor = Editor::from_text(note);
        let mut markdown = MarkdownState::new(editor.buffer());
        let headings = markdown.section_headings(editor.buffer());
        let mut folds = folds(editor.buffer(), &mut markdown, &headings);
        // Typing in a body, a fence opened (swallowing the headings below) and closed again, a heading's
        // level raised so that it ends a section sooner, blank lines added at a section's end, a line joined.
        let at = |editor: &Editor, line: usize, column: usize| {
            ByteOffset(editor.buffer().line_start(line).0 + column)
        };
        let edits: [(usize, usize, usize, &str); 7] = [
            (4, 1, 0, "x"),
            (8, 0, 0, "```\n"),
            (16, 0, 0, "```\n"),
            (12, 0, 0, "#"),
            (5, 0, 0, "\n\n"),
            (1, 1, 1, ""),
            (0, 0, 0, "intro\n\n"),
        ];
        for (line, column, len, text) in edits {
            let version = editor.buffer().version();
            let start = at(&editor, line, column);
            editor.replace_range(start..ByteOffset(start.0 + len), text);
            for change in editor.buffer().changes_since(version).unwrap() {
                folds.apply_change(change);
            }
            folds.update(editor.buffer(), Some(&mut markdown));
            let mut fresh = MarkdownState::new(editor.buffer());
            let afresh = self::folds(editor.buffer(), &mut fresh, &folds.headings());
            assert_eq!(folds.headings(), afresh.headings(), "after {text:?}");
            assert_eq!(
                folds.hidden_lines(),
                afresh.hidden_lines(),
                "after {text:?}"
            );
        }
    }

    #[test]
    fn folds_follow_edits_and_drop_when_their_heading_goes() {
        let mut editor = Editor::from_text(NOTE);
        let mut markdown = MarkdownState::new(editor.buffer());
        let mut folds = folds(editor.buffer(), &mut markdown, &[2, 7]);
        let mut edit =
            |editor: &mut Editor, folds: &mut Folds, at: usize, len: usize, text: &str| {
                let version = editor.buffer().version();
                editor.replace_range(ByteOffset(at)..ByteOffset(at + len), text);
                for change in editor.buffer().changes_since(version).unwrap() {
                    folds.apply_change(change);
                }
                folds.update(editor.buffer(), Some(&mut markdown));
            };
        // A line inserted above, and one at the start of a folded heading's line, move the folds down.
        edit(&mut editor, &mut folds, 0, 0, "x\n");
        assert_eq!(folds.headings(), [3, 8]);
        let b = editor.buffer().line_start(3).0;
        edit(&mut editor, &mut folds, b, 0, "y\n");
        assert_eq!(folds.headings(), [4, 9]);
        // Typing in the heading keeps it; making it no heading drops it.
        edit(&mut editor, &mut folds, b + 6, 0, "!");
        assert_eq!(folds.headings(), [4, 9]);
        edit(&mut editor, &mut folds, b + 2, 1, "");
        assert_eq!(folds.headings(), [4, 9]);
        edit(&mut editor, &mut folds, b + 2, 2, "");
        assert_eq!(folds.headings(), [9]);
        // Without Markdown nothing folds.
        folds.version = None;
        folds.update(editor.buffer(), None);
        assert!(folds.is_empty());
    }
}
