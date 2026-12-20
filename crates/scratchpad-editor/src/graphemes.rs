//! Grapheme cluster boundaries over a rope.
//!
//! ICU4X's segmenter (ADR 0199) runs forwards over one `&str`, so [`Graphemes`] segments a stretch
//! of the rope around its offset, from a *safe point* before it to one after it. A boundary is a
//! safe point if it is one whatever precedes it, so segmenting from there finds the same boundaries
//! as segmenting the whole text. Stretches are short except across runs without safe points, which
//! keeps cursor movement cheap even on a single 10 MB line; a stretch is copied only when it spans
//! rope chunks.

use ropey::Rope;

use crate::segmentation::GRAPHEMES;

/// Stretches reach at least about this far in the direction of travel, so that a walk one grapheme
/// at a time segments each stretch once.
const STRETCH: usize = 256;

/// A position in a rope that steps from one grapheme cluster boundary to the next.
///
/// Walks of many steps (word motions, grapheme columns) must reuse one `Graphemes`: it keeps the
/// boundaries of the stretch it segmented. A fresh one per step makes walking a long run without
/// safe points (a line of flags, a cluster of a million combining marks) quadratic.
pub(crate) struct Graphemes<'a> {
    rope: &'a Rope,
    offset: usize,
    /// Every boundary in a stretch of the rope, ascending; the first and last are safe points.
    /// Empty until a step needs it.
    boundaries: Vec<usize>,
    /// The index of `offset` in `boundaries`, if it is there: steps from there need no search.
    index: Option<usize>,
    /// The stretch's text when it spans rope chunks.
    copy: String,
}

impl<'a> Graphemes<'a> {
    /// `offset` must be a char boundary within the rope.
    pub fn at(rope: &'a Rope, offset: usize) -> Self {
        Self {
            rope,
            offset,
            boundaries: Vec::new(),
            index: None,
            copy: String::new(),
        }
    }

    pub fn offset(&self) -> usize {
        self.offset
    }

    pub fn is_boundary(&mut self) -> bool {
        let offset = self.offset;
        if !self.covers(|first, last| first <= offset && offset <= last) {
            self.segment(
                self.safe_point_at_or_before(offset),
                self.safe_point_at_or_after(offset),
            );
        }
        self.index = self.boundaries.binary_search(&offset).ok();
        self.index.is_some()
    }

    /// Moves to the next boundary and returns it; `None` at the end of the rope.
    pub fn next(&mut self) -> Option<usize> {
        if let Some(i) = self.index
            && let Some(&next) = self.boundaries.get(i + 1)
        {
            self.index = Some(i + 1);
            self.offset = next;
            return Some(next);
        }
        let offset = self.offset;
        if offset >= self.rope.len_bytes() {
            return None;
        }
        if !self.covers(|first, last| first <= offset && offset < last) {
            self.segment(
                self.safe_point_at_or_before(offset),
                self.safe_point_at_or_after(offset + STRETCH),
            );
        }
        let i = self.boundaries.partition_point(|&b| b <= offset);
        self.index = Some(i);
        self.offset = self.boundaries[i];
        Some(self.offset)
    }

    /// Moves to the previous boundary and returns it; `None` at the start of the rope.
    pub fn prev(&mut self) -> Option<usize> {
        if let Some(i) = self.index
            && i > 0
        {
            self.index = Some(i - 1);
            self.offset = self.boundaries[i - 1];
            return Some(self.offset);
        }
        let offset = self.offset;
        if offset == 0 {
            return None;
        }
        if !self.covers(|first, last| first < offset && offset <= last) {
            self.segment(
                self.safe_point_at_or_before(offset.saturating_sub(STRETCH)),
                self.safe_point_at_or_after(offset),
            );
        }
        let i = self.boundaries.partition_point(|&b| b < offset) - 1;
        self.index = Some(i);
        self.offset = self.boundaries[i];
        Some(self.offset)
    }

    fn covers(&self, test: impl Fn(usize, usize) -> bool) -> bool {
        match (self.boundaries.first(), self.boundaries.last()) {
            (Some(&first), Some(&last)) => test(first, last),
            _ => false,
        }
    }

    /// Segments the rope from `start` to `end`, both safe points.
    fn segment(&mut self, start: usize, end: usize) {
        let slice = self.rope.byte_slice(start..end);
        let text = match slice.as_str() {
            Some(text) => text,
            None => {
                self.copy.clear();
                self.copy.extend(slice.chunks());
                &self.copy
            }
        };
        self.boundaries.clear();
        self.index = None;
        if text.is_ascii() {
            // Every ASCII char is a cluster of its own, but CR LF is one: the common case, without
            // the segmenter's table lookups.
            let bytes = text.as_bytes();
            self.boundaries.extend(
                (0..=bytes.len())
                    .filter(|&i| i == 0 || i == bytes.len() || bytes[i - 1..=i] != *b"\r\n")
                    .map(|i| start + i),
            );
        } else {
            self.boundaries
                .extend(GRAPHEMES.segment_str(text).map(|boundary| start + boundary));
        }
    }

