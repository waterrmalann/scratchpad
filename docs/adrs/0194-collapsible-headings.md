# 0194. Sections fold under their headings
Date: 2026-12-14
Status: Accepted; amends ADRs 0030, 0041 and 0150

## Context
Long notes are read and written a section at a time. Obsidian and VS Code fold a Markdown section
under its heading, so it shows as one line until it is opened again. Folding hides text without
changing it, as live preview hides markers (ADR 0042), so the caret, selections, scrolling and hit
testing, all in buffer lines and columns, must step over what is hidden. A fold may hide most of a
10 MB note, and typing must stay well within a frame (PLAN rule 8), so nothing may look at hidden
lines one by one.

## Decision
- **Sections.** A section heading is an ATX heading (`#` to `######`) at the very start of a line
  outside code, HTML blocks and front matter. Its section runs to the next section heading of the
  same or a higher level (a level number no larger), or to the end of the note. Folding hides the
  lines after the heading up to the last non-blank line of the section: blank lines at its end stay
  visible, as the gap before the next heading. A section of only blank lines does not fold.
- **Found without parsing.** Every such heading starts a region (ADR 0041), so `MarkdownState`
  keeps, beside each region start, the heading level of its first line (one byte, 0 for none),
  updated with the starts. `section_body` finds where a section ends by reading those bytes
  forward from its heading; `section_around` (the innermost section of a line) and
  `section_headings` (every one, for Fold all) read them too. A property test checks section
  headings against the headings a parse of the whole note finds; the existing test that
  incremental updates equal a fresh scan covers the levels.
- **What is not a section.** Setext headings (`Title` over `===`) and headings in quotes or list
  items neither fold nor end sections. Where the region scan is conservative (after a line starting
  with `<`, which may open an HTML block, before the next blank line; and once nesting cannot be
  told from the lines, ADR 0041), a heading is missed: it shows no chevron and does not end the
  section above it. Plain text files do not fold.
- **Fold state** (`editor_view/folds.rs`) is the line of each folded heading with its section (its
  body and the line it ends before), renumbered by edits like the layout cache's lines. An edit
  that replaces a folded heading's line drops its fold, unless it only inserts lines before it
  (Enter at its start); typing in the heading keeps it. An edit can move sections far from it (a
  code fence opened above makes every heading below it code), so `MarkdownState` keeps the range of
  text its rescans covered since a version the folds give (`sections_changed_since`): outside it,
  region starts and heading levels only moved. Once per buffer version, the folds whose heading to
  end meets that range have their sections worked out again, and those whose line no longer heads
  a section, or whose section became empty, are dropped; the others only move. In a note that
  starts with a `---` line, a change in the first 64 KB may move where front matter ends, so the
  range then reaches back to the start. The result is a sorted list of hidden line ranges, each
  with the count of lines hidden before it; a fold inside a folded section hides nothing more.
  Folds are not saved: a note opens, and reloads after a change by another program, unfolded.
- **Layout and scrolling.** A hidden line has no height and is never shaped. `LineHeights` gains
  `next_line` and `prev_line`, and every walk (the scroll anchor's clamping and normalizing, hit
  testing, painting, the overscan, Up/Down) steps from one shown line to the next, over a hidden
  range in one binary search. An anchor left inside a section folded since moves to its heading.
  The scrollbar counts shown lines only, so a folded section takes no room on its track.
- **The caret.** Up/Down and PageUp/PageDown skip hidden lines. Left, Right and word motions that
  land in a folded section step over it: to the start of the next line shown, or back to the end of
  the heading. Anything else that puts the cursor in a folded section (find, Go to line, undo, an
  edit) unfolds the sections hiding it, as in VS Code. Select all keeps them folded; a selection
  over a fold includes its text, so copying or deleting it takes the hidden lines with it. Folding
  the section the cursor is in moves the cursor to the end of its heading. Enter at the end of a
  folded heading inserts a line that belongs to the section, so the section unfolds.
- **Mouse.** Hovering a section heading shows a chevron in the room left of the text where heading
  markers hang (ADR 0130), pointing down; a folded heading always shows it, pointing right. It sits
  before any markers shown and is left out when they leave it no room (a deep heading with the
  cursor on it). A folded heading ends with an ellipsis in a rounded box. Clicking either toggles
  the fold and leaves the cursor where it is, unless it was in the section folded.
- **Keys and menus.** Ctrl+Shift+[ folds the section the cursor is in and Ctrl+Shift+] unfolds the
  folded heading the cursor is on, as in VS Code. View > Folding has Fold section, Unfold section,
  Fold all and Unfold all; the last two have no key, as Ctrl+K (VS Code's chord) inserts a link here.
  Windows reports Shift+[ as the key `{`, without Shift, so the keys are bound as `ctrl-{` and
  `ctrl-}` and the menu writes them as Ctrl+Shift+[ and Ctrl+Shift+].

## Consequences
- A note without folds costs nothing more than a check that its list of folds is empty; the region
  scan also keeps the heading level it already checks at each region start, one byte per region.
- With folds, a keystroke works out again only the sections around it, plus a pass over the list
  of folds. In a 10 MB note, a keystroke with one fold over the whole note costs about 0.08 ms
  (styling the line included), and with every section folded about 0.15 ms, where working out
  every section would take 40 ms
  (`cargo bench -p scratchpad-editor -- markdown_sections`). Fold all works them all out once.
- Scrolling past, or painting around, a fold of a hundred thousand lines shapes and measures only
  the lines shown (tested).
- Spell checking reads at most 256 KB from the first line on screen, hidden lines included (ADR
  0170), so the lines below a very large fold on the same screen wait to be checked until the fold
  scrolls above the screen.
- Moving a folded heading with Alt+Up/Down moves its line only, and drops the fold.
