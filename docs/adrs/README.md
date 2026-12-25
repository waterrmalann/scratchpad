# Architecture decision records

One file per decision, named `NNNN-title.md`, with a context, the decision and its consequences. The numbers
leave gaps between topics on purpose, so a later decision can sit next to the ones it relates to. Add a row here
with every new ADR.

| ADR | Title | Status |
| --- | --- | --- |
| [0001](0001-workspace-layout.md) | Three-crate workspace layout | Accepted; amended by 0170 |
| [0002](0002-rope-buffer-and-byte-offsets.md) | Rope buffer with byte offsets as the canonical coordinate | Accepted; amended by 0199 |
| [0003](0003-line-ending-normalization.md) | Normalize line endings to LF in the buffer | Accepted |
| [0004](0004-selection-goal-and-word-motions.md) | Single selection, goal column and word motions | Accepted; amended by 0199 |
| [0005](0005-undo-history-and-grouping.md) | Operation-based undo history and grouping rules | Accepted |
| [0006](0006-in-document-search-matching.md) | Case-insensitive in-document search on original text | Accepted |
| [0007](0007-editor-engine-benchmarks.md) | Editor engine benchmarks and budgets | Accepted |
| [0010](0010-atomic-write-strategy.md) | Atomic writes: temp file, sync, rename | Accepted |
| [0011](0011-delete-to-recycle-bin.md) | Delete moves notes to the OS recycle bin | Accepted |
| [0012](0012-in-memory-note-search.md) | Note search: in-memory substring scan with a small text cache | Accepted |
| [0013](0013-note-naming-and-encoding.md) | Note naming, collisions and text encoding | Accepted |
| [0014](0014-config-and-recovery-storage.md) | Config and recovery data live outside the notes folder as small JSON files | Accepted; amended by 0155 |
| [0020](0020-e2e-testing-strategy.md) | End-to-end testing strategy | Accepted |
| [0021](0021-build-profiles.md) | Build profiles and panic strategy | Accepted |
| [0022](0022-theme-and-typography.md) | Theme tokens and typography | Accepted |
| [0030](0030-virtualized-editor-rendering.md) | Virtualized editor rendering with an anchor scroll position | Accepted; amended by 0132, 0194 |
| [0031](0031-soft-wrapping-and-visual-navigation.md) | Soft wrapping and navigation by visual rows | Accepted; amended by 0126, 0130, 0132, 0199 |
| [0032](0032-editor-input-clipboard-and-ime.md) | Editor input: keys, clipboard, IME and mouse | Accepted |
| [0040](0040-markdown-decorations-with-pulldown-cmark.md) | Markdown decorations parsed with pulldown-cmark | Accepted; amended by 0185, 0186, 0187, 0190 |
| [0041](0041-block-regions-and-incremental-markdown-parsing.md) | Block regions with lazy, incremental Markdown parsing | Accepted; amended by 0186, 0187, 0194 |
| [0042](0042-live-preview-styled-lines-and-marker-reveal.md) | Styled lines and marker reveal for live preview | Accepted; amended by 0186 |
| [0043](0043-markdown-editing-commands.md) | Markdown editing commands edit the text | Accepted; amended by 0126 |
| [0044](0044-conservative-bracket-pairing.md) | Conservative, stateless bracket and quote pairing | Accepted; amended by 0180 |
| [0050](0050-notes-model-and-new-note-lifecycle.md) | Notes model, background listing and the new-note lifecycle | Accepted |
| [0051](0051-sidebar-note-list.md) | Sidebar note list: uniform virtual rows and iCloud-style interactions | Accepted; amended by 0135, 0136 |
| [0052](0052-single-line-text-input.md) | A minimal single-line text input | Accepted; amended by 0199 |
| [0053](0053-sidebar-search.md) | Sidebar search runs in the background and only the latest query wins | Accepted |
| [0054](0054-error-toasts.md) | File errors are shown as a transient toast | Accepted |
| [0060](0060-open-note-session-and-ordered-file-queue.md) | The open note's session and one ordered queue for its file operations | Accepted |
| [0061](0061-new-note-files-and-title-renames.md) | When new notes get a file and when files follow their title | Accepted |
| [0062](0062-autosave-timing-and-flush-points.md) | Autosave timing, flush points and failed saves | Accepted |
| [0063](0063-changes-by-other-programs.md) | Changes made to notes by other programs | Accepted |
| [0064](0064-crash-recovery-snapshots.md) | Crash recovery: snapshots of unsaved text | Accepted; amended by 0155 |
| [0065](0065-settings-persistence-and-startup-order.md) | Remembered settings and the startup order | Accepted |
| [0066](0066-notes-that-are-not-utf8.md) | Notes that are not valid UTF-8 open read-only until the user agrees | Accepted |
| [0070](0070-markdown-typography-in-the-editor-view.md) | Markdown typography in the editor view | Accepted; amended by 0130 |
| [0071](0071-live-preview-layout-and-column-mapping.md) | Live preview layout and column mapping | Accepted; amended by 0125 |
| [0072](0072-markdown-shortcuts-tasks-and-links.md) | Markdown shortcuts, task boxes and links | Accepted; amended by 0188 |
| [0080](0080-a-small-settings-panel.md) | A small settings panel with two settings | Accepted |
| [0081](0081-changing-the-notes-folder.md) | Changing the notes folder | Accepted; amended by 0145 |
| [0082](0082-config-dir-override.md) | SCRATCHPAD_CONFIG_DIR keeps trial runs away from the user's settings | Accepted; amended by 0191 |
| [0090](0090-app-icon-and-executable-resources.md) | App icon and executable resources | Accepted |
| [0091](0091-per-user-msi-installer.md) | Per-user MSI installer built with WiX | Accepted |
| [0092](0092-file-associations-deferred.md) | File associations are deferred until the app opens file arguments | Accepted; amended by 0145, 0095 |
| [0095](0095-open-with-for-markdown-and-text-files.md) | The installer offers Scratchpad in "Open with" for .md, .markdown and .txt | Accepted; amends 0092 |
| [0100](0100-find-in-the-open-note.md) | Find in the open note | Accepted; amended by 0197 |
| [0110](0110-startup-time-is-gpui-platform-init.md) | Startup time is GPUI's platform initialisation; load fonts alongside it | Accepted; amended by 0195 |
| [0111](0111-saves-and-recovery-snapshots-share-the-rope.md) | Saves and recovery snapshots share the rope instead of copying the text | Accepted |
| [0112](0112-undo-history-budget.md) | A size budget for the undo history | Accepted |
| [0113](0113-where-idle-memory-goes.md) | Where idle memory goes, and what we keep after use | Accepted |
| [0114](0114-measuring-and-guarding-performance.md) | Measuring performance and guarding against regressions | Accepted; amended by 0201 |
| [0120](0120-data-safety-review-and-accepted-risks.md) | Data safety before V1: what the session guarantees and the risks accepted | Accepted; amended by 0155 |
| [0125](0125-cursor-targets-settle-on-revealed-markers.md) | Cursor targets settle on the markers they reveal | Accepted |
| [0126](0126-keyboard-conventions-for-markdown-text.md) | Keyboard conventions for Markdown text | Accepted |
| [0130](0130-the-text-uses-the-full-window-width.md) | The text uses the full window width | Accepted |
| [0131](0131-zooming-the-note.md) | Zooming the note | Accepted |
| [0132](0132-turning-word-wrap-off.md) | Turning word wrap off | Accepted |
| [0135](0135-collapsible-sidebar-and-narrow-windows.md) | A collapsible sidebar that floats over the note in narrow windows | Accepted |
| [0136](0136-confirm-before-deleting-a-note.md) | Confirm before deleting a note | Accepted |
| [0137](0137-notepad-style-status-bar.md) | A Notepad-style status bar | Accepted |
| [0140](0140-replace-in-the-find-bar.md) | Replace in the find bar | Accepted; amended by 0197 |
| [0141](0141-go-to-line.md) | Go to line | Accepted |
| [0145](0145-files-from-outside-the-notes-folder.md) | Files from outside the notes folder are edited in place like notes | Accepted; amended by 0192 |
| [0146](0146-save-as.md) | Save As writes the text to a chosen file and goes on editing that file | Accepted |
| [0147](0147-plain-text-files.md) | Files not named like Markdown are edited as plain text | Accepted |
| [0150](0150-an-in-window-menu-bar.md) | An in-window menu bar whose keys come from the keymap | Accepted; amended by 0170, 0175, 0180, 0185, 0190, 0191, 0194, 0201 |
| [0155](0155-recovery-snapshots-belong-to-their-instance.md) | Recovery snapshots belong to the instance that wrote them | Accepted |
| [0160](0160-pinned-notes.md) | Notes can be pinned to a section above the date groups | Accepted |
| [0170](0170-spell-checking-with-the-system-checker.md) | Spell checking with the system's checker | Accepted; amends 0001 and 0150; amended by 0175, 0180, 0190 |
| [0175](0175-the-notes-context-menu.md) | The note's context menu, with the spelling corrections in it | Accepted; amends 0150 and 0170 |
| [0180](0180-typed-replacements.md) | Typed sequences become symbols, and Backspace takes them back | Accepted; amends 0044, 0150 and 0170; amended by 0190 |
| [0185](0185-optional-markdown-syntax-and-images.md) | Optional Markdown syntax (callouts, superscript, subscript, heading IDs); images styled as links | Accepted; amends 0040 and 0150; amended by 0188, 0190, 0198, 0200 |
| [0186](0186-tables.md) | GFM tables: decorations, table-wide reveal and an aligned grid | Accepted; amends 0040, 0041 and 0042 |
| [0187](0187-bare-addresses-are-links.md) | Bare web and e-mail addresses are links, found in text without changing it | Accepted; amends 0040 and 0041; amended by 0190 |
| [0188](0188-wikilinks-to-pages-in-the-same-folder.md) | Wikilinks to pages in the same folder | Accepted; amends 0072 and 0185; amended by 0190 |
| [0190](0190-highlights-math-and-emoji-shortcodes.md) | Highlights, math and emoji shortcodes; View > Markdown Extensions | Accepted; amends 0040, 0150, 0170, 0180, 0185, 0187 and 0188 |
| [0191](0191-importing-notepads-unsaved-tabs.md) | Notepad's unsaved tabs can be imported as notes, offered once at startup | Accepted; amends 0082 and 0150 |
| [0192](0192-recently-opened-files-in-the-sidebar.md) | Recently opened files stay in the sidebar | Accepted; amends 0145 |
| [0193](0193-files-too-large-to-edit-open-read-only.md) | Files too large to edit open read-only, read in pieces | Accepted; amends 0007, 0012 and 0145 |
| [0194](0194-collapsible-headings.md) | Sections fold under their headings | Accepted; amends 0030, 0041 and 0150 |
| [0195](0195-gpui-0-3-and-no-font-warm-up.md) | GPUI 0.3: one Direct3D device, and no font warm-up | Accepted; amends 0110 |
| [0196](0196-screen-reader-support.md) | Screen readers read the window through UI Automation; the note exposes the lines around the view | Accepted |
| [0197](0197-regular-expressions-in-find-and-replace.md) | Regular expressions in find and replace, line by line or across lines as in VS Code | Accepted; amends 0100 and 0140 |
| [0198](0198-local-images-shown-inline.md) | Local images are shown inline in live preview | Accepted; amends 0185; amended by 0200 |
| [0199](0199-unicode-line-breaks-and-word-boundaries.md) | Unicode line breaks (UAX #14) and word and grapheme boundaries (UAX #29) from ICU4X | Accepted; amends 0002, 0004, 0031 and 0052 |
| [0200](0200-images-from-the-web-opt-in.md) | Images from the web, per document and opt-in: None, Local or Networked | Accepted; amends 0185 and 0198 |
| [0201](0201-scrolling-with-the-middle-button.md) | Scrolling with the middle mouse button, as in browsers | Accepted; amends 0114 and 0150 |
