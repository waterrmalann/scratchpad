# 0195. GPUI 0.3: one Direct3D device, and no font warm-up
Date: 2026-12-16
Status: Accepted; amends ADR 0110

## Context
ADR 0110 found that ~400 ms of the ~440 ms to the first frame was GPUI 0.2.2's Windows platform
initialisation: a Direct3D 11 device created only to test the adapter, then the real one, then
DirectWrite's system font collection with an update check. It worked around the fonts with a helper
thread (`warm_up::load_fonts`) and left the devices alone, since fixing them meant forking GPUI.

GPUI 0.3.0 (crates.io, 2026-12-09, now developed in github.com/zed-industries/gpui) contains both
fixes: the test device is kept as the real one (zed-industries/zed#49001), and the font collection
is loaded without the update check (zed-industries/zed#66001). A font missing from the collection
still makes GPUI refresh it.

## Decision
- Depend on `gpui` 0.3.0 and `gpui_platform` 0.3.0. The platform backends moved out of `gpui`:
  the app starts with `gpui_platform::application()`, which on Windows needs no features and turns
  on GPUI's manifest itself; elsewhere `gpui_platform` takes `font-kit`, `wayland` and `x11`.
- Remove `warm_up.rs` and the direct `windows` dependency. With GPUI no longer checking for font
  updates, the helper thread's own check ran while GPUI created its device and slowed it by
  ~150 ms. The app crate has no `unsafe` code left.
- Measured on the laptop of ADR 0110 (RTX 3050 driving the display), release builds, 9 rounds
  alternating the three builds, machine 6-15 % busy (ms from process creation, median and range):

  | Build | Device created | Platform ready | Window | First frame | Private bytes |
  | --- | --- | --- | --- | --- | --- |
  | GPUI 0.2.2 (7bfb6f0) | 418 | 483 | 522 | 527 (519-542) | 86.8 MB |
  | GPUI 0.3.0, font warm-up kept | 406 | 406 | 455 | 456 (448-473) | 69.6 MB |
  | GPUI 0.3.0, no warm-up | 253 | 253 | 301 | 304 (295-313) | 68.8 MB |

  The 0.2.2 build measured ~90 ms slower today than in ADR 0110 (438 ms); the comparison is
  within one session. The dropped test device also frees ~18 MB of private bytes (driver state).
- API changes taken with the upgrade, none of them in behaviour we rely on:
  - `App::open_window` returns a task: the window opens on the next turn of the event loop.
    `open_main_window` returns that task; `run` logs `main window created` when it resolves, and
    tests wait for it.
  - `KeyBinding::new` no longer accepts the `secondary-` prefix, which needs the running app to
    resolve; the `secondary!` macro writes `ctrl-` (`cmd-` on macOS) at compile time instead.
  - `Window::focus`, `Window::blur`, `Modifiers::secondary` and `Modifiers::secondary_key` take
    the app context; `Corner` is `Anchor`; `ScrollWheelEvent` is `ScrollEvent` with a `source`;
    `ShapedLine::paint` takes an alignment; entity updates through `AsyncApp` no longer fail.
  - `debug_bounds` keeps only the last frame's elements, so tests can now check that an element
    is gone (`common::is_rendered`).
  - The test scheduler fails a test when another thread touches it, unless parking is allowed
    first; the one test that runs the spell checker on a real thread now allows it before
    starting the thread (it failed about once in two full runs before).
- GPUI 0.3.0 uses standard-library functions newer than Rust 1.95, so building needs a recent
  stable Rust (`rustup update stable`); CI already installs the latest stable. Built and tested
  with 1.100.1. No `rust-version` is declared: GPUI declares none, and the exact minimum is
  untested.

## Consequences
- First frame ~300 ms on this machine, against the < 250 ms cold budget of PLAN §37; what is left
  is still GPUI's platform initialisation (one device ~250 ms, mostly loading the NVIDIA driver)
  and its window (~50 ms).
- The release binary grows from 8.8 MB to 11.2 MB (8,806,912 -> 11,207,680 bytes), all of it in
  GPUI 0.3 and its dependencies: machine code +1.95 MB, read-only data +0.41 MB. Attributed from
  linker maps of both builds (code bytes by the crate named in each symbol):
  - Regular expressions, ~+0.55 MB: GPUI's SVG renderer now matches `\p{Emoji_Presentation}`
    with `regex` (Unicode and `perf` features), adding `regex-automata`, `aho-corasick` and their
    tables. Before, a smaller part of `regex-automata` was linked (158 KB, now 462 KB).
  - SVG text shaping, ~+0.5 MB net: `usvg` 0.49 replaced `rustybuzz` and `ttf-parser` with
    `harfrust`, `skrifa` and `read-fonts` (+0.9 MB, -0.4 MB).
  - Time zones, ~+0.25 MB: `jiff`, used by GPUI's accessibility debug output (`Zoned::now`).
  - Accessibility, ~+0.2 MB: `accesskit` and `accesskit_windows`, the new UI Automation support
    (screen readers), plus part of the platform crate.
  - GPUI itself, ~+0.25 MB: `gpui`, `gpui_platform_windows`, `gpui_renderer_d3d11` and
    `gpui_scheduler` together, against the old `gpui` with `lyon` and its own `sum_tree`.
  - The rest: `windows` bindings +74 KB, Scratchpad's own code +51 KB (the async window opening
    and the API changes), unnamed constants +0.3 MB (probably the new Unicode and time-zone tables).
  None of these can be turned off: GPUI has no features for them.
- ADR 0021's reasoning that panics abort inside GPUI's window procedures and thread-pool
  callbacks was checked against GPUI 0.2.2 and has not been re-checked for 0.3.0.
- `scripts/measure.ps1` works unchanged: GPUI still logs `Created device`.
