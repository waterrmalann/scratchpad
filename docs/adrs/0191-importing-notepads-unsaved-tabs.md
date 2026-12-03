# 0191. Importing Notepad's unsaved tabs
Date: 2026-12-03
Status: Accepted; amends ADR 0082 and 0150

## Context
People coming from Windows 11 Notepad often have dozens of tabs that were never saved: Notepad keeps them
between runs, so they become a notes app nobody chose. Their text exists only in Notepad's own state files,
`%LOCALAPPDATA%\Packages\Microsoft.WindowsNotepad_8wekyb3d8bbwe\LocalState\TabState\<guid>.bin`, one per tab,
which Notepad holds open while it runs. The format is undocumented. It was reverse-engineered by others and
checked here against Notepad 11.2607: a `NP` signature, LEB128 numbers, the text as UTF-16 with `\r` line
breaks, a big-endian CRC-32 over everything after the sequence number, then any number of edits (position,
units deleted, text added, each with its own CRC-32) that Notepad appends until it rewrites the tab. A tab of
a file carries the file's path and a flag for unsaved changes. `<guid>.0.bin` and `<guid>.1.bin` hold only the
tab's settings; `WindowState\` holds window layout. Notepad may change any of this in an update.

## Decision
- **Read-only, never guessed.** `scratchpad_core::unsaved_notepad_tabs(dir)` reads every `<guid>.bin` (the
  standard library opens with sharing, so Notepad running is no obstacle), applies the trailing edits in order,
  turns line breaks into `\n` and keeps a tab whose text is not blank and is saved nowhere: a tab never saved,
  or a file's tab with its unsaved flag set or edits pending. A file that does not match, fails a checksum or
  has an edit outside its text is skipped with a warning; an incomplete last edit (Notepad writing it) is left
  out and the edits before it kept. Notepad's files are never written, moved or deleted.
- **One note per tab.** `import_notepad_tabs(store, tabs)` writes each as a new note: titled by its first
  meaningful line like any note (a file's tab by its file's name), made unique as usual (`Untitled 2`), dated
  when Notepad last wrote the tab so the sidebar files it under the right day. A tab whose exact text a note of
  the folder already holds (only notes of the same size are read) is counted as already there, so importing
  twice adds nothing.
- **Asked once at startup.** When the config's `notepad_import_offered` is false, the main window looks for such
  tabs in the background after it opens. If there are any, the system dialog asks "Bring your unsaved Notepad
  tabs into Scratchpad?" (Import / Not now). Either answer, or finding none, sets the flag, so the question comes
  on the first start, and once for users upgrading to this version, and never again. A question left
  unanswered (the app ended) is asked on the next start.
- **File > Import from Notepad…** (action `ImportFromNotepad`, no key; amends ADR 0150) asks the same question
  at any time, or says that Notepad has no unsaved tabs. The outcome is a toast: how many notes were imported,
  how many tabs already were notes, and the first failure if any.
- **Not in trial runs or tests.** `Storage::notepad_tab_dir` names the folder. `SCRATCHPAD_NOTEPAD_DIR` overrides
  it; with `SCRATCHPAD_CONFIG_DIR` set and that not, there is none (amends ADR 0082), so a trial run never offers
  the user's own tabs into its scratch folder. Tests write tab files with
  `scratchpad-core/tests/support/notepad_tabs.rs` and never read the real folder.

## Consequences
- A Notepad update that changes the format makes its tabs fail the checks; they are skipped and nothing is
  offered. Nothing wrong is imported.
- A file's tab with unsaved changes becomes a separate note named after the file. The file itself is not
  changed, and the note does not follow it.
- Tabs the user closed after the import stay notes; tabs still open in Notepad are in both places until the
  user closes them there.
- Tests: the parser on hand-built files, checksums, edits, malformed and skipped files, and the import with
  titles, dates and duplicates (`scratchpad-core/tests/notepad.rs`); the startup offer, Import, Not now, the
  menu, re-import and an unanswered offer end to end (`scratchpad/tests/notepad_import.rs`).
