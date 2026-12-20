//! Local images shown inline in live preview (ADR 0198).
//!
//! An image `![alt](source)` whose source names a local file is decoded off the UI thread and drawn
//! below its line's text, or in place of the line when the line holds nothing else and the selection
//! is off it. Remote sources (`http:`, `https:`, `data:` and any other scheme but `file:`) are never
//! fetched: they stay styled as links, as do files that are missing or cannot be decoded (with a
//! dashed underline) and images still loading.
//!
//! Decoded images live in an [`ImageStore`] kept by the view, keyed by resolved path. A line's
//! [`LineKey`](super::line_layout::LineKey) holds the images it shows, so a line is laid out again
//! only when one of its images loads, changes or is dropped. Only lines that are laid out (the
//! visible ones and a few around them) ask for their images, so a long note decodes only what is
//! near the viewport.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fs;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use gpui::{
    Bounds, Corners, Pixels, Point, RenderImage, SMOOTH_SVG_SCALE_FACTOR, Size, SvgRenderer,
    Window, point, px, size,
};
use scratchpad_editor::markdown::{DecorationKind, MarkdownState, MarkerKind, StyledLine};
use scratchpad_editor::{Buffer, ByteOffset, Selection};

use super::line_layout::BaseStyle;
use crate::theme::typography;

/// File extensions of the images shown, and opened with Ctrl+click.
const IMAGE_EXTENSIONS: [&str; 10] = [
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "ico", "svg",
];
/// Larger files are not read: they stay links.
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// Decoded images kept beyond this many bytes are dropped, least recently shown first, unless shown in
/// the current frame.
const MEMORY_BUDGET: usize = 256 * 1024 * 1024;
/// An image is at most this tall, in multiples of the font size (600 px at the normal size).
const MAX_HEIGHT_EMS: f32 = 40.;
/// Room above and below each image, in multiples of the font size.
const GAP_EMS: f32 = 0.25;
const CORNER_RADIUS: Pixels = px(3.);

// --- Where an image's file is ---

/// The local file an image's `destination` names, if it names one: a path relative to `dir` (the
/// note's folder), an absolute path (`C:\a.png`, `C:/a.png`, `\\server\share\a.png`) or a `file:`
/// URL. Percent-encoded bytes are decoded (`my%20pic.png`). Any other scheme (`http:`, `https:`,
/// `data:`, ...) is not a local file, and a relative path needs `dir`.
pub(crate) fn resolve(destination: &str, dir: Option<&Path>) -> Option<PathBuf> {
    let destination = destination.trim();
    if destination.is_empty() {
        return None;
    }
    if let Some(scheme) = scheme(destination) {
        return scheme
            .eq_ignore_ascii_case("file")
            .then(|| file_url_path(&destination[scheme.len() + 1..]))
            .flatten();
    }
    let path = PathBuf::from(&*percent_decode(destination));
    if is_absolute(&path) {
        Some(path)
    } else {
        Some(dir?.join(path))
    }
}

/// Whether `path` names a file of an image type shown inline: by its extension, any case.
pub(crate) fn is_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            IMAGE_EXTENSIONS
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
}

/// A URL scheme at the start of `text`: letters, digits, `+`, `-` and `.` after a letter, then `:`.
/// One letter is a drive (`C:`), not a scheme.
fn scheme(text: &str) -> Option<&str> {
    let end = text.find(':')?;
    let scheme = &text[..end];
    let mut chars = scheme.chars();
    let valid = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    (valid && scheme.len() > 1).then_some(scheme)
}

/// The path of a `file:` URL, given what follows `file:`: `///C:/a.png`, `//localhost/C:/a.png`,
/// `/C:/a.png`, or `//server/share/a.png` for a network share. A query or fragment is dropped.
fn file_url_path(rest: &str) -> Option<PathBuf> {
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let path = match rest.strip_prefix("//") {
        Some(authority) => {
            let (host, path) = authority.split_at(authority.find('/').unwrap_or(authority.len()));
            if host.is_empty() || host.eq_ignore_ascii_case("localhost") {
                path.to_owned()
            } else {
                format!("//{host}{path}")
            }
        }
        None => rest.to_owned(),
    };
    let path = percent_decode(&path).into_owned();
    // `/C:/a.png` is the drive path `C:/a.png`.
    let bytes = path.as_bytes();
    let path = if bytes.len() >= 3 && bytes[0] == b'/' && is_drive(&bytes[1..]) {
        path[1..].to_owned()
    } else {
        path
    };
    (!path.is_empty()).then(|| PathBuf::from(path))
}

