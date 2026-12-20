//! The custom element that lays out and paints the visible part of an [`EditorView`].

use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;

use gpui::{
    App, Bounds, ContentMask, Context, CursorStyle, DispatchPhase, Element, ElementId,
    ElementInputHandler, Entity, GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId,
    LayoutId, ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PathBuilder, Pixels, ScrollEvent, Style, UnderlineStyle, Window, fill, point, px, quad,
    relative, size, transparent_black,
};
use scratchpad_editor::ByteOffset;

use super::line_layout::LineLayout;
use super::scroll::{LineHeights, ScrollAnchor};
use super::{AUTOSCROLL_MARGIN_ROWS, Autoscroll, EditorView, base_style, text_column};
use crate::theme::ActiveTheme;

/// Lines shaped beyond each edge of the viewport so that they are ready when scrolled in.
const OVERSCAN_LINES: usize = 4;
/// Room kept between the cursor and the left and right edges when unwrapped text scrolls to it,
/// in multiples of the font size, so the text around the cursor shows too.
const AUTOSCROLL_MARGIN_EMS: f32 = 3.;
const CARET_WIDTH: Pixels = px(2.);
/// Width of the right-edge strip that takes scrollbar clicks.
const SCROLLBAR_TRACK_WIDTH: Pixels = px(12.);
const SCROLLBAR_THUMB_WIDTH: Pixels = px(6.);
const SCROLLBAR_MIN_THUMB: Pixels = px(24.);
/// Height of the bottom-edge strip that takes horizontal scrollbar clicks.
const HSCROLLBAR_TRACK_HEIGHT: Pixels = px(12.);
const CODE_BLOCK_RADIUS: Pixels = px(6.);
/// The fold chevron left of a section heading (ADR 0194), in multiples of the font size: its
/// size, and how far its centre is left of the heading's markers or text.
const CHEVRON_EMS: f32 = 0.5;
const CHEVRON_OFFSET_EMS: f32 = 0.85;
/// The mark after a folded heading: its width and height in multiples of the font size, and
/// its gap from the heading's text.
const FOLD_MARK_EMS: (f32, f32) = (1.7, 0.95);
const FOLD_MARK_GAP_EMS: f32 = 0.45;

pub(super) struct EditorElement {
    view: Entity<EditorView>,
}

impl EditorElement {
    pub fn new(view: Entity<EditorView>) -> Self {
        Self { view }
    }
}

/// The scrollbar as last laid out, for hit testing and dragging.
///
/// The document's real height is never known (ADR 0030), so the thumb maps a fractional line
/// position estimated from the visible lines' average height.
#[derive(Clone, Copy, Debug)]
pub(super) struct ScrollbarLayout {
    pub track: Bounds<Pixels>,
    pub thumb: Bounds<Pixels>,
    /// The fractional line position at which the thumb reaches the bottom of the track.
    max_position: f32,
}

impl ScrollbarLayout {
    /// The fractional line position at the top of the viewport when the thumb's top is at `top`.
    pub fn position_for_thumb_top(&self, top: Pixels) -> f32 {
        let travel = self.track.size.height - self.thumb.size.height;
        let fraction = if travel > px(0.) {
            ((top - self.track.top()) / travel).clamp(0., 1.)
        } else {
            0.
        };
        fraction * self.max_position
    }
}

/// The horizontal scrollbar of unwrapped text as last laid out.
///
/// Its extent is the longest line on screen (ADR 0030, 0132): the thumb resizes as lines scroll in
/// and out of view.
#[derive(Clone, Copy, Debug)]
pub(super) struct HScrollbarLayout {
    pub track: Bounds<Pixels>,
    pub thumb: Bounds<Pixels>,
    /// The horizontal offset at which the thumb reaches the right end of the track.
    max_scroll: Pixels,
}

impl HScrollbarLayout {
    /// The horizontal offset of the text when the thumb's left edge is at `left`.
    pub fn scroll_for_thumb_left(&self, left: Pixels) -> Pixels {
        let travel = self.track.size.width - self.thumb.size.width;
        let fraction = if travel > px(0.) {
            ((left - self.track.left()) / travel).clamp(0., 1.)
        } else {
            0.
        };
        self.max_scroll * fraction
    }
}

