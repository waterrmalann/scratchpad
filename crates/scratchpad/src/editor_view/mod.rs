//! The editor view: the typing surface on top of the editing engine (PLAN §10–27, §36, §45–50).
//!
//! [`EditorView`] owns the engine's [`Editor`], which is the source of truth for text, selection and
//! history, and the document's [`MarkdownState`], which styles it. The view only adds what is about
//! presentation: the scroll position, shaped line layouts, caret blinking, mouse drags and the
//! matches of the find bar. [`element::EditorElement`] lays out and paints the visible lines.

mod context_menu;
mod element;
mod find;
mod folds;
mod geometry;
mod images;
mod layout_cache;
mod line_layout;
mod screen_reader;
mod scroll;
mod spell;
mod table;

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AccessibleAction, App, Bounds, ClipboardItem, Context, EntityInputHandler, EventEmitter,
    FocusHandle, Focusable, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point, Role,
    ScrollDelta, ScrollEvent, SharedString, Subscription, Task, UTF16Selection, Window, div, font,
    prelude::*, px,
};
use scratchpad_core::{ImageMode, PageIndex};
use scratchpad_editor::markdown::{MarkdownOptions, MarkdownState};
use scratchpad_editor::{Bias, Buffer, ByteOffset, Editor, Goal, Motion, Selection, Utf16Offset};

use crate::actions::editor::*;
use crate::middle_scroll::{Axes, MiddleScrollEvent};
use crate::scrollbar::ScrollbarLayout;
use crate::theme::{ActiveTheme, typography};
use crate::{settings, web_images};
use element::{EditorElement, HScrollbarLayout};
pub use find::{BACKGROUND_SEARCH_BYTES, Direction, FindStatus, SEARCH_DEBOUNCE};
use folds::Folds;
pub use images::ImageSummary;
use images::{ImageContext, ImageSource, ImageStore};
use layout_cache::LayoutCache;
use line_layout::{BaseStyle, KeyContext, LineLayout};
use scroll::{LineHeights, ScrollAnchor, Viewport};

/// Caret on/off period (PLAN §24).
const BLINK_INTERVAL: Duration = Duration::from_millis(530);
/// Space left of the text, in multiples of the font size: room for a heading's `#`s to hang in
/// (ADR 0070, 0130). `### ` at the H3 size is about 2.56 em of body text in Segoe UI semibold;
/// deeper headings move their text by what does not fit. It scales with the zoom, as the markers
/// do.
const LEFT_PADDING_EMS: f32 = 2.8;
/// Space right of the text, clear of the scrollbar.
const RIGHT_PADDING: Pixels = px(24.);
const TOP_PADDING: Pixels = px(32.);
/// The text size range, in percent of the normal size, and the step of Ctrl+= and Ctrl+-.
/// How long the checked task boxes shimmer when the last open one is ticked.
const SHIMMER: Duration = Duration::from_millis(450);
pub(crate) const MIN_ZOOM: u16 = 50;
pub(crate) const MAX_ZOOM: u16 = 400;
const ZOOM_STEP: u16 = 10;
/// Ctrl+wheel distance per zoom step: one notch of a mouse wheel at Windows' default of three
/// lines. A precision touchpad sends fractions of a notch, which add up.
const ZOOM_WHEEL_LINES: f32 = 3.;
/// Rows kept between the cursor and the viewport edge when the view scrolls to the cursor.
const AUTOSCROLL_MARGIN_ROWS: f32 = 2.;
/// How often the view scrolls while a selection is dragged past its top or bottom edge.
const DRAG_SCROLL_INTERVAL: Duration = Duration::from_millis(16);
/// Inserted by the Tab key: spaces look the same in every font and Markdown reads them as
/// indentation (ADR 0031).
const TAB: &str = "    ";
/// Documents up to this long are scanned for images on every change; longer ones once typing
/// pauses for [`IMAGE_SCAN_DELAY`], off the UI thread (ADR 0200).
const IMAGE_SCAN_NOW_BYTES: usize = 256 * 1024;
const IMAGE_SCAN_DELAY: Duration = Duration::from_millis(300);
/// Images from the web asked for on lines this many lines (or a screen, if more) beyond the
/// viewport are not downloaded while they wait for a slot: they are asked for again when laid out.
const WEB_IMAGE_MARGIN_LINES: usize = 20;

/// Emitted by [`EditorView`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorEvent {
    /// The text changed through user input (typing, IME, paste, undo, ...). Not emitted by
    /// [`EditorView::set_text`].
    Changed,
}

/// Emitted by [`EditorView`] on Ctrl+click on a wikilink (ADR 0188): open the page of this name
/// in the folder of the note, creating it if there is none. The name is a plain file stem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenPage(pub String);

/// What a Ctrl+click on a link opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkTarget {
    /// A link's destination, opened only if it is a web or mail address.
    Url(String),
    /// A wikilink's page.
    Page(String),
    /// A local image drawn inline (ADR 0198), opened in the system's viewer.
    Image(PathBuf),
}

/// A text editor for one document.
pub struct EditorView {
    editor: Editor,
    /// The Markdown structure of `editor`'s buffer; replaced with the document.
    markdown: MarkdownState,
    /// Shows every Markdown marker instead of hiding them away from the cursor (live preview).
    source_mode: bool,
    /// Text size in percent of the normal size.
    zoom: u16,
    /// Ctrl+wheel distance, in lines, not yet turned into a zoom step.
    zoom_wheel: f32,
    /// Long lines wrap at the text column's edge; without it they scroll horizontally.
    soft_wrap: bool,
    /// A plain text file: no Markdown styling and no Markdown editing commands.
    plain: bool,
    focus_handle: FocusHandle,
    layouts: LayoutCache,
    /// Buffer version the layouts and scroll anchor were last updated to.
    synced_version: u64,
    /// Buffer version and selection the cached layouts' keys were last checked against.
    styled_for: Option<(u64, Option<Selection>)>,
    /// The monospace and math families, looked up once: enumerating fonts takes about a millisecond.
    families: (SharedString, SharedString),
    scroll: ScrollAnchor,
    /// How far the text is scrolled left; always 0 with soft wrap.
    scroll_x: Pixels,
    /// Set by keyboard input and search; the next layout scrolls the cursor into view.
    autoscroll: Option<Autoscroll>,
    /// The top of the cursor's row below the viewport's top in the last frame, if it was on screen.
    cursor_row_top: Option<Pixels>,
    /// Element bounds from the last layout; `None` until the first frame.
    bounds: Option<Bounds<Pixels>>,
    visible_lines: Range<usize>,
    scrollbar: Option<ScrollbarLayout>,
    hscrollbar: Option<HScrollbarLayout>,
    cursor_visible: bool,
    /// Running while the editor is focused in an active window.
    blink_task: Option<Task<()>>,
    drag: Option<Drag>,
    /// Where the last click put the cursor, and the buffer version then. A double or triple click
    /// selects around it rather than around what is under the pointer now: the first click may
    /// have revealed markers and moved the text.
    click_offset: Option<(u64, ByteOffset)>,
    /// When the input being processed arrived, for the input-to-paint trace (PLAN §37).
    input_at: Option<Instant>,
    /// Edits are ignored, e.g. while a note loads; the cursor still moves.
    read_only: bool,
    /// The find bar's query and its matches while the bar is open.
    find: Option<find::Find>,
    /// Misspelled words and autocorrect (ADR 0170).
    spell: spell::Spell,
    /// Open after a right-click, Shift+F10 or the Menu key (ADR 0175).
    context_menu: Option<context_menu::ContextMenu>,
    /// The match highlights painted in the last frame.
    #[cfg(feature = "test-support")]
    match_highlights: Vec<Bounds<Pixels>>,
    _subscriptions: Vec<Subscription>,
    /// The pages of the note's folder, for drawing wikilinks to missing ones differently; `None`
    /// while not known, when every wikilink is drawn as found (ADR 0188).
    pages: Option<Arc<PageIndex>>,
    /// A note whose first line is `.LOG`, as in Notepad, was opened: the buffer version then. The
    /// first edit made at the end of it while nothing else changed starts with a timestamp line.
    log_stamp: Option<u64>,
    /// When the last open task of the note was ticked with a click: its checked boxes shimmer
    /// for [`SHIMMER`].
    shimmer: Option<Instant>,
    /// Folded sections (ADR 0194).
    folds: Folds,
    /// The section heading under the pointer, which shows its fold chevron.
    hovered_heading: Option<usize>,
    /// Where the last frame drew fold chevrons and the marks after folded headings, in window
    /// coordinates, with the heading line each folds or unfolds.
    fold_targets: Vec<(Bounds<Pixels>, usize)>,
    /// The decoded local images of the note's lines (ADR 0198).
    images: ImageStore,
    /// The folder of the open note, which relative image paths start from; `None` for none.
    document_dir: Option<PathBuf>,
    /// Display pixels per logical pixel in the last frame, which bitmaps are sized by.
    scale_factor: f32,
    /// An image was decoded since the last frame: the line at the top of the viewport keeps its
    /// bottom where it is if it grows, so the text being read does not move.
    images_loaded: bool,
    /// Which images the document shows (ADR 0200): its own choice if it has one, else the
    /// setting's.
    image_mode: ImageMode,
    /// The document's own choice, `None` to follow the setting.
    image_choice: Option<ImageMode>,
    /// Whether the document has images, as last scanned, and the scan waiting for typing to pause.
    image_summary: ImageSummary,
    image_scan: Option<Task<()>>,
    /// Downloads of images from the web.
    web: WebLoads,
    /// The images painted in the last frame, in window coordinates, with their sources.
    #[cfg(feature = "test-support")]
    painted_images: Vec<(Bounds<Pixels>, ImageSource)>,
    /// The text around the viewport as a screen reader reads it, filled only while one is
    /// connected (ADR 0196).
    accessible_text: crate::a11y::SharedTextRuns,
}

/// Downloads of images from the web for the open document (ADR 0200).
#[derive(Default)]
struct WebLoads {
    /// Downloads running, at most [`web_images::MAX_DOWNLOADS`].
    running: usize,
    /// Images waiting for a download slot, with the line each was asked for on.
    queue: Vec<(Arc<str>, usize)>,
    /// Stops the running downloads; replaced when they are cancelled.
    cancel: web_images::Cancel,
    /// Counts cancellations: what a download of an earlier one brings is dropped.
    generation: u64,
    /// Reload images is deleting the cached copies: no download starts until it is done.
    paused: bool,
}

/// How the next layout brings the cursor into view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Autoscroll {
    /// Scroll as little as possible: the cursor moved by a step (typing, arrow keys).
    Cursor,
    /// Put it in the middle if it is not on screen: the cursor jumped (to a search match).
    Center,
    /// Put its row's top this far below the viewport's top: the text changed size or wrapping,
    /// and the cursor stays where it was on screen.
    Keep(Pixels),
    /// Without word wrap, scroll sideways only if the cursor is out of view: a click past the end
    /// of a line scrolled out to the left. A click in view never moves the text under the pointer.
    Click,
}