/// Whether `bytes` start with a drive letter and colon.
fn is_drive(bytes: &[u8]) -> bool {
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

/// Absolute on this system, or a Windows drive or network path on any system (so the resolution
/// tests read the same everywhere).
fn is_absolute(path: &Path) -> bool {
    let text = path.to_string_lossy();
    let bytes = text.as_bytes();
    path.is_absolute()
        || (is_drive(bytes) && matches!(bytes.get(2), Some(b'/' | b'\\')))
        || text.starts_with("\\\\")
        || text.starts_with("//")
}

/// Decodes `%XX` escapes. Invalid escapes are kept as typed; if the bytes decoded are not UTF-8,
/// the text is kept as typed.
fn percent_decode(text: &str) -> Cow<'_, str> {
    if !text.contains('%') {
        return Cow::Borrowed(text);
    }
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |at: usize| bytes.get(at).and_then(|&byte| (byte as char).to_digit(16));
        if bytes[i] == b'%'
            && let (Some(high), Some(low)) = (hex(i + 1), hex(i + 2))
        {
            decoded.push((high * 16 + low) as u8);
            i += 3;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(decoded).map_or(Cow::Borrowed(text), Cow::Owned)
}

// --- Decoding ---

/// When a file was last changed and its length, to tell whether it changed since; `None` if it is
/// not a file.
pub(crate) type Stamp = Option<(SystemTime, u64)>;

pub(crate) fn stamp(path: &Path) -> Stamp {
    let metadata = fs::metadata(path)
        .ok()
        .filter(|metadata| metadata.is_file())?;
    Some((
        metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
        metadata.len(),
    ))
}

/// An image decoded off the UI thread.
pub(crate) struct Decoded {
    image: Arc<RenderImage>,
    /// Pixels per logical pixel of an SVG rendered at the display's scale; `None` for a bitmap,
    /// whose pixels are the display's pixels.
    density: Option<f32>,
}

/// Reads and decodes the image at `path`: a bitmap by its content (see [`decode_bytes`]), an SVG by
/// its extension, rendered at `scale` pixels per logical pixel. Blocks on the disk: run it off the UI
/// thread.
pub(crate) fn decode(path: &Path, svg: &SvgRenderer, scale: f32) -> (Stamp, Option<Decoded>) {
    let stamp = stamp(path);
    let readable = stamp.is_some_and(|(_, len)| len <= MAX_FILE_BYTES);
    let Some(bytes) = readable.then(|| fs::read(path).ok()).flatten() else {
        return (stamp, None);
    };
    (stamp, decode_bytes(&bytes, is_svg(path), svg, scale))
}

/// Decodes an image file's `bytes`: a bitmap by its signature (PNG, JPEG, GIF, WebP, BMP or ICO; an
/// animated one shows its first frame), else an SVG if `svg_allowed`, rendered at `scale` pixels per
/// logical pixel. Other formats (TIFF, PNM, TGA, ...) are not decoded.
pub(crate) fn decode_bytes(
    bytes: &[u8],
    svg_allowed: bool,
    svg: &SvgRenderer,
    scale: f32,
) -> Option<Decoded> {
    let decoded = match bitmap_format(bytes) {
        Some(format) => decode_bitmap(bytes, format).map(|image| Decoded {
            image: Arc::new(image),
            density: None,
        }),
        None if svg_allowed => {
            let scale = if scale > 0. { scale } else { 1. };
            // GPUI renders at twice the scale asked for, to smooth the edges when it scales down;
            // asking for half gives the display's pixels.
            svg.render_single_frame(bytes, scale / SMOOTH_SVG_SCALE_FACTOR)
                .ok()
                .map(|image| Decoded {
                    image,
                    density: Some(scale),
                })
        }
        None => None,
    };
    if decoded.is_none() {
        tracing::info!("an image could not be decoded");
    }
    decoded.filter(|decoded| !is_empty(&decoded.image))
}

fn is_svg(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("svg"))
}

