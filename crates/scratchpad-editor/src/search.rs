//! In-document search (PLAN §29): the text of a query (ADR 0100) or a regular expression (ADR 0197).

use std::borrow::Cow;
use std::fmt;
use std::ops::Range;
use std::time::{Duration, Instant};

use regex_automata::meta::{BuildError, Regex};
use regex_automata::util::captures::Captures;
use regex_automata::util::syntax;
use regex_automata::{Anchored, Input, PatternID};
use unicode_segmentation::GraphemeCursor;

use crate::buffer::{TextChange, normalize_line_endings};
use crate::coords::ByteOffset;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CaseSensitivity {
    #[default]
    Insensitive,
    Sensitive,
}

/// How the find bar's query is matched.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SearchOptions {
    pub case: CaseSensitivity,
    /// The query is a regular expression (ADR 0197).
    pub regex: bool,
}

/// A query ready to search with: text to find as it is, or a compiled regular expression.
#[derive(Debug, Clone)]
pub enum Query {
    Text { text: String, case: CaseSensitivity },
    Regex(Pattern),
}

impl Query {
    /// Compiles `source` if it is a regular expression. An empty query matches nothing, as a
    /// regular expression too (it would match everywhere).
    pub fn new(source: &str, options: SearchOptions) -> Result<Self, PatternError> {
        Self::with_size_limit(source, options, DEFAULT_SIZE_LIMIT)
    }

    /// Like [`new`](Self::new), but a regular expression whose compiled form would take more than
    /// `bytes` is an error that [`PatternError::is_too_large`]. Compiling one near the default
    /// limit takes over 100 ms; the find bar compiles with a smaller limit while the query is
    /// typed, and larger patterns in the background.
    pub fn with_size_limit(
        source: &str,
        options: SearchOptions,
        bytes: usize,
    ) -> Result<Self, PatternError> {
        if options.regex && !source.is_empty() {
            Pattern::with_size_limit(source, options.case, bytes).map(Self::Regex)
        } else {
            Ok(Self::Text {
                text: source.to_owned(),
                case: options.case,
            })
        }
    }

    /// Every match in `text`, sorted and non-overlapping, as [`find_all`] or [`Pattern::find_all`].
    pub fn find_all(&self, text: &str) -> Vec<Range<ByteOffset>> {
        self.find_all_within(text, Limits::NONE).matches
    }

    /// Like [`find_all`](Self::find_all), but a regular expression stops at `limits`. Text is always
    /// searched to the end: it is fast, and has at most one match per char.
    pub fn find_all_within(&self, text: &str, limits: Limits) -> Found {
        match self {
            Self::Text { text: query, case } => Found {
                matches: find_all(text, query, *case),
                complete: true,
            },
            Self::Regex(pattern) => pattern.find_all_within(text, limits),
        }
    }
}

/// When a regular expression search gives up: after `max_matches`, or once it has run for `time`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_matches: usize,
    pub time: Option<Duration>,
}

impl Limits {
    pub const NONE: Self = Self {
        max_matches: usize::MAX,
        time: None,
    };
}

/// What a search within [`Limits`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    /// Sorted and non-overlapping.
    pub matches: Vec<Range<ByteOffset>>,
    /// False if the search stopped at a limit: there may be more matches after the last one.
    pub complete: bool,
}

/// Why a regular expression does not compile, in a few words ("unclosed group").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatternError {
    message: String,
    too_large: bool,
}

impl PatternError {
    fn new(error: &BuildError) -> Self {
        let (message, too_large) = if let Some(syntax) = error.syntax_error() {
            // The message quotes the pattern with a caret under the error, then ends with
            // "error: <what is wrong>".
            let message = syntax.to_string();
            let last = message.lines().last().unwrap_or_default();
            (
                last.strip_prefix("error: ").unwrap_or(last).to_owned(),
                false,
            )
        } else if error.size_limit().is_some() {
            ("the pattern is too large".to_owned(), true)
        } else {
            (error.to_string(), false)
        };
        Self { message, too_large }
    }

    /// The pattern is valid but compiles to more than the size limit.
    pub fn is_too_large(&self) -> bool {
        self.too_large
    }
}

impl fmt::Display for PatternError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for PatternError {}

/// A regular expression query (ADR 0197), matched as in VS Code: a pattern that can match a line
/// break ([`is_multiline_pattern`]) is matched in the whole text, any other line by line. Both
/// see the text around a match, so `^`, `$` and `\b` mean the same in either.
///
/// Matches use the byte offsets of [`find_all`]. Empty matches (`^`, `\b`, `a*`) are kept, except
/// those inside a grapheme cluster, where no cursor can be.
#[derive(Debug, Clone)]
pub struct Pattern {
    regex: Regex,
    multiline: bool,
}

