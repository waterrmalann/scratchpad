# 0196. Screen readers: the window as a UI Automation tree
Date: 2026-12-20
Status: Accepted

## Context
GPUI 0.3 (ADR 0195) builds an AccessKit tree from the elements of each frame and serves it to
UI Automation, so Narrator, NVDA and JAWS can read a GPUI app. It does so only while an assistive
technology is connected (`Window::is_a11y_active`), and only for elements that have an id and a
role. Until now Scratchpad gave none: a screen reader saw an empty window. The note itself is a
custom-painted element, so GPUI cannot know its text unless we give it.

## Decision
- **Roles and names everywhere.** Each control gets the role and name a screen reader expects,
  set on the element that already draws it:
  - Landmarks: the sidebar (Navigation), the editor pane (Main), find and replace (Search), the
    status bar (Status, named with its whole text while a screen reader is connected).
  - The menu bar: MenuBar with File/Edit/View as menu items that pop up a menu, with their Alt
    keys, expanded or collapsed, and Click, Expand and Collapse actions (UI Automation offers
    Expand, not Invoke, for an item with a state); each open menu and submenu is a Menu named
    after its title; items are MenuItem, or MenuItemCheckBox with Toggled for ticked ones, with
    the shortcut the menu shows and disabled when greyed out. Items with a submenu (Zoom,
    Formatting) expand and collapse it. The right-click menus too.
  - The note list: a ListBox "Notes" whose notes are ListBoxOptions with the title as name, the
    date or matched snippet as description, selected for the open note and their place among the
    notes ("3 of 12", headings left out); Pinned and the date groups are level-2 headings. Open
    files are a List "Files".
  - Text fields (`TextInput`): TextInput named by a label ("Search notes", "Note title", "Line
    number") or their placeholder, with the placeholder, their text as a text run with character
    positions, the selection, and SetTextSelection and SetValue actions.
  - Find and replace: labelled fields, buttons ("Previous match", "Next match", "Close", "Toggle
    replace" with expanded, "Replace", "Replace all"), "Match case" and "Use regular expression"
    as toggle buttons, the count as a polite live region, and an invalid regular expression's
    message as an alert (polite, so it does not cut off the characters being typed). "Toggle
    replace" expands and collapses the replace row. Go to line is a group "Go to line" described
    "of N".
  - Settings: a Dialog "Settings" with headings, the theme picker as a RadioGroup of
    RadioButtons, labelled buttons (the disabled one marked so) and the folder path as a label.
  - Every icon-only button has a name ("Hide sidebar", "Clear search", "Remove x from the
    list", ...); the e2e tests check that no button in the window is nameless.
  - Notices over the note (not UTF-8, changed on disk, crash recovery, too large) are Alerts and
    assertive live regions named with their message, so they are read when they appear; their
    choices are buttons. Toasts are polite live regions. The delete confirmation is Windows' own
    dialog (ADR 0136) and was already readable.
- **Focus follows the keyboard highlight.** Where focus stays on a container while the arrow keys
  move a highlight (menus, the note list, the theme picker), the highlighted item is the
  container's active descendant, which is what UI Automation reports as focused.
- **The note is a multiline text field** (MultilineTextInput "Note", read-only for read-only notes)
  whose text runs are its lines, with character lengths, word starts (where Ctrl+Right stops, ADR
  0199) and, for lines on screen, character positions and widths taken from the editor's own layout.
  The selection is set from the caret; a screen reader can move the caret or select
  (SetTextSelection) and the view scrolls to it. Local images drawn in the note (ADR 0198) are Image
  nodes beside the runs, named by their alt text, or by their file name when it is empty; the text
  keeps their `![alt](source)`. Because GPUI's node ids are private to it, the runs are added as
  synthetic children of the editor's wrapping `div`, from text gathered in the editor element's
  prepaint.
- **Only the lines around the view are exposed**, not the whole note: the rows on screen (a long
  unwrapped line clipped to 8 KB around the caret), up to 40 lines or 16 KB on each side without
  positions, and the caret's line if it is elsewhere. AccessKit gets the whole tree again every
  frame and diffs it, so its cost must not grow with the note: a 10 MB note has ~170,000 lines,
  and at the rate measured below (0.5 ms for 7 KB) exposing all of it would take most of a
  second a frame. Screen readers read an edit field at the caret (line, word, character) and read
  on by moving the caret, which scrolls the view and so the exposed lines with it. The cost: a
  screen reader's "read whole document" or document-wide search sees only the exposed lines, not
  the whole note; Ctrl+F, Ctrl+G and the arrow keys still reach every line. Folded sections are
  not exposed while folded.
- **Nothing runs without a screen reader.** The text runs, the tree-only labels built with
  `format!` (status bar, note positions, "Remove x from the list") and the action handlers are
  added only when `is_a11y_active()`; otherwise the new code sets a role and a static name on
  elements, and a few elements gained ids (one more element-state lookup each).
- **Shortcuts** come from the keymap, as in the menus, and are set as AccessKit's keyboard
  shortcut and also as the description: `accesskit_windows` 0.34 does not pass the shortcut on
  to UI Automation (AcceleratorKey), and Narrator and NVDA read the description after the name
  ("New note, menu item, Ctrl+N").

## Consequences
- Measured with a 10 MB note (169,000 lines), typing at line 80,000, test build at opt-level 2
  (release is faster), 200 keystrokes each, frame included, five runs: 0.9-1.1 ms per keystroke
  without a screen reader, 2.2-2.8 ms with one. Gathering the note's text runs takes 0.50 ms p50
  (0.56-0.59 ms p90), adding them to the tree 0.03 ms; the rest is GPUI building and AccessKit
  diffing the whole window's tree. Exposed: 112 runs, 7 KB. Within the 16 ms input-to-render
  budget, and nothing changes without a screen reader. `cargo test -p scratchpad --test
  accessibility -- --ignored --nocapture` prints these.
- The release executable grows by 86.5 KB (12,308,480 → 12,397,056 bytes); AccessKit and its
  Windows adapter were already linked (ADR 0195).
- End-to-end tests read the tree through GPUI's test context (`common::a11y_tree`: roles, names,
  values, states, focus) and can find things by role and name, the way a user does; the whole
  suite also runs with a screen reader connected in every window
  (`SCRATCHPAD_TEST_SCREEN_READER=1`), which catches GPUI's debug checks (duplicate ids, two
  focused descendants). The tests keep their debug selectors: the dump has no bounds to click.
- Checked in the real app (debug build, scratch folders) with UI Automation from PowerShell
  (`System.Windows.Automation`): the menu bar, sidebar, list, note text and image, status bar and
  focus come out as above, and expanding File through UI Automation opens it with "New note"
  focused. Not yet tried with Narrator, NVDA or JAWS themselves.
- Markdown markers hidden on screen are in the text read out (`**bold**`).
- Not done: ScrollIntoView on a text run (GPUI does not route actions to synthetic nodes; moving
  the caret scrolls instead), and a screen reader's document-wide reading of long notes (above).
