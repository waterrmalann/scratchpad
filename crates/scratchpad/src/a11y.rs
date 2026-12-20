//! Screen-reader support (ADR 0196): what the app adds to GPUI's accessibility tree.
//!
//! GPUI builds an AccessKit tree only while an assistive technology (Narrator, NVDA, JAWS) is
//! connected, from the roles and labels set on elements. Two things need more than that and are
//! here: properties GPUI's builder methods do not cover ([`A11yExt::a11y_node`]), and editable
//! text, which AccessKit describes as text runs (lines of at most 255 characters with their
//! characters, words and positions) plus a selection made of positions in those runs
//! ([`TextRuns`]). The note's editor and the single-line text fields fill a [`TextRuns`] while
//! they lay out, only while [`gpui::Window::is_a11y_active`], and hand it to GPUI as their
//! node's synthetic children.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::accesskit::{self, Node, NodeId, Role, TextPosition, TextSelection};
use gpui::{
    A11ySubtreeBuilder, Action, Pixels, Point, SharedString, StatefulInteractiveElement, Window,
};
use scratchpad_editor::segmentation::{WordKind, grapheme_boundaries, word_runs};

/// AccessKit stores a run's character lengths and word starts as bytes, so a run holds at most
/// this many characters; longer lines are split into several runs on the same line.
const MAX_RUN_CHARS: usize = 255;

pub trait A11yExt: StatefulInteractiveElement + Sized {
    /// Sets accessibility properties that GPUI's builder methods do not cover (disabled, live,
    /// has popup...). `f` runs only while an assistive technology is active, as GPUI builds the
    /// element's node; a closure that captures nothing is not even allocated. An element has
    /// one: a second call replaces the first.
    fn a11y_node(self, f: impl FnOnce(&mut Node) + 'static) -> Self {
        self.a11y_synthetic_children(move |builder| f(builder.parent_node()))
    }

    /// Announces `keys` (as menus write them, `Ctrl+N`) as the element's shortcut. UI Automation
    /// gets no AccessKit shortcut yet (`accesskit_windows` 0.34 leaves AcceleratorKey out), so
    /// they are its description too, which Narrator and NVDA read after the name.
    fn a11y_keys(self, keys: impl Into<SharedString>) -> Self {
        let keys = keys.into();
        self.aria_keyshortcuts(keys.clone()).aria_description(keys)
    }

    /// [`A11yExt::a11y_keys`] with the key that runs `action`, looked up only while a screen
    /// reader is connected.
    fn a11y_shortcut(self, action: &dyn Action, window: &Window) -> Self {
        if !window.is_a11y_active() {
            return self;
        }
        match crate::menu::shortcut_here(action, window) {
            Some(keys) => self.a11y_keys(keys),
            None => self,
        }
    }
}

impl<E: StatefulInteractiveElement> A11yExt for E {}

/// Where a line of text is drawn, for screen magnifiers and the screen reader's highlight.
pub struct LineGeometry<'a> {
    /// The window position (logical pixels) that `x_of` and `top` are relative to.
    pub origin: Point<Pixels>,
    /// The top of the line's row below `origin`, and the row's height.
    pub top: Pixels,
    pub height: Pixels,
    /// x of a caret before byte `offset` of the line's text, relative to `origin`.
    pub x_of: &'a dyn Fn(usize) -> Pixels,
    /// The window's scale factor: AccessKit works in physical pixels.
    pub scale: f32,
}

struct Run {
    /// Unique among the runs; the node id is derived from it.
    key: (usize, usize, usize),
    /// Where the run's text starts in the document, in bytes.
    start: usize,
    /// Byte offset (from `start`) of each character, then the end of its text; the line break a
    /// run may end with is not counted.
    char_starts: Vec<usize>,
    newline: bool,
    node: Node,
}

impl Run {
    fn content_len(&self) -> usize {
        self.char_starts.last().copied().unwrap_or(0)
    }

    fn char_count(&self) -> usize {
        self.char_starts.len() - 1
    }
}