enum Drag {
    /// Selecting with the mouse, by the unit the drag started with.
    Select {
        granularity: Granularity,
        /// What the initial click selected.
        initial: Range<ByteOffset>,
        position: Point<Pixels>,
        /// Scrolls while the pointer is above or below the editor.
        autoscroll: Option<Task<()>>,
    },
    /// Dragging the scrollbar thumb, grabbed `grab` below its top.
    Scrollbar { grab: Pixels },
    /// Dragging the horizontal scrollbar thumb, grabbed `grab` right of its left edge.
    HScrollbar { grab: Pixels },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Granularity {
    Character,
    Word,
    Line,
}

impl EventEmitter<EditorEvent> for EditorView {}
impl EventEmitter<OpenPage> for EditorView {}
impl EventEmitter<MiddleScrollEvent> for EditorView {}

impl Focusable for EditorView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EditorView {
    pub fn new(text: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        // GPUI treats an inactive window as having nothing focused, so this also fires when the
        // user switches to another window.
        let subscriptions = vec![cx.on_blur(&focus_handle, window, |this, _, _| {
            this.editor.break_undo_group();
        })];
        let (mono, math) = typography::mono_and_math_font_families(cx);
        let families = (SharedString::from(mono), SharedString::from(math));
        // Replaced by the first layout, which knows the width.
        let base_style = base_style(cx, typography::BODY_FONT_SIZE, px(0.), true, &families);
        let (editor, markdown) = open_document(Buffer::from_text(text), MarkdownOptions::default());
        Self {
            editor,
            markdown,
            source_mode: false,
            zoom: 100,
            zoom_wheel: 0.,
            soft_wrap: true,
            plain: false,
            focus_handle,
            layouts: LayoutCache::new(base_style),
            synced_version: 0,
            styled_for: None,
            families,
            scroll: ScrollAnchor::top(&viewport(None)),
            scroll_x: px(0.),
            autoscroll: None,
            cursor_row_top: None,
            bounds: None,
            visible_lines: 0..0,
            scrollbar: None,
            hscrollbar: None,
            cursor_visible: true,
            blink_task: None,
            drag: None,
            click_offset: None,
            input_at: None,
            read_only: false,
            find: None,
            spell: spell::Spell::default(),
            context_menu: None,
            #[cfg(feature = "test-support")]
            match_highlights: Vec::new(),
            _subscriptions: subscriptions,
            pages: None,
            log_stamp: None,
            shimmer: None,
            folds: Folds::default(),
            hovered_heading: None,
            fold_targets: Vec::new(),
            images: ImageStore::default(),
            document_dir: None,
            scale_factor: 1.,
            images_loaded: false,
            image_mode: ImageMode::default(),
            image_choice: None,
            image_summary: ImageSummary::default(),
            image_scan: None,
            web: WebLoads::default(),
            #[cfg(feature = "test-support")]
            painted_images: Vec::new(),
            accessible_text: Default::default(),
        }
    }

    /// Replaces the document (e.g. when another note is opened): fresh history, cursor and scroll
    /// position at the start.
    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.set_buffer(Buffer::from_text(text), cx);
    }

    /// Like [`set_text`](Self::set_text), with the text already in a buffer (built off the UI
    /// thread, or read in pieces from a file too large to hold twice).
    pub fn set_buffer(&mut self, buffer: Buffer, cx: &mut Context<Self>) {
        let auto_replace = self.auto_replace();
        (self.editor, self.markdown) = open_document(buffer, self.markdown.options());
        self.editor.set_typed_replacements(auto_replace);
        self.layouts.clear();
        self.folds.clear();
        self.hovered_heading = None;
        self.synced_version = self.editor.buffer().version();
        self.scroll = ScrollAnchor::top(&viewport(self.bounds));
        self.scroll_x = px(0.);
        self.drag = None;
        cx.emit(MiddleScrollEvent::Stop);
        self.click_offset = None;
        self.find_text_changed(true, cx);
        self.spell_text_changed(true, cx);
        self.cancel_web_loads(cx);
        self.images_text_changed(true, cx);
        self.log_stamp = None;
        if is_log(self.editor.buffer()) {
            self.move_cursor_to_end(cx);
            self.log_stamp = Some(self.editor.buffer().version());
        }
        cx.notify();
    }

    /// Puts the cursor at the end of the document.
    pub fn move_cursor_to_end(&mut self, cx: &mut Context<Self>) {
        self.editor.move_cursor(Motion::DocumentEnd, false);
        self.autoscroll = Some(Autoscroll::Cursor);
        cx.notify();
    }