/// The regex crate's default limit on the size of a compiled pattern: 10 MiB.
const DEFAULT_SIZE_LIMIT: usize = 10 << 20;
/// Searching line by line, the text is searched this many bytes (rounded up to whole lines) at a
/// time, so that a search can stop at its time limit.
const LINE_SEARCH_WINDOW_BYTES: usize = 1 << 20;
/// Searching the whole text, how many matches are found between looks at the clock.
const MATCHES_BETWEEN_CLOCK_CHECKS: usize = 1024;

impl Pattern {
    /// Compiles `source` with `^` and `$` matching at line breaks. `case` maps to case-insensitive
    /// matching (Unicode simple case folding).
    pub fn new(source: &str, case: CaseSensitivity) -> Result<Self, PatternError> {
        Self::with_size_limit(source, case, DEFAULT_SIZE_LIMIT)
    }

    /// See [`Query::with_size_limit`].
    pub fn with_size_limit(
        source: &str,
        case: CaseSensitivity,
        bytes: usize,
    ) -> Result<Self, PatternError> {
        let syntax = syntax::Config::new()
            .multi_line(true)
            .case_insensitive(case == CaseSensitivity::Insensitive);
        let regex = Regex::builder()
            .syntax(syntax)
            .configure(Regex::config().nfa_size_limit(Some(bytes)))
            .build(&without_carriage_returns(source))
            .map_err(|error| PatternError::new(&error))?;
        Ok(Self {
            regex,
            multiline: is_multiline_pattern(source),
        })
    }

    /// Whether this pattern is matched in the whole text rather than line by line.
    pub fn is_multiline(&self) -> bool {
        self.multiline
    }

    /// All matches in `text`, left to right, as the regex crate finds them: after a match, an
    /// empty match where it ends is skipped (`a*` in "baac" matches before "b", "aa" and after "c").
    pub fn find_all(&self, text: &str) -> Vec<Range<ByteOffset>> {
        self.find_all_within(text, Limits::NONE).matches
    }

    /// Like [`find_all`](Self::find_all), stopping at `limits`.
    pub fn find_all_within(&self, text: &str, limits: Limits) -> Found {
        let mut search = Collector {
            text,
            matches: Vec::new(),
            max_matches: limits.max_matches,
            deadline: limits.time.map(|time| Instant::now() + time),
        };
        let complete = if self.multiline {
            self.find_in_whole_text(&mut search)
        } else {
            self.find_line_by_line(&mut search)
        };
        Found {
            matches: search.matches,
            complete,
        }
    }

    fn find_in_whole_text(&self, search: &mut Collector) -> bool {
        for (i, found) in self.regex.find_iter(search.text).enumerate() {
            if !search.push(found.range()) {
                return false;
            }
            if i % MATCHES_BETWEEN_CLOCK_CHECKS == MATCHES_BETWEEN_CLOCK_CHECKS - 1
                && search.out_of_time()
            {
                return false;
            }
        }
        true
    }

    /// Finds the matches that stay within a line, as if each line were searched on its own but with
    /// the text around it in view. Searching each line on its own is slow for short lines, so
    /// windows of many lines are searched at once; only where a match crosses a line break are the
    /// lines it touches searched one by one, since a match confined to its line may hide behind it.
    fn find_line_by_line(&self, search: &mut Collector) -> bool {
        let text = search.text;
        let mut at = 0;
        while at <= text.len() {
            let mut window_end = (at + LINE_SEARCH_WINDOW_BYTES).min(text.len());
            while !text.is_char_boundary(window_end) {
                window_end += 1;
            }
            let window_end = line_end(text, window_end);
            let mut resume = window_end + 1;
            for found in self.regex.find_iter(Input::new(text).range(at..window_end)) {
                if !text[found.range()].contains('\n') {
                    if !search.push(found.range()) {
                        return false;
                    }
                    continue;
                }
                // The matches already found on the first line it touches are found again.
                let first = line_start(text, found.start());
                let kept = search.matches.partition_point(|m| m.start.0 < first);
                search.matches.truncate(kept);
                let last_end = line_end(text, found.end());
                let mut start = first;
                loop {
                    let end = line_end(text, start);
                    for found in self.regex.find_iter(Input::new(text).range(start..end)) {
                        if !search.push(found.range()) {
                            return false;
                        }
                    }
                    if end >= last_end {
                        break;
                    }
                    start = end + 1;
                }
                resume = last_end + 1;
                break;
            }
            at = resume;
            if at <= text.len() && search.out_of_time() {
                return false;
            }
        }
        true
    }

