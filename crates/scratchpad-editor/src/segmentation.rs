//! Unicode text segmentation: grapheme clusters and words (UAX #29) and line break opportunities
//! (UAX #14), from ICU4X's `icu_segmenter`, which GPUI already links for its own line wrapping.
//! See ADR 0199.
//!
//! Only the rule-based segmenters are used, the ones GPUI uses too. The dictionaries and LSTM
//! models that find words in Chinese, Japanese, Thai, Khmer, Lao and Burmese are megabytes, so in
//! those scripts a run of letters without spaces is one word. Lines still break between CJK
//! characters (UAX #14 allows it everywhere but before closing punctuation and the like); a Thai
//! run wraps at grapheme boundaries.
//!
//! The segmenters are constants built from data compiled into the binary: creating one costs
//! nothing, and segmenting allocates nothing.

use std::ops::Range;

use icu_segmenter::options::{LineBreakOptions, WordBreakInvariantOptions};
use icu_segmenter::{
    GraphemeClusterSegmenter, GraphemeClusterSegmenterBorrowed, LineSegmenter,
    LineSegmenterBorrowed, WordSegmenter, WordSegmenterBorrowed,
};

pub(crate) const GRAPHEMES: GraphemeClusterSegmenterBorrowed<'static> =
    GraphemeClusterSegmenter::new();
const WORDS: WordSegmenterBorrowed<'static> =
    WordSegmenter::new_for_non_complex_scripts(WordBreakInvariantOptions::default());
// Strict line breaking (the default), as GPUI's wrapper uses: it shares the same data.
const LINES: LineSegmenterBorrowed<'static> =
    LineSegmenter::new_for_non_complex_scripts(LineBreakOptions::default());

/// The grapheme cluster boundaries of `text`, ascending: 0, then the end of every cluster.
pub fn grapheme_boundaries(text: &str) -> impl Iterator<Item = usize> + '_ {
    GRAPHEMES.segment_str(text)
}

/// The offsets in `text` (one line, without its line break) where UAX #14 lets a row start,
/// ascending: 0, every break opportunity, and `text.len()`.
pub fn line_break_opportunities(text: &str) -> impl Iterator<Item = usize> + '_ {
    LINES.segment_str(text)
}

/// What a [`word_runs`] run is made of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WordKind {
    /// A word of UAX #29: letters or digits, with the apostrophes, decimal points and underscores
    /// inside them (`don't`, `3.14`, `foo_bar`). A run of Chinese or Japanese is one word.
    Word,
    /// Whitespace, including line breaks.
    Space,
    /// Anything else: punctuation, symbols and emoji.
    Punctuation,
}

/// The runs that word motions, word deletion and double-click work by: each word, each run of
/// whitespace and each run of punctuation, in order and covering all of `text`.
///
/// Words are UAX #29's, tailored in one way: a full stop or colon between letters ends a word, so
/// `foo.bar`, `notes.md` and `example.com` are two words and a punctuation run. A decimal point
/// between digits stays inside the number (`3.14`).
pub fn word_runs(text: &str) -> impl Iterator<Item = (Range<usize>, WordKind)> + '_ {
    let mut segments = word_segments(text).peekable();
    std::iter::from_fn(move || {
        let (mut run, kind) = segments.next()?;
        if kind != WordKind::Word {
            while let Some((next, _)) = segments.next_if(|&(_, next)| next == kind) {
                run.end = next.end;
            }
        }
        Some((run, kind))
    })
}

/// UAX #29 word segments, split at a full stop or colon between letters.
fn word_segments(text: &str) -> impl Iterator<Item = (Range<usize>, WordKind)> + '_ {
    let mut boundaries = WORDS.segment_str(text).iter_with_word_type();
    let mut start = boundaries.next().map_or(0, |(start, _)| start);
    // The rest of a word after a split: a separator and the word after it.
    let mut pending: [Option<Range<usize>>; 2] = [None, None];
    std::iter::from_fn(move || {
        if let Some(separator) = pending[0].take() {
            return Some((separator, WordKind::Punctuation));
        }
        let segment = match pending[1].take() {
            Some(rest) => rest,
            None => {
                let (end, word_type) = boundaries.next()?;
                let segment = start..end;
                start = end;
                if !word_type.is_word_like() {
                    let kind = if text[segment.clone()].starts_with(char::is_whitespace) {
                        WordKind::Space
                    } else {
                        WordKind::Punctuation
                    };
                    return Some((segment, kind));
                }
                segment
            }
        };
        if let Some(at) = separator_in(&text[segment.clone()]) {
            let at = segment.start + at;
            pending = [Some(at..at + 1), Some(at + 1..segment.end)];
            return Some((segment.start..at, WordKind::Word));
        }
        Some((segment, WordKind::Word))
    })
}

/// The first `.` or `:` in `word` that UAX #29 kept between letters rather than digits.
fn separator_in(word: &str) -> Option<usize> {
    word.match_indices(['.', ':'])
        .map(|(at, _)| at)
        .find(|&at| {
            at > 0
                && at + 1 < word.len()
                && !word[..at].chars().next_back().is_some_and(char::is_numeric)
        })
}

/// Whether a word segment starts between `before` and `after` when nothing else is known: false
/// where `after` is a mark or format char that UAX #29 attaches to `before`.
pub(crate) fn starts_word_segment(before: char, after: char) -> bool {
    if after.is_ascii() && !(before == '\r' && after == '\n') {
        return true;
    }
    let mut buffer = [0; 8];
    let before_len = before.encode_utf8(&mut buffer).len();
    let after_len = after.encode_utf8(&mut buffer[before_len..]).len();
    let pair = std::str::from_utf8(&buffer[..before_len + after_len]).unwrap_or_default();
    WORDS
        .segment_str(pair)
        .any(|boundary| boundary == before_len)
}