/// Text as AccessKit describes it: text runs, one or more per line, and a selection.
///
/// Document offsets are bytes. The runs need not cover the whole document (the editor exposes
/// the lines around the viewport, ADR 0196); offsets outside them are clamped to the nearest run.
#[derive(Default)]
pub struct TextRuns {
    runs: Vec<Run>,
    /// Anchor and head, as document offsets.
    selection: Option<(usize, usize)>,
    /// The runs' node ids, known once they are in the tree ([`TextRuns::build`]).
    ids: Vec<NodeId>,
    /// Pictures shown among the lines, with their key ([`TextRuns::push_image`]).
    images: Vec<((usize, usize), Node)>,
}

/// Shared between a text element, which fills it as it lays out, and the closures GPUI calls to
/// build its node and to run screen-reader actions on it.
pub type SharedTextRuns = Rc<RefCell<TextRuns>>;

impl TextRuns {
    pub fn clear(&mut self) {
        self.runs.clear();
        self.ids.clear();
        self.images.clear();
        self.selection = None;
    }

    pub fn is_empty(&self) -> bool {
        self.runs.is_empty()
    }

    /// The text of the runs, as a screen reader reads it through them.
    pub fn text(&self) -> String {
        self.runs
            .iter()
            .filter_map(|run| run.node.value())
            .collect()
    }

    pub fn set_selection(&mut self, anchor: usize, head: usize) {
        self.selection = Some((anchor, head));
    }

    /// Adds one line of text (a row of a wrapped line, or a whole line) starting at document
    /// offset `start`, after the runs added before, which must come earlier in the document.
    /// `newline`: it ends with a line break, which belongs to its last run. `key` must be unique
    /// among the lines; it keeps the runs' node ids stable while the line stays.
    pub fn push_line(
        &mut self,
        key: (usize, usize),
        start: usize,
        text: &str,
        newline: bool,
        geometry: Option<&LineGeometry>,
    ) {
        let starts = char_starts(text);
        // Where words start, in characters.
        let words: Vec<usize> = word_starts(text)
            .into_iter()
            .filter_map(|byte| starts.binary_search(&byte).ok())
            .collect();
        let chars = starts.len() - 1;
        // The line break counts as a character of the last run.
        let room = MAX_RUN_CHARS - usize::from(newline);
        let mut first = 0;
        let mut chunk = 0;
        loop {
            let end = if chars - first <= room {
                chars
            } else {
                // Prefer to end at a word, so that no run starts within one.
                let limit = first + room;
                let before = words.partition_point(|&word| word <= limit);
                words[..before]
                    .last()
                    .copied()
                    .filter(|&word| word > first + room / 2)
                    .unwrap_or(limit)
            };
            let last = end == chars;
            let in_run = words.partition_point(|&word| word <= first)
                ..words.partition_point(|&word| word < end);
            let run = make_run(
                (key.0, key.1, chunk),
                start,
                text,
                &starts[first..=end],
                words[in_run].iter().map(|&word| word - first),
                newline && last,
                geometry,
            );
            self.runs.push(run);
            if last {
                break;
            }
            first = end;
            chunk += 1;
        }
    }

    /// Adds a picture drawn at `bounds` (window coordinates, logical pixels) and named `label`, as
    /// an image beside the text runs. `key` (line, index) tells it from the others.
    pub fn push_image(
        &mut self,
        key: (usize, usize),
        label: &str,
        bounds: gpui::Bounds<Pixels>,
        scale: f32,
    ) {
        let mut node = Node::new(Role::Image);
        node.set_label(label);
        node.set_bounds(accesskit::Rect {
            x0: (bounds.left().as_f32() * scale) as f64,
            y0: (bounds.top().as_f32() * scale) as f64,
            x1: (bounds.right().as_f32() * scale) as f64,
            y1: (bounds.bottom().as_f32() * scale) as f64,
        });
        self.images.push((key, node));
    }