    /// The char boundary at or before `byte`, at most the end of the rope.
    fn floor_char(&self, byte: usize) -> usize {
        let byte = byte.min(self.rope.len_bytes());
        self.rope.char_to_byte(self.rope.byte_to_char(byte))
    }

    /// The last safe point at or before `offset`.
    fn safe_point_at_or_before(&self, offset: usize) -> usize {
        let offset = self.floor_char(offset);
        let Some(mut after) = self.rope.get_char(self.rope.byte_to_char(offset)) else {
            return offset;
        };
        let mut before = self
            .rope
            .chars_at(self.rope.byte_to_char(offset))
            .reversed()
            .peekable();
        let mut point = offset;
        while let Some(c) = before.next() {
            if is_safe_point(before.peek().copied(), c, after) {
                return point;
            }
            point -= c.len_utf8();
            after = c;
        }
        0
    }

    /// The first safe point at or after `offset` (rounded down to a char boundary).
    fn safe_point_at_or_after(&self, offset: usize) -> usize {
        let offset = self.floor_char(offset);
        let char_index = self.rope.byte_to_char(offset);
        let mut before = self.rope.chars_at(char_index).reversed();
        let Some(mut last) = before.next() else {
            return offset;
        };
        let mut before_last = before.next();
        let mut point = offset;
        for c in self.rope.chars_at(char_index) {
            if is_safe_point(before_last, last, c) {
                return point;
            }
            before_last = Some(last);
            last = c;
            point += c.len_utf8();
        }
        point
    }
}

/// Whether `offset`, a char boundary in `text`, is a grapheme boundary. Reads `text` only between
/// the safe points around `offset`.
pub(crate) fn is_boundary_in(text: &str, offset: usize) -> bool {
    let Some(mut after) = text.get(offset..).and_then(|rest| rest.chars().next()) else {
        return true;
    };
    let mut start = offset;
    let mut before = text[..offset].chars().rev().peekable();
    while let Some(c) = before.next() {
        if is_safe_point(before.peek().copied(), c, after) {
            break;
        }
        start -= c.len_utf8();
        after = c;
    }
    if start == offset {
        return true;
    }
    let mut back = text[..offset].chars().rev();
    let (mut last, mut before_last) = (back.next().unwrap_or(' '), back.next());
    let mut end = offset;
    for c in text[offset..].chars() {
        if end > offset && is_safe_point(before_last, last, c) {
            break;
        }
        before_last = Some(last);
        last = c;
        end += c.len_utf8();
    }
    GRAPHEMES
        .segment_str(&text[start..end])
        .any(|boundary| start + boundary == offset)
}

/// Whether there is a grapheme boundary between `before` and `after` whatever precedes them, so
/// that segmentation can start there. `before_before` is the char before `before`, if any.
///
/// Most boundaries depend only on the two chars around them. The exceptions look further back:
/// regional indicators pair up from the start of their run, an emoji joins one before a zero-width
/// joiner, and an Indic consonant joins one before a virama (possibly with other marks between). So
/// a boundary is safe if its two chars break apart, `before` is neither a joiner nor a regional
/// indicator, and `before` is not a mark attached to the char before it, as a virama is.
fn is_safe_point(before_before: Option<char>, before: char, after: char) -> bool {
    if before == '\n' {
        return true;
    }
    if before.is_ascii() {
        return if after.is_ascii() {
            !(before == '\r' && after == '\n')
        } else {
            pair_breaks(before, after)
        };
    }
    before != '\u{200d}'
        && !('\u{1f1e6}'..='\u{1f1ff}').contains(&before)
        && pair_breaks(before, after)
        && before_before.is_none_or(|before_before| pair_breaks(before_before, before))
}

