# 0199. Unicode line breaks and word boundaries
Date: 2026-12-20
Status: Accepted; amends ADR 0002, 0004, 0031 and 0052

## Context
Soft wrapping (ADR 0031) broke rows by hand-written rules: after whitespace, after a hyphen inside
a word, around CJK characters except before a short list of closing punctuation. Word motions
(ADR 0004) classified each grapheme by its first char, so `don't` and `3.14` were three stops each.
The note search field (ADR 0052) moved by `unicode-segmentation`'s UAX #29 words, which the editor
did not. GPUI 0.3 (ADR 0195) links ICU4X's `icu_segmenter` 2.4 for its own wrapping, with its
rule-based data compiled in, so the Unicode algorithms for line breaking (UAX #14) and word and
grapheme boundaries (UAX #29) are already in the binary.

## Decision
- `scratchpad_editor::segmentation` holds ICU4X's segmenters for grapheme clusters, words and line
  breaks as constants (`const fn` constructors over compiled data: nothing to build at startup,
  nothing allocated while segmenting). It uses only the constructors without dictionaries or LSTM
  models (`new_for_non_complex_scripts`, strict line breaking as GPUI's wrapper uses): those models
  find words in Chinese, Japanese, Thai, Khmer, Lao and Burmese and are megabytes. Without them a
  run of these scripts is one word, as before.
- **Wrapping** starts a row only at a UAX #14 break opportunity that is also a grapheme boundary;
  a word wider than the row still breaks at a grapheme boundary. Kept from ADR 0031: spaces hang
  at the end of a row and never start one (UAX #14 agrees, except after the rare chars it always
  breaks after, such as a form feed), tabs, indents, and every existing test. A line
  narrower than the wrap width is not segmented at all, and a wrapped one is segmented forwards in
  step with its glyphs, without allocating. New behaviour, each in a test: no break around a
  no-break space (`10 km`), none between a hyphen and a digit (`x-5`, a minus sign), and a row may
  end at a dash (`one—two`), as well as UAX #14's other rules for quotes, numbers and
  emoji.
- **Words** are UAX #29's. Ctrl+Right skips whitespace, then moves past one word or one run of
  everything else (punctuation, symbols, emoji: consecutive non-word segments are joined, as
  ADR 0004's punctuation runs were); Ctrl+Left mirrors it; a line break is still a stop of its own.
  Ctrl+Backspace/Delete delete to the same stops, double-click selects the same runs, and Ctrl+B
  with the cursor inside a word formats that word. So `don't`, `it’s`, `3.14`, `1,000` and
  `foo_bar` are one stop. One tailoring: a full stop or colon between letters ends a word, which
  UAX #29 would join (`foo.bar`, `notes.md`, `example.com`, `a:b`). Ctrl+Backspace through code
  and file names keeps working by parts, as ADR 0004's tests require; between digits the decimal
  point stays inside the number.
- Word motions read only the part of the line around the cursor: from whitespace before the token
  the cursor is in to whitespace after the next token. Whitespace followed by a char that is not
  a mark always starts a word segment whatever comes before it, and no segment of a token depends
  on what follows the whitespace after it, so the words found are those of the whole line. A motion
  in a 10 MB line of prose reads a few words; in a 10 MB line without spaces it reads the line,
  as walking it grapheme by grapheme did.
- **Grapheme clusters** come from ICU4X too, replacing `unicode-segmentation`'s `GraphemeCursor`
  over rope chunks (ADR 0002). ICU4X only segments a `&str` forwards, so the rope walker segments a
  stretch between two *safe points*, boundaries that do not depend on any text before them, and
  keeps the stretch's boundaries for the next steps. A boundary is safe when its two chars break
  apart on their own and the first is not a zero-width joiner, a regional indicator or a mark
  attached to the char before it (a virama, which can join Indic consonants across marks): the
  only rules that look further back are flags pairing up, emoji joined by a ZWJ, and Indic
  conjuncts. Stretches reach at least 256 bytes in the direction of travel and are copied only
  when they span rope chunks. A run without safe points (a line of flags, one cluster of a million
  combining marks) is segmented once per walk, as before. Find's check that an empty regular-expression
  match is not inside a cluster (ADR 0197) reads its text between the same safe points.
- The search and rename field uses the same word runs and grapheme boundaries as the editor.
- Spell checking splits the text between spaces into words with the same UAX #29 segmenter,
  untailored (`example.com` stays one token, which `worth_flagging` leaves alone). A run of Chinese
  or Japanese is now one word rather than one per ideograph.
- `unicode-segmentation` is no longer a dependency of ours; GPUI still links it.

## Consequences
- Release binary: 11,207,680 -> 11,202,048 bytes (-5.5 KB, measured on 61f751c): the word and
  grapheme rule tables are new to the binary (GPUI linked only the line-break data), and the
  hand-written wrapping rules and our use of `unicode-segmentation` are gone.
- Wrapping, measured with synthetic glyphs 10 px wide (release, `wrap_timings` in
  `editor_view/geometry.rs`), before -> after: a 396-byte paragraph 14 -> 15 µs, a 1 MB line
  69 -> 33 ms, every line of a 10 MB note 445 -> 328 ms, and the same note with wrapping off
  442 -> 1.1 ms. The rows are the same as before for that prose. Only visible lines are laid out
  (ADR 0030), so typing pays the paragraph figure for the line being edited.
- Cursor motions over a 1 MB line (criterion, `motion_1MB_line`), before -> after: Down from the
  end of a line of a million ASCII chars 61 -> 30 ms, of flags 16.6 -> 23.0 ms; Ctrl+Left across a
  1 MB word of ASCII 24 -> 13 ms, of flags 10.0 -> 9.8 ms. ASCII stretches skip the segmenter
  (every ASCII char is a cluster of its own but CR LF); a line of flags has no safe point and is
  segmented whole, slower than `GraphemeCursor` was but still linear.
- Debug builds print `ICU4X data error: No segmentation model for complex script` to stderr when
  segmenting words in CJK or Thai text: ICU4X logs the missing model in debug builds only.
- Accessibility (ADR 0196) can compute UI Automation word lengths from `segmentation::word_runs`.
