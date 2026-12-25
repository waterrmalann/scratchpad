# Scratchpad

**A fast, native Notepad for Markdown notes.**

A Windows notes app for people who want Notepad's speed and simplicity, with Markdown that looks like Markdown while you type. Notes are plain `.md` files in a folder you own, saved as you write. It is written in Rust on [GPUI](https://www.gpui.rs/): one small native executable, no browser, no Electron, no account.

[Download](https://github.com/waterrmalann/scratchpad/releases/latest) · [Website](https://waterrmalann.github.io/scratchpad/)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/landing/screenshots/hero-dark.png">
  <img alt="The Scratchpad window: the note list grouped by date on the left, and a note on the right with its headings, bold and italic text, task boxes, bullets, a quote and a code block styled as it is typed" src="docs/landing/screenshots/hero-light.png">
</picture>

## Features

**Writing**

- **Live preview** — Headings, bold, italic, strikethrough, inline code, code blocks, quotes, lists, task boxes, rules and links are drawn as you type. The Markdown markers show only where the cursor is. `Ctrl+/` shows all of them.
- **Folding** — Hover a heading and click the chevron left of it to fold its section down to the heading line; click again, or the `…` after it, to unfold. `Ctrl+Shift+[` folds the section the cursor is in and `Ctrl+Shift+]` unfolds it; View > Folding also folds or unfolds every section. Moving into a folded section with search, Go to or undo opens it.
- **Tables** — GitHub tables are drawn as an aligned grid, with a bold header, column lines and left, centre or right alignment from the `:--:` row. While the cursor is in a table it is shown as typed, to edit; the text is never padded or rewritten. Tables over 500 lines, and grids wider than the window while word wrap is on, stay as typed.
- **Links** — `Ctrl`+click opens a link. Bare web and e-mail addresses (`https://…`, `www.…`, `name@example.com`) are links too, with nothing added to the text.
- **Images** — `![alt](picture.png)` shows the picture in the note, for files next to the note, in a folder under it, at an absolute path (`C:\…`) or a `file:` URL. It takes the place of its line until the cursor is on it, and is scaled down to fit (never up). PNG, JPEG, GIF, WebP, BMP, ICO and SVG (the first frame of an animation). Nothing is downloaded unless you ask: web images stay links, and a missing file is a dashed link. `Ctrl`+click opens the picture in your image viewer (a web image in your browser).
- **Web images, if you want them** — Images: None | Local | Networked, in the status bar of a document with images (or View > Images), for that document; Settings > Images picks the default (Local). Networked also shows `https://` images, fetched as you scroll to them, four at a time, and kept in a cache for next time (revalidated after an hour, dropped after 30 days unused, at most 200 MB); the button beside it fetches them again. A document remembers its choice, also when the note is renamed.
- **Wikilinks** — `[[Page]]`, `[[Page|label]]` and `[[Page#Heading]]` link to another note in the same folder, found by name ignoring case (`.md` first, then `.txt`). `Ctrl`+click opens it, or creates it if it does not exist yet; links to missing pages are dimmed with a dashed underline.
- **Callouts** — GitHub alerts (`> [!NOTE]`, `[!TIP]`, `[!IMPORTANT]`, `[!WARNING]`, `[!CAUTION]`) get a coloured bar and a label in place of the tag.
- **Highlights, emoji and math** — `==text==` gets a highlighter's background. `:smile:`, `:+1:` and GitHub's other shortcodes show as their emoji (the text stays as typed, and shows again under the cursor). Math (`$x^2$`, `$$\sum_i i$$`) is set apart in a math font and colour, without typesetting.
- **Markdown Extensions** — View > Markdown Extensions turns the optional syntax on or off, and remembers it. Callouts, Wikilinks, Highlights and Emoji shortcodes are on by default. Superscript (`^x^`), Subscript (`~x~`; a single `~` is then subscript, `~~` still strikethrough), Heading IDs (`# Title {#id}`) and Math (`$` is usually a dollar) are off. Tables and links are always on.
- **Markdown-aware editing** — Enter continues a list or quote, Tab nests a list item, `Ctrl+B`/`I`/`E`/`K` format the selection, and clicking a task box ticks it.
- **Typing helpers** — A new note starts with a `# ` heading for its title (Backspace removes it). Brackets and quotes pair up conservatively. Typing a bracket, quote, `*`, `~` or `_` over a selection wraps it (twice for `**bold**` or `~~strikethrough~~`; `_` only where it makes emphasis, so `foo_bar`, spaces and code are still replaced), and a third backtick alone on a line opens a code block and closes it for you.
- **Symbols as you type** — `->` becomes →, and likewise `<-` ←, `<->` ↔, `=>` ⇒, `<=` ≤, `<=>` ⇔, `>=` ≥, `!=` ≠, `--` —, `...` …, `(c)` ©, `(r)` ®, `(tm)` ™ and `+-` ±. Backspace right after one (or `Ctrl+Z`) brings back what you typed. Code, front matter, HTML comments, link addresses, web addresses and paths, and pasted text are left alone; a line of dashes stays a rule (`- --` becomes `- —` once text follows), table delimiter rows keep their dashes, and `--flag` and `C++-style` stay as typed. View > Auto-replace symbols turns it off.
- **Right-click menu** — As in Notepad: Undo, Cut, Copy, Paste, Delete, Select all and a Formatting submenu (bold, italic, strikethrough, inline code, link). On a misspelled word its suggestions come first. `Shift+F10` or the Menu key opens it from the keyboard.
- **Plain text for other files** — Files that are not named `.md` or `.markdown` are edited as plain text, untouched by Markdown rules.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/landing/screenshots/live-preview-dark.png">
  <img width="800" alt="Close-up of a note with the caret inside a bold word: only that word's ** markers are shown, while the italic text beside it stays styled without its markers" src="docs/landing/screenshots/live-preview-light.png">
</picture>

**Notes and files**

- **Plain files** — Every note is one `.md` file named after its first line. Sync it, put it in Git, edit it elsewhere.
- **Note list** — Newest first and grouped by date, with search over titles and contents (`Ctrl+P`). Rename in place, delete to the Recycle Bin after a confirmation.
- **Pinned notes** — Right-click a note and choose Pin to keep it in a Pinned section above the date groups. Pins survive renames and restarts.
- **Open anything** — `Ctrl+O` or `scratchpad.exe <file>` edits any text file in place. Save as writes a copy and carries on editing it.
- **Bring over Notepad's tabs** — On first start, Scratchpad offers to turn Notepad's unsaved tabs into notes, each dated when it was last changed. Notepad keeps its own copy. File > Import from Notepad does it again at any time, skipping tabs that are already notes.

**Saving and safety**

- **Autosave** — A note is saved shortly after you stop typing, by writing a temporary file and renaming it, so a crash never leaves half a note.
- **Crash recovery** — Unsaved text is snapshotted within half a second and offered back with Restore or Discard after a crash.
- **Other programs** — A note changed on disk while you have no edits is reloaded. If you have edits, you choose which version to keep, and the other one stays one Undo away.
- **Honest encodings** — A file's CRLF or LF line endings are kept. A file that is not valid UTF-8 opens read-only until you click Edit Anyway.
- **Large files** — Files over 64 MB open read-only as plain text, read in pieces so they take no more memory than the text shown; of files over 256 MB the first 256 MB is shown.

**Finding and view**

- **Find and replace** — In the open note, with match case, regular expressions (`$1` in the replacement; `\n` finds across lines, as in VS Code), replace all and go to line.
- **Zoom and wrap** — Text size from 50 % to 400 % (`Ctrl+=`, `Ctrl+-`, `Ctrl`+wheel), word wrap on or off (with a horizontal scrollbar when it is off), a Notepad-style status bar with line, column, character count, which images the document shows, zoom, line ending and encoding.
- **Middle-click scrolling** — As in browsers: middle-click in the note or the note list and move the pointer away to scroll that way, or hold the button and release it to stop. View > Middle-click scrolling turns it off.
- **Spelling** — Misspelled words get a wavy underline from Windows' own spell checker. Right-click one for its suggestions, Add to dictionary or Ignore. Windows' autocorrect list applies when a word ends ("teh" becomes "the" as you type; `Ctrl+Z` undoes it). It checks in the first of your Windows languages that has a dictionary. Code, links, web and e-mail addresses, paths and front matter are left alone. Both can be turned off in the View menu.
- **Themes and narrow windows** — System, Light or Dark. The note list collapses (`Ctrl+\`) and floats over the note in a narrow window.
- **Screen readers** — Narrator, NVDA and JAWS read the menus, the note list, the note (by line, word and character, with the selection), find and replace, settings, and the notices and messages as they appear. Every button has a name, and commands are read with their shortcuts.

<p>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/landing/screenshots/find-replace-dark.png">
    <img width="532" alt="Find and replace: the find bar at the top right with &quot;the&quot; found 1 of 5 times and every match highlighted in the note" src="docs/landing/screenshots/find-replace-light.png">
  </picture>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/landing/screenshots/narrow-dark.png">
    <img width="266" alt="Scratchpad in a narrow window, with the note list collapsed so the note fills the window" src="docs/landing/screenshots/narrow-light.png">
  </picture>
</p>

<details>
<summary><b>Keyboard shortcuts</b></summary>

The menu bar under the title bar has File (new note, open, save, save as, settings, exit), Edit (undo, redo, clipboard, delete, find, find next and previous, replace, go to line, select all) and View (zoom, and ticks for the status bar, word wrap, middle-click scrolling, spell check, autocorrect, auto-replace symbols, source mode and the sidebar, and the Markdown Extensions, Folding and Images submenus). Each command shows its key. Alt+F, Alt+E, Alt+V or F10 open a menu from the keyboard. Right-clicking in the note (or Shift+F10, or the Menu key) opens its own menu, as in Notepad: undo, cut, copy, paste, delete, select all and a Formatting submenu, with the spelling suggestions first on a misspelled word.

The usual Windows editing keys work as in Notepad: arrows, Home/End, Ctrl+arrows, Shift to select, Ctrl+Backspace/Delete, Ctrl+Insert/Shift+Insert/Shift+Delete. Words are Unicode words (`don't` and `3.14` are one), and lines wrap where Unicode allows.

| Keys | Action |
| --- | --- |
| Ctrl+N | New note |
| Ctrl+S | Save now (notes also save themselves) |
| Ctrl+O | Open a file; files outside the notes folder are edited in place, `.txt` and other non-Markdown files as plain text |
| Ctrl+Shift+S | Save as another file and go on editing that one |
| Ctrl+Shift+F, Ctrl+P | Search notes |
| Ctrl+\ | Show or hide the note list (in a narrow window it floats over the note) |
| Ctrl+F | Find in the note; Enter / F3 next, Shift+Enter / Shift+F3 previous, Alt+C match case, Alt+R regular expression, Esc close |
| Ctrl+H | Replace in the note; Enter replace, Ctrl+Alt+Enter / Alt+A replace all, Tab next field |
| Ctrl+G | Go to line |
| Ctrl+Z / Ctrl+Y, Ctrl+Shift+Z | Undo / redo |
| Ctrl+B, Ctrl+I, Ctrl+Shift+X, Ctrl+E | Bold, italic, strikethrough, inline code (again at the end of the text: carry on unformatted) |
| Ctrl+K | Link |
| Enter / Shift+Enter | New line continuing the list or quote / plain new line |
| Tab / Shift+Tab | Nest a list item / move it out (elsewhere Tab inserts four spaces) |
| Ctrl+Shift+D, Alt+Up/Down | Duplicate lines, move lines |
| Ctrl+/ | Show all Markdown markers (View > Source mode) |
| Ctrl+Shift+[, Ctrl+Shift+] | Fold the section the cursor is in, unfold it |
| Ctrl+= / Ctrl+-, Ctrl+wheel | Make the note's text larger / smaller (50% to 400%) |
| Ctrl+0 | Normal text size |
| Middle-click, or hold the middle button | Scroll the note or the note list towards the pointer, faster the further it is; a click, a key or the wheel stops it |
| Ctrl+click | Open a link, a wikilink's page or an image (in your image viewer) |
| Right-click a note | Pin or unpin, rename, delete, show in folder |
| Right-click in the note, Shift+F10, Menu key | Undo, cut, copy, paste, delete, select all and formatting; on an underlined word, its spelling suggestions, add to dictionary and ignore first |
| Up/Down, Enter, F2, Delete | In the note list: open the previous/next note, go to the note, rename, delete (asks first) |
| Ctrl+, | Settings |
| Ctrl+W, Ctrl+Q | Close the window, quit |
| Alt+F, Alt+E, Alt+V, F10 | Open the File, Edit or View menu (F10: File); arrows to move, Enter to choose, Esc to close |

</details>

## Download

Get the latest release from [GitHub Releases](https://github.com/waterrmalann/scratchpad/releases/latest). It needs Windows 10 or 11 (x64).

- **Installer** — `Scratchpad-<version>-x64.msi`. A per-user install: no administrator rights, installs to `%LOCALAPPDATA%\Programs\Scratchpad`, adds a Start Menu shortcut and an uninstall entry, lets you start it by typing `scratchpad` in Win+R (a terminal still needs it on PATH), offers Scratchpad in "Open with" for `.md`, `.markdown` and `.txt` files, and a newer MSI upgrades in place. Uninstalling leaves your notes and settings alone.
- **Portable** — `Scratchpad-<version>-x64-portable.zip`: `scratchpad.exe` with the licence and this readme. Unzip it anywhere and run it. Notes and settings still live in the usual folders (below), not next to the exe.

`SHA256SUMS.txt` lists the checksums of both: compare with `Get-FileHash <file>`.

## Where things live

- **Notes** — `Documents\Scratchpad`. Change the folder in Settings (`Ctrl+,`).
- **Settings** — Theme, images and notes folder, in `%APPDATA%\Scratchpad\config.json`. The window's size and place, zoom, word wrap, middle-click scrolling, spell check, autocorrect, symbol replacement, Markdown extensions, status bar, sidebar, pinned notes, each document's images choice and last note are remembered there too. Web images are cached in `%LOCALAPPDATA%\Scratchpad\image-cache`.
- **Environment** — `SCRATCHPAD_NOTES_DIR` uses another notes folder (Settings then cannot change it) and `SCRATCHPAD_CONFIG_DIR` another folder for the config, recovery snapshots and log. Set both to try the app on a scratch folder.
- **Command line** — `scratchpad.exe <file>` opens that file, as File > Open does. The installer adds Scratchpad to "Open with" for `.md`, `.markdown` and `.txt` files without making it the default (choose "Always" there, or Settings > Default apps, to do that); with the portable zip, use "Open with" > "Choose another app" and pick `scratchpad.exe`. Each file opened this way gets its own window, also while the app is running.

## How it's built

```
scratchpad/
├─ crates/
│  ├─ scratchpad-editor/   # Rope buffer, cursor, undo, Markdown parsing, find. No GPUI.
│  ├─ scratchpad-core/     # Notes folder, atomic saves, search, config, recovery, watcher. No GPUI.
│  ├─ scratchpad-spell/    # Spell checking: Windows' checker, or Hunspell dictionaries. No GPUI.
│  └─ scratchpad/          # The GPUI app: window, views, key bindings. Thin.
```

- The editor state lives in `scratchpad-editor`, which is tested headlessly with integration and property tests. The views only draw it.
- Offsets into the text are byte offsets in a rope; line endings are normalised to LF in memory and restored on save.
- The app is tested end to end with GPUI's headless test context: simulated keystrokes against a temporary notes folder, asserting on the files on disk.

## Build

To build it yourself you need Windows 10/11, a recent stable [Rust](https://www.rust-lang.org/tools/install) (MSVC toolchain; GPUI needs newer than 1.95, so run `rustup update stable` if the build fails in `gpui-macros`) and the Windows SDK.

```powershell
git clone https://github.com/waterrmalann/scratchpad.git
cd scratchpad
cargo build --release -p scratchpad   # target/release/scratchpad.exe; slow: fat LTO over GPUI
```

## Run

```powershell
./target/release/scratchpad.exe   # release build
cargo run -p scratchpad           # debug build, logs to the console
```

To try it without touching your notes or settings, point it at scratch folders first:

```powershell
$env:SCRATCHPAD_NOTES_DIR = "$env:TEMP\scratchpad-try\notes"
$env:SCRATCHPAD_CONFIG_DIR = "$env:TEMP\scratchpad-try\config"
```

## Build the installer

Build the per-user MSI described under [Download](#download) (needs the .NET SDK too; WiX is restored as a repo-local tool):

```powershell
powershell -File packaging/build-installer.ps1   # -> target/installer/Scratchpad-<version>-x64.msi
```

Releases are built by GitHub Actions (`.github/workflows`): pushing a `v<version>` tag that matches the workspace version tests the app, builds the MSI and the portable zip, and publishes them with `SHA256SUMS.txt`.

## Test

```powershell
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings   # must be clean
cargo fmt --all --check                                 # must be clean
```

## Performance

Typing and scrolling take about 5 ms from input to paint in a 10 MB note. Startup is about 300 ms, almost all of it GPUI and the graphics driver. Budgets, numbers and how to measure them (`scripts/measure.ps1`) are in [docs/performance.md](docs/performance.md).

## Design decisions

Every significant decision is written down as an ADR, indexed in [docs/adrs/README.md](docs/adrs/README.md).

## License

MIT