/// Ctrl+Right from `offset` in `text`: past any whitespace, then to the end of the next run.
pub fn next_word_end(text: &str, offset: usize) -> usize {
    let mut runs = word_runs(text).skip_while(|(run, _)| run.end <= offset);
    match runs.next() {
        None => offset,
        Some((space, WordKind::Space)) => runs.next().map_or(space.end, |(run, _)| run.end),
        Some((run, _)) => run.end,
    }
}

/// Ctrl+Left from `offset` in `text`: back past any whitespace, then to the start of the run
/// before it.
pub fn previous_word_start(text: &str, offset: usize) -> usize {
    let mut last = None;
    let mut before_last = None;
    for (run, kind) in word_runs(text).take_while(|(run, _)| run.start < offset) {
        before_last = last.replace((run, kind));
    }
    match last {
        None => offset,
        Some((space, WordKind::Space)) => before_last.map_or(space.start, |(run, _)| run.start),
        Some((run, _)) => run.start,
    }
}

/// The run at `offset` in `text`: the one starting there or around it, else the one ending there.
pub fn word_run_at(text: &str, offset: usize) -> Option<(Range<usize>, WordKind)> {
    let mut ending_here = None;
    for (run, kind) in word_runs(text) {
        if run.start > offset {
            break;
        }
        if offset < run.end {
            return Some((run, kind));
        }
        ending_here = Some((run, kind));
    }
    ending_here.filter(|(run, _)| run.end == offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runs(text: &str) -> Vec<(&str, WordKind)> {
        word_runs(text)
            .map(|(run, kind)| (&text[run], kind))
            .collect()
    }

    #[test]
    fn words_keep_apostrophes_decimal_points_and_underscores() {
        use WordKind::*;
        assert_eq!(
            runs("don't stop: 3.14, 1,000 foo_bar!?"),
            [
                ("don't", Word),
                (" ", Space),
                ("stop", Word),
                (":", Punctuation),
                (" ", Space),
                ("3.14", Word),
                (",", Punctuation),
                (" ", Space),
                ("1,000", Word),
                (" ", Space),
                ("foo_bar", Word),
                ("!?", Punctuation),
            ]
        );
    }

    #[test]
    fn a_full_stop_or_colon_between_letters_ends_a_word() {
        use WordKind::*;
        assert_eq!(
            runs("foo.bar(baz); a:b.c"),
            [
                ("foo", Word),
                (".", Punctuation),
                ("bar", Word),
                ("(", Punctuation),
                ("baz", Word),
                (");", Punctuation),
                (" ", Space),
                ("a", Word),
                (":", Punctuation),
                ("b", Word),
                (".", Punctuation),
                ("c", Word),
            ]
        );
    }

    #[test]
    fn runs_of_cjk_are_words_and_emoji_punctuation() {
        use WordKind::*;
        assert_eq!(
            runs("日本語の文章 カタカナ 👍🏽!"),
            [
                ("日本語の文章", Word),
                (" ", Space),
                ("カタカナ", Word),
                (" ", Space),
                ("👍🏽!", Punctuation),
            ]
        );
    }

    #[test]
    fn runs_cover_the_text() {
        for text in ["", " ", "\t a \u{a0}b\u{301}.", "…—“quoted”", "a\u{200d}"] {
            let mut end = 0;
            for (run, _) in word_runs(text) {
                assert_eq!(run.start, end, "{text:?}");
                assert!(run.end > run.start, "{text:?}");
                end = run.end;
            }
            assert_eq!(end, text.len(), "{text:?}");
        }
    }

    #[test]
    fn word_steps_skip_whitespace_then_take_one_run() {
        let text = "let x = foo.bar(baz);  ";
        let mut offset = 0;
        let mut stops = vec![];
        while offset < text.len() {
            offset = next_word_end(text, offset);
            stops.push(offset);
        }
        assert_eq!(stops, [3, 5, 7, 11, 12, 15, 16, 19, 21, 23]);
        let mut back = vec![];
        while offset > 0 {
            offset = previous_word_start(text, offset);
            back.push(offset);
        }
        assert_eq!(back, [19, 16, 15, 12, 11, 8, 6, 4, 0]);
    }

    #[test]
    fn the_run_at_an_offset_prefers_the_one_after_it() {
        let text = "ab  cd";
        assert_eq!(word_run_at(text, 0), Some((0..2, WordKind::Word)));
        assert_eq!(word_run_at(text, 2), Some((2..4, WordKind::Space)));
        assert_eq!(word_run_at(text, 6), Some((4..6, WordKind::Word)));
        assert_eq!(word_run_at("", 0), None);
    }

    #[test]
    fn line_breaks_follow_uax_14() {
        let breaks = |text| line_break_opportunities(text).collect::<Vec<_>>();
        assert_eq!(breaks("hello world"), [0, 6, 11]);
        assert_eq!(breaks("well-known"), [0, 5, 10]);
        // No break before closing punctuation, around a no-break space, or inside a number.
        assert_eq!(breaks("日本語。です"), [0, 3, 6, 12, 15, 18]);
        assert_eq!(breaks("10\u{a0}km -5"), [0, 7, 9]);
    }

    #[test]
    fn grapheme_boundaries_keep_clusters_whole() {
        let boundaries = |text| grapheme_boundaries(text).collect::<Vec<_>>();
        assert_eq!(boundaries("e\u{301}🇩🇪a"), [0, 3, 11, 12]);
        assert_eq!(boundaries(""), [0]);
    }
}