    /// Prepares `replacement` for the matches of this pattern: `$1` or `${1}` is the text of a
    /// group, `${name}` (or `$<name>`) of a named one, `$0` and `$&` the whole match, and `$$` a
    /// dollar sign; `\n` is a line break, `\t` a tab and `\\` a backslash. A group that does not
    /// exist is kept as written.
    pub fn replacer(&self, replacement: &str) -> Replacer {
        Replacer {
            regex: self.regex.clone(),
            pieces: parse_replacement(replacement, &self.regex),
            captures: self.regex.create_captures(),
        }
    }
}

/// Collects matches and keeps track of the limits.
struct Collector<'t> {
    text: &'t str,
    matches: Vec<Range<ByteOffset>>,
    max_matches: usize,
    deadline: Option<Instant>,
}

impl Collector<'_> {
    /// Adds a match unless it is empty and inside a grapheme cluster. Returns false at the limit.
    fn push(&mut self, found: Range<usize>) -> bool {
        if found.is_empty() && !is_grapheme_boundary(self.text, found.start) {
            return true;
        }
        if self.matches.len() == self.max_matches {
            return false;
        }
        self.matches
            .push(ByteOffset(found.start)..ByteOffset(found.end));
        true
    }

    fn out_of_time(&self) -> bool {
        self.deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
    }
}

fn is_grapheme_boundary(text: &str, offset: usize) -> bool {
    let bytes = text.as_bytes();
    // Between two ASCII chars there is always a boundary: the buffer has no `\r`.
    if offset == 0
        || offset == text.len()
        || (bytes[offset - 1].is_ascii() && bytes[offset].is_ascii())
    {
        return true;
    }
    GraphemeCursor::new(offset, text.len(), true)
        .is_boundary(text, 0)
        .unwrap_or(true)
}

/// The start of the line `offset` is on.
fn line_start(text: &str, offset: usize) -> usize {
    text[..offset].rfind('\n').map_or(0, |i| i + 1)
}

/// The end of the line `offset` is on: the offset of its line break, or the end of the text.
fn line_end(text: &str, offset: usize) -> usize {
    text[offset..].find('\n').map_or(text.len(), |i| offset + i)
}

/// VS Code's `isMultilineRegexSource`: whether a pattern is searched across lines, because it has a
/// line break, or the escapes `\n`, `\r` or `\W` (which matches a line break). Other patterns that
/// could match one, such as `\s` or `[^a]`, are confined to a line, as in VS Code.
pub fn is_multiline_pattern(source: &str) -> bool {
    let mut chars = source.chars();
    while let Some(c) = chars.next() {
        match c {
            '\n' => return true,
            '\\' => match chars.next() {
                Some('n' | 'r' | 'W') => return true,
                Some(_) => {}
                None => break,
            },
            _ => {}
        }
    }
    false
}

/// The pattern with `\r` dropped where a `\n` follows it (also as `\r?`, `\r*` or `\r+`). Line breaks
/// in the buffer are always `\n`, also in a file saved with CRLF (ADR 0003), so `\r\n` and `\r?\n`
/// match them as they would in the file. A `\r` anywhere else is left alone and matches nothing.
fn without_carriage_returns(source: &str) -> Cow<'_, str> {
    if !source.contains("\\r") && !source.contains('\r') {
        return Cow::Borrowed(source);
    }
    let chars: Vec<char> = source.chars().collect();
    let line_feed_at = |i: usize| match chars.get(i) {
        Some('\n') => true,
        Some('\\') => chars.get(i + 1) == Some(&'n'),
        _ => false,
    };
    // Where a carriage return starting at `i` (written in `len` chars) and its quantifier end, if a
    // line feed follows them.
    let before_line_feed = |i: usize, len: usize| {
        let mut end = i + len;
        if matches!(chars.get(end), Some('?' | '*' | '+')) {
            end += 1;
            if chars.get(end) == Some(&'?') {
                end += 1;
            }
        }
        line_feed_at(end).then_some(end)
    };
    let mut out = String::with_capacity(source.len());
    // Inside a character class, `\r` is one of its chars and stays.
    let mut class_depth = 0_usize;
    // Where a class's first char is: a `]` there is a literal one.
    let mut class_start = None;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let len = match c {
            '\\' if chars.get(i + 1) == Some(&'r') => 2,
            '\r' => 1,
            _ => 0,
        };
        if len > 0
            && class_depth == 0
            && let Some(end) = before_line_feed(i, len)
        {
            i = end;
            continue;
        }
        match c {
            '\\' => {
                out.push(c);
                if let Some(&escaped) = chars.get(i + 1) {
                    out.push(escaped);
                }
                i += 2;
                continue;
            }
            '[' => {
                class_depth += 1;
                let negated = chars.get(i + 1) == Some(&'^');
                class_start = Some(i + 1 + usize::from(negated));
            }
            ']' if class_depth > 0 && class_start != Some(i) => class_depth -= 1,
            _ => {}
        }
        out.push(c);
        if c == '^' && class_start == Some(i) {
            class_start = Some(i + 1);
        }
        i += 1;
    }
    Cow::Owned(out)
}

