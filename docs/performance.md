# Performance

Performance is a product feature (PLAN §37-38). Numbers below are from a Windows 11 laptop
(Core i7-12700H, 32 GB, RTX 3050 Laptop GPU driving the only display, Iris Xe idle, 125 % scaling),
release builds, usually while other builds ran: they are medians with ranges, not lab figures.

## Budgets and where we are

| Metric | Budget (PLAN §37) | Now |
| --- | --- | --- |
| Warm start to first frame | < 100 ms (cold < 250 ms) | 304 ms median (295-313), 2026-12-16 |
| Input to render | < 16 ms | 4.5 ms p50, 12.6 ms max (10 MB note), 2026-10-09 |
| Idle memory | < 50 MB (stretch < 30 MB) | 58 MB working set, 69 MB private, 2026-12-16 |
| 1 / 5 / 10 MB notes | usable | typing and scrolling as above |

Startup and private bytes are over budget, and nearly all of both is GPUI and the graphics driver,
not Scratchpad (ADR 0110, ADR 0113, ADR 0195).

## How to measure

- **Startup and memory**: `powershell -File scripts/measure.ps1 [-Runs 7] [-Build] [-Note big.md]`.
  It runs the release build on scratch folders (never your notes or settings) and prints, from
  process creation: `main` reached, Direct3D device created, GPUI platform initialised, window
  created, first frame, first note shown, then working set and private bytes after 3 s.
  `-Exe other.exe` measures another build; alternate builds when comparing.
- **Timing guards**: `cargo test --release -p scratchpad-editor -p scratchpad-core -p scratchpad
  --test perf -- --nocapture` (or `measure.ps1 -Tests`). They fail only far above today's times
  (ADR 0114) and print every time. The app's guard links the whole app with fat LTO, which takes
  about five minutes; leave out `-p scratchpad` to skip it.
- **Benches**: `cargo bench -p scratchpad-editor` and `cargo bench -p scratchpad-core` (add
  `-- --quick` for a fast pass, or a name filter such as `-- save_10MB`).
- **Typing and scrolling**: run with `SCRATCHPAD_LOG=info,scratchpad::editor_view=trace` and read
  the `input painted` lines: `latency` is from the input being applied to the end of the editor's
  paint, `frame` the editor's own layout and paint.

## Startup

GPUI 0.3 (ADR 0195), median of 9 rounds alternating builds, machine 6-15 % busy, 2026-12-16 (ms
from process creation):

| Build | `main` | Device created | Platform ready | Window | First frame | Note shown |
| --- | --- | --- | --- | --- | --- | --- |
| GPUI 0.2.2 (7bfb6f0) | 15 | 418 | 483 | 522 | 527 (519-542) | 526 |
| GPUI 0.3.0, font warm-up kept | 16 | 406 | 406 | 455 | 456 (448-473) | 459 |
| Now: GPUI 0.3.0, no warm-up | 16 | 253 | 253 | 301 | 304 (295-313) | 303 |

GPUI's platform initialisation now takes ~235 ms after `main`: a DXGI factory and one Direct3D 11
device (mostly loading the NVIDIA driver); DirectWrite's font collection loads without an update
check and costs next to nothing. GPUI then creates the window in ~50 ms. Our code before the first
frame takes under 10 ms; the note is read after the window exists. The 0.2.2 build was ~90 ms slower
than in the earlier pass below, so compare rows within one table only.

GPUI 0.2.2, median of 7 runs each, alternating builds, machine ~16 % busy, 2026-10-09:

| Build | `main` | Device created | Platform ready | Window | First frame | Note shown |
| --- | --- | --- | --- | --- | --- | --- |
| Before (11bb693) | 15 | 331 | - | 537 | 539-541 | 540-545 |
| Font warm-up (ADR 0110) | 16 | 334 | 391-396 | 437 | 438-439 | 442-443 |
| Font warm-up, 10 MB note | 16 | 343 | 402 | 457 | 460 | 499 (before: 613) |

Then, GPUI created two Direct3D 11 devices (~180 + ~115 ms on the NVIDIA GPU) and loaded
DirectWrite's font collection with an update check, which a helper thread started early
(~160 -> ~55 ms on the main thread). What was tried and rejected (adapter choice, holding a device,
DirectComposition) is in ADR 0110.

## Memory

Idle with one short note, 3 s after start: 58 MB working set, 69 MB private bytes with GPUI 0.3
(2026-12-16; the 0.2.2 build measured 59 / 87 MB in the same session: its second Direct3D device
kept ~18 MB of driver state, ADR 0195). Earlier, with GPUI 0.2.2 (2026-10-09): 52 / 77 MB idle; an
empty GPUI window cost 48-53 / 74-76 MB on its own, a Direct3D device alone ~30 / ~40 MB;
Scratchpad's own share is 2-4 MB (ADR 0113). With a 10 MB note open: 79 / 104 MB (GPUI 0.2.2). What the app keeps after use is
bounded: layout cache (ADR 0030), note search cache freed when the search closes, undo history 32 MiB
of text (ADR 0112), saves and recovery snapshots share the rope (ADR 0111).

