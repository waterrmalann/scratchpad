# 0192. Recently opened files stay in the sidebar
Date: 2026-12-07
Status: Accepted; amends ADR 0145

## Context
ADR 0145 shows a file opened with File > Open in an "Opened File" row only while it is open. Picking
a note saves the file and leaves it, and the row goes away: the file seems to have been closed, and
the only way back is File > Open and the folder again (issue #16). Keeping several documents open at
once would undo ADR 0145's "one document is open", which the session's queue, watcher, recovery and
conflict checks rely on.

## Decision
- The notes model keeps the files opened with File > Open (or saved to with Save As outside the
  notes folder), most recent first, at most `RECENT_FILES_MAX` (5). Opening one again moves it to
  the top; paths are compared as `same_file` does (case ignored on Windows).
- The sidebar's "Files" section, above the note list, shows the open file highlighted (as the
  "Opened File" row did) and then the others. Clicking one opens it as File > Open would, saving
  the open document first. One document is still open at a time.
- Each file that is not open has a remove button, shown on hover, that takes it off the list. The
  open file has none; it stays shown while it is open.
- A file that cannot be read, or that was deleted and closed, is taken off the list. Files that no
  longer exist are dropped when the folder is opened, off the UI thread.
- Files that are notes of the current notes folder are not shown, as the note list holds them; they
  stay remembered, so another notes folder offers them again.
- The list is kept in the config as `recent_files`, for every notes folder. `last_opened_file`
  still says which document reopens on startup.

## Consequences
- Going back to a file is one click, and nothing new can lose text: every switch goes through the
  session's existing save-before-leave.
- File > Open still has no recent files submenu; the sidebar is the one place they are listed.
- With the sidebar hidden or narrow, the list is reached through the sidebar overlay like notes.