/// Whether two chars on their own are separate grapheme clusters.
fn pair_breaks(first: char, second: char) -> bool {
    let mut buffer = [0; 8];
    let first_len = first.encode_utf8(&mut buffer).len();
    let second_len = second.encode_utf8(&mut buffer[first_len..]).len();
    let pair = std::str::from_utf8(&buffer[..first_len + second_len]).unwrap_or_default();
    GRAPHEMES
        .segment_str(pair)
        .any(|boundary| boundary == first_len)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn str_boundaries(text: &str) -> Vec<usize> {
        GRAPHEMES.segment_str(text).collect()
    }

    /// Walking with one cursor, stepping with a fresh cursor each time, and testing every char boundary must all
    /// agree with `str` segmentation.
    fn assert_boundaries_match_str(text: &str) {
        let rope = Rope::from_str(text);
        let expected = str_boundaries(text);

        let mut walk = Graphemes::at(&rope, 0);
        let forward: Vec<usize> = [0]
            .into_iter()
            .chain(std::iter::from_fn(|| walk.next()))
            .collect();
        assert_eq!(forward, expected);
        let mut steps = vec![0];
        while let Some(next) = Graphemes::at(&rope, *steps.last().unwrap()).next() {
            steps.push(next);
        }
        assert_eq!(steps, expected);

        let mut walk = Graphemes::at(&rope, text.len());
        let mut backward: Vec<usize> = [text.len()]
            .into_iter()
            .chain(std::iter::from_fn(|| walk.prev()))
            .collect();
        backward.reverse();
        assert_eq!(backward, expected);
        let mut steps = vec![text.len()];
        while let Some(prev) = Graphemes::at(&rope, *steps.last().unwrap()).prev() {
            steps.push(prev);
        }
        steps.reverse();
        assert_eq!(steps, expected);

        let detected: Vec<usize> = text
            .char_indices()
            .map(|(i, _)| i)
            .chain([text.len()])
            .filter(|&i| Graphemes::at(&rope, i).is_boundary())
            .collect();
        assert_eq!(detected, expected);
    }

    /// Ropey chunks are around 1 KB, so a long run of multi-code-point clusters is guaranteed to put some of them
    /// across chunk boundaries, where stretches are copied.
    #[test]
    fn boundaries_match_str_segmentation_across_chunks() {
        let text = "e\u{301}👩‍👩‍👧‍👦🇩🇪a\u{20dd}\u{20dd}한\r\n🇫🇷🇩🇪🇫".repeat(400);
        assert!(
            Rope::from_str(&text).chunks().count() > 4,
            "test text must span several chunks"
        );
        assert_boundaries_match_str(&text);
        // An Arabic number sign (a prepended concatenation mark) before a line break at a chunk boundary.
        assert_boundaries_match_str(&"a\u{600}\n".repeat(751));
    }

    /// Code points whose segmentation depends on context: combining marks, joiners, emoji with modifiers,
    /// regional indicators, Hangul jamo, a prepended concatenation mark, Devanagari consonants and viramas (which
    /// join consonants into one cluster across marks) and CR/LF.
    const ATOMS: &[&str] = &[
        "a",
        "\u{301}",
        "\u{200d}",
        "👩",
        "🏽",
        "\u{1f1e9}",
        "\u{1f1ea}",
        "\u{1100}",
        "\u{1161}",
        "\u{11a8}",
        "\u{600}",
        "\u{915}\u{94d}",
        "\u{915}",
        "\u{94d}",
        "\r",
        "\n",
        "日",
    ];

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn walks_match_str_segmentation_for_hostile_text_spanning_chunks(
            unit in prop::collection::vec(prop::sample::select(ATOMS), 1..40),
            repeats in 50..200usize,
            moves in prop::collection::vec(any::<bool>(), 0..200),
            start in any::<prop::sample::Index>(),
        ) {
            let text = unit.concat().repeat(repeats);
            assert_boundaries_match_str(&text);

            // Changing direction mid-walk, including right after crossing a chunk.
            let rope = Rope::from_str(&text);
            let expected = str_boundaries(&text);
            let mut index = start.index(expected.len());
            let mut walk = Graphemes::at(&rope, expected[index]);
            for forward in moves {
                if forward {
                    prop_assert_eq!(walk.next(), expected.get(index + 1).copied());
                    index = (index + 1).min(expected.len() - 1);
                } else {
                    prop_assert_eq!(walk.prev(), index.checked_sub(1).map(|i| expected[i]));
                    index = index.saturating_sub(1);
                }
            }
        }
    }

    /// Without safe points (flags, one cluster of combining marks), a walk segments the run once, not once per step.
    #[test]
    fn walks_through_runs_without_safe_points_stay_linear() {
        for text in [
            "\u{1F1FA}\u{1F1F8}".repeat(131_072),
            format!("a{}b", "\u{301}".repeat(500_000)),
        ] {
            let rope = Rope::from_str(&text);
            let mut walk = Graphemes::at(&rope, 0);
            let mut steps = 0;
            while walk.next().is_some() {
                steps += 1;
            }
            while walk.prev().is_some() {
                steps += 1;
            }
            assert_eq!(steps, 2 * (str_boundaries(&text).len() - 1));
        }
    }

    #[test]
    fn boundaries_in_a_str_match_its_segmentation() {
        let text = "e\u{301}👩‍👩‍👧‍👦🇩🇪a\u{20dd}한\u{915}\u{94d}\u{915}🇫🇷🇩🇪🇫\n🇩🇪".repeat(3);
        let expected = str_boundaries(&text);
        for (offset, _) in text.char_indices().chain([(text.len(), ' ')]) {
            assert_eq!(
                is_boundary_in(&text, offset),
                expected.contains(&offset),
                "{offset}"
            );
        }
    }

    #[test]
    fn empty_rope_has_a_single_boundary() {
        let rope = Rope::new();
        let mut graphemes = Graphemes::at(&rope, 0);
        assert!(graphemes.is_boundary());
        assert_eq!(graphemes.prev(), None);
        assert_eq!(graphemes.next(), None);
    }
}