## Engine (criterion, release)

| Operation | Time |
| --- | --- |
| Open 1 MB / 10 MB | ~1.7 ms / ~21 ms (ADR 0007) |
| Keystroke in 10 MB, with undo | 3.5-5.5 µs |
| Keystroke + Markdown restyle, 10 MB (two keystrokes) | 20-95 µs (ADR 0041) |
| Style 50 visible lines | ~27-36 µs |
| Save or recovery snapshot of 10 MB, UI thread | 22 ns + ~3 µs on the next keystroke (was 17.4 ms) |
| The same, serialized by the writer (background) | 9.2 ms |
| Find bar: keep ~1M matches in step, edit at start / end | 0.68 ms / 0.7 µs (was 0.86 / 0.63 ms) |
| Find a regular expression in 10 MB (background): most patterns / `[^z]+` / `.` to 1M matches | 3-10 ms / ~170 ms / ~60 ms; text search ~30 ms (`tests/perf.rs`, ADR 0197) |
| Note search, 1,000 notes: first / warm | ~85-134 ms / 1.5-5 ms |

## Typing and scrolling (Milestones 3-4)

Markdown-heavy notes repeated to 1 MB and 10 MB; an in-process driver typed a character every
33 ms at the end and the start, then scrolled 300 wheel steps of 120 px every 16 ms (ms):

| Document | Action | Latency p50 / p90 / max | Frame p50 / p99 / max |
| --- | --- | --- | --- |
| 1 MB | typing | 4.7 / 7.4 / 9.3 | 0.85 / 1.78 / 2.42 |
| 1 MB | scrolling | 4.6 / 7.3 / 10.7 | 0.82 / 1.79 / 2.07 |
| 10 MB | typing | 4.5 / 7.4 / 10.1 | 0.92 / 1.80 / 5.03 |
| 10 MB | scrolling | 4.5 / 7.3 / 12.6 | 0.53 / 1.19 / 1.41 |
| 10 MB | jump to end + first keystroke | 25.0 | 16.7 |

Most of the latency is waiting for the next frame; the editor's share stays under 2 ms because only
visible lines are shaped and an edit re-shapes only the lines whose style changed (ADR 0030, 0071).
These numbers predate this pass, which removed the 17 ms UI-thread copies that non-stop typing caused
every 500 ms (recovery snapshots) and every 2 s (saves); they were not re-measured with the driver.

Scrolling with the middle button (ADR 0201) does a wheel step's work per frame. In a 10 MB note in
the headless test window (no real font shaping or painting), at about 120 px a frame, 2026-12-25:
0.51 ms a frame, 0.54 ms a wheel step (`crates/scratchpad/tests/perf.rs`, limit 16 ms).

## Spell checking (ADR 0170)

The checker runs on its own thread; what the UI thread does for it (release build, timed in a loop,
2026-11-11). These were measured once by hand; no test guards them:

| Work on the UI thread | When | Time |
| --- | --- | --- |
| Pick the prose of 250 lines of Markdown (`prose_segments`) | a check: 300 ms after typing stops, or on scrolling to lines not checked | ~0.45 ms |
| The same for one 5 MB line, read up to the 256 KB limit | as above | ~2.3 ms |
| Autocorrect: find the word just ended and whether it is prose | a typed space or `.,;:!?` | ~2-3 µs + one channel send |

Autocorrect no longer waits for the checker: the correction is applied when its answer arrives
(normally within the same frame), only if the note is unchanged.

## Typed replacements (ADR 0180)

Only a keystroke that can end a rule (`>`, `-`, `=`, `.`, `)`) does more than before; the rest
cost one scan of a 14-entry table. Release build, `crates/scratchpad-editor/tests/perf.rs`, 2026-11-11:

| Work on the UI thread | When | Time |
| --- | --- | --- |
| Type `-` and `>` in a 10 MB note, and replace them with `→` (two keystrokes, one replacement) | a rule's last char | 15-45 µs |
| Type `-` after `-` in front matter 1,000 lines long (no replacement) | as above, the most text read | ~35 µs |

Deciding reads at most 512 bytes of the two lines before the cursor, up to 16 KB of its line for
code spans and 4 KB for an open HTML comment, the front matter above the cursor in one piece (at
most 64 KB; reading it a line at a time cost ~0.6 ms), and last asks the Markdown structure
whether the text is code (parsing the edited region, which the next frame needs anyway).

## Tables (ADR 0186)

A note with a 200-row, 3-column table with bold, emphasis, code and escaped pipes in its cells
(release, `cargo bench -p scratchpad-editor -- markdown_table`, 2026-11-11):

