//! Sections, which fold (ADR 0194): a heading and the lines after it up to the next heading of the same or a
//! higher level.
//!
//! A section heading is an ATX heading (`#` to `######`) at the very start of a line outside code, HTML blocks
//! and front matter. Those are exactly the region starts (ADR 0041) whose first bytes are a heading marker, so
//! the region scan keeps each region's heading level and finding where a section ends reads one byte per
//! region, with no parsing. Setext headings and headings in quotes or list items neither fold nor end sections.

use std::ops::Range;

use super::MarkdownState;
use crate::buffer::Buffer;
use crate::coords::ByteOffset;

/// Lines longer than this count as text when trailing blank lines are left out of a section, so a long line of
/// spaces is never copied to find out.
const MAX_BLANK_LINE: usize = 256;

/// The lines of a section, after its heading line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// What folding it hides: from the line after the heading to its last line that is not blank.
    pub body: Range<usize>,
    /// The line it ends before: the next section heading of its level or higher, or the line count.
    pub end: usize,
}

impl MarkdownState {
    /// The level (1 to 6) of the section heading on `line`, or `None` if the line heads no section.
    pub fn section_level(&mut self, buffer: &Buffer, line: usize) -> Option<u8> {
        self.section_heading(buffer, line).map(|(_, level)| level)
    }

    /// The lines folding the section headed by `line` hides: from the line after the heading to the last
    /// non-blank line before the next section heading of the same or a higher level (a level number no larger),
    /// or before the end of the note. Blank lines at its end stay visible, as the gap before the next heading.
    /// Empty when the section has only blank lines; `None` when `line` heads no section.
    pub fn section_body(&mut self, buffer: &Buffer, line: usize) -> Option<Range<usize>> {
        self.section(buffer, line).map(|section| section.body)
    }

    /// The section headed by `line`: its [body](Self::section_body) and where it ends.
    pub fn section(&mut self, buffer: &Buffer, line: usize) -> Option<Section> {
        let (index, level) = self.section_heading(buffer, line)?;
        // `next` in 1..=level, as one comparison (0 wraps to 255), which compiles to a vector scan.
        let end = match self.levels[index + 1..]
            .iter()
            .position(|&next| next.wrapping_sub(1) < level)
        {
            Some(after) => buffer.line_of(ByteOffset(self.starts[index + 1 + after])),
            None => buffer.line_count(),
        };
        let mut body_end = end;
        while body_end > line + 1 && is_blank(buffer, body_end - 1) {
            body_end -= 1;
        }
        Some(Section {
            body: line + 1..body_end,
            end,
        })
    }

    /// The heading of the innermost section `line` is in: `line` itself if it is a section heading, else the
    /// nearest one above it. `None` above the first heading.
    pub fn section_around(&mut self, buffer: &Buffer, line: usize) -> Option<usize> {
        self.sync(buffer);
        let line = line.min(buffer.line_count().saturating_sub(1));
        let index = self.region_index(buffer.line_start(line).0);
        let front_matter_end = self.front_matter_end(buffer);
        (0..=index)
            .rev()
            .take_while(|&index| self.starts[index] >= front_matter_end)
            .find(|&index| self.levels[index] != 0)
            .map(|index| buffer.line_of(ByteOffset(self.starts[index])))
    }

    /// The lines of every section heading, in order.
    pub fn section_headings(&mut self, buffer: &Buffer) -> Vec<usize> {
        self.sync(buffer);
        let front_matter_end = self.front_matter_end(buffer);
        self.starts
            .iter()
            .zip(&self.levels)
            .filter(|&(&start, &level)| level != 0 && start >= front_matter_end)
            .map(|(&start, _)| buffer.line_of(ByteOffset(start)))
            .collect()
    }

    /// The region `line` starts and its heading level, if it is a section heading.
    fn section_heading(&mut self, buffer: &Buffer, line: usize) -> Option<(usize, u8)> {
        self.sync(buffer);
        if line >= buffer.line_count() {
            return None;
        }
        let start = buffer.line_start(line).0;
        let index = self.starts.partition_point(|&region| region < start);
        if self.starts.get(index) != Some(&start) || self.levels[index] == 0 {
            return None;
        }
        // A `# comment` in YAML front matter is no heading. Front matter is at most 64 KB from the start.
        let in_front_matter =
            start <= super::MAX_FRONT_MATTER_BYTES + 9 && start < self.front_matter_end(buffer);
        (!in_front_matter).then_some((index, self.levels[index]))
    }
}