pub(super) struct Frame {
    lines: Vec<(Arc<LineLayout>, gpui::Point<Pixels>)>,
    /// Backgrounds of code blocks, one per run of consecutive code lines.
    code_blocks: Vec<Bounds<Pixels>>,
    /// Search matches other than the selected one.
    found: Vec<Bounds<Pixels>>,
    selection: Vec<Bounds<Pixels>>,
    /// Underlines of IME composition text.
    marked: Vec<Bounds<Pixels>>,
    /// Wavy underlines of misspelled words: where each starts, and its width.
    misspelled: Vec<(gpui::Point<Pixels>, Pixels)>,
    misspelling_thickness: Pixels,
    cursor: Option<Bounds<Pixels>>,
    scrollbar: Option<ScrollbarLayout>,
    hscrollbar: Option<HScrollbarLayout>,
    /// How far the shimmer over the checked task boxes has got, from 0 to 1, while it runs.
    shimmer: Option<f32>,
    /// Fold chevrons and the marks after folded headings.
    folds: Vec<FoldMark>,
    colors: FrameColors,
}

enum FoldMark {
    /// Pointing right if folded, down if not.
    Chevron {
        center: gpui::Point<Pixels>,
        size: Pixels,
        folded: bool,
    },
    /// An ellipsis in a rounded box after a folded heading: there is more.
    Ellipsis(Bounds<Pixels>),
}

struct FrameColors {
    code_block: Hsla,
    found: Hsla,
    selection: Hsla,
    caret: Hsla,
    composition: Hsla,
    misspelling: Hsla,
    scrollbar: Hsla,
    shimmer: Hsla,
    fold: Hsla,
    fold_mark: Hsla,
}

pub(super) struct PrepaintState {
    started: Instant,
    frame: Frame,
    hitbox: Hitbox,
    scrollbar_hitbox: Option<Hitbox>,
    hscrollbar_hitbox: Option<Hitbox>,
    /// Over the fold chevrons and marks, which take clicks.
    fold_hitboxes: Vec<Hitbox>,
}

