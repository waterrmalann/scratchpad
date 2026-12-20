//! Regular expressions in find and replace (ADR 0197): line by line or across lines, empty matches,
//! line breaks written as CRLF, replacements with groups, and limits.

use std::time::Duration;

use proptest::prelude::*;
use regex_automata::Input;
use regex_automata::meta::Regex;
use regex_automata::util::syntax;
use scratchpad_editor::search::CaseSensitivity::{Insensitive, Sensitive};
use scratchpad_editor::search::{
    self, CaseSensitivity, Limits, Pattern, Query, SearchOptions, is_multiline_pattern,
};
use scratchpad_editor::{ByteOffset, Editor, LineEnding, Selection};

fn ranges(text: &str, pattern: &str) -> Vec<(usize, usize)> {
    Pattern::new(pattern, Insensitive)
        .unwrap()
        .find_all(text)
        .into_iter()
        .map(|r| (r.start.0, r.end.0))
        .collect()
}

fn matched<'a>(text: &'a str, pattern: &str) -> Vec<&'a str> {
    ranges(text, pattern)
        .into_iter()
        .map(|(start, end)| &text[start..end])
        .collect()
}

fn regex(pattern: &str) -> Query {
    Query::new(
        pattern,
        SearchOptions {
            case: Insensitive,
            regex: true,
        },
    )
    .unwrap()
}

/// Replaces every match of `pattern` in `text` and returns the text after.
fn replaced(text: &str, pattern: &str, replacement: &str) -> String {
    let mut editor = Editor::from_text(text);
    editor.replace_all_matching(&regex(pattern), replacement);
    editor.buffer().normalized_text()
}

#[test]
fn a_pattern_is_multiline_as_in_vs_code() {
    for multiline in ["a\\nb", "\\r", "x\\W", "a\nb", "\\n"] {
        assert!(is_multiline_pattern(multiline), "{multiline:?}");
    }
    for single in ["a\\sb", "[^a]", "\\w+", "\\\\n", "a\\", "", "\\N"] {
        assert!(!is_multiline_pattern(single), "{single:?}");
    }
}

#[test]
fn a_pattern_without_a_line_break_matches_within_lines() {
    // `\s` and `[^z]` match a line break, but are confined to a line, as in VS Code.
    assert_eq!(matched("a \nb a b", "a\\s*b"), ["a b"]);
    assert_eq!(matched("ab\ncd\n\nef", "[^z]+"), ["ab", "cd", "ef"]);
    // A match across the break would hide the one on the second line.
    assert_eq!(matched("a1\na2b", "a[^z]*b"), ["a2b"]);
    assert_eq!(matched("one\ntwo", "o.*"), ["one", "o"]);
}

#[test]
fn a_pattern_with_a_line_break_matches_across_lines() {
    assert_eq!(ranges("xa\nb", "a\\nb"), [(1, 4)]);
    assert_eq!(matched("one\ntwo\n\nthree", "\\w+\\n\\w+"), ["one\ntwo"]);
    // `\W` matches line breaks, so it is searched across lines.
    assert_eq!(matched("a\n\nb", "a\\W+b"), ["a\n\nb"]);
}

#[test]
fn crlf_in_a_pattern_matches_line_breaks() {
    let text = "one\ntwo\n";
    assert_eq!(ranges(text, "\\r\\n"), [(3, 4), (7, 8)]);
    assert_eq!(ranges(text, "\\r?\\n"), [(3, 4), (7, 8)]);
    assert_eq!(ranges(text, "\\r*\\n"), [(3, 4), (7, 8)]);
    assert_eq!(matched(text, "e\\r\\nt"), ["e\nt"]);
    assert_eq!(matched(text, "(\\r\\n|x)t"), ["\nt"]);
    // In a class it is one of the chars; elsewhere it matches nothing: there is no `\r` in the text.
    assert_eq!(ranges(text, "[\\r\\n]+"), [(3, 4), (7, 8)]);
    assert!(ranges(text, "\\r").is_empty());
    assert!(ranges(text, "o\\r").is_empty());
    // An escaped backslash before an `r` is not a carriage return.
    assert_eq!(matched("a\\r\nb", "\\\\r\\n"), ["\\r\n"]);
    // A file with CRLF line breaks is searched as it is shown.
    let editor = Editor::from_text("one\r\ntwo\r\n");
    assert_eq!(editor.buffer().line_ending(), LineEnding::Crlf);
    let text = editor.buffer().normalized_text();
    assert_eq!(matched(&text, "one\\r\\ntwo"), ["one\ntwo"]);
}

