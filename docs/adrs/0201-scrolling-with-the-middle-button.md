# 0201. Scrolling with the middle mouse button, as in browsers
Date: 2026-12-25
Status: Accepted; amends ADRs 0114 and 0150

## Context
Browsers on Windows scroll towards the pointer after a middle click, at a speed set by how far it is
from where it was clicked. People used to it try it in the note and the note list, where the middle
button did nothing (issue 15). It must cost nothing while it is not used, and no more than the wheel
while it is.

## Decision
- **One state per window** (`middle_scroll.rs`). `MiddleScroll`, an entity of the main window drawn
  over all of it, holds the anchor, the pane being scrolled, the directions it scrolls in and where
  the pointer is. The panes only emit where a middle press starts it, or that they show something
  else now, and move by the distance they are given, so two panes can never scroll at once.
- **What starts it.** A middle press where the wheel scrolls: on the note or the sidebar's list, not
  on their scrollbars, and not on the sidebar's search field, buttons or Files section, which do not
  scroll. A pane that fits does not start it, nor does a press on a link's text, which is left free
  for opening it. An image does start it, although Ctrl+click opens it: it may fill the view. The
  caret, the focus and the open note stay as they are.
- **Click or drag.** Released before the pointer has left the dead zone (15 px either way from the
  anchor), it goes on by itself; released after that, it ends. A move without the button held means
  it was released where the window could not see it.
- **Speed.** Per axis, 0.008 × d^2.2 px/s for d px beyond the dead zone, up to 30,000 px/s: slow
  enough to read along nearby, and thousands of pixels a second at a window's height. The dead zone
  is per axis too, so moving roughly straight down does not drift sideways.
- **Frames.** Each step runs in a next-frame callback, just before the frame is drawn, and scrolls by
  speed × time since the last one, so the frame rate does not matter; a step counts 100 ms at most, so
  a hitch does not make the text jump. No frame is asked for while the pointer is in the dead zone,
  and a pane at its end is not redrawn.
- **What ends it.** Any mouse button, any key, the wheel, the window losing focus, another document in
  the note, other rows in the list, or the sidebar being shown or hidden. The click that ends it does
  nothing else, and nor does Escape (it does not also close the find bar). Other keys and the wheel
  also do what they always do: unlike a browser, this is an editor, and a typed letter must not be
  lost.
- **Icon and cursor.** A round icon at the anchor has an arrowhead for each direction the pane could
  scroll in when it started: up and down, left and right (a short note with a long unwrapped line),
  or all four. The pointer is GPUI's resize arrow along the direction of travel. Windows draws those
  with a head at both ends, so they show the axis rather than the way; GPUI has no cursors for this,
  and none that hides the pointer to draw one of our own.
- **Setting.** View > Middle-click scrolling, on by default, remembered in the config as
  `middle_click_scroll`. Off, a middle press does what it did before. It is in the View menu with the
  other things turned on and off rather than in the settings panel, which stays small (ADR 0080).

## Consequences
- Horizontal scrolling is decided when it starts, from the lines on screen (ADR 0132). If long lines
  only come into view on the way, clicking again picks them up.
- `tests/perf.rs` in the app crate is the first timing guard that runs the views, in GPUI's headless
  test window (ADR 0114 left them out). Its text system does not shape with real fonts and nothing is
  painted, so it covers our own share of a frame. `tests/middle_scroll.rs` checks in every build that
  scrolling shapes only the lines that come into view.
- Middle-click paste (the primary selection on Linux) would need the same press; it is not planned.
