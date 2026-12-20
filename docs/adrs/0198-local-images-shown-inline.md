# 0198. Local images are shown inline in live preview
Date: 2026-12-20
Status: Accepted; amends ADR 0185; amended by 0200

## Context
ADR 0185 styled `![alt](src)` as a link and left it at that: nothing fetched, decoded or shown.
Notes often hold screenshots and diagrams kept next to them, and Obsidian and VS Code's preview show
them. GPUI 0.3 depends on the image decoders (PNG, JPEG, GIF, WebP, BMP, TIFF, ICO and more through
the `image` crate) and an SVG renderer (`resvg`) and compiles them in (ADR 0195), but the linker dropped
the decoders while nothing called them. The editor view lays out its own lines (ADR 0030, 0071): an image has to become part
of a line's height for scrolling, folding, hit testing and the caret to keep working, and typing in a
10 MB note must stay within a frame (PLAN rule 8).

## Decision
- **Sources.** `editor_view::images::resolve` turns an image's destination (as pulldown-cmark reads
  it: `<...>` unwrapped, backslash escapes applied) into a file: a path relative to the folder of the
  open note (a new note's: the notes folder), an absolute path (`C:\...`, `C:/...`, `\\server\share`)
  or a `file:` URL (`file:///C:/...`, `file://localhost/...`, `file://server/share/...`), with
  `%XX` escapes decoded (kept as typed if they do not decode to UTF-8). Any other scheme (`http`,
  `https`, `data`, ...) is never fetched: the image stays a link, as before. So does a file without an
  image extension (`png`, `jpg`, `jpeg`, `gif`, `webp`, `bmp`, `tif`, `tiff`, `ico`, `svg`), over
  64 MB, missing, or that does not decode (a TIFF among them: see Loading); those that name an image
  file are drawn as a dashed link, like a wikilink to a missing page (ADR 0188). As CommonMark says, a backslash before punctuation is
  an escape, so `C:\.hidden\a.png` must be written with `/` or `\\`.
- **Where it shows.** Only in live preview: not in source mode (Ctrl+/), plain text files, table rows
  or code. An image whose line holds nothing else to show (whitespace, and the line's quote markers,
  bullet or task box) takes the place of the line's text while the selection is off the line, from
  the top of its row, where its text would start (so a list item's bullet stays beside it). With the
  selection on the line, or text beside it, the line's text shows as typed or styled and its images
  go under its rows, lined up with its wrapped rows (after a quote's bar or a bullet). Several images
  on a line stack one under another. The cursor's line keeps showing its image under the source, so
  moving onto it adds one row rather than replacing the image with text, as in Obsidian.
- **Size.** An image is as large as its pixels are on the display (a 200-pixel-wide PNG on a 200 %
  display is 100 px wide), an SVG as large as it says, rendered at the display's scale. It shrinks
  with the text below 100 % zoom but never grows past that size, and is scaled down, keeping its
  aspect ratio, to the width of the text column (also without word wrap) and to 40 em high (600 px at
  the normal size). 0.25 em of room above and below each image; corners rounded by 3 px.
- **No setting.** Images are CommonMark, not one of the optional extensions of View > Markdown
  Extensions, and only local files are read, so there is no toggle; source mode shows the text.
  (ADR 0200 adds one: a document shows no images, local ones, or also those from the web.)
- **Layout.** A line's `LineKey` carries the images it shows (`LineImages`: each image's columns,
  file and decoded picture, compared by identity, and whether they replace the text), so a line is
  shaped again only when one of its images loads, changes or the reveal around it changes. The line's
  height includes its images, so scrolling, the scrollbar, folding (a hidden line has no height),
  hit testing and the code-block and quote backgrounds take them in without knowing about them. A
  click on an image puts the cursor on its line, which shows its source. Up and Down go from the
  line above an image to its line and from there past the image in one step; PageUp/PageDown count
  the images' height. Without images, a line's key has an empty list and nothing else changes.
- **Loading.** Images are looked up while lines' keys are built, which happens only for the lines
  laid out (the visible ones and four on each side), so a long note decodes only what is near the
  viewport. An image not seen before is read and decoded on the background executor; until then
  its line shows it as a link. A bitmap's format is told by its first bytes, not its extension, and
  only PNG, JPEG, GIF, WebP, BMP and ICO are decoded, each by its own decoder in the `image` crate
  (`PngDecoder`, `JpegDecoder`, ...), to its first frame, turned as its EXIF orientation says. GPUI's
  `Image::to_image_data` would do the same through `ImageReader`, whose match on the format links
  every decoder the `image` crate is built with (GPUI turns on TIFF, OpenEXR, HDR, DDS, farbfeld,
  PNM, QOI, TGA and AVIF too); calling the six by name lets the linker drop the rest. Other formats
  (TIFF, PNM, TGA, QOI, OpenEXR, HDR, DDS, AVIF...) stay links, like a file that does not decode. An
  image of more than 64 megapixels is refused before its pixels are allocated. An SVG is rendered
  by `SvgRenderer::render_single_frame`, at half the display's scale since GPUI renders at twice the
  scale it is given. When it is decoded every line's key is checked again. The line at the top of the
  viewport, if scrolled partly out of view, grows upwards: the text under it stays where it is, as
  when a browser anchors its scroll position. Lines lower down push the text below them down.
- **Memory.** `ImageStore` keeps decoded images by path, with the frame each was last shown in.
  Beyond 256 MB of decoded pixels, images not shown in the current frame are dropped, least recently
  shown first, and asked GPUI to drop from its texture atlas. Only the first frame of an animated
  GIF or WebP is decoded and shown.
- **Changes on disk.** When the window becomes active, the files of the images loaded or found
  missing are checked off the UI thread (modification time and length) and those changed, created
  or deleted are loaded again; the old picture shows until the new one is decoded. The notes folder's
  watcher (ADR 0063, 0145) reports only notes and images may be anywhere, so they are not watched: an image
  edited in another program while Scratchpad keeps the focus updates when the window is next
  activated.
- **Opening.** Ctrl+click on an image, or on a link whose destination resolves to a local file with
  an image extension, opens the file with the system's default app for its type
  (`App::open_with_system`), if it exists. Windows picks the app by extension, so an image extension
  can never start a program; any other file, and any other scheme than http, https and mailto, is
  still not opened (ADR 0185).
- **Tests.** Path resolution, size fitting, format sniffing (including the formats no longer
  decoded) and decoding a PNG to BGRA, a truncated one and one too large, are unit tests
  (`editor_view::images`). `tests/images.rs` writes real PNG and SVG files to a temp folder and checks
  through the app what is drawn (`EditorView::painted_images`, a test seam: GPUI's debug selectors are
  only for its own elements): relative, absolute and file URL paths, the source under the cursor,
  missing and remote images, source mode and plain text, folding, Up/Down and clicks, fitting and
  zoom, Ctrl+click, reloading changed files, a late image at the top of the view, and quotes and
  lists.

## Consequences
- A keystroke costs nothing more on a line without a link marker (a scan of its spans); a line with
  links asks for its decorations once more per restyle, from the parse already cached. Typing 200
  characters at the end and the start of a 10 MB note with two images every 8 lines, in the test
  app (debug build of the app crate, no GPU, two runs each), per keystroke p50 / max: at the end
  1.5-1.8 / 4.8-6.5 ms, at the start 2.7-3.7 / 4.3-4.9 ms; on the commit before, with the same note,
  1.3-1.4 / 5.1-5.3 ms and 2.8-3.2 / 5.2-5.4 ms. The same note with links instead of images varied
  as much between runs (1.3-1.9 ms p50 at the end), so no change stands out from the noise.
- The release executable grew by 1.07 MB (11,207,680 -> 12,275,200 bytes, 2026-12-20) while images
  were decoded through GPUI's `Image::to_image_data`, which reaches every format's decoder
  whichever is asked for. Calling the six decoders by name took 303,104 bytes (296 KB) of it back
  (12,397,056 -> 12,093,952 bytes, fat LTO, both on 679283a with screen-reader support,
  2026-12-20) and dropped TIFF, which GPUI's path decoded. The remaining ~0.8 MB is the six decoders
  (`png`, `zune-jpeg`, `gif`, `image-webp`, the BMP and ICO code), the `image` crate's pixel
  conversions and our code; no linker map was made to split it further. The SVG renderer was
  already linked for GPUI's icons.
- Not shown: reference images (`![a][ref]`, plain text since ADR 0040), Obsidian's `![[image.png]]`
  embeds (text, ADR 0188), images whose text spans two lines, and images in table cells. Images are
  not part of the selection highlight, and do not sit side by side.
- Screen readers are told nothing about an image yet (no Image role or alt text).
- Opening a note whose images are large decodes them once each; a 12-megapixel photo is 48 MB
  decoded and takes tens of milliseconds on a background thread.