impl EditorView {
    /// Scrolls as requested, shapes the visible lines and computes everything paint needs.
    fn layout_frame(
        &mut self,
        bounds: Bounds<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Frame {
        self.bounds = Some(bounds);
        let font_size = self.font_size();
        let (column_left, width) = text_column(bounds, font_size);
        let soft_wrap = self.soft_wrap;
        self.layouts
            .set_style(base_style(cx, font_size, width, soft_wrap, &self.families));
        let vp = self.viewport();
        let margin = self.layouts.style().line_height * AUTOSCROLL_MARGIN_ROWS;
        let mut scroll_x = self.scroll_x;
        let selection = self.editor.selection();
        let marked = self.editor.marked_range();
        let autoscroll = self.autoscroll.take();
        // Out of `self` while the lines borrow it; put back below.
        let find = self.find.take();
        let found = find.as_ref().map_or(&[][..], |find| &find.matches[..]);
        let misspelled: Vec<Range<ByteOffset>> = self
            .visible_misspellings()
            .map(|found| found.range.clone())
            .collect();

        let shimmer = self.shimmer_progress();
        let hovered_heading = self.hovered_heading;
        let mut fold_targets = Vec::new();
        let anchor_height = self.prepare_images(window);
        let (mut lines, scroll) = self.lines(window);
        let buffer = lines.buffer;
        // A line at the top that grew as its images loaded grows upwards, out of view (ADR 0198).
        if let Some(old) = anchor_height
            && scroll.offset > px(0.)
        {
            let line = scroll.line;
            scroll.offset += lines.height(line) - old;
        }
        *scroll = match autoscroll {
            Some(autoscroll) => {
                let head = buffer.offset_to_point(selection.head);
                let layout = lines.layout(head.line);
                let row_top = layout.row_top(layout.row_of(head.column));
                let rows = row_top..row_top + layout.line_height();
                let x = layout.x_for(head.column);
                let clicked_in_view =
                    autoscroll == Autoscroll::Click && scroll_x <= x && x <= scroll_x + width;
                if !soft_wrap && !clicked_in_view {
                    let margin = (font_size * AUTOSCROLL_MARGIN_EMS).min(width / 3.);
                    scroll_x = revealing_x(scroll_x, x, width, margin);
                }
                match autoscroll {
                    Autoscroll::Cursor => {
                        scroll.revealing(head.line, rows, margin, &mut lines, &vp)
                    }
                    Autoscroll::Center => {
                        scroll.centering(head.line, rows, margin, &mut lines, &vp)
                    }
                    Autoscroll::Keep(top) => ScrollAnchor {
                        line: head.line,
                        offset: rows.start - top,
                    }
                    .clamped(&mut lines, &vp)
                    .revealing(head.line, rows, margin, &mut lines, &vp),
                    Autoscroll::Click => scroll.clamped(&mut lines, &vp),
                }
            }
            None => scroll.clamped(&mut lines, &vp),
        };
        let anchor = *scroll;
        let left = column_left - scroll_x;
        let mut cursor_row_top = None;
        // Only the matches on visible lines are looked at (PLAN §29, rule 5).
        let top_line_start = buffer.line_start(anchor.line);
        let mut next_found = found.partition_point(|m| m.end <= top_line_start);
        let mut next_misspelled = misspelled.partition_point(|m| m.end <= top_line_start);
        // Below the baseline, clear of the descenders, at any zoom.
        let misspelling_thickness = (font_size / 15.).max(px(1.));

        let newline_width = lines.cache.style().font_size / 3.;
        let mut frame = Frame {
            lines: Vec::new(),
            code_blocks: Vec::new(),
            found: Vec::new(),
            selection: Vec::new(),
            marked: Vec::new(),
            misspelled: Vec::new(),
            misspelling_thickness,
            cursor: None,
            scrollbar: None,
            hscrollbar: None,
            shimmer,
            folds: Vec::new(),
            colors: FrameColors {
                code_block: cx.theme().surface,
                // A lighter shade of the selection: the selected match stands out among them.
                found: cx.theme().selection.opacity(0.5),
                selection: cx.theme().selection,
                caret: cx.theme().accent,
                composition: cx.theme().foreground,
                misspelling: cx.theme().misspelling,
                scrollbar: cx.theme().muted.opacity(0.45),
                shimmer: cx.theme().accent,
                fold: cx.theme().muted,
                fold_mark: cx.theme().muted.opacity(0.18),
            },
        };
        let mut y = -anchor.offset;
        let mut line = anchor.line;
        let mut painted_height = px(0.);
        while line < buffer.line_count() && y < vp.height {
            let layout = lines.layout(line);
            let origin = point(left, bounds.top() + y);
            let line_range = buffer.line_start(line)..buffer.line_end(line);
            let rect = |row: usize, x0: Pixels, x1: Pixels, top: Pixels, height: Pixels| {
                let row_top = origin.y + layout.row_top(row);
                Bounds::new(point(left + x0, row_top + top), size(x1 - x0, height))
            };
            while let Some(m) = found.get(next_found).filter(|m| m.start <= line_range.end) {
                // The selected match is painted as the selection.
                if *m != selection.range()
                    && let Some(columns) = columns_in(m, &line_range)
                {
                    for (row, x0, x1) in layout.spans(columns, false, px(0.)) {
                        frame
                            .found
                            .push(rect(row, x0, x1, px(0.), layout.line_height()));
                    }
                }
                if m.end > line_range.end {
                    break; // It goes on on the next line.
                }
                next_found += 1;
            }
            if let Some(columns) = columns_in(&selection.range(), &line_range) {
                let newline = selection.end() > line_range.end;
                for (row, x0, x1) in layout.spans(columns, newline, newline_width) {
                    frame
                        .selection
                        .push(rect(row, x0, x1, px(0.), layout.line_height()));
                }
            }
            if let Some(columns) = marked.as_ref().and_then(|m| columns_in(m, &line_range)) {
                for (row, x0, x1) in layout.spans(columns, false, px(0.)) {
                    frame
                        .marked
                        .push(rect(row, x0, x1, layout.baseline() + px(2.), px(1.)));
                }
            }
            while let Some(m) = misspelled
                .get(next_misspelled)
                .filter(|m| m.start <= line_range.end)
            {
                if let Some(columns) = columns_in(m, &line_range) {
                    for (row, x0, x1) in layout.spans(columns, false, px(0.)) {
                        let top = origin.y + layout.row_top(row) + layout.baseline();
                        frame
                            .misspelled
                            .push((point(left + x0, top + misspelling_thickness), x1 - x0));
                    }
                }
                if m.end > line_range.end {
                    break;
                }
                next_misspelled += 1;
            }
            if line_range.contains(&selection.head) || line_range.end == selection.head {
                let column = selection.head.0 - line_range.start.0;
                let row = layout.row_of(column);
                let x = layout.x_for(column) - CARET_WIDTH / 2.;
                let (text_top, text_height) = layout.text_extent();
                frame.cursor = Some(rect(row, x, x + CARET_WIDTH, text_top, text_height));
                let row_top = y + layout.row_top(row);
                if row_top + layout.line_height() > px(0.) && row_top < vp.height {
                    cursor_row_top = Some(row_top);
                }
            }
            let height = layout.height();
            if layout.code_block() {
                // To the right edge of the column, however far the text is scrolled.
                let block = Bounds::new(origin, size(width + scroll_x, height));
                match frame.code_blocks.last_mut() {
                    Some(last) if last.bottom() == block.top() => last.size.height += height,
                    _ => frame.code_blocks.push(block),
                }
            }
            let folded = lines.folds.is_folded(line);
            if folded || hovered_heading == Some(line) {
                let len = line_range.end.0 - line_range.start.0;
                let marks = fold_marks(&layout, origin, len, folded, font_size);
                for (mark, target) in marks {
                    fold_targets.push((target, line));
                    frame.folds.push(mark);
                }
            }
            frame.lines.push((layout, origin));
            painted_height += height;
            y += height;
            let next = lines.next_line(line);
            if next > line + 1 && next < buffer.line_count() {
                // Past a folded section, whose matches and misspellings are not drawn.
                let start = buffer.line_start(next);
                next_found = next_found.max(found.partition_point(|m| m.end < start));
                next_misspelled =
                    next_misspelled.max(misspelled.partition_point(|m| m.end < start));
            }
            line = next;
        }
        let visible_lines = anchor.line..line;
        let fits =
            anchor == ScrollAnchor::top(&vp) && line == buffer.line_count() && y <= vp.height;

        let mut ahead = line;
        for _ in 0..OVERSCAN_LINES {
            if ahead >= buffer.line_count() {
                break;
            }
            lines.layout(ahead);
            ahead = lines.next_line(ahead);
        }
        let mut behind = anchor.line;
        for _ in 0..OVERSCAN_LINES {
            let Some(above) = lines.prev_line(behind) else {
                break;
            };
            lines.layout(above);
            behind = above;
        }

        if !fits {
            let visible = frame.lines.len().max(1) as f32;
            let average_height = (painted_height / visible).max(px(1.));
            let viewport_lines = vp.height / average_height;
            // Positions count the lines shown: a folded section takes no room on the track.
            let shown = |line: usize| line - lines.folds.hidden_before(line);
            let position = shown(anchor.line) as f32
                + (anchor.offset / lines.height(anchor.line).max(px(1.))).max(0.);
            // The last line can scroll up to the middle of the viewport (see `ScrollAnchor::clamped`).
            let max_position = (shown(buffer.line_count()) as f32 - viewport_lines / 2.).max(1.);
            frame.scrollbar = Some(scrollbar_layout(
                bounds,
                position,
                max_position,
                viewport_lines,
            ));
        }
        if !soft_wrap {
            let widest = frame
                .lines
                .iter()
                .map(|(layout, _)| layout.end_x())
                .fold(px(0.), Pixels::max);
            let max_scroll = (widest - width).max(scroll_x);
            if max_scroll > px(0.) {
                frame.hscrollbar = Some(hscrollbar_layout(bounds, scroll_x, max_scroll, width));
            }
        }
        self.find = find;
        #[cfg(feature = "test-support")]
        {
            self.match_highlights = frame.found.clone();
            self.painted_images = frame
                .lines
                .iter()
                .flat_map(|(layout, origin)| {
                    layout
                        .images()
                        .map(|(bounds, path)| (bounds + *origin, path.to_path_buf()))
                })
                .collect();
        }
        self.visible_lines = visible_lines;
        self.fold_targets = fold_targets;
        self.spell_check_visible(cx);
        self.scroll_x = scroll_x;
        self.cursor_row_top = cursor_row_top;
        self.scrollbar = frame.scrollbar;
        self.hscrollbar = frame.hscrollbar;
        self.layouts.trim_around(anchor.line);
        self.load_requested_images(cx);
        frame
    }

    /// Before a frame is laid out: follows the display's scale, which bitmaps are sized by, and
    /// starts a frame of the image store. After images loaded, returns the height the line at the
    /// top of the viewport had before.
    fn prepare_images(&mut self, window: &Window) -> Option<Pixels> {
        let scale_factor = window.scale_factor();
        if scale_factor != self.scale_factor {
            self.scale_factor = scale_factor;
            self.styled_for = None;
        }
        self.images.next_frame();
        if !std::mem::take(&mut self.images_loaded) {
            return None;
        }
        self.sync_folds();
        self.layouts.cached_height(self.scroll.line)
    }
}

/// The fold chevron of a section heading laid out as `layout` at `origin`, `len` bytes long, and
/// after a folded one the mark that it hides more, each with the bounds that take its clicks. The
/// chevron sits in the room left of the text, before any markers shown there, and is left out if
/// they leave it no room (a deep heading with the cursor on it).
fn fold_marks(
    layout: &LineLayout,
    origin: gpui::Point<Pixels>,
    len: usize,
    folded: bool,
    font_size: Pixels,
) -> Vec<(FoldMark, Bounds<Pixels>)> {
    let mut marks = Vec::with_capacity(2);
    let (text_top, text_height) = layout.text_extent();
    let row_middle = |row: usize| origin.y + layout.row_top(row) + text_top + text_height / 2.;
    let side = font_size * CHEVRON_EMS;
    let x = layout.x_for(0).min(px(0.)) - font_size * CHEVRON_OFFSET_EMS;
    let room = font_size * super::LEFT_PADDING_EMS;
    if x - side / 2. >= -room + px(2.) {
        let center = point(origin.x + x, row_middle(0));
        // From the left edge of the text column to the text, a line high.
        let target = Bounds::from_corners(
            point(origin.x - room, origin.y + layout.row_top(0)),
            point(
                center.x + side,
                origin.y + layout.row_top(0) + layout.line_height(),
            ),
        );
        let mark = FoldMark::Chevron {
            center,
            size: side,
            folded,
        };
        marks.push((mark, target));
    }
    if folded {
        let (width, height) = (font_size * FOLD_MARK_EMS.0, font_size * FOLD_MARK_EMS.1);
        let left = origin.x + layout.x_for(len) + font_size * FOLD_MARK_GAP_EMS;
        let top = row_middle(layout.row_of(len)) - height / 2.;
        let bounds = Bounds::new(point(left, top), size(width, height));
        marks.push((FoldMark::Ellipsis(bounds), bounds.dilate(px(3.))));
    }
    marks
}

fn paint_fold_marks(frame: &Frame, window: &mut Window) {
    let color = frame.colors.fold;
    for mark in &frame.folds {
        match *mark {
            FoldMark::Chevron {
                center,
                size,
                folded,
            } => {
                let at = |x: f32, y: f32| center + point(size * x, size * y);
                let mut path = PathBuilder::stroke((size / 6.).max(px(1.25)));
                let points = if folded {
                    [at(-0.25, -0.5), at(0.25, 0.), at(-0.25, 0.5)]
                } else {
                    [at(-0.5, -0.25), at(0., 0.25), at(0.5, -0.25)]
                };
                path.move_to(points[0]);
                path.line_to(points[1]);
                path.line_to(points[2]);
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            }
            FoldMark::Ellipsis(bounds) => {
                let height = bounds.size.height;
                window.paint_quad(fill(bounds, frame.colors.fold_mark).corner_radii(height * 0.3));
                let dot = height * 0.16;
                let middle = bounds.center();
                for step in [-1., 0., 1.] {
                    let center = middle + point(dot * 2.2 * step, px(0.));
                    let bounds = Bounds::new(center - point(dot / 2., dot / 2.), size(dot, dot));
                    window.paint_quad(fill(bounds, color).corner_radii(dot / 2.));
                }
            }
        }
    }
}

/// The horizontal scroll offset that shows `x` (from the text column's left edge) at least
/// `margin` inside the column, scrolling as little as possible.
fn revealing_x(scroll_x: Pixels, x: Pixels, width: Pixels, margin: Pixels) -> Pixels {
    if x - margin < scroll_x {
        (x - margin).max(px(0.))
    } else if x + margin > scroll_x + width {
        x + margin - width
    } else {
        scroll_x
    }
}

/// How much later the shimmer reaches the bottom of the editor than its top, as a share of its
/// run: it washes down the list rather than flashing every box at once.
const SHIMMER_SPREAD: f32 = 0.6;

/// The shimmer when the last open task is ticked, `progress` (0 to 1) of the way through: each
/// checked box glints white and sends out a fading ring of the accent colour, the higher boxes
/// first.
fn paint_shimmer(frame: &Frame, progress: f32, bounds: Bounds<Pixels>, window: &mut Window) {
    for (layout, origin) in &frame.lines {
        for task_box in layout.checked_task_boxes() {
            let task_box = task_box + *origin;
            let down = ((task_box.top() - bounds.top()) / bounds.size.height).clamp(0., 1.);
            let local = progress * (1. + SHIMMER_SPREAD) - down * SHIMMER_SPREAD;
            if !(0. ..1.).contains(&local) {
                continue;
            }
            let side = task_box.size.width;
            let ring = task_box.dilate(side * 0.45 * local);
            window.paint_quad(quad(
                ring,
                ring.size.width * 0.3,
                transparent_black(),
                px(1.5),
                frame.colors.shimmer.opacity(0.5 * (1. - local)),
                Default::default(),
            ));
            let glint = (local * std::f32::consts::PI).sin();
            window.paint_quad(
                fill(task_box, gpui::white().opacity(0.55 * glint)).corner_radii(side * 0.22),
            );
        }
    }
}

fn scrollbar_layout(
    bounds: Bounds<Pixels>,
    position: f32,
    max_position: f32,
    viewport_lines: f32,
) -> ScrollbarLayout {
    let track = Bounds::new(
        point(bounds.right() - SCROLLBAR_TRACK_WIDTH, bounds.top()),
        size(SCROLLBAR_TRACK_WIDTH, bounds.size.height),
    );
    let content_lines = max_position + viewport_lines;
    let thumb_height = (track.size.height * (viewport_lines / content_lines).min(1.))
        .max(SCROLLBAR_MIN_THUMB)
        .min(track.size.height);
    let travel = track.size.height - thumb_height;
    let thumb_top = track.top() + travel * (position / max_position).clamp(0., 1.);
    let inset = (SCROLLBAR_TRACK_WIDTH - SCROLLBAR_THUMB_WIDTH) / 2.;
    ScrollbarLayout {
        track,
        thumb: Bounds::new(
            point(track.left() + inset, thumb_top),
            size(SCROLLBAR_THUMB_WIDTH, thumb_height),
        ),
        max_position,
    }
}

fn hscrollbar_layout(
    bounds: Bounds<Pixels>,
    scroll_x: Pixels,
    max_scroll: Pixels,
    width: Pixels,
) -> HScrollbarLayout {
    // Ends where the vertical scrollbar's track starts.
    let track = Bounds::new(
        point(bounds.left(), bounds.bottom() - HSCROLLBAR_TRACK_HEIGHT),
        size(
            bounds.size.width - SCROLLBAR_TRACK_WIDTH,
            HSCROLLBAR_TRACK_HEIGHT,
        ),
    );
    let content = max_scroll + width;
    let thumb_width = (track.size.width * (width / content).min(1.))
        .max(SCROLLBAR_MIN_THUMB)
        .min(track.size.width);
    let travel = track.size.width - thumb_width;
    let thumb_left = track.left() + travel * (scroll_x / max_scroll).clamp(0., 1.);
    let inset = (HSCROLLBAR_TRACK_HEIGHT - SCROLLBAR_THUMB_WIDTH) / 2.;
    HScrollbarLayout {
        track,
        thumb: Bounds::new(
            point(thumb_left, track.top() + inset),
            size(thumb_width, SCROLLBAR_THUMB_WIDTH),
        ),
        max_scroll,
    }
}

/// The columns of `range` within the line spanning `line`, if they touch it.
fn columns_in(range: &Range<ByteOffset>, line: &Range<ByteOffset>) -> Option<Range<usize>> {
    if range.end < line.start || range.start > line.end {
        return None;
    }
    let start = range.start.max(line.start).0 - line.start.0;
    let end = range.end.min(line.end).0 - line.start.0;
    Some(start..end)
}

impl Element for EditorElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> PrepaintState {
        let started = Instant::now();
        let frame = self.view.update(cx, |view, cx| {
            let frame = view.layout_frame(bounds, window, cx);
            // The text a screen reader reads, only while one is connected (ADR 0196).
            if window.is_a11y_active() {
                view.update_accessible_text(window);
            }
            frame
        });
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let scrollbar_hitbox = frame.scrollbar.map(|scrollbar| {
            window.insert_hitbox(scrollbar.track, HitboxBehavior::BlockMouseExceptScroll)
        });
        let hscrollbar_hitbox = frame.hscrollbar.map(|scrollbar| {
            window.insert_hitbox(scrollbar.track, HitboxBehavior::BlockMouseExceptScroll)
        });
        let fold_hitboxes = self
            .view
            .read(cx)
            .fold_targets
            .iter()
            .map(|(bounds, _)| window.insert_hitbox(*bounds, HitboxBehavior::Normal))
            .collect();
        PrepaintState {
            started,
            frame,
            hitbox,
            scrollbar_hitbox,
            hscrollbar_hitbox,
            fold_hitboxes,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        state: &mut PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.view.read(cx).focus_handle.clone();
        let focused = focus_handle.is_focused(window) && window.is_window_active();
        let show_caret = self.view.update(cx, |view, cx| {
            view.set_blinking(focused, cx);
            view.caret_visible()
        });
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.view.clone()),
            cx,
        );
        // Ctrl+click opens links (PLAN §47); the pointer shows which text is one.
        let over_link = window.modifiers().secondary(cx)
            && state.hitbox.is_hovered(window)
            && self.view.update(cx, |view, _| {
                view.link_at(window.mouse_position(), window).is_some()
            });
        let cursor = if over_link {
            CursorStyle::PointingHand
        } else {
            CursorStyle::IBeam
        };
        window.set_cursor_style(cursor, &state.hitbox);
        if let Some(scrollbar) = &state.scrollbar_hitbox {
            window.set_cursor_style(CursorStyle::Arrow, scrollbar);
        }
        if let Some(scrollbar) = &state.hscrollbar_hitbox {
            window.set_cursor_style(CursorStyle::Arrow, scrollbar);
        }
        for fold in &state.fold_hitboxes {
            window.set_cursor_style(CursorStyle::PointingHand, fold);
        }
        self.register_mouse_listeners(state, window);