/// `text` with the chars that have a meaning in a pattern escaped, so that the pattern matches it.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(
            c,
            '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '|' | '[' | ']' | '{' | '}' | '^' | '$'
        ) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    Text(String),
    Group(usize),
}

/// A replacement prepared by [`Pattern::replacer`].
#[derive(Debug, Clone)]
pub struct Replacer {
    regex: Regex,
    pieces: Vec<Piece>,
    captures: Captures,
}

impl Replacer {
    /// The replacement for the match at `found` in `haystack`, with line breaks normalized.
    /// `haystack` is the text the match was found in, or a part of it from a line break (or the
    /// start) before the match to a line break (or the end) after it, so that the match is found
    /// again with what is around it.
    pub fn replacement(&mut self, haystack: &str, found: Range<usize>) -> String {
        let mut out = String::new();
        let groups = self
            .pieces
            .iter()
            .any(|piece| matches!(piece, Piece::Group(_)));
        if groups {
            let input = Input::new(haystack)
                .range(found.clone())
                .anchored(Anchored::Yes);
            self.regex.search_captures(&input, &mut self.captures);
        }
        for piece in &self.pieces {
            match piece {
                Piece::Text(text) => out.push_str(text),
                Piece::Group(0) => out.push_str(&haystack[found.clone()]),
                Piece::Group(group) => {
                    if let Some(span) = self.captures.get_group(*group) {
                        out.push_str(&haystack[span.range()]);
                    }
                }
            }
        }
        match normalize_line_endings(&out) {
            Cow::Borrowed(_) => out,
            Cow::Owned(normalized) => normalized,
        }
    }
}

/// Parses a replacement as VS Code does, with `${name}` and `${1}` as in the regex crate.
fn parse_replacement(replacement: &str, regex: &Regex) -> Vec<Piece> {
    let groups = regex.group_info().group_len(PatternID::ZERO);
    let named = |name: &str| {
        name.parse::<usize>()
            .ok()
            .filter(|&group| group < groups)
            .or_else(|| regex.group_info().to_index(PatternID::ZERO, name))
    };
    let mut pieces = Vec::new();
    let mut text = String::new();
    let mut rest = replacement;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        let mut group = None;
        match c {
            '\\' => match rest.chars().next() {
                Some(escaped @ ('n' | 't' | 'r' | '\\')) => {
                    rest = &rest[1..];
                    text.push(match escaped {
                        'n' => '\n',
                        't' => '\t',
                        'r' => '\r',
                        _ => '\\',
                    });
                }
                _ => text.push(c),
            },
            '$' => {
                let digits = rest.bytes().take(2).take_while(u8::is_ascii_digit).count();
                if rest.starts_with('$') {
                    rest = &rest[1..];
                    text.push('$');
                } else if rest.starts_with('&') {
                    rest = &rest[1..];
                    group = Some(0);
                } else if digits > 0 {
                    // Two digits if there are that many groups, as in JavaScript.
                    let two = (digits == 2)
                        .then(|| rest[..2].parse::<usize>().ok())
                        .flatten()
                        .filter(|&group| group < groups);
                    let one = rest[..1]
                        .parse::<usize>()
                        .ok()
                        .filter(|&group| group < groups);
                    match (two, one) {
                        (Some(two), _) => {
                            rest = &rest[2..];
                            group = Some(two);
                        }
                        (None, Some(one)) => {
                            rest = &rest[1..];
                            group = Some(one);
                        }
                        (None, None) => text.push('$'),
                    }
                } else if let Some((open, close)) = [('{', '}'), ('<', '>')]
                    .into_iter()
                    .find(|(open, _)| rest.starts_with(*open))
                    && let Some(end) = rest.find(close)
                    && let Some(index) = named(&rest[open.len_utf8()..end])
                {
                    rest = &rest[end + 1..];
                    group = Some(index);
                } else {
                    text.push('$');
                }
            }
            _ => text.push(c),
        }
        if let Some(group) = group {
            if !text.is_empty() {
                pieces.push(Piece::Text(std::mem::take(&mut text)));
            }
            pieces.push(Piece::Group(group));
        }
    }
    if !text.is_empty() {
        pieces.push(Piece::Text(text));
    }
    pieces
}