    /// Adds the runs as children of the node being built and sets its text selection.
    pub fn build(&mut self, builder: &mut A11ySubtreeBuilder) {
        self.ids = self
            .runs
            .iter()
            .map(|run| builder.synthetic_node_id(run.key))
            .collect();
        // Runs of one line point to each other.
        for ix in 0..self.runs.len() {
            let mut node = self.runs[ix].node.clone();
            let same_line = |other: &Run| {
                other.key.0 == self.runs[ix].key.0 && other.key.1 == self.runs[ix].key.1
            };
            if ix > 0 && same_line(&self.runs[ix - 1]) {
                node.set_previous_on_line(self.ids[ix - 1]);
            }
            if ix + 1 < self.runs.len() && same_line(&self.runs[ix + 1]) {
                node.set_next_on_line(self.ids[ix + 1]);
            }
            builder.push_child(self.ids[ix], node);
        }
        for (key, node) in &self.images {
            // Apart from the runs' keys, whose last part counts a line's runs.
            let id = builder.synthetic_node_id(("image", key.0, key.1));
            builder.push_child(id, node.clone());
        }
        if let Some((anchor, head)) = self.selection
            && let (Some(anchor), Some(focus)) = (self.position_of(anchor), self.position_of(head))
        {
            builder
                .parent_node()
                .set_text_selection(TextSelection { anchor, focus });
        }
    }

    /// The position of document offset `offset` in the runs, clamped to them. Needs the node
    /// ids from [`TextRuns::build`].
    pub fn position_of(&self, offset: usize) -> Option<TextPosition> {
        let last = self.runs.len().checked_sub(1)?;
        let ix = self
            .runs
            .partition_point(|run| run.start + run.content_len() < offset);
        let (ix, index) = if ix > last {
            let run = &self.runs[last];
            (last, run.char_count())
        } else {
            let run = &self.runs[ix];
            let relative = offset.saturating_sub(run.start);
            let end = run.content_len();
            // The end of a wrapped row is the start of the next one.
            let wraps = ix < last
                && !run.newline
                && relative == end
                && self.runs[ix + 1].start == run.start + end;
            if wraps {
                (ix + 1, 0)
            } else {
                (ix, run.char_starts.partition_point(|&s| s < relative))
            }
        };
        Some(TextPosition {
            node: *self.ids.get(ix)?,
            character_index: index,
        })
    }

    /// The document offset of `position`, if it is in one of the runs.
    pub fn offset_of(&self, position: TextPosition) -> Option<usize> {
        let ix = self.ids.iter().position(|id| *id == position.node)?;
        let run = &self.runs[ix];
        let index = position.character_index.min(run.char_count());
        Some(run.start + run.char_starts[index])
    }

    /// The document offsets (anchor, head) of a selection a screen reader asks for.
    pub fn selection_from(&self, selection: &TextSelection) -> Option<(usize, usize)> {
        Some((
            self.offset_of(selection.anchor)?,
            self.offset_of(selection.focus)?,
        ))
    }
}

fn make_run(
    key: (usize, usize, usize),
    line_start: usize,
    text: &str,
    starts: &[usize],
    words: impl Iterator<Item = usize>,
    newline: bool,
    geometry: Option<&LineGeometry>,
) -> Run {
    let (first, end) = (starts[0], starts[starts.len() - 1]);
    let mut node = Node::new(Role::TextRun);
    let mut value = String::with_capacity(end - first + usize::from(newline));
    value.push_str(&text[first..end]);
    let mut lengths: Vec<u8> = starts
        .windows(2)
        .map(|pair| (pair[1] - pair[0]) as u8)
        .collect();
    if newline {
        value.push('\n');
        lengths.push(1);
    }
    // Where words start, in characters of this run (at most 255); one at its start is implied.
    let word_starts: Vec<u8> = words.map(|ix| ix as u8).collect();
    if let Some(geometry) = geometry {
        let scale = geometry.scale;
        let x0 = (geometry.x_of)(first);
        let x1 = (geometry.x_of)(end).max(x0);
        let mut positions: Vec<f32> = starts[..starts.len() - 1]
            .iter()
            .map(|&s| ((geometry.x_of)(s) - x0).as_f32() * scale)
            .collect();
        let mut widths: Vec<f32> = starts
            .windows(2)
            .map(|pair| {
                (((geometry.x_of)(pair[1]) - (geometry.x_of)(pair[0])).as_f32() * scale).max(0.)
            })
            .collect();
        if newline {
            positions.push((x1 - x0).as_f32() * scale);
            widths.push(0.);
        }
        let left = geometry.origin.x + x0;
        let top = geometry.origin.y + geometry.top;
        node.set_bounds(accesskit::Rect {
            x0: (left.as_f32() * scale) as f64,
            y0: (top.as_f32() * scale) as f64,
            x1: ((left + (x1 - x0)).as_f32() * scale) as f64,
            y1: ((top + geometry.height).as_f32() * scale) as f64,
        });
        node.set_character_positions(positions);
        node.set_character_widths(widths);
    }
    node.set_value(value);
    node.set_character_lengths(lengths);
    node.set_word_starts(word_starts);
    Run {
        key,
        start: line_start + first,
        char_starts: starts.iter().map(|s| s - first).collect(),
        newline,
        node,
    }
}

