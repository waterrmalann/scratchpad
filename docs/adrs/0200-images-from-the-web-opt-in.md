# 0200. Images from the web, per document and opt-in
Date: 2026-12-20
Status: Accepted; amends ADR 0185 and 0198

## Context
ADR 0198 shows local images inline and leaves `http:` and `https:` images as links: fetching them
would tell a server when a note is opened, from where, and that it holds the link. Notes copied
from GitHub, wikis and blogs are full of such images, and users want to see them, but not in every
note and not without asking. ADR 0198 also had no way to stop showing local images, which some
users want for notes full of large screenshots. The app has no HTTP client and adds no crates
(PLAN §8); Windows has one (WinHTTP), with the system's proxy and certificate settings, and the
`windows` crate that the app already links for the spell checker and GPUI has bindings for it.

## Decision
- **Modes.** A document shows images in one of three modes (`scratchpad_core::ImageMode`): None
  (every image is a link), Local (local files, as ADR 0198; the default) and Networked (local files
  and `http:`/`https:` images). `data:` URLs and any other scheme are never fetched in any mode.
- **Choosing.** Settings > Images (None | Local | Networked) is the default; a radio group like the
  theme's, reached with Tab and changed with the arrow keys, remembered in `config.json` as
  `images` only when it is not Local. Each document can have its own choice (Default | None | Local
  | Networked) from the status bar's Images item or View > Images. A document without one always
  follows the setting, including when the setting changes later.
- **Per-document memory.** Choices are kept in `config.json` as `document_images`, a map from the
  document's path to its mode. Only explicit choices are stored; Default removes the entry. A note's
  entry moves when the note is renamed (as pins do, ADR 0160) and goes when it is deleted; a file
  from outside the notes folder is kept by its path. A new note's choice is kept in memory and moves
  to the note when it is saved. An entry a later version wrote with a mode this one does not know is
  left out, not the whole map.
- **When the mode applies.** The session gives the editor the document's mode as it puts the text
  in (`Session::loaded`, `start_draft`), never before: while a note loads the editor still shows the
  previous one, which must not fetch with the next one's mode. Choosing in the menu or the settings
  applies at once to the document shown.
- **Status bar.** For a Markdown document with at least one image, in live preview, an item on the
  right says `Images: Local (default)` (following the setting) or `Images: None` (its own choice).
  Hidden for plain text, source mode and documents without images; whether a document has images
  is a quick scan of its text for `![...](...)` on every change up to 256 KB, and once typing
  pauses for 300 ms beyond that, off the UI thread. Clicking the item opens a small menu (Default
  (Local), None, Local, Networked) with the choice ticked; the arrow keys, Enter and Escape work in
  it as in the context menu (ADR 0175). For screen readers (ADR 0196) the item is a button named by
  its text, with a menu popup and its expanded state; the menu's items are check boxes. While the
  mode is Networked and the document has images from the web, a small Reload images button (Segoe
  MDL2 "Refresh") sits beside it. View > Images has the same choices and Reload images, for the
  keyboard and when the status bar is hidden.
- **Fetching.** `web_images::http` uses WinHTTP through the `windows` crate's
  `Win32_Networking_WinHttp` bindings: one session, User-Agent `Scratchpad`, the system's proxy
  (automatic, falling back to the default), the system's TLS and certificate checks. Cookies and
  automatic sign-in are off (`WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION`, autologon
  policy high), so no credentials are sent; at most 5 redirects, never from https to http; 10 s to
  connect, 30 s per read, 60 s in all; `Accept: image/*`. Only absolute `http:`/`https:` URLs with a
  host and without a user name or password are fetched (`web_images::WebUrl`), without their
  fragment, with spaces and other characters a URL cannot hold percent-encoded. The URL is taken
  apart by our own few lines rather than the `url` crate (in the tree, but not linked until now),
  whose international domain names would link Unicode tables: a host must be ASCII (a name, an IPv4
  address or a bracketed IPv6 one), so a name in another script has to be written as punycode. A
  response over 20 MB (by `Content-Length`, or as it is read) is abandoned. The format is told from
  the bytes, as for local files (ADR 0198): the six bitmap formats, or an SVG.
