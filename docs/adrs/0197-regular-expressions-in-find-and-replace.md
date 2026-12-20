# 0197. Regular expressions in find and replace
Date: 2026-12-20
Status: Accepted; amends ADRs 0100 and 0140

## Context
ADRs 0100 and 0140 left regular expressions for later. Since GPUI 0.3, the app already links the
`regex` engine for GPUI's SVG renderer (ADR 0195), so using it adds little to the binary. VS Code
is the model users know: Alt+R and a `.*` button, and a pattern is searched line by line unless
it can match a line break. Searching must still never slow typing (PLAN rule 8), also in 10 MB
notes, and the buffer holds only `\n` line breaks, even for a file saved with CRLF (ADR 0003).

## Decision
- **Toggle.** Alt+R, or a `.*` button after "Aa" in the find bar, makes the query a regular
  expression; the button is outlined in the accent colour while on, as "Aa" is, and has a label
  for screen readers. Like match case, the choice lasts while the window is open and is not saved.
  Match case maps to case-sensitive matching (case-insensitive uses Unicode simple case folding,
  where text queries compare lowercase mappings).
- **Engine.** `regex-automata` 0.4, the engine behind `regex`, with the features GPUI's `regex`
  already turns on, so the app links one copy. It is used directly, not through `regex`, because
  a search can then be confined to a range while still seeing the text around it: `^`, `$`, `\b`,
  `\A` and `\z` mean the same wherever a search starts or stops. Patterns use the regex crate's
  syntax (Unicode `\w`, `\d` and `\b`; no look-around or backreferences). `^` and `$` match at
  line breaks.
- **Line by line or across lines.** As VS Code's `isMultilineRegexSource`: a pattern with a line
  break or the escapes `\n`, `\r` or `\W` is matched in the whole text; any other is confined to a
  line, so `\s` or `[^a]` never reach the next line. Searching each line on its own is slow for
  short lines, so windows of at least 1 MB of whole lines are searched at once, and only where a
  match crosses a line break are the lines it touches searched one by one (a property test checks
  this finds exactly what searching each line does). Users see no difference between the two.
- **CRLF.** A `\r` right before a `\n` in the pattern (also `\r?`, `\r*`, `\r+`) is dropped, so
  `\r\n` and `\r?\n` match line breaks as they would in the file; any other `\r` matches nothing.
  Inside a character class it is left alone.
- **Empty matches** (`^`, `$`, `\b`, `a*`) are found as the regex crate finds them: never right
  where the previous match ends (`\w*` in "ab cd" matches twice, where JavaScript also matches
  after each word), and never inside a grapheme cluster, where there can be no cursor. An empty
  match is current when the cursor is on it; Next from there goes to the following match, so
  stepping never stalls. Replace inserts the replacement there and moves on; Replace All inserts
  at each one (`^` with "> " quotes every line).
- **Replacement.** With a regular expression, `$1` or `${1}` is a group, `${name}` or `$<name>` a
  named group, `$0` or `$&` the whole match, `$$` a dollar sign; `\n`, `\t` and `\\` are a line
  break, a tab and a backslash. `$12` is group 12 if there is one, else group 1 and "2"; a group
  that does not exist is kept as written. Replace and Replace All stay one undo step each, and
  Replace All still merges nearby matches into one edit (ADR 0140).
- **Invalid patterns.** The query field is outlined in red and the reason ("unclosed group")
  shows under it. Nothing is highlighted, the count is empty, and Next, Previous and Replace do
  nothing.
- **Seeding the query.** Ctrl+F and Ctrl+H escape the selected text when the query is a regular
  expression, as VS Code does. If the selection is a match of the open bar's pattern (after Enter),
  they keep the pattern instead of replacing it with what it found.
- **Budget.** A pattern is compiled on the UI thread with a 1 MiB size limit (at most ~15 ms); a
  larger one (`\w{50}` is ~2 MiB) is compiled by the search in the background, up to the regex
  crate's 10 MiB (~150 ms), and the count is empty until then. Beyond that, "the pattern is too
  large". A new query in a note up to 64 KB is searched at once for up to 20 ms, then moves to the
  background; every other regular expression search runs on the background executor after the
  120 ms pause, whatever the note's size. A search stops after 2 s or 1,000,000 matches, and the
  count then reads "1000000+ matches". Replace and Replace All compile and search on the spot,
  without those limits, as they do for text. Measured on a 10 MB note (release): compiling
  10 µs-2 ms for common patterns; searching 3-10 ms for most patterns against 30 ms for the text
  search, 60 ms for `.` up to the match limit, 170 ms for `[^z]+`, whose matches end at every
  line break; Replace All of 670,000 matches with groups 380 ms including undo.
- Read-only notes, also those too large to edit (ADR 0193), are searched the same way and never
  replaced. Note search in the sidebar is unchanged.

## Consequences
- The release binary grows by 34 KB (11,207,680 -> 11,242,496 bytes, built on 61f751c, before
  ADR 0198). The engine was already linked for GPUI (ADR 0195); what is new is the find code and
  whatever parts of the engine only these searches reach. It was not broken down further.
- A pattern matched across lines checks the clock only between matches, so one very slow step
  can run past the 2 s limit; the regex engine runs in linear time, so it ends, on a background
  thread.
- Results can differ from VS Code where the syntaxes differ: Unicode classes, no look-around, and
  the empty match after a match. Whole-word matching and preserving case are still not offered.