    /// Replaces the document with a newer version of it (e.g. edited by another program), keeping
    /// the cursor on the same line and column and the scroll position as far as the new text
    /// allows. History starts afresh, as with [`set_text`](Self::set_text).
    pub fn reload_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let cursor = self
            .editor
            .buffer()
            .offset_to_point(self.editor.selection().head);
        let scroll = self.scroll;
        self.set_text(text, cx);
        // Changed elsewhere, not opened: no new entry.
        self.log_stamp = None;
        let offset = self.editor.buffer().point_to_offset(cursor);
        self.editor.move_to(offset, false);
        // Clamped to the new document when it is next laid out.
        self.scroll = scroll;
    }

    /// Like [`reload_text`](Self::reload_text), but as one undoable edit: for the user's choice
    /// between two versions of a note, so the one replaced stays one undo away. Not reported as
    /// [`EditorEvent::Changed`] (the caller decides whether the note now needs saving), and done
    /// even while read-only.
    pub fn replace_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let cursor = self
            .editor
            .buffer()
            .offset_to_point(self.editor.selection().head);
        let end = ByteOffset(self.editor.buffer().len());
        self.editor.replace_range(ByteOffset(0)..end, text);
        let offset = self.editor.buffer().point_to_offset(cursor);
        self.editor.move_to(offset, false);
        self.find_text_changed(false, cx);
        self.spell_text_changed(false, cx);
        self.images_text_changed(false, cx);
        cx.notify();
    }

    /// While set, edits from the keyboard, IME and clipboard are ignored.
    pub fn set_read_only(&mut self, read_only: bool, cx: &mut Context<Self>) {
        if read_only != self.read_only {
            self.read_only = read_only;
            // What the context menu offers no longer applies.
            self.close_context_menu(cx);
        }
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// The document as it should be saved, with its original line endings.
    pub fn text(&self) -> String {
        self.editor.to_text()
    }

    /// Read access to the engine: buffer, selection, history state.
    pub fn editor(&self) -> &Editor {
        &self.editor
    }

    /// Logical lines painted in the last frame.
    pub fn visible_lines(&self) -> Range<usize> {
        self.visible_lines.clone()
    }

    /// Whether the caret is drawn right now: the editor is focused in the active window and the
    /// caret is in the "on" phase of its blink.
    pub fn caret_visible(&self) -> bool {
        self.cursor_visible && self.blink_task.is_some()
    }

    /// Number of shaped lines kept in the layout cache, for virtualization tests.
    #[doc(hidden)]
    pub fn cached_layout_count(&self) -> usize {
        self.layouts.len()
    }

    /// Number of times a line has been shaped, for tests of what input re-shapes.
    #[doc(hidden)]
    pub fn shaped_line_count(&self) -> u64 {
        self.layouts.shaped()
    }

    /// Number of times a table's column widths have been measured, for tests of what input
    /// re-measures (ADR 0186).
    #[doc(hidden)]
    pub fn measured_table_count(&self) -> u64 {
        self.layouts.tables_measured()
    }

    /// The search match highlights painted in the last frame, in window coordinates.
    #[cfg(feature = "test-support")]
    pub fn match_highlights(&self) -> &[Bounds<Pixels>] {
        &self.match_highlights
    }

    /// Whether every Markdown marker is shown (source mode) rather than only those near the
    /// selection (live preview).
    pub fn source_mode(&self) -> bool {
        self.source_mode
    }

    /// The note's text size in percent of the normal size.
    pub fn zoom_percent(&self) -> u16 {
        self.zoom
    }

    /// Sets the text size, within 50% to 400%. The cursor's row stays where it is on screen;
    /// with the cursor off screen, the text at the top stays there.
    pub fn set_zoom_percent(&mut self, percent: u16, cx: &mut Context<Self>) {
        let percent = percent.clamp(MIN_ZOOM, MAX_ZOOM);
        if percent == self.zoom {
            return;
        }
        let scale = f32::from(percent) / f32::from(self.zoom);
        self.zoom = percent;
        // The text moves from under it.
        self.close_context_menu(cx);
        self.scroll_x *= scale;
        self.keep_place(scale);
        cx.notify();
    }

    /// Zooms in (positive `steps`) or out by steps of 10%, to a multiple of 10%.
    pub fn zoom_by(&mut self, steps: i32, cx: &mut Context<Self>) {
        // A level off the steps (edited by hand) first goes to the nearest step that way.
        let from = if steps > 0 {
            self.zoom / ZOOM_STEP
        } else {
            self.zoom.div_ceil(ZOOM_STEP)
        };
        let percent = (i32::from(from) + steps) * i32::from(ZOOM_STEP);
        let percent = percent.clamp(MIN_ZOOM.into(), MAX_ZOOM.into());
        self.set_zoom_percent(percent as u16, cx);
    }

    /// Whether typed sequences such as `->` are replaced by their symbol (ADR 0180).
    pub fn auto_replace(&self) -> bool {
        self.editor.typed_replacements()
    }

    pub fn set_auto_replace(&mut self, on: bool, cx: &mut Context<Self>) {
        if on != self.auto_replace() {
            self.editor.set_typed_replacements(on);
            cx.notify();
        }
    }

    /// Whether long lines wrap at the edge of the text column.
    pub fn soft_wrap(&self) -> bool {
        self.soft_wrap
    }

    /// Turns wrapping on or off, keeping the cursor's row where it is on screen.
    pub fn set_soft_wrap(&mut self, soft_wrap: bool, cx: &mut Context<Self>) {
        if soft_wrap == self.soft_wrap {
            return;
        }
        self.soft_wrap = soft_wrap;
        self.scroll_x = px(0.);
        self.keep_place(1.);
        cx.notify();
    }

    /// Before the line heights change by about `scale`: the next layout puts the cursor's row back
    /// where it was on screen, or, with the cursor off screen, keeps the top line in place.
    fn keep_place(&mut self, scale: f32) {
        match self.cursor_row_top {
            Some(top) => self.autoscroll = Some(Autoscroll::Keep(top)),
            // Not the top padding, which does not scale.
            None if self.scroll.offset > px(0.) => self.scroll.offset *= scale,
            None => {}
        }
    }

    fn font_size(&self) -> Pixels {
        typography::BODY_FONT_SIZE * (f32::from(self.zoom) / 100.)
    }

    /// The left edge of the text column in window coordinates, scrolled by the horizontal offset,
    /// and the column's width.
    fn text_column(&self, bounds: Bounds<Pixels>) -> (Pixels, Pixels) {
        let (left, width) = text_column(bounds, self.font_size());
        (left - self.scroll_x, width)
    }

    /// Edits Markdown (live preview, Markdown commands) or plain text, which is shown as typed:
    /// Enter, Tab, typed brackets and Backspace edit it as plain text, and formatting shortcuts,
    /// task boxes and Ctrl+click on links do nothing.
    pub fn set_markdown(&mut self, markdown: bool, cx: &mut Context<Self>) {
        if self.plain == markdown {
            self.plain = !markdown;
            // Every line's key is checked again on the next layout.
            self.styled_for = None;
            // Plain text has no sections.
            self.folds.clear();
            self.hovered_heading = None;
            // Plain text is not spell checked.
            self.spell_text_changed(true, cx);
            cx.notify();
        }
    }

    pub fn is_markdown(&self) -> bool {
        !self.plain
    }

    /// The optional Markdown syntax recognised (View > Markdown Extensions, ADR 0185, 0190).
    pub fn markdown_options(&self) -> MarkdownOptions {
        self.markdown.options()
    }

    /// Changes the optional syntax recognised, in this note and the ones opened after it. Only the
    /// lines laid out next are parsed and restyled again.
    pub fn set_markdown_options(&mut self, options: MarkdownOptions, cx: &mut Context<Self>) {
        if self.markdown.set_options(options) {
            self.styled_for = None;
            // Markers are not spell checked, and an option changes what is a marker.
            self.spell_text_changed(true, cx);
            cx.notify();
        }
    }

    /// The pages wikilinks of the open note resolve to (ADR 0188). Lines with wikilinks are
    /// restyled when they change: a cheap pointer check, so callers may pass the same index often.
    pub fn set_pages(&mut self, pages: Option<Arc<PageIndex>>, cx: &mut Context<Self>) {
        let same = match (&self.pages, &pages) {
            (Some(old), Some(new)) => Arc::ptr_eq(old, new),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.pages = pages;
            self.styled_for = None;
            cx.notify();
        }
    }

    pub fn pages(&self) -> Option<&Arc<PageIndex>> {
        self.pages.as_ref()
    }

    /// The folder of the open note, which images with a relative path are found in (ADR 0198);
    /// `None` shows only images with an absolute path.
    pub fn set_document_dir(&mut self, dir: Option<PathBuf>, cx: &mut Context<Self>) {
        if dir != self.document_dir {
            self.document_dir = dir;
            self.styled_for = None;
            cx.notify();
        }
    }

    pub fn document_dir(&self) -> Option<&Path> {
        self.document_dir.as_deref()
    }

    /// Looks, off the UI thread, for image files changed or created since they were loaded or
    /// found missing, and loads those again: for when the window becomes active, as another program
    /// may have changed them.
    pub fn check_images(&mut self, cx: &mut Context<Self>) {
        let stamps = self.images.stamps();
        if stamps.is_empty() {
            return;
        }
        let changed = cx.background_spawn(async move {
            stamps
                .into_iter()
                .filter(|(path, stamp)| images::stamp(path) != *stamp)
                .map(|(path, _)| path)
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let changed = changed.await;
            if changed.is_empty() {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                for path in changed {
                    this.images.reload(path);
                }
                this.load_requested_images(cx);
            });
        })
        .detach();
    }

    /// Starts decoding, off the UI thread, the local images lines asked for since last time, and
    /// queues those from the web for a download slot.
    fn load_requested_images(&mut self, cx: &mut Context<Self>) {
        let scale = self.scale_factor;
        for (source, line) in self.images.take_requested() {
            let path = match source {
                ImageSource::File(path) => path,
                ImageSource::Web(url) => {
                    self.web.queue.push((url, line));
                    continue;
                }
            };
            let svg = cx.svg_renderer();
            let decoding = cx.background_spawn({
                let path = path.clone();
                async move { images::decode(&path, &svg, scale) }
            });
            cx.spawn(async move |this, cx| {
                let (stamp, decoded) = decoding.await;
                let _ = this.update(cx, |this, cx| {
                    this.image_loaded(&ImageSource::File(path), stamp, decoded, cx);
                });
            })
            .detach();
        }
        self.start_web_loads(cx);
    }

    /// Stores what loading an image gave, and lays out again the lines that show it.
    fn image_loaded(
        &mut self,
        source: &ImageSource,
        stamp: images::Stamp,
        decoded: Option<images::Decoded>,
        cx: &mut Context<Self>,
    ) {
        for image in self.images.finish(source, stamp, decoded) {
            cx.drop_image(image, None);
        }
        // Every line's key is checked again: those showing the image change.
        self.styled_for = None;
        self.images_loaded = true;
        cx.notify();
    }

    /// Starts downloads of images from the web while fewer than [`web_images::MAX_DOWNLOADS`] run,
    /// those nearest the viewport first. Images asked for far from it (the view scrolled on) are
    /// not downloaded: they are forgotten, and asked for again if their lines are laid out again.
    fn start_web_loads(&mut self, cx: &mut Context<Self>) {
        if self.web.paused || self.web.queue.is_empty() {
            return;
        }
        let visible = self.visible_lines.clone();
        let margin = visible.len().max(WEB_IMAGE_MARGIN_LINES);
        let near = visible.start.saturating_sub(margin)..visible.end + margin;
        let (queue, store) = (&mut self.web.queue, &mut self.images);
        let before = queue.len();
        queue.retain(|(url, line)| {
            let keep = near.contains(line);
            if !keep {
                store.forget(&ImageSource::Web(url.clone()));
            }
            keep
        });
        if queue.len() != before {
            // Lines laid out from here on ask for their images again.
            self.styled_for = None;
        }
        let distance = |line: usize| {
            line.saturating_sub(visible.end.saturating_sub(1))
                .max(visible.start.saturating_sub(line))
        };
        while self.web.running < web_images::MAX_DOWNLOADS {
            let Some(next) = (0..self.web.queue.len()).min_by_key(|&ix| {
                let line = self.web.queue[ix].1;
                (distance(line), line)
            }) else {
                break;
            };
            let (url, _) = self.web.queue.swap_remove(next);
            self.web.running += 1;
            let (cancel, generation) = (self.web.cancel.clone(), self.web.generation);
            let dir = web_images::cache_dir(cx);
            let svg = cx.svg_renderer();
            let scale = self.scale_factor;
            let loading = cx.background_spawn({
                let url = url.clone();
                async move {
                    let bytes = web_images::load(&url, dir.as_deref(), cancel.flag())?;
                    images::decode_web(&bytes, &svg, scale)
                }
            });
            cx.spawn(async move |this, cx| {
                let decoded = loading.await;
                let _ = this.update(cx, |this, cx| {
                    this.web.running -= 1;
                    if generation == this.web.generation {
                        this.image_loaded(&ImageSource::Web(url), None, decoded, cx);
                    }
                    this.start_web_loads(cx);
                });
            })
            .detach();
        }
    }

    /// Stops the downloads of images from the web (they end at their next read) and forgets the
    /// images not loaded, which are asked for again when next laid out: another document opened,
    /// or the image mode changed.
    fn cancel_web_loads(&mut self, cx: &mut Context<Self>) {
        self.web.cancel.cancel();
        self.web.cancel = web_images::Cancel::default();
        self.web.generation += 1;
        self.web.queue.clear();
        for image in self.images.forget_web(true) {
            cx.drop_image(image, None);
        }
    }

    /// Which images the document shows: `choice`, its own, or else `default`, the setting's
    /// (ADR 0200). Networked shows local images too; where images cannot be fetched from the web,
    /// it shows only those.
    pub fn set_image_mode(
        &mut self,
        choice: Option<ImageMode>,
        default: ImageMode,
        cx: &mut Context<Self>,
    ) {
        let mut mode = choice.unwrap_or(default);
        if mode == ImageMode::Networked && !web_images::AVAILABLE {
            mode = ImageMode::Local;
        }
        if choice != self.image_choice {
            self.image_choice = choice;
            cx.notify();
        }
        if mode == self.image_mode {
            return;
        }
        if self.image_mode == ImageMode::Networked {
            self.cancel_web_loads(cx);
            for image in self.images.forget_web(false) {
                cx.drop_image(image, None);
            }
        }
        self.image_mode = mode;
        self.styled_for = None;
        cx.notify();
    }

    /// Which images the document shows.
    pub fn image_mode(&self) -> ImageMode {
        self.image_mode
    }

    /// The document's own image mode, `None` while it follows the setting.
    pub fn image_choice(&self) -> Option<ImageMode> {
        self.image_choice
    }

    /// Whether the document has images, and images from the web, as last scanned.
    pub fn image_summary(&self) -> ImageSummary {
        self.image_summary
    }

    /// Reload images (ADR 0200): drops the images from the web, deletes the cached copies of this
    /// document's, and downloads them again as their lines are laid out.
    pub fn reload_web_images(&mut self, cx: &mut Context<Self>) {
        if self.image_mode != ImageMode::Networked {
            return;
        }
        self.cancel_web_loads(cx);
        for image in self.images.forget_web(false) {
            cx.drop_image(image, None);
        }
        self.styled_for = None;
        self.web.paused = true;
        cx.notify();
        let snapshot = self.editor.buffer().snapshot();
        let dir = web_images::cache_dir(cx);
        let forgetting = cx.background_spawn(async move {
            if let Some(dir) = dir {
                web_images::forget(&images::web_urls(&snapshot.to_text()), &dir);
            }
        });
        cx.spawn(async move |this, cx| {
            forgetting.await;
            let _ = this.update(cx, |this, cx| {
                this.web.paused = false;
                this.start_web_loads(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Called after every change to the text: finds again whether the document has images, at
    /// once in a short document (or a new one), once typing pauses in a long one.
    fn images_text_changed(&mut self, new_document: bool, cx: &mut Context<Self>) {
        let buffer = self.editor.buffer();
        if buffer.len() <= IMAGE_SCAN_NOW_BYTES {
            self.image_scan = None;
            let summary = ImageSummary::of(&buffer.text_for_range(ByteOffset(0)..buffer.end()));
            self.set_image_summary(summary, cx);
            return;
        }
        let snapshot = buffer.snapshot();
        if new_document {
            self.set_image_summary(ImageSummary::default(), cx);
        }
        let delay = if new_document {
            Duration::ZERO
        } else {
            IMAGE_SCAN_DELAY
        };
        self.image_scan = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let summary = cx
                .background_spawn(async move { ImageSummary::of(&snapshot.to_text()) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.image_scan = None;
                this.set_image_summary(summary, cx);
            });
        }));
    }

    fn set_image_summary(&mut self, summary: ImageSummary, cx: &mut Context<Self>) {
        if summary != self.image_summary {
            self.image_summary = summary;
            cx.notify();
        }
    }

    /// The local images painted in the last frame, in window coordinates, with their files.
    #[cfg(feature = "test-support")]
    pub fn painted_images(&self) -> Vec<(Bounds<Pixels>, PathBuf)> {
        self.painted_images
            .iter()
            .filter_map(|(bounds, source)| match source {
                ImageSource::File(path) => Some((*bounds, path.to_path_buf())),
                ImageSource::Web(_) => None,
            })
            .collect()
    }

    /// The images from the web painted in the last frame, in window coordinates, with their URLs.
    #[cfg(feature = "test-support")]
    pub fn painted_web_images(&self) -> Vec<(Bounds<Pixels>, String)> {
        self.painted_images
            .iter()
            .filter_map(|(bounds, source)| match source {
                ImageSource::Web(url) => Some((*bounds, url.to_string())),
                ImageSource::File(_) => None,
            })
            .collect()
    }

    /// Bytes of decoded images kept, for tests.
    #[cfg(feature = "test-support")]
    pub fn decoded_image_bytes(&self) -> usize {
        self.images.bytes()
    }

    // --- Engine plumbing ---

    /// Runs an edit, notifying observers if the text changed and scrolling to the cursor.
    fn edit(&mut self, cx: &mut Context<Self>, edit: impl FnOnce(&mut Editor)) {
        self.edit_markdown(cx, |editor, _| edit(editor));
    }

    /// [`EditorView::edit`] for commands that read the document's Markdown structure.
    fn edit_markdown(
        &mut self,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut Editor, &mut MarkdownState),
    ) {
        if self.read_only {
            return;
        }
        let version = self.editor.buffer().version();
        edit(&mut self.editor, &mut self.markdown);
        if self.editor.buffer().version() != version {
            cx.emit(EditorEvent::Changed);
            self.find_text_changed(false, cx);
            self.spell_text_changed(false, cx);
            self.images_text_changed(false, cx);
        }
        self.autoscroll = Some(Autoscroll::Cursor);
        self.selection_changed(cx);
    }

    /// Before text is first typed, pasted or a line broken in a `.LOG` note: while nothing changed
    /// since it opened and the cursor is still at its end, adds the time and date on a line of their
    /// own, as its own undo step. Opening a log changes nothing on its own; the entry is dated when
    /// its writing starts.
    fn stamp_log(&mut self) {
        if self.read_only {
            return;
        }
        let Some(version) = self.log_stamp.take() else {
            return;
        };
        let editor = &mut self.editor;
        let end = editor.buffer().end();
        let selection = editor.selection();
        if editor.buffer().version() != version || !selection.is_empty() || selection.head != end {
            return;
        }
        let ends_line = end.0 == 0
            || editor.buffer().text_for_range(ByteOffset(end.0 - 1)..end)
                == "
";
        let stamp = log_stamp(chrono::Local::now().naive_local());
        editor.break_undo_group();
        editor.insert_text(&format!(
            "{}{stamp}
",
            if ends_line {
                ""
            } else {
                "
"
            }
        ));
        editor.break_undo_group();
    }

    /// A command that writes Markdown, such as Ctrl+B: plain text ignores it.
    fn markdown_command(
        &mut self,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut Editor, &mut MarkdownState),
    ) {
        if !self.plain {
            self.edit_markdown(cx, edit);
        }
    }

    /// After the selection moved: unfolds any section that now hides the cursor (a search match,
    /// Go to line, undo), then shows the caret.
    fn selection_changed(&mut self, cx: &mut Context<Self>) {
        self.reveal_cursor();
        self.selection_shown(cx);
    }

    /// Shows the caret where the selection is now, solid while it moves.
    fn selection_shown(&mut self, cx: &mut Context<Self>) {
        self.input_at.get_or_insert_with(Instant::now);
        // Typing and moving keep the caret solid; blinking resumes after a pause.
        self.cursor_visible = true;
        if self.blink_task.is_some() {
            self.blink_task = Some(self.spawn_blink(cx));
        }
        cx.notify();
    }

    fn motion(&mut self, motion: Motion, extend: bool, cx: &mut Context<Self>) {
        let from = self.editor.selection().head;
        self.editor.move_cursor(motion, extend);
        self.step_over_fold(from, extend);
        self.autoscroll = Some(Autoscroll::Cursor);
        self.selection_changed(cx);
    }

    /// Ctrl+Left/Right. Markers live preview hides are no word to stop at: the cursor moves on
    /// over them as over text that is not there (ADR 0126).
    fn word_motion(
        &mut self,
        motion: Motion,
        extend: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let head = self.editor.selection().head;
        let (mut lines, _) = self.lines(window);
        let line = lines.buffer.line_of(head);
        let line_start = lines.buffer.line_start(line).0;
        let layout = lines.layout(line);
        let mut from = head;
        loop {
            self.editor.move_cursor(motion, extend);
            let to = self.editor.selection().head;
            let buffer = self.editor.buffer();
            if to == from || buffer.line_of(to) != line {
                break;
            }
            let crossed = from.min(to)..from.max(to);
            let shows_text = buffer
                .text_for_range(crossed.clone())
                .char_indices()
                .any(|(i, c)| {
                    !c.is_whitespace() && !layout.hides(crossed.start.0 + i - line_start)
                });
            if shows_text {
                break;
            }
            from = to;
        }
        self.step_over_fold(head, extend);
        self.autoscroll = Some(Autoscroll::Cursor);
        self.selection_changed(cx);
    }

    /// Starts or stops the caret blink. Called on every paint with whether the editor is focused in
    /// the active window: focus events alone miss the focus the window starts with.
    fn set_blinking(&mut self, blinking: bool, cx: &mut Context<Self>) {
        if blinking != self.blink_task.is_some() {
            self.cursor_visible = true;
            self.blink_task = blinking.then(|| self.spawn_blink(cx));
        }
    }

    fn spawn_blink(&self, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(BLINK_INTERVAL).await;
                let blinked = this.update(cx, |this, cx| {
                    this.cursor_visible = !this.cursor_visible;
                    cx.notify();
                });
                if blinked.is_err() {
                    break;
                }
            }
        })
    }

    /// Brings the layouts and scroll anchor up to date with edits made since the last sync.
    fn sync_layouts(&mut self) {
        let buffer = self.editor.buffer();
        if buffer.version() == self.synced_version {
            return;
        }
        match buffer.changes_since(self.synced_version) {
            Some(changes) => {
                for change in changes {
                    self.layouts.apply_change(change);
                    self.scroll.apply_change(change);
                    self.folds.apply_change(change);
                }
            }
            None => {
                self.layouts.clear();
                self.folds.clear();
            }
        }
        // Its line may have moved.
        self.hovered_heading = None;
        self.synced_version = buffer.version();
    }

    /// Brings the folds up to date with the buffer: [`sync_layouts`](Self::sync_layouts), then
    /// the lines they hide.
    fn sync_folds(&mut self) {
        self.sync_layouts();
        let markdown = (!self.plain).then_some(&mut self.markdown);
        self.folds.update(self.editor.buffer(), markdown);
    }

    /// The document's laid-out lines and the scroll anchor, in sync with the buffer and selection.
    fn lines<'a>(&'a mut self, window: &'a Window) -> (Lines<'a>, &'a mut ScrollAnchor) {
        self.sync_folds();
        // Live preview shows markers depending on the selection; source mode shows them all.
        let selection = (!self.source_mode && !self.plain).then(|| self.editor.selection());
        let styled_for = Some((self.editor.buffer().version(), selection));
        if self.styled_for != styled_for {
            self.styled_for = styled_for;
            self.layouts.restyle();
        }
        let buffer = self.editor.buffer();
        let lines = Lines {
            buffer,
            cx: KeyContext {
                buffer,
                markdown: (!self.plain).then_some(&mut self.markdown),
                pages: self.pages.as_deref(),
                selection,
                text_system: window.text_system(),
                images: Some(ImageContext {
                    store: &mut self.images,
                    dir: self.document_dir.as_deref(),
                    scale: self.scale_factor,
                    mode: self.image_mode,
                }),
            },
            cache: &mut self.layouts,
            folds: &self.folds,
        };
        (lines, &mut self.scroll)
    }

    fn viewport(&self) -> Viewport {
        viewport(self.bounds)
    }

    /// The line under a window position, and the position relative to the line's top-left corner.
    /// Above or below the text, the first or last line.
    fn line_at(&mut self, position: Point<Pixels>, window: &Window) -> Option<LineHit> {
        let bounds = self.bounds?;
        let (left, _) = self.text_column(bounds);
        let (mut lines, scroll) = self.lines(window);
        let (line, y) = scroll.line_at(position.y - bounds.top(), &mut lines);
        Some(LineHit {
            line,
            layout: lines.layout(line),
            position: gpui::point(position.x - left, y),
        })
    }

    /// The buffer offset nearest to a window position.
    fn offset_at(&mut self, position: Point<Pixels>, window: &Window) -> ByteOffset {
        let Some(hit) = self.line_at(position, window) else {
            return self.editor.selection().head;
        };
        let layout = &hit.layout;
        let column = layout.column_at(layout.row_at(hit.position.y), hit.position.x);
        self.offset(hit.line, column)
    }

    /// The buffer offset of `column` in `line`, on a grapheme boundary.
    fn offset(&self, line: usize, column: usize) -> ByteOffset {
        let buffer = self.editor.buffer();
        let start = buffer.line_start(line);
        buffer.clip_offset(ByteOffset(start.0 + column), Bias::Left)
    }

    /// The link or wikilink drawn at a window position.
    fn link_at(&mut self, position: Point<Pixels>, window: &Window) -> Option<LinkTarget> {
        if self.plain {
            return None;
        }
        let hit = self.line_at(position, window)?;
        let layout = &hit.layout;
        if hit.position.y < px(0.) || hit.position.y >= layout.height() {
            return None;
        }
        match layout.image_at(hit.position) {
            Some(ImageSource::File(path)) => return Some(LinkTarget::Image(path.to_path_buf())),
            // An image from the web opens in the browser, as its link would.
            Some(ImageSource::Web(url)) => return Some(LinkTarget::Url(url.to_string())),
            None => {}
        }
        self.text_link_at(&hit)
    }

    /// The link or wikilink whose text is drawn at `hit`.
    fn text_link_at(&mut self, hit: &LineHit) -> Option<LinkTarget> {
        let layout = &hit.layout;
        let column = layout.column_under(layout.row_at(hit.position.y), hit.position.x)?;
        let offset = self.offset(hit.line, column);
        let buffer = self.editor.buffer();
        match self.markdown.link_at(buffer, offset) {
            Some(url) => Some(LinkTarget::Url(url)),
            None => self
                .markdown
                .wikilink_at(buffer, offset)
                .map(LinkTarget::Page),
        }
    }

    // --- Keyboard ---

    /// Moves the cursor to the row `distance` away (one row for Up/Down, a page for PageUp/Down),
    /// keeping its horizontal position as the goal.
    fn move_vertically(
        &mut self,
        distance: Pixels,
        extend: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let selection = self.editor.selection();
        let goal = self.editor.goal();
        let (mut lines, _) = self.lines(window);
        let (offset, x) = vertical_target(&mut lines, selection, extend, goal, distance);
        self.editor
            .move_to_with_goal(offset, extend, Goal::Horizontal(x.into()));
        self.autoscroll = Some(Autoscroll::Cursor);
        self.selection_changed(cx);
    }

    /// PageUp/PageDown: scrolls by a viewport less one line and moves the cursor as far, so it
    /// keeps its place on screen.
    fn page(&mut self, down: bool, extend: bool, window: &Window, cx: &mut Context<Self>) {
        let vp = self.viewport();
        let line_height = self.layouts.style().line_height;
        let page = (vp.height - line_height).max(line_height);
        let distance = if down { page } else { -page };
        let (mut lines, scroll) = self.lines(window);
        *scroll = scroll.scrolled_by(distance, &mut lines, &vp);
        self.move_vertically(distance, extend, window, cx);
    }

    /// Home/End: to the start or end of the cursor's visual row. Home on a list item, quote or
    /// heading goes to its text first, after the markers, and from there to the line start
    /// (ADR 0126).
    fn move_in_row(&mut self, to_end: bool, extend: bool, window: &Window, cx: &mut Context<Self>) {
        let selection = self.editor.selection();
        let (mut lines, _) = self.lines(window);
        let offset = if to_end {
            row_end_target(&mut lines, selection, extend)
        } else {
            row_start_target(&mut lines, selection.head)
        };
        self.editor.move_to(offset, extend);
        self.autoscroll = Some(Autoscroll::Cursor);
        self.selection_changed(cx);
    }

    /// Go to line (ADR 0141): puts the cursor at the start of logical `line` (0-based, clamped to
    /// the last line) and the line in the middle of the view, unless it is well in view already.
    pub fn go_to_line(&mut self, line: usize, cx: &mut Context<Self>) {
        let start = self.editor.buffer().line_start(line);
        self.editor.move_to(start, false);
        self.autoscroll = Some(Autoscroll::Center);
        self.selection_changed(cx);
    }

    /// Selects the whole note, folded sections and all: their text stays hidden, as in
    /// VS Code, rather than unfolding the last one for the cursor at the end.
    fn select_all(&mut self, cx: &mut Context<Self>) {
        self.editor.select_all();
        self.selection_shown(cx);
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.editor.copy() {
            cx.write_to_clipboard(clipboard_item(text));
        }
    }

    fn cut(&mut self, cx: &mut Context<Self>) {
        let mut cut = None;
        self.edit(cx, |editor| cut = editor.cut());
        if let Some(text) = cut {
            cx.write_to_clipboard(clipboard_item(text));
        }
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.stamp_log();
            self.edit(cx, |editor| editor.paste(&text));
        }
    }

    fn toggle_source_mode(&mut self, cx: &mut Context<Self>) {
        self.source_mode = !self.source_mode;
        cx.notify();
    }

    // --- Mouse ---

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        let previous_click = self.click_offset.take();
        if let Some(heading) = self.fold_target_at(event.position) {
            self.toggle_fold(heading, cx);
            return;
        }
        if event.click_count <= 1 && !event.modifiers.shift {
            // A read-only note's task boxes are text like any other: the click places the cursor.
            if !self.read_only
                && !self.plain
                && let Some(task_box) = self.task_box_at(event.position, window)
            {
                self.toggle_task(task_box, cx);
                return;
            }
            if event.modifiers.secondary(cx)
                && let Some(link) = self.link_at(event.position, window)
            {
                match link {
                    LinkTarget::Url(url) => open_link(&url, self.document_dir.as_deref(), cx),
                    LinkTarget::Page(page) => cx.emit(OpenPage(page)),
                    LinkTarget::Image(path) => open_image(&path, cx),
                }
                return;
            }
        }
        let version = self.editor.buffer().version();
        let offset = match previous_click {
            Some((clicked_in, offset)) if event.click_count > 1 && clicked_in == version => offset,
            _ => self.offset_at(event.position, window),
        };
        self.click_offset = Some((version, offset));
        let granularity = match event.click_count {
            0 | 1 => Granularity::Character,
            2 => Granularity::Word,
            _ => Granularity::Line,
        };
        match granularity {
            Granularity::Character => self.editor.move_to(offset, event.modifiers.shift),
            Granularity::Word => self.editor.select_word_at(offset),
            Granularity::Line => self.editor.select_line_at(offset),
        }
        self.autoscroll = Some(Autoscroll::Click);
        self.drag = Some(Drag::Select {
            granularity,
            initial: self.editor.selection().range(),
            position: event.position,
            autoscroll: None,
        });
        self.selection_changed(cx);
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The button may have been released outside the window, where no mouse-up reaches us.
        if event.pressed_button != Some(MouseButton::Left) {
            self.drag = None;
            return;
        }
        let outside = self.drag_overshoot(event.position) != Point::default();
        match &mut self.drag {
            Some(Drag::Select {
                position,
                autoscroll,
                ..
            }) => {
                *position = event.position;
                if !outside {
                    *autoscroll = None;
                } else if autoscroll.is_none() {
                    *autoscroll = Some(cx.spawn_in(window, async move |this, cx| {
                        loop {
                            cx.background_executor().timer(DRAG_SCROLL_INTERVAL).await;
                            let scrolled =
                                this.update_in(cx, |this, window, cx| this.drag_scroll(window, cx));
                            if !matches!(scrolled, Ok(true)) {
                                break;
                            }
                        }
                    }));
                }
                self.extend_drag_selection(window, cx);
            }
            Some(Drag::Scrollbar { grab }) => {
                let grab = *grab;
                self.drag_scrollbar(event.position.y - grab, window, cx);
            }
            Some(Drag::HScrollbar { grab }) => {
                let grab = *grab;
                self.drag_hscrollbar(event.position.x - grab, cx);
            }
            None => {}
        }
    }

    fn mouse_up(&mut self) {
        self.drag = None;
    }

    /// The offset of the `[` of the task box drawn at a window position.
    fn task_box_at(&mut self, position: Point<Pixels>, window: &Window) -> Option<ByteOffset> {
        let hit = self.line_at(position, window)?;
        let column = hit.layout.task_box_at(hit.position)?;
        Some(self.offset(hit.line, column))
    }

    /// Checks or unchecks the task whose box starts at `task_box`, as one undo step that leaves the
    /// selection and the scroll position alone.
    fn toggle_task(&mut self, task_box: ByteOffset, cx: &mut Context<Self>) {
        let mark = ByteOffset(task_box.0 + 1)..ByteOffset(task_box.0 + 2);
        let checked = self.editor.buffer().text_for_range(mark.clone()) != " ";
        self.edit(cx, |editor| {
            editor.transact(|editor| {
                let selection = editor.selection();
                editor.replace_range(mark, if checked { " " } else { "x" });
                editor.set_selection(selection);
            })
        });
        self.autoscroll = None;
        if !checked && !self.read_only && !has_open_task(self.editor.buffer()) {
            self.shimmer = Some(Instant::now());
        }
    }

    /// Whether the shimmer runs for the last ticked task, for tests.
    #[cfg(feature = "test-support")]
    pub fn shimmering(&self) -> bool {
        self.shimmer.is_some()
    }

    /// How far the shimmer has got, from 0 to 1, while it runs.
    fn shimmer_progress(&mut self) -> Option<f32> {
        let progress = self.shimmer?.elapsed().as_secs_f32() / SHIMMER.as_secs_f32();
        if progress >= 1. {
            self.shimmer = None;
            return None;
        }
        Some(progress)
    }

    /// Extends a mouse selection to the pointer, by the unit the drag started with.
    fn extend_drag_selection(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (
            Some(bounds),
            Some(Drag::Select {
                granularity,
                initial,
                position,
                ..
            }),
        ) = (self.bounds, &self.drag)
        else {
            return;
        };
        let (granularity, initial) = (*granularity, initial.clone());
        // Past the top or bottom edge the selection follows the first or last visible row.
        let y = position.y.clamp(bounds.top(), bounds.bottom() - px(1.));
        let offset = self.offset_at(Point { x: position.x, y }, window);
        let unit = match granularity {
            Granularity::Character => {
                self.editor.move_to(offset, true);
                self.selection_changed(cx);
                return;
            }
            Granularity::Word => self.editor.word_range_at(offset),
            Granularity::Line => self.editor.line_range_at(offset),
        };
        let selection = if unit.start < initial.start {
            Selection::new(initial.end, unit.start)
        } else {
            Selection::new(initial.start, unit.end.max(initial.end))
        };
        self.editor.set_selection(selection);
        self.selection_changed(cx);
    }

    /// One step of scrolling while a selection is dragged past the edges of the text, faster the
    /// further the pointer is from the edge. Returns false once the pointer is back inside.
    fn drag_scroll(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let Some(Drag::Select { position, .. }) = &self.drag else {
            return false;
        };
        let overshoot = self.drag_overshoot(*position);
        if overshoot == Point::default() {
            return false;
        }
        if overshoot.x != px(0.) {
            self.scroll_horizontally(overshoot.x / 2., window);
        }
        let vp = self.viewport();
        let (mut lines, scroll) = self.lines(window);
        *scroll = scroll.scrolled_by(overshoot.y / 2., &mut lines, &vp);
        self.extend_drag_selection(window, cx);
        true
    }

    /// How far `position` is past the edges beyond which a selection drag scrolls: the editor's
    /// top and bottom and, without word wrap, the text's left and right. The text's rather than
    /// the editor's: in a maximized window the pointer cannot leave the editor to the right.
    fn drag_overshoot(&self, position: Point<Pixels>) -> Point<Pixels> {
        let Some(bounds) = self.bounds else {
            return Point::default();
        };
        let overshoot = |at: Pixels, start: Pixels, end: Pixels| {
            if at < start {
                at - start
            } else if at > end {
                at - end
            } else {
                px(0.)
            }
        };
        let x = if self.soft_wrap {
            px(0.)
        } else {
            let (left, width) = text_column(bounds, self.font_size());
            overshoot(position.x, left, left + width)
        };
        Point::new(x, overshoot(position.y, bounds.top(), bounds.bottom()))
    }

    fn scroll_wheel(&mut self, event: &ScrollEvent, window: &Window, cx: &mut Context<Self>) {
        if event.modifiers.control {
            self.zoom_wheel(event.delta, cx);
            return;
        }
        self.input_at.get_or_insert_with(Instant::now);
        // Windows turns Shift+wheel into a horizontal delta, as it does a tilting wheel and a
        // sideways swipe on a touchpad.
        let delta = event.delta.pixel_delta(self.layouts.style().line_height);
        self.scroll_by(Point::new(-delta.x, -delta.y), window, cx);
        if matches!(self.drag, Some(Drag::Select { .. })) {
            self.extend_drag_selection(window, cx);
        }
        // Another heading may be under the pointer now.
        self.hover(Some(event.position), window, cx);
        cx.notify();
    }

    /// Moves the view over the text by `delta` (positive: right and down) as far as the text goes,
    /// sideways only without word wrap. Asks for a new frame only if it moved.
    pub(crate) fn scroll_by(
        &mut self,
        delta: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let started = Instant::now();
        let before = (self.scroll, self.scroll_x);
        if !self.soft_wrap && delta.x != px(0.) {
            self.scroll_horizontally(delta.x, window);
        }
        let vp = self.viewport();
        let (mut lines, scroll) = self.lines(window);
        *scroll = scroll.scrolled_by(delta.y, &mut lines, &vp);
        if (self.scroll, self.scroll_x) != before {
            self.input_at.get_or_insert(started);
            cx.notify();
        }
    }

    /// The middle button was pressed on the text: starts scrolling with it (ADR 0201) if there is
    /// anything to scroll and the press is not on a link. Returns whether it did.
    fn middle_mouse_down(
        &mut self,
        position: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !settings::middle_click_scroll(cx) {
            return false;
        }
        // As of the last frame, which left out the scrollbars the text does not need.
        let axes = Axes {
            horizontal: self.hscrollbar.is_some(),
            vertical: self.scrollbar.is_some(),
        };
        if !axes.any() || self.drag.is_some() || self.is_on_text_link(position, window) {
            return false;
        }
        cx.emit(MiddleScrollEvent::Start { position, axes });
        true
    }

    /// Whether the text of a link is drawn at a window position. Not an image, which Ctrl+click
    /// opens as well: one may fill the view.
    fn is_on_text_link(&mut self, position: Point<Pixels>, window: &Window) -> bool {
        if self.plain {
            return false;
        }
        let Some(hit) = self.line_at(position, window) else {
            return false;
        };
        (px(0.)..hit.layout.height()).contains(&hit.position.y)
            && hit.layout.image_at(hit.position).is_none()
            && self.text_link_at(&hit).is_some()
    }

    /// Ctrl+wheel: a step of zoom per notch of a mouse wheel, forward to zoom in. Touchpads send
    /// fractions of a notch, which add up; at most one step is taken per event, so a wheel set to
    /// scroll more lines than usual still zooms a step per notch.
    fn zoom_wheel(&mut self, delta: ScrollDelta, cx: &mut Context<Self>) {
        let lines = match delta {
            ScrollDelta::Lines(lines) => lines.y,
            ScrollDelta::Pixels(pixels) => {
                pixels.y / (typography::BODY_FONT_SIZE * typography::BODY_LINE_HEIGHT)
            }
        };
        // Turning the other way starts afresh rather than first undoing what had added up.
        if lines == 0. || lines.signum() != self.zoom_wheel.signum() {
            self.zoom_wheel = 0.;
        }
        self.zoom_wheel += lines;
        if self.zoom_wheel.abs() >= ZOOM_WHEEL_LINES {
            let step = self.zoom_wheel.signum() as i32;
            self.zoom_wheel %= ZOOM_WHEEL_LINES;
            self.zoom_by(step, cx);
        }
    }

    /// Scrolls the text `delta` to the left (negative: back to the right), no further than the end
    /// of the longest line on screen or back than the start of the lines.
    fn scroll_horizontally(&mut self, delta: Pixels, window: &Window) {
        let max = self.max_scroll_x(window).max(self.scroll_x);
        self.scroll_x = (self.scroll_x + delta).clamp(px(0.), max);
    }

    /// The horizontal offset at which the end of the longest line on screen reaches the right
    /// edge of the text column. Only lines on screen are looked at: the widest line of the whole
    /// note is never known (ADR 0030).
    fn max_scroll_x(&mut self, window: &Window) -> Pixels {
        let Some(bounds) = self.bounds else {
            return px(0.);
        };
        let (_, width) = text_column(bounds, self.font_size());
        let visible = self.visible_lines.clone();
        let (mut lines, _) = self.lines(window);
        // After an edit, the lines painted last may no longer all exist.
        let count = lines.line_count();
        let widest = (visible.start.min(count)..visible.end.min(count))
            .filter(|&line| !lines.folds.is_hidden(line))
            .map(|line| lines.layout(line).end_x())
            .fold(px(0.), Pixels::max);
        (widest - width).max(px(0.))
    }

    fn scrollbar_mouse_down(
        &mut self,
        position: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(scrollbar) = self.scrollbar else {
            return;
        };
        let grab = scrollbar.grab(position.y);
        self.drag = Some(Drag::Scrollbar { grab });
        self.drag_scrollbar(position.y - grab, window, cx);
    }

    fn hscrollbar_mouse_down(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(scrollbar) = self.hscrollbar else {
            return;
        };
        let grab = if scrollbar.thumb.contains(&position) {
            position.x - scrollbar.thumb.left()
        } else {
            scrollbar.thumb.size.width / 2.
        };
        self.drag = Some(Drag::HScrollbar { grab });
        self.drag_hscrollbar(position.x - grab, cx);
    }

    /// Scrolls so the horizontal scrollbar thumb's left edge is at `thumb_left`.
    fn drag_hscrollbar(&mut self, thumb_left: Pixels, cx: &mut Context<Self>) {
        let Some(scrollbar) = self.hscrollbar else {
            return;
        };
        self.scroll_x = scrollbar.scroll_for_thumb_left(thumb_left);
        cx.notify();
    }

    /// Scrolls so the scrollbar thumb's top is at `thumb_top`.
    fn drag_scrollbar(&mut self, thumb_top: Pixels, window: &Window, cx: &mut Context<Self>) {
        let Some(scrollbar) = self.scrollbar else {
            return;
        };
        let position = scrollbar.position_for_thumb_top(thumb_top);
        let vp = self.viewport();
        let (mut lines, scroll) = self.lines(window);
        *scroll = if position <= 0. {
            ScrollAnchor::top(&vp)
        } else {
            // The position counts the lines shown, not those in folded sections.
            let line = lines
                .folds
                .line_at_shown(position as usize)
                .min(lines.last_line());
            let offset = lines.height(line) * position.fract();
            ScrollAnchor { line, offset }.clamped(&mut lines, &vp)
        };
        cx.notify();
    }

    // --- IME (UTF-16 offsets at this boundary) ---

    /// Converts a range from the platform, which is not trusted to be ordered or in bounds.
    fn range_from_utf16(&self, range: &Range<usize>) -> Range<ByteOffset> {
        let buffer = self.editor.buffer();
        let (start, end) = (range.start.min(range.end), range.start.max(range.end));
        buffer.utf16_to_offset(Utf16Offset(start))..buffer.utf16_to_offset(Utf16Offset(end))
    }

    fn range_to_utf16(&self, range: &Range<ByteOffset>) -> Range<usize> {
        let buffer = self.editor.buffer();
        buffer.offset_to_utf16(range.start).0..buffer.offset_to_utf16(range.end).0
    }
}