fn is_empty(image: &RenderImage) -> bool {
    let pixels = image.size(0);
    pixels.width.0 <= 0 || pixels.height.0 <= 0
}

/// The bitmap formats decoded. Each is decoded by its own decoder, named here, so the linker keeps
/// only these: the `image` crate's generic paths (`ImageReader`, GPUI's `Image::to_image_data`)
/// reach every format it was built with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Bitmap {
    Png,
    Jpeg,
    Gif,
    Webp,
    Bmp,
    Ico,
}

/// The bitmap format `bytes` start with, from its signature; `None` for anything else, including
/// formats not decoded (TIFF, PNM, ...).
fn bitmap_format(bytes: &[u8]) -> Option<Bitmap> {
    let starts = |signature: &[u8]| bytes.starts_with(signature);
    Some(if starts(b"\x89PNG\r\n\x1a\n") {
        Bitmap::Png
    } else if starts(b"\xff\xd8\xff") {
        Bitmap::Jpeg
    } else if starts(b"GIF87a") || starts(b"GIF89a") {
        Bitmap::Gif
    } else if starts(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Bitmap::Webp
    } else if starts(b"BM") {
        Bitmap::Bmp
    } else if starts(b"\0\0\x01\0") {
        Bitmap::Ico
    } else {
        return None;
    })
}

/// Larger images are not decoded: 64 megapixels are 256 MB decoded, the whole memory budget.
const MAX_PIXELS: u64 = 64 * 1024 * 1024;

/// Decodes a bitmap of `format` to its first frame, turned as its EXIF orientation says, in the BGRA
/// order GPUI draws.
fn decode_bitmap(bytes: &[u8], format: Bitmap) -> Option<RenderImage> {
    use image::codecs::{bmp, gif, ico, jpeg, png, webp};
    let reader = std::io::Cursor::new(bytes);
    let frame = match format {
        Bitmap::Png => png::PngDecoder::new(reader).and_then(first_frame),
        Bitmap::Jpeg => jpeg::JpegDecoder::new(reader).and_then(first_frame),
        Bitmap::Gif => gif::GifDecoder::new(reader).and_then(first_frame),
        Bitmap::Webp => webp::WebPDecoder::new(reader).and_then(|mut decoder| {
            // An animation's first frame on a transparent background.
            if decoder.has_animation() {
                decoder.set_background_color(image::Rgba([0, 0, 0, 0]))?;
            }
            first_frame(decoder)
        }),
        Bitmap::Bmp => bmp::BmpDecoder::new(reader).and_then(first_frame),
        Bitmap::Ico => ico::IcoDecoder::new(reader).and_then(first_frame),
    };
    frame
        .map(|frame| RenderImage::new([frame]))
        .inspect_err(|error| tracing::debug!(%error, "decoding an image"))
        .ok()
}

fn first_frame(mut decoder: impl image::ImageDecoder) -> image::ImageResult<image::Frame> {
    use image::error::{LimitError, LimitErrorKind};
    let (width, height) = decoder.dimensions();
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(image::ImageError::Limits(LimitError::from_kind(
            LimitErrorKind::DimensionError,
        )));
    }
    decoder.set_limits(image::Limits::default())?;
    let orientation = decoder.orientation()?;
    let mut image = image::DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    let mut pixels = image.into_rgba8();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Ok(image::Frame::new(pixels))
}

// --- The store ---

enum State {
    /// Being read and decoded.
    Loading,
    Loaded {
        decoded: Decoded,
        stamp: Stamp,
    },
    /// Missing, too large or not an image it can decode.
    Failed {
        stamp: Stamp,
    },
}

struct Entry {
    state: State,
    /// The frame it was last asked for in.
    used: u64,
}

/// What the store has for a path.
pub(crate) enum Lookup {
    Loading,
    Failed,
    Loaded(Picture),
}

/// The decoded images of the note's lines, by path. Each is decoded once and kept while shown, and
/// beyond that within a memory budget.
#[derive(Default)]
pub(crate) struct ImageStore {
    entries: HashMap<Arc<Path>, Entry>,
    /// Paths asked for that nobody has started loading yet.
    requested: Vec<Arc<Path>>,
    frame: u64,
    /// Bytes of the decoded images kept.
    bytes: usize,
}