#[test]
fn anchors_and_boundaries_match_at_each_line() {
    assert_eq!(ranges("ab\ncd", "^"), [(0, 0), (3, 3)]);
    assert_eq!(ranges("ab\ncd", "$"), [(2, 2), (5, 5)]);
    assert_eq!(ranges("ab\ncd\n", "^\\w"), [(0, 1), (3, 4)]);
    assert_eq!(ranges("", "^"), [(0, 0)]);
    assert_eq!(ranges("ab cd", "\\b"), [(0, 0), (2, 2), (3, 3), (5, 5)]);
    // Across lines too.
    assert_eq!(matched("ab\ncd", "b$\\n^c"), ["b\nc"]);
    // `\A` and `\z` are the start and end of the text, not of each line.
    assert_eq!(ranges("ab\ncd", "\\A\\w"), [(0, 1)]);
    assert_eq!(ranges("ab\ncd", "\\w\\z"), [(4, 5)]);
}

#[test]
fn empty_matches_are_found_once_and_never_inside_a_letter() {
    // As in the regex crate (and sed): no empty match right where a match ends.
    assert_eq!(ranges("baac", "a*"), [(0, 0), (1, 3), (4, 4)]);
    assert_eq!(ranges("abc", "x*"), [(0, 0), (1, 1), (2, 2), (3, 3)]);
    // "e" and a combining accent are one letter; a cursor cannot go between them.
    assert_eq!(ranges("e\u{301}", "x*"), [(0, 0), (3, 3)]);
    // Multi-byte chars are matched with their byte offsets.
    assert_eq!(ranges("aéé b", "é+"), [(1, 5)]);
    assert_eq!(ranges("😀x", "x*"), [(0, 0), (4, 5)]);
}

#[test]
fn match_case_maps_to_case_sensitive_matching() {
    let find = |case: CaseSensitivity| Pattern::new("b.t", case).unwrap().find_all("bat BIT but");
    assert_eq!(find(Insensitive).len(), 3);
    assert_eq!(find(Sensitive).len(), 2);
}

#[test]
fn an_invalid_pattern_says_why() {
    let error = Pattern::new("(a", Insensitive).unwrap_err();
    assert_eq!(error.to_string(), "unclosed group");
    let options = SearchOptions {
        case: Insensitive,
        regex: true,
    };
    assert_eq!(
        Query::new("a{2,1}", options).unwrap_err().to_string(),
        "invalid repetition count range, the start must be <= the end"
    );
    assert!(Query::new("[a", options).is_err());
    assert!(Query::new("\\", options).is_err());
    // A pattern far too large to compile is an error too, not a stall or a crash.
    assert_eq!(
        Query::new("\\w{1000}{1000}", options)
            .unwrap_err()
            .to_string(),
        "the pattern is too large"
    );
    // As text, or empty, anything is a query; an empty one matches nothing.
    let text = SearchOptions::default();
    assert!(Query::new("(a", text).unwrap().find_all("(a").len() == 1);
    assert!(Query::new("", options).unwrap().find_all("abc").is_empty());
}

#[test]
fn a_search_stops_at_its_limits() {
    let pattern = Pattern::new("a", Insensitive).unwrap();
    let found = pattern.find_all_within(
        "aaaaa",
        Limits {
            max_matches: 3,
            time: None,
        },
    );
    assert_eq!((found.matches.len(), found.complete), (3, false));
    let found = pattern.find_all_within("aaa", Limits::NONE);
    assert_eq!((found.matches.len(), found.complete), (3, true));

    let text = "a b\n".repeat(600_000);
    for pattern in ["a", "b\\na"] {
        let found = Pattern::new(pattern, Insensitive).unwrap().find_all_within(
            &text,
            Limits {
                max_matches: usize::MAX,
                time: Some(Duration::ZERO),
            },
        );
        assert!(!found.complete, "{pattern}");
        assert!(found.matches.len() < 600_000, "{pattern}");
    }
}

#[test]
fn the_selection_escaped_finds_itself() {
    let text = "a.b*c (d) [e] {f} ^g$ h|i \\j? k+";
    let pattern = search::escape(text);
    assert_eq!(matched(&format!("x{text}x"), &pattern), [text]);
}

#[test]
fn replacements_take_groups_by_number_and_name() {
    let text = "ann@example bob@test";
    assert_eq!(
        replaced(text, "(\\w+)@(\\w+)", "$2:$1"),
        "example:ann test:bob"
    );
    assert_eq!(replaced(text, "(\\w+)@(\\w+)", "${2}0"), "example0 test0");
    assert_eq!(
        replaced(text, "(?P<user>\\w+)@(?<host>\\w+)", "${host}/$<user>"),
        "example/ann test/bob"
    );
    assert_eq!(replaced("cost 5", "\\d", "$$$0.00"), "cost $5.00");
    assert_eq!(replaced("ab", "a(b)", "[$&]"), "[ab]");
    // A group that does not exist is kept as written; `$12` is `$1` and "2" with one group.
    assert_eq!(replaced("ab", "a(b)", "$5 ${x} $12 $"), "$5 ${x} b2 $");
    // A group that did not take part is empty.
    assert_eq!(replaced("ab", "a(x)?b", "<$1>"), "<>");
}