fn is_blank(buffer: &Buffer, line: usize) -> bool {
    let range = buffer.line_start(line)..buffer.line_end(line);
    range.end.0 - range.start.0 <= MAX_BLANK_LINE && buffer.text_for_range(range).trim().is_empty()
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::Editor;
    use crate::markdown::DecorationKind;

    fn sections(text: &str) -> Vec<(usize, u8, Range<usize>)> {
        let buffer = Buffer::from_text(text);
        let mut markdown = MarkdownState::new(&buffer);
        (0..buffer.line_count())
            .filter_map(|line| {
                let level = markdown.section_level(&buffer, line)?;
                Some((line, level, markdown.section_body(&buffer, line)?))
            })
            .collect()
    }

    #[test]
    fn a_section_runs_to_the_next_heading_of_its_level_or_higher() {
        let text = "# A\na\n## B\nb\n### C\nc\n## D\nd\n\n# E\ne";
        assert_eq!(
            sections(text),
            [
                (0, 1, 1..8),
                (2, 2, 3..6),
                (4, 3, 5..6),
                (6, 2, 7..8),
                (9, 1, 10..11),
            ]
        );
    }

    #[test]
    fn trailing_blank_lines_stay_visible_and_a_section_of_blanks_is_empty() {
        assert_eq!(
            sections("# A\n\ntext\n\n  \n# B\n\n\n"),
            [(0, 1, 1..3), (5, 1, 6..6)]
        );
    }

    #[test]
    fn only_atx_headings_at_the_line_start_outside_code_and_front_matter_count() {
        let text = "---\ntitle: x\n# yaml comment\n---\n> # quoted\n- # in a list\n```\n# code\n```\n#tag\n Title\n===\n";
        assert_eq!(sections(text), []);
        let text = "#\n###### six\n####### seven\n";
        assert_eq!(sections(text), [(0, 1, 1..3), (1, 6, 2..3)]);
    }

    #[test]
    fn the_section_around_a_line_is_the_nearest_heading_at_or_above_it() {
        let buffer = Buffer::from_text("---\ntitle: x\n---\nintro\n# A\na\n## B\nb\n");
        let mut markdown = MarkdownState::new(&buffer);
        let around: Vec<_> = (0..9)
            .map(|line| markdown.section_around(&buffer, line))
            .collect();
        assert_eq!(
            around,
            [
                None,
                None,
                None,
                None,
                Some(4),
                Some(4),
                Some(6),
                Some(6),
                Some(6)
            ]
        );
        assert_eq!(markdown.section_headings(&buffer), [4, 6]);
    }

    #[test]
    fn headings_follow_edits() {
        let mut editor = Editor::from_text("# A\na\n# B\nb");
        let mut markdown = MarkdownState::new(editor.buffer());
        assert_eq!(markdown.section_body(editor.buffer(), 0), Some(1..2));
        // `# B` becomes `## B`, inside A's section.
        editor.replace_range(ByteOffset(6)..ByteOffset(6), "#");
        assert_eq!(markdown.section_body(editor.buffer(), 0), Some(1..4));
        assert_eq!(markdown.section_level(editor.buffer(), 2), Some(2));
        // A code fence opened above swallows both headings.
        editor.replace_range(ByteOffset(0)..ByteOffset(0), "```\n");
        assert_eq!(markdown.section_level(editor.buffer(), 1), None);
        assert_eq!(markdown.section_level(editor.buffer(), 3), None);
    }

    #[test]
    fn the_sections_changed_are_those_around_an_edit_or_all_those_a_code_fence_swallowed() {
        let mut editor = Editor::from_text("# A\na\n\n# B\nb\n\n# C\nc\n");
        let mut markdown = MarkdownState::new(editor.buffer());
        let since = editor.buffer().version();
        let changed = |markdown: &mut MarkdownState, editor: &Editor, since| {
            let range = markdown
                .sections_changed_since(editor.buffer(), since)
                .unwrap();
            let buffer = editor.buffer();
            buffer.line_of(range.start)..buffer.line_of(range.end)
        };
        assert_eq!(changed(&mut markdown, &editor, since), 0..0);
        // Typing in A's body: B and C did not change.
        editor.replace_range(ByteOffset(4)..ByteOffset(4), "x");
        assert!(changed(&mut markdown, &editor, since).end <= 3);
        // A fence opened above B makes B and C code, down to the end.
        let since = editor.buffer().version();
        let b = editor.buffer().line_start(3);
        editor.replace_range(b..b, "```\n");
        assert_eq!(
            changed(&mut markdown, &editor, since).end,
            editor.buffer().line_count() - 1
        );
        assert_eq!(markdown.section_level(editor.buffer(), 4), None);
        // Asked about a version it did not keep track from, it cannot tell.
        editor.replace_range(ByteOffset(0)..ByteOffset(0), "x");
        assert_eq!(
            markdown.sections_changed_since(editor.buffer(), since),
            None
        );
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(2048))]

        /// Section headings are ATX headings at a line start that parsing the whole document finds, and all of
        /// them unless a line may open an HTML block or the nesting is unusual, where the region scan is conservative
        /// (ADR 0041).
        #[test]
        fn section_headings_are_the_documents_top_level_atx_headings(
            lines in prop::collection::vec(super::super::tests::line(), 0..14),
        ) {
            let text = lines.join("\n");
            let buffer = Buffer::from_text(&text);
            let mut markdown = MarkdownState::new(&buffer);
            let front_matter_end = markdown.front_matter_end(&buffer);
            let headings: Vec<(usize, u8)> = markdown
                .decorations(&buffer, ByteOffset(0)..buffer.end())
                .into_iter()
                .filter_map(|d| match d.kind {
                    DecorationKind::Heading { level } => Some((d.range.start, level)),
                    _ => None,
                })
                .filter(|(start, _)| {
                    let line = buffer.line_of(*start);
                    *start == buffer.line_start(line)
                        && start.0 >= front_matter_end
                        // Not a setext heading whose text starts with `#`.
                        && super::super::blocks::heading_level(&buffer.line_text(line)) != 0
                })
                .map(|(start, level)| (buffer.line_of(start), level))
                .collect();
            let found: Vec<(usize, u8)> = (0..buffer.line_count())
                .filter_map(|line| Some((line, markdown.section_level(&buffer, line)?)))
                .collect();
            for heading in &found {
                prop_assert!(headings.contains(heading), "{:?}: {:?} not in {:?}", text, heading, headings);
            }
            // After a line starting with `<` (indented or not), which may open an HTML block that swallows headings, the scan
            // starts no region before a blank line, so a heading there is missed.
            // Nor where the nesting cannot be told from the lines, where it starts no more regions at all.
            let mut scanner = super::super::blocks::Scanner::default();
            for line in &lines {
                scanner.starts_region(line);
            }
            if !scanner.uncertain() && !lines.iter().any(|line| line.trim_start().starts_with('<')) {
                prop_assert_eq!(&found, &headings, "{:?}", text);
            }
        }

        /// A section that does not meet the lines `sections_changed_since` reports is the section it was
        /// before the edits, moved with the text: what lets the folds work out only the sections an edit touched.
        #[test]
        fn sections_away_from_the_changed_text_only_move(
            lines in prop::collection::vec(super::super::tests::line(), 0..14),
            edits in prop::collection::vec(
                ((0..200usize, 0..20usize, super::super::tests::atoms(4)), any::<bool>()),
                1..6,
            ),
        ) {
            let mut editor = Editor::from_text(&lines.join("\n"));
            let mut markdown = MarkdownState::new(editor.buffer());
            let since = editor.buffer().version();
            prop_assert_eq!(markdown.sections_changed_since(editor.buffer(), since), Some(ByteOffset(0)..ByteOffset(0)));
            // Each section as the bytes where its heading, body end and end lines start (`None`: the end of the note).
            let before: Vec<[Option<usize>; 3]> = {
                let buffer = editor.buffer();
                let start = |line: usize| (line < buffer.line_count()).then(|| buffer.line_start(line).0);
                markdown
                    .section_headings(buffer)
                    .into_iter()
                    .filter_map(|line| {
                        let section = markdown.section(buffer, line)?;
                        Some([start(line), start(section.body.end), start(section.end)])
                    })
                    .collect()
            };
            for ((at, len, text), query) in &edits {
                editor.replace_range(ByteOffset(*at)..ByteOffset(at + len), text);
                if *query {
                    markdown.section_headings(editor.buffer());
                }
            }
            let buffer = editor.buffer();
            let changed = markdown.sections_changed_since(buffer, since).unwrap();
            prop_assume!(!changed.is_empty());
            prop_assert_eq!(markdown.sections_changed_since(buffer, since), None);
            let first = buffer.line_of(changed.start);
            let last = buffer.line_of(ByteOffset(changed.end.0 - 1));
            for positions in &before {
                // Each position through every change, unless one replaced the text there.
                let moved = positions.map(|position| match position {
                    None => Some(buffer.line_count()),
                    Some(position) => buffer
                        .changes_since(since)
                        .unwrap()
                        .try_fold(position, |at, change| {
                            if at < change.start.0 {
                                Some(at)
                            } else if at >= change.old_end.0 {
                                Some(at - change.old_end.0 + change.new_end.0)
                            } else {
                                None
                            }
                        })
                        .map(|at| buffer.line_of(ByteOffset(at))),
                });
                let [Some(heading), Some(body_end), Some(end)] = moved else {
                    continue;
                };
                if heading > last || end < first {
                    prop_assert_eq!(
                        markdown.section(buffer, heading),
                        Some(Section { body: heading + 1..body_end, end }),
                        "{:?} -> {:?}, changed {:?}", lines.join("\n"), buffer.text_for_range(ByteOffset(0)..buffer.end()), changed
                    );
                }
            }
        }
    }
}