impl ImageStore {
    /// What is known about the image at `path`, at `scale` display pixels per logical pixel. An
    /// image not asked for before is requested: [`take_requested`](Self::take_requested) hands it
    /// out to be loaded.
    pub fn lookup(&mut self, path: &Path, scale: f32) -> Lookup {
        let frame = self.frame;
        if let Some(entry) = self.entries.get_mut(path) {
            entry.used = frame;
            return match &entry.state {
                State::Loading => Lookup::Loading,
                State::Failed { .. } => Lookup::Failed,
                State::Loaded { decoded, .. } => Lookup::Loaded(Picture::new(decoded, scale)),
            };
        }
        let path: Arc<Path> = path.into();
        self.requested.push(path.clone());
        let entry = Entry {
            state: State::Loading,
            used: frame,
        };
        self.entries.insert(path, entry);
        Lookup::Loading
    }

    /// The paths to load, each handed out once.
    pub fn take_requested(&mut self) -> Vec<Arc<Path>> {
        std::mem::take(&mut self.requested)
    }

    /// A new frame starts: images not asked for in it may be dropped to stay in budget.
    pub fn next_frame(&mut self) {
        self.frame += 1;
    }

    /// Stores what loading `path` gave. Returns the images no longer kept (the one replaced, and any
    /// dropped to stay in budget), for the GPU to drop too.
    pub fn finish(
        &mut self,
        path: &Path,
        stamp: Stamp,
        decoded: Option<Decoded>,
    ) -> Vec<Arc<RenderImage>> {
        let mut dropped = Vec::new();
        let Some(entry) = self.entries.get_mut(path) else {
            return dropped;
        };
        if let State::Loaded { decoded, .. } = &entry.state {
            self.bytes -= bytes(&decoded.image);
            dropped.push(decoded.image.clone());
        }
        entry.state = match decoded {
            Some(decoded) => {
                self.bytes += bytes(&decoded.image);
                State::Loaded { decoded, stamp }
            }
            None => State::Failed { stamp },
        };
        dropped.extend(self.trim());
        dropped
    }

    /// Drops the least recently shown images until the rest fit in the budget; those shown in the
    /// current frame stay.
    fn trim(&mut self) -> Vec<Arc<RenderImage>> {
        let mut dropped = Vec::new();
        if self.bytes <= MEMORY_BUDGET {
            return dropped;
        }
        let mut loaded: Vec<(u64, Arc<Path>)> = self
            .entries
            .iter()
            .filter(|(_, entry)| matches!(entry.state, State::Loaded { .. }))
            .filter(|(_, entry)| entry.used < self.frame)
            .map(|(path, entry)| (entry.used, path.clone()))
            .collect();
        loaded.sort();
        for (_, path) in loaded {
            if self.bytes <= MEMORY_BUDGET {
                break;
            }
            if let Some(Entry {
                state: State::Loaded { decoded, .. },
                ..
            }) = self.entries.remove(&path)
            {
                self.bytes -= bytes(&decoded.image);
                dropped.push(decoded.image);
            }
        }
        dropped
    }

    /// The files of the images loaded or failed, with what they were like then, to find those
    /// changed since.
    pub fn stamps(&self) -> Vec<(Arc<Path>, Stamp)> {
        self.entries
            .iter()
            .filter_map(|(path, entry)| match &entry.state {
                State::Loaded { stamp, .. } | State::Failed { stamp } => {
                    Some((path.clone(), *stamp))
                }
                State::Loading => None,
            })
            .collect()
    }

    /// Asks for `path` to be loaded again, its file having changed. What it shows now stays until
    /// then.
    pub fn reload(&mut self, path: Arc<Path>) {
        if self.entries.contains_key(&path) && !self.requested.contains(&path) {
            self.requested.push(path);
        }
    }

