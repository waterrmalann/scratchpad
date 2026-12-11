# 0193. Files too large to edit open read-only, read in pieces
Date: 2026-12-11
Status: Accepted; amends ADRs 0007, 0012 and 0145

## Context
Opening a file read it whole into memory, kept it as a string, normalized its line breaks into a
second string when it had any `\r`, built the rope from that, and then kept another copy as the text
on disk. A file briefly took three to four times its size in memory, so a file of a few hundred
megabytes was slow to open and one larger than memory could not open at all, with no warning.
Editing large files well (typing, saves, recovery snapshots, undo, the copy kept to detect changes
by other programs) holds or copies the whole text, and the app is tuned for notes of about 10 MB.
A paged document core, as dedicated large-file editors have, would change how every feature reads
text; it is out of proportion for a notes app.

## Decision
- `FileLimits` (in `scratchpad-core`, carried in `Storage` so tests can lower it): files over
  `MAX_EDITABLE_BYTES` (64 MiB) are too large to edit; of those, at most `MAX_VIEWED_BYTES`
  (256 MiB) is read.
- A file too large to edit is read by `Buffer::read` in 64 KiB pieces straight into the rope,
  decoding UTF-8 (lossily, as `String::from_utf8_lossy` would), dropping a byte order mark and
  normalizing line breaks as it goes. Memory holds the rope and one piece, never a copy of the file.
  Over the read limit, the text ends at the last line break before it.
- It opens read-only as plain text (so without Markdown styling or spell check), is never saved,
  and refuses Save As, since what is shown may be only its start. The notice bar says it is too
  large to edit, its size, and how much is shown.
- Changes by other programs are not read automatically, as that would take as long as opening it:
  the notice says the file changed and offers Reload, which frees the old text first. A note that
  another program makes too large is opened again read-only if it has no unsaved edits.
- Files that can be edited are read whole as before, but decoded in place (`String::from_utf8`
  takes over the bytes) and turned into the rope by the same loader, without a normalized copy,
  on the writer's background thread. At most two copies are in memory at any time (the text on
  disk, kept to detect changes by other programs, and the rope), where there were up to four.
- Note search matches notes too large to edit by title only, so it never reads them.

## Consequences
- Any file opens, in at most about 256 MiB of text plus the rope's index; opening a large file
  no longer blocks the UI thread while the rope is built.
- Building the rope is as fast or faster: 10 MB with LF 14.6 -> 13.7 ms, with CRLF
  19.8 -> 15.7 ms (release, median of 9).
- Beyond 256 MiB only the start of a file is shown; the end of a long log is not reachable.
- Find in a large read-only file still copies its text for each search on a background thread.
- A file with mixed line endings is shown with them normalized, as any file is (ADR 0003).