        let frame = &state.frame;
        // Unwrapped lines stop at the scrollbar's track instead of running under its thumb.
        let text = ContentMask {
            bounds: Bounds::from_corners(
                bounds.origin,
                point(
                    bounds.right() - SCROLLBAR_TRACK_WIDTH,
                    bounds.bottom()
                        - if frame.hscrollbar.is_some() {
                            HSCROLLBAR_TRACK_HEIGHT
                        } else {
                            px(0.)
                        },
                ),
            ),
        };
        window.with_content_mask(Some(text), |window| {
            for block in &frame.code_blocks {
                window.paint_quad(
                    fill(*block, frame.colors.code_block).corner_radii(CODE_BLOCK_RADIUS),
                );
            }
            for (layout, origin) in &frame.lines {
                layout.paint_background(*origin, window);
            }
            for rect in &frame.found {
                window.paint_quad(fill(*rect, frame.colors.found));
            }
            for rect in &frame.selection {
                window.paint_quad(fill(*rect, frame.colors.selection));
            }
            for (layout, origin) in &frame.lines {
                layout.paint(*origin, window);
            }
            let misspelling = UnderlineStyle {
                thickness: frame.misspelling_thickness,
                color: Some(frame.colors.misspelling),
                wavy: true,
            };
            for (origin, width) in &frame.misspelled {
                window.paint_underline(*origin, *width, &misspelling);
            }
            for underline in &frame.marked {
                window.paint_quad(fill(*underline, frame.colors.composition));
            }
            paint_fold_marks(frame, window);
            if let Some(progress) = frame.shimmer {
                paint_shimmer(frame, progress, bounds, window);
                window.request_animation_frame();
            }
            if let Some(cursor) = frame.cursor.filter(|_| show_caret) {
                window.paint_quad(fill(cursor, frame.colors.caret));
            }
        });
        if let Some(scrollbar) = &frame.scrollbar {
            window.paint_quad(
                fill(scrollbar.thumb, frame.colors.scrollbar)
                    .corner_radii(SCROLLBAR_THUMB_WIDTH / 2.),
            );
        }