    /// Bytes of the decoded images kept, for tests.
    #[cfg(feature = "test-support")]
    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

fn bytes(image: &RenderImage) -> usize {
    let pixels = image.size(0);
    (pixels.width.0.max(0) as usize) * (pixels.height.0.max(0) as usize) * 4 * image.frame_count()
}

/// A decoded image with the size it has at the normal text size: its pixels at the display's scale,
/// or an SVG's own size. Compared by identity, so a line's key changes when its image is decoded
/// again.
#[derive(Clone)]
pub(crate) struct Picture {
    pub image: Arc<RenderImage>,
    pub natural: Size<Pixels>,
}

impl Picture {
    fn new(decoded: &Decoded, scale: f32) -> Self {
        let density = decoded.density.unwrap_or(scale).max(0.01);
        let pixels = decoded.image.size(0);
        Self {
            image: decoded.image.clone(),
            natural: size(
                px(pixels.width.0 as f32 / density),
                px(pixels.height.0 as f32 / density),
            ),
        }
    }
}

impl PartialEq for Picture {
    fn eq(&self, other: &Self) -> bool {
        self.image.id == other.image.id && self.natural == other.natural
    }
}

impl Eq for Picture {}

impl Hash for Picture {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.image.id.hash(state);
        f32::from(self.natural.width).to_bits().hash(state);
        f32::from(self.natural.height).to_bits().hash(state);
    }
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Picture")
            .field("id", &self.image.id)
            .field("natural", &self.natural)
            .finish()
    }
}

// --- A line's images ---

/// What lines are laid out with to show images: the store, the note's folder and the display's
/// scale.
pub(crate) struct ImageContext<'a> {
    pub store: &'a mut ImageStore,
    pub dir: Option<&'a Path>,
    pub scale: f32,
}

impl ImageContext<'_> {
    pub fn reborrow(&mut self) -> ImageContext<'_> {
        ImageContext {
            store: self.store,
            dir: self.dir,
            scale: self.scale,
        }
    }
}

/// One image a line shows.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ImageKey {
    /// Buffer columns of the whole `![alt](source)`.
    pub columns: Range<usize>,
    pub path: Arc<Path>,
    pub picture: Picture,
}

/// The images a line shows, part of its key.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct LineImages {
    pub images: Vec<ImageKey>,
    /// The images take the place of the line's text: the line holds nothing else to show and the
    /// selection is off it.
    pub replace_text: bool,
}

/// The images `line` shows in live preview around `selection`, styled as `styled`, which this
/// adjusts: an image whose file is missing or cannot be decoded is drawn as a link to a missing
/// page (dashed), and images that take the place of the text hide it. Images in tables and code
/// are never shown.
pub(crate) fn line_images(
    markdown: &mut MarkdownState,
    buffer: &Buffer,
    line: usize,
    styled: &mut StyledLine,
    selection: Selection,
    cx: &mut ImageContext,
) -> LineImages {
    let mut found = LineImages::default();
    let has_link = styled
        .spans
        .iter()
        .any(|span| span.marker == Some(MarkerKind::Link));
    if !has_link || styled.style.table.is_some() || styled.style.code_block {
        return found;
    }
    let line_start = buffer.line_start(line);
    let line_end = buffer.line_end(line);
    let mut failed = Vec::new();
    for decoration in markdown.decorations(buffer, line_start..line_end) {
        let DecorationKind::Link { destination } = &decoration.kind else {
            continue;
        };
        let range = decoration.range.clone();
        let opener = range.start..ByteOffset(range.start.0 + 2);
        let is_image = range.start >= line_start
            && range.end <= line_end
            && decoration.markers.first() == Some(&opener)
            && buffer.text_for_range(opener) == "![";
        let Some(path) = is_image
            .then(|| resolve(destination, cx.dir))
            .flatten()
            .filter(|path| is_image_path(path))
        else {
            continue;
        };
        let columns = range.start.0 - line_start.0..range.end.0 - line_start.0;
        match cx.store.lookup(&path, cx.scale) {
            Lookup::Loaded(picture) => found.images.push(ImageKey {
                columns,
                path: path.into(),
                picture,
            }),
            Lookup::Failed => failed.push(columns),
            Lookup::Loading => {}
        }
    }
    for span in &mut styled.spans {
        if failed
            .iter()
            .any(|columns| contains(columns, &span.columns))
        {
            span.style.missing_page = true;
        }
    }
    if found.images.is_empty() {
        return found;
    }
    let touches = selection.start() <= line_end && selection.end() >= line_start;
    let text = buffer.text_for_range(line_start..line_end);
    let in_image = |columns: &Range<usize>| {
        found
            .images
            .iter()
            .any(|image| contains(&image.columns, columns))
    };
    found.replace_text = !touches
        && styled.spans.iter().all(|span| {
            in_image(&span.columns)
                || span.hidden
                || text[span.columns.clone()].trim().is_empty()
                || matches!(
                    span.marker,
                    Some(
                        MarkerKind::Quote
                            | MarkerKind::ListBullet
                            | MarkerKind::ListNumber
                            | MarkerKind::TaskBox { .. }
                    )
                )
        });
    if found.replace_text {
        for span in &mut styled.spans {
            if in_image(&span.columns) {
                span.hidden = true;
            }
        }
    }
    found
}