/// Byte offsets of the characters (grapheme clusters) of `text`, then its length. A cluster
/// longer than AccessKit can record (255 bytes, e.g. a pile of combining marks) is split at
/// `char` boundaries.
fn char_starts(text: &str) -> Vec<usize> {
    // Most lines: every byte is a character (only CR LF makes one of two).
    if text.is_ascii() && !text.contains('\r') {
        return (0..=text.len()).collect();
    }
    let mut starts = Vec::with_capacity(text.len() + 1);
    let mut start = 0;
    for end in grapheme_boundaries(text).skip(1) {
        starts.push(start);
        if end - start > u8::MAX as usize {
            let mut piece = start;
            for (ix, _) in text[start..end].char_indices() {
                if start + ix - piece > u8::MAX as usize - 4 {
                    piece = start + ix;
                    starts.push(piece);
                }
            }
        }
        start = end;
    }
    starts.push(text.len());
    starts
}

/// Byte offsets where words start, as AccessKit counts them: the starts of the words and runs of
/// punctuation that the editor's word motions stop at (ADR 0199), so that spaces belong to the
/// word before them, and Ctrl+Right and a screen reader's next word agree.
fn word_starts(text: &str) -> Vec<usize> {
    word_runs(text)
        .filter(|(_, kind)| *kind != WordKind::Space)
        .map(|(run, _)| run.start)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs as `push_line` makes them, with made-up node ids so positions can be checked.
    fn runs(lines: &[(usize, &str, bool)]) -> TextRuns {
        let mut runs = TextRuns::default();
        for (ix, &(start, text, newline)) in lines.iter().enumerate() {
            runs.push_line((ix, 0), start, text, newline, None);
        }
        runs.ids = (0..runs.runs.len() as u64).map(NodeId).collect();
        runs
    }

    fn position(node: u64, character_index: usize) -> TextPosition {
        TextPosition {
            node: NodeId(node),
            character_index,
        }
    }

    #[test]
    fn a_line_becomes_a_run_with_its_characters_and_words() {
        let runs = runs(&[(0, "  Café au lait", true)]);
        let node = &runs.runs[0].node;
        assert_eq!(node.value(), Some("  Café au lait\n"));
        // "é" is two bytes; the line break is a character of its own.
        assert_eq!(
            node.character_lengths(),
            &[1, 1, 1, 1, 1, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1]
        );
        // The leading spaces are a word; each space belongs to the word before it.
        assert_eq!(node.word_starts(), &[2, 7, 10]);
    }

    #[test]
    fn graphemes_are_single_characters() {
        let runs = runs(&[(0, "e\u{301}👍🏽!", false)]);
        assert_eq!(runs.runs[0].node.character_lengths(), &[3, 8, 1]);
    }

    #[test]
    fn long_lines_are_split_into_runs_of_255_characters_at_words() {
        let line = "word ".repeat(120);
        let runs = runs(&[(0, &line, true)]);
        assert_eq!(runs.runs.len(), 3);
        let lengths: Vec<usize> = runs
            .runs
            .iter()
            .map(|run| run.node.character_lengths().len())
            .collect();
        assert!(lengths.iter().all(|&n| n <= 255), "{lengths:?}");
        assert_eq!(lengths.iter().sum::<usize>(), 601);
        // Each run starts at a word, and they make the line again.
        assert!(runs.runs[1].node.value().unwrap().starts_with("word"));
        assert_eq!(runs.text(), format!("{line}\n"));
        // Only the last run has the line break.
        assert!(runs.runs[2].newline && !runs.runs[0].newline);
    }

    #[test]
    fn a_line_without_words_is_cut_at_255() {
        let line = "x".repeat(600);
        let runs = runs(&[(0, &line, false)]);
        let lengths: Vec<usize> = runs
            .runs
            .iter()
            .map(|run| run.node.character_lengths().len())
            .collect();
        assert_eq!(lengths, [255, 255, 90]);
    }

    #[test]
    fn offsets_map_to_positions_and_back() {
        // "ab\n" at 10, "cd" at 13 (the document's last line).
        let runs = runs(&[(10, "ab", true), (13, "cd", false)]);
        assert_eq!(runs.position_of(10), Some(position(0, 0)));
        // At the end of a line with a line break, the caret is on the break.
        assert_eq!(runs.position_of(12), Some(position(0, 2)));
        assert_eq!(runs.position_of(13), Some(position(1, 0)));
        // At the very end, after the last character.
        assert_eq!(runs.position_of(15), Some(position(1, 2)));
        for offset in [10, 11, 12, 13, 14, 15] {
            let back = runs.offset_of(runs.position_of(offset).unwrap());
            assert_eq!(back, Some(offset));
        }
    }

    #[test]
    fn offsets_outside_the_runs_are_clamped() {
        let runs = runs(&[(10, "ab", true), (20, "cd", true)]);
        assert_eq!(runs.position_of(0), Some(position(0, 0)));
        // In a gap (a folded section), the start of the next run.
        assert_eq!(runs.position_of(15), Some(position(1, 0)));
        assert_eq!(runs.position_of(99), Some(position(1, 2)));
    }

    #[test]
    fn the_end_of_a_wrapped_row_is_the_start_of_the_next() {
        // One line wrapped into "abc " and "def".
        let mut runs = TextRuns::default();
        runs.push_line((0, 0), 0, "abc ", false, None);
        runs.push_line((0, 1), 4, "def", true, None);
        runs.ids = vec![NodeId(0), NodeId(1)];
        assert_eq!(runs.position_of(4), Some(position(1, 0)));
        assert_eq!(runs.position_of(3), Some(position(0, 3)));
    }

    #[test]
    fn positions_come_from_the_layout() {
        let x_of = |offset: usize| gpui::px(offset as f32 * 10.);
        let geometry = LineGeometry {
            origin: gpui::point(gpui::px(100.), gpui::px(50.)),
            top: gpui::px(20.),
            height: gpui::px(18.),
            x_of: &x_of,
            scale: 2.,
        };
        let mut runs = TextRuns::default();
        runs.push_line((0, 0), 0, "ab", true, Some(&geometry));
        let node = &runs.runs[0].node;
        assert_eq!(node.character_positions(), Some(&[0., 20., 40.][..]));
        assert_eq!(node.character_widths(), Some(&[20., 20., 0.][..]));
        let bounds = node.bounds().unwrap();
        assert_eq!(
            (bounds.x0, bounds.y0, bounds.x1, bounds.y1),
            (200., 140., 240., 176.)
        );
    }

    #[test]
    fn an_empty_line_has_just_its_break() {
        let runs = runs(&[(0, "", true), (1, "", false)]);
        assert_eq!(runs.runs[0].node.character_lengths(), &[1]);
        assert_eq!(runs.runs[1].node.character_lengths(), &[] as &[u8]);
        assert_eq!(runs.position_of(0), Some(position(0, 0)));
        assert_eq!(runs.position_of(1), Some(position(1, 0)));
    }
}