        if let Some(scrollbar) = &frame.hscrollbar {
            window.paint_quad(
                fill(scrollbar.thumb, frame.colors.scrollbar)
                    .corner_radii(SCROLLBAR_THUMB_WIDTH / 2.),
            );
        }

        // Typing latency budget (PLAN §37): `latency` runs from the input event to here, including
        // the wait for the frame; `frame` is the editor's own layout and paint time.
        let frame_time = state.started.elapsed();
        self.view.update(cx, |view, _| {
            if let Some(input_at) = view.input_at.take() {
                tracing::trace!(latency = ?input_at.elapsed(), frame = ?frame_time, "input painted");
            }
        });
    }
}

impl EditorElement {
    fn register_mouse_listeners(&self, state: &PrepaintState, window: &mut Window) {
        let view = self.view.clone();
        let hitbox = state.hitbox.clone();
        let scrollbar = state.scrollbar_hitbox.clone();
        let hscrollbar = state.hscrollbar_hitbox.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            // A right-click in the text opens the context menu (ADR 0175).
            if event.button == MouseButton::Right {
                let over_scrollbar = [&scrollbar, &hscrollbar]
                    .into_iter()
                    .flatten()
                    .any(|hitbox| hitbox.is_hovered(window));
                if hitbox.is_hovered(window) && !over_scrollbar {
                    view.update(cx, |view, cx| {
                        view.context_menu_mouse_down(event.position, window, cx)
                    });
                    // Or the click would take focus from the menu.
                    window.prevent_default();
                    cx.stop_propagation();
                }
                return;
            }
            if event.button != MouseButton::Left {
                return;
            }
            if hscrollbar
                .as_ref()
                .is_some_and(|hitbox| hitbox.is_hovered(window))
            {
                view.update(cx, |view, cx| {
                    view.hscrollbar_mouse_down(event.position, cx)
                });
                cx.stop_propagation();
            } else if scrollbar
                .as_ref()
                .is_some_and(|hitbox| hitbox.is_hovered(window))
            {
                view.update(cx, |view, cx| {
                    view.scrollbar_mouse_down(event.position, window, cx)
                });
                cx.stop_propagation();
            } else if hitbox.is_hovered(window) {
                view.update(cx, |view, cx| view.mouse_down(event, window, cx));
                cx.stop_propagation();
            }
        });

        let view = self.view.clone();
        let hitbox = state.hitbox.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            if view.read(cx).drag.is_some() {
                view.update(cx, |view, cx| view.mouse_move(event, window, cx));
                return;
            }
            let hovered = hitbox.is_hovered(window);
            view.update(cx, |view, cx| {
                view.hover(hovered.then_some(event.position), window, cx);
                if event.modifiers.secondary(cx) && hovered {
                    // The pointer may have moved onto or off a link.
                    cx.notify();
                }
            });
        });

        let view = self.view.clone();
        let hitbox = state.hitbox.clone();
        window.on_modifiers_changed(move |_: &ModifiersChangedEvent, window, cx| {
            if hitbox.is_hovered(window) {
                view.update(cx, |_, cx| cx.notify());
            }
        });

        let view = self.view.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                view.update(cx, |view, _| view.mouse_up());
            }
        });

        let view = self.view.clone();
        let hitbox = state.hitbox.clone();
        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && hitbox.should_handle_scroll(window) {
                view.update(cx, |view, cx| view.scroll_wheel(event, window, cx));
                cx.stop_propagation();
            }
        });
    }
}