fn contains(outer: &Range<usize>, inner: &Range<usize>) -> bool {
    outer.start <= inner.start && inner.end <= outer.end
}

// --- Layout and painting ---

/// An image laid out in its line, relative to the line's top-left corner.
pub(crate) struct PlacedImage {
    pub bounds: Bounds<Pixels>,
    pub image: Arc<RenderImage>,
    pub path: Arc<Path>,
    /// Buffer columns of its `![alt](source)`, for screen readers (ADR 0196).
    pub columns: Range<usize>,
}

/// The size an image of `natural` size is drawn at, `zoom` times the normal text size, in at most
/// `max`: smaller with the text, never larger than its natural size, and scaled down to fit while
/// keeping its aspect ratio.
pub(crate) fn display_size(natural: Size<Pixels>, zoom: f32, max: Size<Pixels>) -> Size<Pixels> {
    let scale = zoom.min(1.);
    let (width, height) = (natural.width * scale, natural.height * scale);
    if width <= px(0.) || height <= px(0.) {
        return size(px(0.), px(0.));
    }
    let fit = (max.width / width).min(max.height / height).min(1.);
    size(
        (width * fit).round().max(px(1.)),
        (height * fit).round().max(px(1.)),
    )
}

/// Lays `images` out one under another from `top`, at `left`, in the text column of `base`.
/// Returns them and where the last one's room ends.
pub(crate) fn place(
    images: &LineImages,
    base: &BaseStyle,
    left: Pixels,
    top: Pixels,
) -> (Vec<PlacedImage>, Pixels) {
    let gap = (base.font_size * GAP_EMS).round();
    let zoom = base.font_size / typography::BODY_FONT_SIZE;
    let max = size(
        (base.wrap_width - left).max(px(1.)),
        (base.font_size * MAX_HEIGHT_EMS).round(),
    );
    let mut y = top;
    let mut placed = Vec::with_capacity(images.images.len());
    for image in &images.images {
        let shown = display_size(image.picture.natural, zoom, max);
        if shown.width <= px(0.) {
            continue;
        }
        y += gap;
        placed.push(PlacedImage {
            bounds: Bounds::new(point(left, y), shown),
            image: image.picture.image.clone(),
            path: image.path.clone(),
            columns: image.columns.clone(),
        });
        y += shown.height + gap;
    }
    (placed, y)
}