#[test]
fn replacements_take_line_breaks_and_tabs() {
    assert_eq!(replaced("a,b", ",", "\\n"), "a\nb");
    assert_eq!(replaced("a,b", ",", "\\r\\n"), "a\nb");
    assert_eq!(replaced("a,b", ",", "\\t\\\\\\q"), "a\t\\\\qb");
    // Joining lines and swapping them, across lines.
    assert_eq!(
        replaced("one\ntwo\nthree", "\\r?\\n", ", "),
        "one, two, three"
    );
    assert_eq!(
        replaced("one\ntwo", "(\\w+)\\n(\\w+)", "$2\\n$1"),
        "two\none"
    );
}

#[test]
fn replace_all_inserts_at_empty_matches() {
    assert_eq!(replaced("a\nb", "^", "> "), "> a\n> b");
    assert_eq!(replaced("a\nb", "$", ";"), "a;\nb;");
    assert_eq!(replaced("baac", "a*", "-"), "-b-c-");
    assert_eq!(replaced("ab cd", "\\b", "|"), "|ab| |cd|");
    assert_eq!(replaced("", "^", "x"), "x");
}

#[test]
fn replace_all_with_groups_is_one_undo_step_and_keeps_the_cursor_in_place() {
    let original = "x=1, y=22, z=333";
    let mut editor = Editor::from_text(original);
    // The cursor after "y=2".
    editor.set_selection(Selection::cursor(ByteOffset(8)));
    let count = editor.replace_all_matching(&regex("(\\w)=(\\d+)"), "$2=$1");
    assert_eq!(count, 3);
    assert_eq!(editor.buffer().normalized_text(), "1=x, 22=y, 333=z");
    // Inside a match: after its replacement.
    assert_eq!(editor.selection(), Selection::cursor(ByteOffset(9)));
    assert!(editor.undo());
    assert_eq!(editor.buffer().normalized_text(), original);
    assert_eq!(editor.selection(), Selection::cursor(ByteOffset(8)));
    assert!(!editor.undo());
}

/// The matches of `pattern` found by searching each line on its own, with the text around it in
/// view: what line-by-line search means.
fn each_line(text: &str, pattern: &str) -> Vec<(usize, usize)> {
    let regex = Regex::builder()
        .syntax(
            syntax::Config::new()
                .multi_line(true)
                .case_insensitive(true),
        )
        .build(pattern)
        .unwrap();
    let mut matches = Vec::new();
    let mut start = 0;
    for line in text.split('\n') {
        let input = Input::new(text).range(start..start + line.len());
        matches.extend(regex.find_iter(input).map(|m| (m.start(), m.end())));
        start += line.len() + 1;
    }
    matches
}

#[test]
fn line_by_line_search_is_exact_over_more_than_one_window() {
    // Long enough for several of the windows the text is searched in.
    let text: String = (0..400_000)
        .map(|i| match i % 7 {
            0 => "a quick fox\n",
            1 => "\n",
            2 => "abba  baab ab\n",
            3 => "zzz café 日本語\n",
            _ => "b a b\n",
        })
        .collect();
    assert!(text.len() > 2 << 20);
    // With chars of two and three bytes, which the end of a window may fall in.
    for pattern in ["[^z]+", "a\\s*b", "ab", "^", "$", "b?", "a[^q]*b", "\\w+$"] {
        assert_eq!(
            ranges(&text, pattern),
            each_line(&text, pattern),
            "{pattern}"
        );
    }
}

#[test]
fn a_window_may_end_inside_a_char() {
    // The first window is 1 MiB, rounded up to the end of its line; here that point is inside "é".
    let text = format!("{}é\néé\n", "a".repeat((1 << 20) - 1));
    let start = (1 << 20) - 1;
    assert_eq!(
        ranges(&text, "é+"),
        [(start, start + 2), (start + 3, start + 7)]
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    /// Searching windows of many lines and falling back to single lines where a match crosses a line
    /// break finds exactly what searching each line on its own finds.
    #[test]
    fn line_by_line_search_matches_searching_each_line(
        text in "[ab \n]{0,40}",
        pattern in prop::sample::select(vec![
            "a+", "[^b]+", "a\\s*b", "\\s+", "b?", "^a", "a$", "[ab ]*", "\\bb", "(a|\\s)+b", "[^x]*?a",
        ]),
    ) {
        prop_assert_eq!(ranges(&text, pattern), each_line(&text, pattern));
    }

    /// Every match of any pattern is a valid range of the text, sorted and non-overlapping, and an empty
    /// one is not right after the previous match.
    #[test]
    fn matches_are_ordered_valid_ranges(
        text in "[aé \n\u{301}]{0,30}",
        pattern in prop::sample::select(vec![
            "a*", "\\b", "$", "^", "\\W*", "é|a", "[^a]*", "(?s).", "\\n?", "\\B",
        ]),
    ) {
        let mut previous: Option<(usize, usize)> = None;
        for (start, end) in ranges(&text, pattern) {
            prop_assert!(text.is_char_boundary(start) && text.is_char_boundary(end));
            prop_assert!(start <= end);
            if let Some((previous_start, previous_end)) = previous {
                prop_assert!(previous_end <= start && previous_start < start);
            }
            previous = Some((start, end));
        }
    }
}