- **SVG from the web.** GPUI's SVG renderer reads the file an `<image>` names from the local disk and
  follows `data:` SVGs. An SVG from the web is drawn only if it parses (`roxmltree`, already in the
  tree through `usvg`) with an `svg` root and every `href` (any namespace) points into the document
  (`#id`) or is a PNG, JPEG, GIF or WebP `data:` URL; anything else, and gzip-compressed SVG, stays
  a link. A link's own `href` (`<a>`) is exempt: it is a destination the renderer never loads, and
  logos often carry one (httpbin's SVG links to w3.org); what is drawn inside the link is still
  checked. So an image from the web never makes the app read a local file or fetch anything more.
- **Laziness.** An image is asked for only when its line is laid out (the visible lines and four on
  each side, ADR 0198), so a long document fetches only what is scrolled near. At most 4 downloads
  run at a time, off the UI thread, the waiting image nearest the viewport first. A waiting image
  whose line is more than a screen (at least 20 lines) from the viewport is not fetched: it is
  forgotten and asked for again when its line is laid out again. A running download is not
  stopped by scrolling (it is at most a few seconds); one for a document no longer shown, or whose
  mode changed, is cancelled at its next read and its result dropped. While an image loads, and
  when it cannot be fetched or decoded, its line shows it as a link, as a local image loading does;
  no space is reserved, as for local images.
- **Memory.** Images from the web share ADR 0198's `ImageStore` and its 256 MB budget, keyed by URL
  instead of path. Leaving Networked drops them. Images loaded stay when another document opens, so
  going back to a document shows them at once; images that failed are asked for again when a
  document opens.
- **Disk cache.** Fetched images are kept in `image-cache` in the app's data folder
  (`%LOCALAPPDATA%\Scratchpad\image-cache`, or under `SCRATCHPAD_CONFIG_DIR`; tests use their temp
  folder): per URL, the bytes and a small JSON record (URL, `ETag`, `Last-Modified`, when it was
  last checked and used, length), named by a hash of the URL and written atomically. A copy checked
  within the last hour is used as is; an older one is revalidated with `If-None-Match` /
  `If-Modified-Since`, and a `304` keeps it; one without validators is fetched again. A `404` or
  `410` deletes it; any other failure (offline, timeout) shows the stale copy. At startup, off the
  UI thread, copies unused for 30 days are deleted, then the least recently used until the cache is
  under 200 MB, along with stray files. Reload images deletes the copies of the open document's
  images and fetches them again.
- **Privacy.** Nothing is fetched unless the document's mode is Networked, by its own choice or the
  setting's. The default is Local, so a new install fetches nothing. Ctrl+click on an image from the
  web opens its URL in the browser, as its link would.
- **Other platforms.** WinHTTP is Windows only; elsewhere `web_images::AVAILABLE` is false,
  Networked is not offered in the settings or the menus, and a stored Networked acts as Local.
- **Tests.** Unit tests: URL parsing (`web_images`), cache planning, freshness, revalidation, the
  30-day expiry and the size cap (`web_images::cache`), validator headers (`web_images::http`), the
  document scan and the SVG check (`editor_view::images`), and the config format. `tests/web_images.rs`
  (Windows) runs a small HTTP/1.1 server on 127.0.0.1 inside the test that serves a PNG and an SVG with
  an `ETag`, answers `If-None-Match` with `304`, counts requests and checks that no cookie or
  credentials are sent and the User-Agent is `Scratchpad`: nothing is fetched in Local or None;
  Networked fetches and draws both; only images near the viewport are fetched until the view
  scrolls to the others; a second open uses the cache without a request, an aged cache revalidates
  with a `304`, a changed image is fetched again and the reload button fetches again; the choice is
  per document, survives a restart and a rename, and Default removes it; the setting applies to
  documents without a choice and the keyboard works in it; the status bar item, its menu (mouse,
  arrows, Enter, Escape) and their screen-reader names; the item is hidden in source mode and
  without images; an SVG that names a local file, an image that does not decode and a 404 stay links.

## Consequences
- The release executable grows by 179 KB (12,093,952 -> 12,277,248 bytes, fat LTO, 2026-12-20):
  the WinHTTP bindings, `roxmltree`'s use outside `usvg`, the cache, the status bar menu and the
  rest of this code. Parsing URLs with the `url` crate instead cost another 202 KB (12,484,096
  bytes), mostly its international domain name tables; hence `WebUrl`.
- A change to the text costs a scan for `![` in documents up to 256 KB (longer ones are scanned off
  the UI thread once typing pauses), and line keys look up images as before. Typing 200 characters at
  the end and the start of a 10 MB and a 200 KB note with two images every 8 lines (a local file and
  an `https:` URL, in Local mode so nothing is fetched), in the test app (debug build of the app
  crate, no GPU; a temporary test, three runs each before and after), per keystroke p50: 10 MB at
  the end 3.8-4.5 ms before, 4.0-4.5 ms after, at the start 3.9-4.7 and 4.1-4.8 ms; 200 KB at the
  end 3.4-4.2 and 3.6-4.2 ms, at the start 4.5-4.8 and 4.2-4.6 ms. Maxima ranged from 6 to 33 ms in
  both. No change stands out from the noise.
- Not verified by the tests: a real server over the internet, TLS, a proxy (automatic or
  configured), redirects and slow or huge responses; WinHTTP handles these, and the code paths
  around them (size cap, timeouts, cancellation) are exercised only by reading.
- Tried by hand on 2026-12-21 against real servers (release build, no proxy configured): PNG, JPEG,
  WebP and SVG over HTTPS (httpbin.org, rust-lang.org, GitHub's CDN, a 220 KB Wikimedia PNG) were
  shown; a `301` to another host and a plain `http:` URL redirected to `https:` were followed; a
  redirect from `https:` to `http:`, a `404`, an HTML page, a JSON body sent after 5 s (the window
  scrolled meanwhile) and expired, self-signed and wrong-host certificates (badssl.com) stayed
  links. With a copy's last check aged past the hour, reopening revalidated it: the check time
  moved and the stored bytes were not rewritten. Still untried: a proxy, the 20 MB cap and the
  timeouts.
- The first image a session fetches may wait for WinHTTP's automatic proxy discovery.
- A copy is used for an hour without asking the server, so an image changed on the server within
  that hour shows the old one until Reload images.
- An image that failed to load is not tried again until Reload images or the document is opened
  again.
- The status bar names the mode, not whether images are loading or failed; there is no indicator
  for downloads in progress.
- A document's choice is keyed by path: a file moved or renamed outside the app loses it (a
  note renamed in the app keeps it).