impl Render for EditorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The context menu is beside the text, not inside it: while it has the focus, the note's
        // keys (Delete, Tab, Ctrl+V) do not reach the note.
        let editor = div()
            .id("note-editor")
            .key_context("Editor")
            .track_focus(&self.focus_handle)
            // A multiline text field for screen readers, its text the lines around the view
            // (ADR 0196); the runs and the actions only while one is connected.
            .role(Role::MultilineTextInput)
            .aria_label("Note")
            .when(window.is_a11y_active(), |editor| {
                let text = self.accessible_text.clone();
                let read_only = self.read_only;
                editor
                    .a11y_synthetic_children(move |builder| {
                        Self::build_accessible_node(read_only, &mut text.borrow_mut(), builder)
                    })
                    .on_a11y_action(AccessibleAction::SetTextSelection, {
                        let this = cx.entity().downgrade();
                        move |data, _, cx| {
                            this.update(cx, |this, cx| this.set_accessible_selection(data, cx))
                                .ok();
                        }
                    })
            })
            .size_full()
            .on_action(
                cx.listener(|this, _: &MoveLeft, _, cx| this.motion(Motion::Left, false, cx)),
            )
            .on_action(
                cx.listener(|this, _: &MoveRight, _, cx| this.motion(Motion::Right, false, cx)),
            )
            .on_action(cx.listener(|this, _: &MoveWordLeft, window, cx| {
                this.word_motion(Motion::WordLeft, false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &MoveWordRight, window, cx| {
                this.word_motion(Motion::WordRight, false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &MoveToDocumentStart, _, cx| {
                this.motion(Motion::DocumentStart, false, cx)
            }))
            .on_action(cx.listener(|this, _: &MoveToDocumentEnd, _, cx| {
                this.motion(Motion::DocumentEnd, false, cx)
            }))
            .on_action(
                cx.listener(|this, _: &SelectLeft, _, cx| this.motion(Motion::Left, true, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SelectRight, _, cx| this.motion(Motion::Right, true, cx)),
            )
            .on_action(cx.listener(|this, _: &SelectWordLeft, window, cx| {
                this.word_motion(Motion::WordLeft, true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectWordRight, window, cx| {
                this.word_motion(Motion::WordRight, true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectToDocumentStart, _, cx| {
                this.motion(Motion::DocumentStart, true, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectToDocumentEnd, _, cx| {
                this.motion(Motion::DocumentEnd, true, cx)
            }))
            .on_action(cx.listener(|this, _: &MoveUp, window, cx| {
                this.move_vertically(px(-1.), false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &MoveDown, window, cx| {
                this.move_vertically(px(1.), false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectUp, window, cx| {
                this.move_vertically(px(-1.), true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectDown, window, cx| {
                this.move_vertically(px(1.), true, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &PageUp, window, cx| this.page(false, false, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &PageDown, window, cx| this.page(true, false, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SelectPageUp, window, cx| {
                    this.page(false, true, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &SelectPageDown, window, cx| {
                    this.page(true, true, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &MoveToRowStart, window, cx| {
                this.move_in_row(false, false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &MoveToRowEnd, window, cx| {
                this.move_in_row(true, false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectToRowStart, window, cx| {
                this.move_in_row(false, true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectToRowEnd, window, cx| {
                this.move_in_row(true, true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| this.select_all(cx)))
            .on_action(cx.listener(|this, _: &Backspace, _, cx| match this.plain {
                true => this.edit(cx, Editor::backspace),
                false => this.edit(cx, Editor::backspace_typed),
            }))
            .on_action(cx.listener(|this, _: &Delete, _, cx| this.edit(cx, Editor::delete_forward)))
            .on_action(cx.listener(|this, _: &DeleteWordLeft, _, cx| {
                this.edit(cx, Editor::delete_word_backward)
            }))
            .on_action(cx.listener(|this, _: &DeleteWordRight, _, cx| {
                this.edit(cx, Editor::delete_word_forward)
            }))
            .on_action(cx.listener(|this, _: &Newline, _, cx| {
                this.stamp_log();
                match this.plain {
                    true => this.edit(cx, Editor::insert_newline),
                    false => this.edit_markdown(cx, Editor::insert_markdown_newline),
                }
            }))
            .on_action(cx.listener(|this, _: &PlainNewline, _, cx| {
                this.stamp_log();
                this.edit(cx, Editor::insert_newline)
            }))
            .on_action(cx.listener(|this, _: &Tab, _, cx| match this.plain {
                true => this.edit(cx, |editor| editor.insert_text(TAB)),
                false => this.edit_markdown(cx, |editor, markdown| {
                    if !editor.indent_list_items(markdown) {
                        editor.insert_text(TAB);
                    }
                }),
            }))
            .on_action(cx.listener(|this, _: &Outdent, _, cx| {
                this.markdown_command(cx, |editor, markdown| {
                    editor.outdent_list_items(markdown);
                })
            }))
            .on_action(
                cx.listener(|this, _: &DuplicateLines, _, cx| {
                    this.edit(cx, Editor::duplicate_lines)
                }),
            )
            .on_action(
                cx.listener(|this, _: &MoveLinesUp, _, cx| this.edit(cx, Editor::move_lines_up)),
            )
            .on_action(
                cx.listener(|this, _: &MoveLinesDown, _, cx| {
                    this.edit(cx, Editor::move_lines_down)
                }),
            )
            .on_action(cx.listener(|this, _: &Undo, _, cx| this.edit(cx, |e| _ = e.undo())))
            .on_action(cx.listener(|this, _: &Redo, _, cx| this.edit(cx, |e| _ = e.redo())))
            .on_action(cx.listener(|this, _: &Copy, _, cx| this.copy(cx)))
            .on_action(cx.listener(|this, _: &Cut, _, cx| this.cut(cx)))
            .on_action(cx.listener(|this, _: &Paste, _, cx| this.paste(cx)))
            .on_action(cx.listener(|this, _: &ToggleBold, _, cx| {
                this.markdown_command(cx, Editor::toggle_bold)
            }))
            .on_action(cx.listener(|this, _: &ToggleItalic, _, cx| {
                this.markdown_command(cx, Editor::toggle_italic)
            }))
            .on_action(cx.listener(|this, _: &ToggleStrikethrough, _, cx| {
                this.markdown_command(cx, Editor::toggle_strikethrough)
            }))
            .on_action(cx.listener(|this, _: &ToggleInlineCode, _, cx| {
                this.markdown_command(cx, Editor::toggle_inline_code)
            }))
            .on_action(cx.listener(|this, _: &InsertLink, _, cx| {
                this.markdown_command(cx, |editor, _| editor.insert_link())
            }))
            .on_action(cx.listener(|this, _: &ToggleSourceMode, _, cx| this.toggle_source_mode(cx)))
            .on_action(cx.listener(|this, _: &FoldSection, _, cx| this.fold_at_cursor(cx)))
            .on_action(cx.listener(|this, _: &UnfoldSection, _, cx| this.unfold_at_cursor(cx)))
            .on_action(cx.listener(|this, _: &FoldAll, _, cx| this.fold_all(cx)))
            .on_action(cx.listener(|this, _: &UnfoldAll, _, cx| this.unfold_all(cx)))
            .on_action(cx.listener(|this, _: &OpenContextMenu, window, cx| {
                this.open_context_menu_at_cursor(window, cx)
            }))
            .child(EditorElement::new(cx.entity()));
        div()
            .size_full()
            .child(editor)
            .children(self.render_context_menu(window, cx))
    }
}

impl EntityInputHandler for EditorView {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        adjusted_range.replace(self.range_to_utf16(&range));
        Some(self.editor.buffer().text_for_range(range).into_owned())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let selection = self.editor.selection();
        Some(UTF16Selection {
            range: self.range_to_utf16(&selection.range()),
            reversed: selection.head < selection.anchor,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.editor
            .marked_range()
            .map(|range| self.range_to_utf16(&range))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.editor.unmark();
        cx.notify();
    }

    /// Typed text, a dead-key result, or a committed IME composition.
    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let marked = self.editor.marked_range();
        // Japanese IMEs report "no composition" this way; there is nothing to replace.
        if text.is_empty() && range_utf16.is_none() && marked.is_none() {
            return;
        }
        let range = range_utf16.map(|range| self.range_from_utf16(&range));
        if range.is_none() && marked.is_none() {
            self.stamp_log();
        }
        let plain = self.plain;
        let keystroke = range.is_none() && marked.is_none() && !plain;
        self.edit_markdown(cx, |editor, markdown| match range {
            Some(range) if marked.as_ref() != Some(&range) => {
                editor.unmark();
                editor.replace_range(range, text);
            }
            _ if plain => editor.insert_text(text),
            // Keystrokes pair brackets; IME commits (with marked text) are inserted as they are.
            _ => editor.insert_typed(text, markdown),
        });
        if keystroke && !self.read_only {
            self.after_typing(text, cx);
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16.map(|range| self.range_from_utf16(&range));
        let selected = new_selected_range_utf16.map(|selected| {
            utf16_to_byte(new_text, selected.start)..utf16_to_byte(new_text, selected.end)
        });
        self.edit(cx, |editor| {
            editor.replace_and_mark(range, new_text, selected)
        });
        // Lets the platform move the candidate window along with the composition.
        window.invalidate_character_coordinates();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _element_bounds: Bounds<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range_utf16);
        let bounds = self.bounds?;
        let (left, _) = self.text_column(bounds);
        let vp = self.viewport();
        let (mut lines, scroll) = self.lines(window);
        let buffer = lines.buffer;
        let start = buffer.offset_to_point(range.start);
        let top = scroll.line_top(start.line, &mut lines, vp.height)?;
        let layout = lines.layout(start.line);
        // One rectangle can only describe the range's first row; the platform uses it to place the
        // candidate window, so that is the part that matters.
        let line_start = buffer.line_start(start.line);
        let end_column = range.end.min(buffer.line_end(start.line)).0 - line_start.0;
        let (row, start_x, end_x) = layout
            .spans(start.column..end_column, false, px(0.))
            .first()
            .copied()
            .unwrap_or_else(|| {
                let x = layout.x_for(start.column);
                (layout.row_of(start.column), x, x)
            });
        let row_top = bounds.top() + top + layout.row_top(row);
        Some(Bounds::from_corners(
            gpui::point(left + start_x, row_top),
            gpui::point(left + end_x, row_top + layout.line_height()),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let offset = self.offset_at(point, window);
        Some(self.editor.buffer().offset_to_utf16(offset).0)
    }
}

/// The document as laid-out lines: what scroll math, hit testing and vertical motion walk over.
struct Lines<'a> {
    buffer: &'a Buffer,
    /// What the lines' keys are built from.
    cx: KeyContext<'a>,
    cache: &'a mut LayoutCache,
    /// The folded sections, up to date with `buffer`.
    folds: &'a Folds,
}

impl Lines<'_> {
    fn layout(&mut self, line: usize) -> Arc<LineLayout> {
        self.cache.line(line, &mut self.cx)
    }

    /// The layout `line` would have with `selection` instead of the current selection: moving the
    /// cursor can reveal or hide markers and so move the line's text.
    fn layout_with(&mut self, line: usize, selection: Selection) -> Arc<LineLayout> {
        if self.cx.markdown.is_none() || self.cx.selection.is_none() {
            return self.layout(line);
        }
        self.cache
            .line_with(line, &mut self.cx.with_selection(Some(selection)))
    }

    /// The buffer offset of `column` in `line`, on a grapheme boundary.
    fn offset(&self, line: usize, column: usize) -> ByteOffset {
        let start = self.buffer.line_start(line);
        self.buffer
            .clip_offset(ByteOffset(start.0 + column), Bias::Left)
    }
}

/// How often a cursor target is checked against the layout its line gets with the cursor there.
/// Revealing markers changes that layout once, so two rounds settle in practice.
const SETTLE_ROUNDS: usize = 3;

/// The selection after the head moves to `head`, the anchor staying with `extend`.
fn moved(selection: Selection, head: ByteOffset, extend: bool) -> Selection {
    Selection::new(if extend { selection.anchor } else { head }, head)
}

/// Where Home goes: the start of the cursor's row, but on a list item, quote or heading first the
/// start of its text, after the markers, unless the cursor is already there.
fn row_start_target(lines: &mut Lines, head: ByteOffset) -> ByteOffset {
    let point = lines.buffer.offset_to_point(head);
    let layout = lines.layout(point.line);
    let row = layout.row_of(point.column);
    let text_start = layout.text_start();
    let column = if layout.row_of(text_start) == row && point.column != text_start {
        text_start
    } else {
        layout.row_start(row)
    };
    lines.offset(point.line, column)
}

/// Where End goes: the end of the cursor's row. A cursor there may reveal markers that push the
/// row's last word onto the next row; then End stops at the end of what is left of the row, so
/// that it never takes the cursor to another row (ADR 0125).
fn row_end_target(lines: &mut Lines, selection: Selection, extend: bool) -> ByteOffset {
    let point = lines.buffer.offset_to_point(selection.head);
    let layout = lines.layout(point.line);
    let row_start = layout.row_start(layout.row_of(point.column));
    let mut column = layout.row_end(layout.row_of(point.column));
    for _ in 0..SETTLE_ROUNDS {
        let offset = lines.offset(point.line, column);
        let layout = lines.layout_with(point.line, moved(selection, offset, extend));
        let row = layout.row_of(row_start);
        if layout.row_of(column) == row {
            break;
        }
        column = layout.row_end(row);
    }
    lines.offset(point.line, column)
}

impl LineHeights for Lines<'_> {
    fn line_count(&self) -> usize {
        self.buffer.line_count()
    }

    fn height(&mut self, line: usize) -> Pixels {
        if self.folds.is_hidden(line) {
            return px(0.);
        }
        self.layout(line).height()
    }

    fn next_line(&self, line: usize) -> usize {
        self.folds.next_line(line)
    }

    fn prev_line(&self, line: usize) -> Option<usize> {
        self.folds.prev_line(line)
    }
}

/// Where vertical movement by `distance` lands: walks visual rows from the cursor until at least
/// `distance` has been covered, then picks the column nearest the goal x in the layout the line
/// gets with the cursor there (ADR 0125). Past the first or last row it goes to the document
/// start or end, like the engine's logical-line motion.
fn vertical_target(
    lines: &mut Lines,
    selection: Selection,
    extend: bool,
    goal: Goal,
    distance: Pixels,
) -> (ByteOffset, Pixels) {
    let buffer = lines.buffer;
    let point = buffer.offset_to_point(selection.head);
    let mut line = point.line;
    let mut layout = lines.layout(line);
    let mut row = layout.row_of(point.column);
    let x = match goal {
        Goal::Horizontal(x) => px(x),
        _ => layout.x_for(point.column),
    };
    let mut covered = px(0.);
    while covered < distance.abs() {
        if distance > px(0.) {
            if row + 1 < layout.row_count() {
                row += 1;
            } else if lines.next_line(line) < buffer.line_count() {
                // Past the images under the line's rows (ADR 0198).
                covered += layout.images_height();
                line = lines.next_line(line);
                layout = lines.layout(line);
                row = 0;
            } else if lines.folds.is_hidden(buffer.line_count() - 1) {
                // A fold runs to the end: stay on the last line shown.
                return (buffer.line_end(line), x);
            } else {
                return (buffer.end(), x);
            }
        } else if row > 0 {
            row -= 1;
        } else if let Some(above) = lines.prev_line(line) {
            line = above;
            layout = lines.layout(line);
            row = layout.row_count() - 1;
            covered += layout.images_height();
        } else {
            return (ByteOffset(0), x);
        }
        covered += layout.line_height();
    }
    // The cursor reveals the markers it lands next to, which moves the text after them. Each
    // candidate is judged in the layout it gives: on the row, and as close to x as possible.
    let mut column = layout.column_at(row, x);
    let mut best: Option<((bool, Pixels), usize)> = None;
    for _ in 0..SETTLE_ROUNDS {
        let offset = lines.offset(line, column);
        let layout = lines.layout_with(line, moved(selection, offset, extend));
        let row = row.min(layout.row_count() - 1);
        let miss = (
            layout.row_of(column) != row,
            (layout.x_for(column) - x).abs(),
        );
        if best.is_none_or(|(best_miss, _)| miss < best_miss) {
            best = Some((miss, column));
        }
        let next = layout.column_at(row, x);
        if next == column {
            break;
        }
        column = next;
    }
    let column = best.map_or(column, |(_, column)| column);
    (lines.offset(line, column), x)
}

/// A new document's engine and Markdown structure. The only place either is created: a
/// [`MarkdownState`] left over from another buffer could pass for current (same version and
/// length) and style the new text with the old document's markers.
/// Whether a line of `buffer` is a list item with an open task box, `- [ ]`, also in a quote.
/// Read only after a box is ticked; code blocks are not told apart, so a `- [ ]` in one counts.
fn has_open_task(buffer: &Buffer) -> bool {
    (0..buffer.line_count()).any(|line| {
        let text = buffer.line_text(line);
        let text = text.trim_start_matches(|c: char| c == '>' || c.is_whitespace());
        let after_marker = if let Some(rest) = text.strip_prefix(['-', '*', '+']) {
            rest
        } else {
            let digits = text.bytes().take_while(u8::is_ascii_digit).count();
            match text[digits..].strip_prefix(['.', ')']) {
                Some(rest) if digits > 0 => rest,
                _ => return false,
            }
        };
        after_marker.starts_with(' ') && after_marker.trim_start().starts_with("[ ]")
    })
}

/// Whether a note opened as `buffer` is a log: its first line is `.LOG`, as Notepad has it. Looks
/// at no more than that line's length, however long it is.
pub(crate) fn is_log(buffer: &Buffer) -> bool {
    const LOG: &str = ".LOG";
    buffer.line_end(0) == ByteOffset(LOG.len())
        && buffer.text_for_range(ByteOffset(0)..ByteOffset(LOG.len())) == LOG
}

/// The line a log entry starts with, e.g. `2026-11-26 14:05`.
pub(crate) fn log_stamp(now: chrono::NaiveDateTime) -> String {
    now.format("%Y-%m-%d %H:%M").to_string()
}

fn open_document(buffer: Buffer, options: MarkdownOptions) -> (Editor, MarkdownState) {
    let editor = Editor::from_buffer(buffer);
    let markdown = MarkdownState::with_options(editor.buffer(), options);
    (editor, markdown)
}

/// A line under a point, with the point relative to the line's top-left corner.
struct LineHit {
    line: usize,
    layout: Arc<LineLayout>,
    position: Point<Pixels>,
}

/// The style of body text at `font_size` (the zoomed body size) in a text column `width` wide.
fn base_style(
    cx: &App,
    font_size: Pixels,
    width: Pixels,
    soft_wrap: bool,
    (mono_family, math_family): &(SharedString, SharedString),
) -> BaseStyle {
    BaseStyle {
        font: font(typography::BODY_FONT_FAMILY),
        mono_family: mono_family.clone(),
        math_family: math_family.clone(),
        font_size,
        line_height: font_size * typography::BODY_LINE_HEIGHT,
        theme: cx.theme().clone(),
        wrap_width: width,
        soft_wrap,
        hang_room: left_padding(font_size),
    }
}

/// Opens a link with Ctrl+click (PLAN §47). Markdown is text, not executable content (PLAN §60):
/// only web and mail links are handed to the system, and local image files (ADR 0198) to its
/// image viewer; never other files, scripts or other schemes. `dir` is the note's folder, which
/// relative paths start from.
fn open_link(url: &str, dir: Option<&Path>, cx: &App) {
    if is_web_or_mail_link(url) {
        cx.open_url(url);
    } else if let Some(path) = images::resolve(url, dir).filter(|path| images::is_image_path(path))
    {
        open_image(&path, cx);
    } else {
        // Only the scheme: the address itself may be private.
        let scheme = url.split_once(':').map_or("", |(scheme, _)| scheme);
        tracing::info!(
            scheme,
            "not opening a link that is not a web or mail address"
        );
    }
}

/// Opens an image file in the system's default app for its type, if it is one: a file that exists
/// with an image's extension, never a program or a folder.
fn open_image(path: &Path, cx: &App) {
    if images::is_image_path(path) && path.is_file() {
        cx.open_with_system(path);
    } else {
        tracing::info!("not opening an image that is not an existing image file");
    }
}

fn is_web_or_mail_link(url: &str) -> bool {
    let scheme = url.split_once(':').map(|(scheme, _)| scheme);
    scheme.is_some_and(|scheme| {
        ["http", "https", "mailto"]
            .iter()
            .any(|allowed| scheme.eq_ignore_ascii_case(allowed))
    })
}

fn viewport(bounds: Option<Bounds<Pixels>>) -> Viewport {
    Viewport {
        height: bounds.map_or(px(0.), |bounds| bounds.size.height),
        top_padding: TOP_PADDING,
    }
}

/// Left edge and width of the text column inside the editor's bounds, for body text at
/// `font_size`. Like Notepad, the text uses the whole width of the window.
fn text_column(bounds: Bounds<Pixels>, font_size: Pixels) -> (Pixels, Pixels) {
    let left_padding = left_padding(font_size);
    let width = (bounds.size.width - left_padding - RIGHT_PADDING).max(px(1.));
    (bounds.left() + left_padding, width)
}

/// Space left of the text column, where heading markers hang.
fn left_padding(font_size: Pixels) -> Pixels {
    (font_size * LEFT_PADDING_EMS).round()
}

/// Windows apps expect CRLF line breaks on the clipboard; the engine uses LF (ADR 0003). Pasted
/// text is normalised by the engine.
fn clipboard_item(text: String) -> ClipboardItem {
    let text = if cfg!(windows) {
        text.replace('\n', "\r\n")
    } else {
        text
    };
    ClipboardItem::new_string(text)
}

/// Converts a UTF-16 offset within `text` to a byte offset, rounding down inside a surrogate pair.
fn utf16_to_byte(text: &str, utf16: usize) -> usize {
    let mut units = 0;
    for (byte, c) in text.char_indices() {
        if units + c.len_utf16() > utf16 {
            return byte;
        }
        units += c.len_utf16();
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_tasks_are_list_items_with_an_empty_box() {
        let open = |text: &str| has_open_task(&Buffer::from_text(text));
        assert!(open("- [ ] milk"));
        assert!(open("done\n  * [ ] nested"));
        assert!(open("> 1. [ ] quoted"));
        assert!(open("3) [ ] numbered"));
        for text in [
            "",
            "- [x] done",
            "- [X] done",
            "[ ] no list",
            "-[ ] no space",
            "1 [ ]",
        ] {
            assert!(!open(text), "{text:?}");
        }
    }

    #[test]
    fn a_log_starts_with_a_line_of_dot_log() {
        let is_log = |text| is_log(&Buffer::from_text(text));
        assert!(is_log(".LOG"));
        assert!(is_log(
            ".LOG
09:00 first
"
        ));
        assert!(is_log(
            ".LOG
entry"
        ));
        for text in [
            "",
            ".log
",
            " .LOG
",
            ".LOG book
",
            "# .LOG
",
            "x
.LOG
",
        ] {
            assert!(!is_log(text), "{text:?}");
        }
        let at = chrono::NaiveDate::from_ymd_opt(2026, 11, 26)
            .and_then(|day| day.and_hms_opt(9, 5, 0))
            .expect("a valid time");
        assert_eq!(log_stamp(at), "2026-11-26 09:05");
    }

    #[test]
    fn only_web_and_mail_links_are_opened() {
        for url in [
            "https://example.com/a?b=c",
            "HTTP://EXAMPLE.COM",
            "mailto:someone@example.com",
        ] {
            assert!(is_web_or_mail_link(url), "{url}");
        }
        for url in [
            "javascript:alert(1)",
            "file:///C:/Windows/System32/calc.exe",
            "C:\\Windows\\notepad.exe",
            "ms-settings:privacy",
            "example.com",
            "/relative/path",
            " https://example.com",
            "",
        ] {
            assert!(!is_web_or_mail_link(url), "{url}");
        }
    }

    #[test]
    fn utf16_offsets_within_inserted_text_map_to_bytes() {
        // "é" is 2 bytes / 1 unit, "😀" 4 bytes / 2 units.
        let text = "aé😀b";
        assert_eq!(utf16_to_byte(text, 0), 0);
        assert_eq!(utf16_to_byte(text, 2), 3);
        assert_eq!(utf16_to_byte(text, 3), 3, "inside the surrogate pair");
        assert_eq!(utf16_to_byte(text, 4), 7);
        assert_eq!(utf16_to_byte(text, 99), 8);
    }
}