| Work on the UI thread | When | Time |
| --- | --- | --- |
| Type a char in the middle row and delete it, each followed by styling 50 of the table's lines and looking up their table (two keystrokes) | typing in a table | ~1.16 ms (~0.58 ms per keystroke) |
| Style all 200 rows away from the cursor, in chunks of 64 lines | the engine's share of measuring a grid, once per table after it changes | ~0.6 ms |

The whole table is one region, so a keystroke in it reparses all of it; no grid is laid out while
the cursor is in the table. Measuring a grid also shapes each row once.

## Markdown extensions (ADR 0190)

Highlights and emoji shortcodes (on by default) cost one more pass over each text run; a run without
`=` or `:` allocates nothing. Release, `cargo bench -p scratchpad-editor -- markdown`, 2026-11-12,
before → after: 1 MB of prose 12.6 → 13.0 ms, the mixed 1 MB document 31.0 → 32.8 ms, two
keystrokes in 10 MB 36 → 38 µs, styling 50 lines 29 → 30 µs. With every option on, 1 MB dense with
highlights, math and shortcodes parses in 30.4 ms and 50 such lines style in 95 µs.

## Unicode segmentation (ADR 0199)

Wrapping by UAX #14 and cursor motion by UAX #29 (ICU4X), release, 2026-12-20, before -> after.
`wrap_timings` in `crates/scratchpad/src/editor_view/geometry.rs` (glyphs 10 px wide, wrapped at
680 px) and `cargo bench -p scratchpad-editor -- motion_1MB_line`:

| Work on the UI thread | Before | After |
| --- | --- | --- |
| Wrap a 396-byte paragraph (the line being typed in) | 14 µs | 15 µs |
| Wrap one 1 MB line | 69 ms | 33 ms |
| Wrap every line of a 10 MB note (only visible lines are ever laid out) | 445 ms | 328 ms |
| The same with word wrap off | 442 ms | 1.1 ms |
| Down from the end of a 1 MB line of ASCII / of flags | 61 / 16.6 ms | 30 / 23.0 ms |
| Ctrl+Left across a 1 MB word of ASCII / of flags | 24 / 10.0 ms | 13 / 9.8 ms |

## Screen readers (ADR 0196)

Nothing new runs unless a screen reader (any UI Automation client) is connected. With one, a 10 MB
note (169,000 lines) at line 80,000, 200 keystrokes, frame included, test build at opt-level 2,
2026-12-20, five runs: 0.9-1.1 ms per keystroke without a screen reader, 2.2-2.8 ms with one. Of
that, gathering the note's exposed text (112 runs, 7 KB: the lines on screen and up to 40 on each
side) takes 0.50 ms p50 (0.56-0.59 ms p90) and adding it to the tree 0.03 ms; the rest is GPUI building and AccessKit diffing
the window's tree. Run `cargo test -p scratchpad --test accessibility -- --ignored --nocapture`
(with `CARGO_PROFILE_DEV_OPT_LEVEL=2`) to print the times.

## Binary

`target/release/scratchpad.exe` is 8.0 MB (icon and version resource ~12 KB); the MSI is ~2.9 MB
(release 1.0.0, measured 2026-11-11). The highlights, math and emoji shortcodes of ADR 0190 add
113 KB (8,490,496 → 8,606,208 bytes): the shortcode table and the new code. GPUI 0.3 (ADR 0195)
takes the executable from 8.8 to 11.2 MB (2026-12-16): regular expressions in GPUI's SVG renderer
(~0.55 MB), `usvg`'s new text shaper (~0.5 MB), `jiff` (~0.25 MB), accessibility (~0.2 MB) and
GPUI's own growth (~0.25 MB); the breakdown is in ADR 0195. The MSI was not re-measured. Unicode
segmentation from ICU4X (ADR 0199) changed it by -5.5 KB (11,207,680 -> 11,202,048 bytes): its word
and grapheme tables replace `unicode-segmentation` in our code and the hand-written wrapping rules. Local
images shown inline (ADR 0198) add 1.07 MB (11,207,680 → 12,275,200 bytes, 2026-12-20): the image
decoders GPUI already depended on, no longer dropped by the linker. Decoding only PNG, JPEG, GIF,
WebP, BMP and ICO, each by its own decoder rather than through GPUI's `Image::to_image_data` (which
links every format the `image` crate is built with), takes 296 KB of that back (12,397,056 →
12,093,952 bytes, 2026-12-20). Images from the web (ADR 0200) add 179 KB (12,093,952 → 12,277,248
bytes, 2026-12-20): WinHTTP bindings, the disk cache, the SVG check and the status bar menu; URLs are
parsed by our own code because the `url` crate's international domain names cost another 202 KB. Regular expressions in find and
replace (ADR 0197) add 34 KB (11,207,680 → 11,242,496 bytes measured without ADR 0198, 2026-12-20):
they use the engine GPUI already links. Screen-reader support (ADR 0196) adds 86.5 KB (12,308,480 →
12,397,056 bytes, both on b98e6cf, 2026-12-20): our roles, labels and text runs; AccessKit was
already linked.