/// Paints the images of a line whose top-left corner is at `origin`, those within the content mask.
pub(crate) fn paint(images: &[PlacedImage], origin: Point<Pixels>, window: &mut Window) {
    let clip = window.content_mask().bounds;
    for placed in images {
        let bounds = placed.bounds + origin;
        if bounds.top() >= clip.bottom() || bounds.bottom() <= clip.top() {
            continue;
        }
        // An image the GPU cannot take (too large for its atlas) is left out rather than failing
        // the frame.
        let _ = window.paint_image(
            bounds,
            bounds,
            Corners::all(CORNER_RADIUS),
            placed.image.clone(),
            0,
            false,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolved(destination: &str, dir: &str) -> Option<PathBuf> {
        resolve(destination, Some(Path::new(dir)))
    }

    #[test]
    fn relative_paths_are_in_the_notes_folder() {
        let dir = Path::new("notes");
        assert_eq!(resolved("pic.png", "notes"), Some(dir.join("pic.png")));
        assert_eq!(
            resolved("img/pic.png", "notes"),
            Some(dir.join("img/pic.png"))
        );
        assert_eq!(
            resolved("../shared/pic.png", "notes"),
            Some(dir.join("../shared/pic.png"))
        );
        assert_eq!(resolved("  pic.png ", "notes"), Some(dir.join("pic.png")));
        assert_eq!(resolve("pic.png", None), None, "no folder to look in");
    }

    #[test]
    fn percent_encoded_bytes_are_decoded() {
        let dir = Path::new("notes");
        assert_eq!(
            resolved("my%20pic.png", "notes"),
            Some(dir.join("my pic.png"))
        );
        assert_eq!(
            resolved("caf%C3%A9.png", "notes"),
            Some(dir.join("café.png"))
        );
        // An invalid escape, or bytes that are not UTF-8, are kept as typed.
        assert_eq!(resolved("100%.png", "notes"), Some(dir.join("100%.png")));
        assert_eq!(resolved("a%zz.png", "notes"), Some(dir.join("a%zz.png")));
        assert_eq!(resolved("a%FF.png", "notes"), Some(dir.join("a%FF.png")));
        // A destination in `<...>` reaches here with its spaces, as pulldown-cmark reads it.
        assert_eq!(
            resolved("my pic.png", "notes"),
            Some(dir.join("my pic.png"))
        );
    }

    #[test]
    fn absolute_paths_stand_alone() {
        assert_eq!(
            resolved(r"C:\Pictures\a.png", "notes"),
            Some(PathBuf::from(r"C:\Pictures\a.png"))
        );
        assert_eq!(
            resolved("C:/Pictures/a%20b.png", "notes"),
            Some(PathBuf::from("C:/Pictures/a b.png"))
        );
        assert_eq!(
            resolved(r"\\server\share\a.png", "notes"),
            Some(PathBuf::from(r"\\server\share\a.png"))
        );
        assert_eq!(
            resolve("d:/a.png", None),
            Some(PathBuf::from("d:/a.png")),
            "no folder needed"
        );
    }

    #[test]
    fn file_urls_name_local_files() {
        let path = |text: &str| Some(PathBuf::from(text));
        assert_eq!(
            resolved("file:///C:/Pictures/a.png", "notes"),
            path("C:/Pictures/a.png")
        );
        assert_eq!(
            resolved("FILE:///C:/a%20b.png", "notes"),
            path("C:/a b.png")
        );
        assert_eq!(
            resolved("file://localhost/C:/a.png", "notes"),
            path("C:/a.png")
        );
        assert_eq!(resolved("file:/C:/a.png", "notes"), path("C:/a.png"));
        assert_eq!(resolved("file:C:/a.png", "notes"), path("C:/a.png"));
        assert_eq!(
            resolved("file://server/share/a.png", "notes"),
            path("//server/share/a.png")
        );
        assert_eq!(
            resolved("file:///C:/a.png?x=1#top", "notes"),
            path("C:/a.png")
        );
        assert_eq!(resolved("file://", "notes"), None);
    }

    #[test]
    fn remote_sources_are_never_local_files() {
        for destination in [
            "https://example.com/a.png",
            "http://example.com/a.png",
            "HTTPS://EXAMPLE.COM/A.PNG",
            "data:image/png;base64,iVBORw0KGgo=",
            "ftp://example.com/a.png",
            "mailto:a@example.com",
            "javascript:alert(1)",
            "",
            "   ",
        ] {
            assert_eq!(resolved(destination, "notes"), None, "{destination:?}");
        }
    }

    #[test]
    fn only_image_types_are_images() {
        for name in [
            "a.png", "a.JPG", "a.jpeg", "a.gif", "a.webp", "a.bmp", "a.tiff", "a.ico", "a.svg",
        ] {
            assert!(is_image_path(Path::new(name)), "{name}");
        }
        for name in [
            "a.exe",
            "a.png.exe",
            "a.lnk",
            "a.bat",
            "a",
            "png",
            "a.md",
            "a.pdf",
        ] {
            assert!(!is_image_path(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn bitmaps_are_told_by_their_signature() {
        assert_eq!(bitmap_format(b"\x89PNG\r\n\x1a\nrest"), Some(Bitmap::Png));
        assert_eq!(bitmap_format(b"\xff\xd8\xff\xe0"), Some(Bitmap::Jpeg));
        assert_eq!(bitmap_format(b"GIF89a.."), Some(Bitmap::Gif));
        assert_eq!(bitmap_format(b"RIFF\0\0\0\0WEBPVP8 "), Some(Bitmap::Webp));
        assert_eq!(bitmap_format(b"BM...."), Some(Bitmap::Bmp));
        assert_eq!(bitmap_format(b"\0\0\x01\0\x01\0"), Some(Bitmap::Ico));
        assert_eq!(bitmap_format(b"<svg xmlns="), None);
        assert_eq!(bitmap_format(b""), None);
        // Formats no longer decoded are not bitmaps: they stay links.
        assert_eq!(bitmap_format(b"II*\0...."), None, "TIFF");
        assert_eq!(bitmap_format(b"MM\0*...."), None, "TIFF");
        assert_eq!(bitmap_format(b"P6\n1 1\n255\n"), None, "PNM");
        assert_eq!(bitmap_format(b"qoif...."), None, "QOI");
        assert_eq!(bitmap_format(b"#?RADIANCE\n"), None, "HDR");
    }

    #[test]
    fn bitmaps_decode_to_their_first_frame_in_bgra() {
        // A 2x1 PNG, red then blue, opaque.
        let png = encode_png(2, 1, &[255, 0, 0, 255, 0, 0, 255, 255]);
        let image = decode_bitmap(&png, Bitmap::Png).expect("decodes");
        assert_eq!(image.frame_count(), 1);
        assert_eq!(image.size(0), size(2.into(), 1.into()));
        assert_eq!(
            image.as_bytes(0),
            Some(&[0, 0, 255, 255, 255, 0, 0, 255][..])
        );
        // Truncated or mislabelled bytes do not decode.
        assert!(decode_bitmap(&png[..png.len() / 2], Bitmap::Png).is_none());
        assert!(decode_bitmap(&png, Bitmap::Jpeg).is_none());
    }

    #[test]
    fn huge_images_are_not_decoded() {
        // A PNG header claiming 10,000 x 10,000 pixels (100 megapixels) is refused before any
        // pixels are allocated.
        let mut png = encode_png(1, 1, &[0, 0, 0, 0]);
        png[16..20].copy_from_slice(&10_000u32.to_be_bytes());
        png[20..24].copy_from_slice(&10_000u32.to_be_bytes());
        let crc = crc32(&png[12..29]);
        png[29..33].copy_from_slice(&crc.to_be_bytes());
        let decoder = image::codecs::png::PngDecoder::new(std::io::Cursor::new(&png[..]));
        assert_eq!(
            image::ImageDecoder::dimensions(&decoder.expect("the header reads")),
            (10_000, 10_000)
        );
        assert!(decode_bitmap(&png, Bitmap::Png).is_none());
    }

    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &byte in bytes {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
        use image::ImageEncoder;
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(rgba, width, height, image::ExtendedColorType::Rgba8)
            .expect("encodes");
        bytes
    }

    fn natural(width: f32, height: f32) -> Size<Pixels> {
        size(px(width), px(height))
    }

    #[test]
    fn images_shrink_to_fit_and_never_grow() {
        let room = natural(600., 600.);
        assert_eq!(
            display_size(natural(200., 100.), 1., room),
            natural(200., 100.)
        );
        // Wider than the column: scaled down, aspect ratio kept.
        assert_eq!(
            display_size(natural(1200., 300.), 1., room),
            natural(600., 150.)
        );
        // Taller than the room: scaled down by height.
        assert_eq!(
            display_size(natural(300., 1200.), 1., room),
            natural(150., 600.)
        );
        // Zooming out shrinks it with the text; zooming in never enlarges it past its size.
        assert_eq!(
            display_size(natural(200., 100.), 0.5, room),
            natural(100., 50.)
        );
        assert_eq!(
            display_size(natural(200., 100.), 2., room),
            natural(200., 100.)
        );
        // A sliver is still at least a pixel.
        assert_eq!(
            display_size(natural(6000., 1.), 1., room),
            natural(600., 1.)
        );
        assert_eq!(display_size(natural(0., 10.), 1., room), natural(0., 0.));
    }
}