/// All non-overlapping matches of `query` in `text`, left to right. An empty query matches nothing.
///
/// Case-insensitive matching compares the per-char lowercase mappings of both strings. Lowercasing can change
/// lengths (`İ` becomes `i̇`, `K` (Kelvin) becomes `k`), so matching runs on the original text: a match must
/// start and end on char boundaries of `text`, and a query ending halfway through a char's lowercase
/// expansion does not match. Returned ranges are therefore always valid ranges of `text`.
pub fn find_all(text: &str, query: &str, case: CaseSensitivity) -> Vec<Range<ByteOffset>> {
    if query.is_empty() {
        return Vec::new();
    }
    match case {
        CaseSensitivity::Sensitive => text
            .match_indices(query)
            .map(|(start, m)| ByteOffset(start)..ByteOffset(start + m.len()))
            .collect(),
        CaseSensitivity::Insensitive => find_all_insensitive(text, query),
    }
}

fn find_all_insensitive(text: &str, query: &str) -> Vec<Range<ByteOffset>> {
    let needle: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    let first = needle[0];
    let mut matches = Vec::new();
    let mut resume_at = 0;
    for (start, c) in text.char_indices() {
        // Cheap first-char filter; most positions fail here.
        let could_start = if c.is_ascii() {
            c.to_ascii_lowercase() == first
        } else {
            c.to_lowercase().next() == Some(first)
        };
        if !could_start || start < resume_at {
            continue;
        }
        if let Some(len) = match_len_at(&text[start..], &needle) {
            matches.push(ByteOffset(start)..ByteOffset(start + len));
            resume_at = start + len;
        }
    }
    matches
}

/// Byte length of the prefix of `haystack` whose lowercase mapping equals `needle`, if any.
fn match_len_at(haystack: &str, needle: &[char]) -> Option<usize> {
    let mut matched = 0;
    for (offset, c) in haystack.char_indices() {
        for folded in c.to_lowercase() {
            if needle.get(matched) != Some(&folded) {
                return None;
            }
            matched += 1;
        }
        if matched == needle.len() {
            return Some(offset + c.len_utf8());
        }
    }
    None
}

/// Index of the first match starting at or after `from`, wrapping around to the first match. Pass the end of
/// the current match (or the cursor) to step forward.
pub fn next_match(matches: &[Range<ByteOffset>], from: ByteOffset) -> Option<usize> {
    if matches.is_empty() {
        return None;
    }
    let index = matches.partition_point(|m| m.start < from);
    Some(if index == matches.len() { 0 } else { index })
}

/// Index of the last match starting before `before`, wrapping around to the last match. Pass the start of
/// the current match (or the cursor) to step backward.
pub fn prev_match(matches: &[Range<ByteOffset>], before: ByteOffset) -> Option<usize> {
    if matches.is_empty() {
        return None;
    }
    let index = matches.partition_point(|m| m.start < before);
    Some(index.checked_sub(1).unwrap_or(matches.len() - 1))
}

/// Keeps the matches of an earlier search valid after `change` until the text is searched again:
/// matches after the change move with the text, matches it touched are dropped. Matches that end where
/// the change starts or start where it ends keep their text and stay. New matches the change may have
/// created are only found by searching again.
///
/// `matches` must be sorted and non-overlapping, as [`find_all`] returns them. This runs on every keystroke
/// while the find bar is open, possibly with a million matches, so the matches before the change are found by
/// binary search and left alone.
pub fn adjust_matches(matches: &mut Vec<Range<ByteOffset>>, change: &TextChange) {
    let before = matches.partition_point(|m| m.end <= change.start);
    let touched = matches[before..].partition_point(|m| m.start < change.old_end);
    matches.drain(before..before + touched);
    let removed = change.old_end.0 - change.start.0;
    let inserted = change.new_end.0 - change.start.0;
    for m in &mut matches[before..] {
        m.start = ByteOffset(m.start.0 - removed + inserted);
        m.end = ByteOffset(m.end.0 - removed + inserted);
    }
}
