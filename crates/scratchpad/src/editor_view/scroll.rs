//! The scroll position as an anchor line plus a pixel offset (ADR 0030).
//!
//! Nothing here needs the height of the whole document: every operation walks line heights from the
//! anchor and stops after about a viewport's worth, so scrolling a 100k-line document only shapes the
//! lines it passes.

use std::ops::Range;

use gpui::{Pixels, px};
use scratchpad_editor::TextChange;

/// Heights of laid-out logical lines (all of their wrapped rows). Lines in folded sections are not shown
/// (ADR 0194): walks step from one shown line to the next, over any number of hidden ones at once.
pub(crate) trait LineHeights {
    fn line_count(&self) -> usize;
    fn height(&mut self, line: usize) -> Pixels;

    /// The first line after `line` that is shown, or [`line_count`](Self::line_count) after the last.
    fn next_line(&self, line: usize) -> usize {
        line + 1
    }

    /// The last line before `line` that is shown; line 0 always is.
    fn prev_line(&self, line: usize) -> Option<usize> {
        line.checked_sub(1)
    }

    /// The last line shown.
    fn last_line(&self) -> usize {
        self.prev_line(self.line_count()).unwrap_or(0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Viewport {
    pub height: Pixels,
    /// Space above the first line when scrolled to the top.
    pub top_padding: Pixels,
}

/// The viewport's top edge is `offset` below the top of logical line `line`. The offset is negative
/// only on line 0, down to `-top_padding`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ScrollAnchor {
    pub line: usize,
    pub offset: Pixels,
}

impl ScrollAnchor {
    pub fn top(viewport: &Viewport) -> Self {
        Self {
            line: 0,
            offset: -viewport.top_padding,
        }
    }

    pub fn scrolled_by(self, delta: Pixels, lines: &mut impl LineHeights, vp: &Viewport) -> Self {
        Self {
            offset: self.offset + delta,
            ..self
        }
        .clamped(lines, vp)
    }

    /// Keeps the position within the document: no higher than the top padding, and no lower than
    /// the last line's bottom at the middle of the viewport (so the end of a note can be written in
    /// the middle of the screen). A document that fits in the viewport does not scroll at all.
    pub fn clamped(self, lines: &mut impl LineHeights, vp: &Viewport) -> Self {
        let anchor = self.normalized(lines, vp);
        // Content between the viewport's top and the document end, measured up to a viewport.
        let mut below = -anchor.offset;
        let mut line = anchor.line;
        while line < lines.line_count() && below < vp.height {
            below += lines.height(line);
            line = lines.next_line(line);
        }
        if below >= vp.height {
            return anchor;
        }
        let mut total = below + anchor.offset + vp.top_padding;
        let mut line = anchor.line;
        while let Some(above) = lines.prev_line(line).filter(|_| total <= vp.height) {
            line = above;
            total += lines.height(line);
        }
        if total <= vp.height {
            return Self::top(vp);
        }
        let min_below = vp.height / 2.;
        if below >= min_below {
            return anchor;
        }
        Self {
            offset: anchor.offset - (min_below - below),
            ..anchor
        }
        .normalized(lines, vp)
    }

    /// Scrolls the least amount that shows `rows` (a y range within `line`) at least `margin` away
    /// from the viewport edges.
    pub fn revealing(
        self,
        line: usize,
        rows: Range<Pixels>,
        margin: Pixels,
        lines: &mut impl LineHeights,
        vp: &Viewport,
    ) -> Self {
        let anchor = self.normalized(lines, vp);
        let height = rows.end - rows.start;
        let margin = margin.min(((vp.height - height) / 2.).max(px(0.)));
        let top = anchor
            .line_top(line, lines, vp.height)
            .map(|top| top + rows.start);
        let target = match top {
            Some(top) if top >= margin && top + height <= vp.height - margin => return anchor,
            // Below the viewport, or too far below to measure: put it at the bottom.
            Some(top) if top >= margin => rows.end + margin - vp.height,
            None if line > anchor.line => rows.end + margin - vp.height,
            // Above the viewport.
            _ => rows.start - margin,
        };
        Self {
            line,
            offset: target,
        }
        .normalized(lines, vp)
        .clamped(lines, vp)
    }

    /// Like [`revealing`](Self::revealing), but a jump rather than a step: rows outside the margins
    /// are put in the middle of the viewport, so the text around them is in view too.
    pub fn centering(
        self,
        line: usize,
        rows: Range<Pixels>,
        margin: Pixels,
        lines: &mut impl LineHeights,
        vp: &Viewport,
    ) -> Self {
        let anchor = self.normalized(lines, vp);
        let height = rows.end - rows.start;
        let margin = margin.min(((vp.height - height) / 2.).max(px(0.)));
        let shown = anchor
            .line_top(line, lines, vp.height)
            .map(|top| top + rows.start)
            .is_some_and(|top| top >= margin && top + height <= vp.height - margin);
        if shown {
            return anchor;
        }
        Self {
            line,
            offset: rows.start + height / 2. - vp.height / 2.,
        }
        .normalized(lines, vp)
        .clamped(lines, vp)
    }

    /// The y of `line`'s top relative to the viewport's top, if it is the anchor line or starts at
    /// most `limit` below the viewport's top.
    pub fn line_top(
        self,
        line: usize,
        lines: &mut impl LineHeights,
        limit: Pixels,
    ) -> Option<Pixels> {
        if line < self.line {
            return None;
        }
        let mut top = -self.offset;
        let mut above = self.line;
        while above < line {
            top += lines.height(above);
            if top > limit {
                return None;
            }
            above = lines.next_line(above);
        }
        Some(top)
    }

    /// The line at `y` (relative to the viewport's top) and `y` relative to that line's top. Points
    /// above the first or below the last line map to those lines.
    pub fn line_at(self, y: Pixels, lines: &mut impl LineHeights) -> (usize, Pixels) {
        let mut line = self.line;
        let mut top = -self.offset;
        while let Some(above) = lines.prev_line(line).filter(|_| y < top) {
            line = above;
            top -= lines.height(line);
        }
        loop {
            let next = lines.next_line(line);
            let height = lines.height(line);
            if next >= lines.line_count() || y < top + height {
                break;
            }
            top += height;
            line = next;
        }
        (line, y - top)
    }

    /// Keeps the same text at the top of the viewport when lines are inserted or removed above it.
    pub fn apply_change(&mut self, change: &TextChange) {
        let first = change.start_point.line;
        let old_last = change.old_end_point.line;
        let new_last = change.new_end_point.line;
        if self.line > old_last {
            self.line = self.line - old_last + new_last;
        } else if self.line > new_last {
            // The anchor line was deleted: continue from the last line that replaced it.
            self.line = new_last.max(first);
            self.offset = px(0.);
        }
    }

    /// Moves the anchor to the line the offset points into.
    fn normalized(self, lines: &mut impl LineHeights, vp: &Viewport) -> Self {
        let last = lines.last_line();
        let mut anchor = Self {
            line: self.line.min(last),
            ..self
        };
        // In a section folded since: the top of its heading instead.
        if let Some(shown) = lines
            .prev_line(anchor.line + 1)
            .filter(|&shown| shown != anchor.line)
        {
            anchor = Self {
                line: shown,
                offset: px(0.),
            };
        }
        while let Some(above) = lines
            .prev_line(anchor.line)
            .filter(|_| anchor.offset < px(0.))
        {
            anchor.line = above;
            anchor.offset += lines.height(anchor.line);
        }
        if anchor.line == 0 {
            anchor.offset = anchor.offset.max(-vp.top_padding);
        }
        while anchor.line < last {
            let height = lines.height(anchor.line);
            if anchor.offset < height {
                break;
            }
            anchor.offset -= height;
            anchor.line = lines.next_line(anchor.line);
        }
        anchor
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use scratchpad_editor::{ByteOffset, Point};

    /// Lines of the given heights; counts how many heights were asked for.
    struct Heights(Vec<f32>, usize);

    impl LineHeights for Heights {
        fn line_count(&self) -> usize {
            self.0.len()
        }

        fn height(&mut self, line: usize) -> Pixels {
            self.1 += 1;
            px(self.0[line])
        }
    }

    fn uniform(count: usize) -> Heights {
        Heights(vec![20.; count], 0)
    }

    const VP: Viewport = Viewport {
        height: px(100.),
        top_padding: px(10.),
    };

    fn at(line: usize, offset: f32) -> ScrollAnchor {
        ScrollAnchor {
            line,
            offset: px(offset),
        }
    }

    #[test]
    fn scrolling_moves_the_anchor_across_lines_of_different_heights() {
        let mut lines = Heights(vec![20., 60., 20., 20., 20., 20., 20., 20., 20., 20.], 0);
        let top = ScrollAnchor::top(&VP);
        assert_eq!(top.scrolled_by(px(15.), &mut lines, &VP), at(0, 5.));
        assert_eq!(top.scrolled_by(px(40.), &mut lines, &VP), at(1, 10.));
        assert_eq!(at(1, 10.).scrolled_by(px(65.), &mut lines, &VP), at(2, 15.));
        assert_eq!(at(1, 10.).scrolled_by(px(75.), &mut lines, &VP), at(3, 5.));
        assert_eq!(at(2, 5.).scrolled_by(px(-30.), &mut lines, &VP), at(1, 35.));
        assert_eq!(at(2, 5.).scrolled_by(px(-500.), &mut lines, &VP), top);
    }

    #[test]
    fn the_last_line_can_scroll_up_to_the_middle_of_the_viewport() {
        let mut lines = uniform(10); // 200 px of text
        // The last line's bottom at y = 50: 150 px of the document above the viewport.
        let max = ScrollAnchor::top(&VP).scrolled_by(px(10_000.), &mut lines, &VP);
        assert_eq!(max, at(7, 10.));
        assert_eq!(max.scrolled_by(px(1.), &mut lines, &VP), max);
        assert_eq!(max.scrolled_by(px(-1.), &mut lines, &VP), at(7, 9.));
    }

    #[test]
    fn a_document_that_fits_does_not_scroll() {
        let mut lines = uniform(4); // 10 px padding + 80 px of text in a 100 px viewport
        let top = ScrollAnchor::top(&VP);
        assert_eq!(top.scrolled_by(px(30.), &mut lines, &VP), top);
        let mut lines = uniform(5);
        assert_ne!(top.scrolled_by(px(30.), &mut lines, &VP), top);
    }

    #[test]
    fn scrolling_far_into_a_long_document_only_measures_lines_near_the_viewport() {
        let mut lines = uniform(100_000);
        let anchor = at(50_000, 0.).scrolled_by(px(35.), &mut lines, &VP);
        assert_eq!(anchor, at(50_001, 15.));
        assert!(lines.1 < 20, "measured {} lines", lines.1);
    }

    /// [`Heights`] with one range of lines folded away.
    struct Folded(Heights, Range<usize>);

    impl LineHeights for Folded {
        fn line_count(&self) -> usize {
            self.0.line_count()
        }

        fn height(&mut self, line: usize) -> Pixels {
            assert!(!self.1.contains(&line), "measured hidden line {line}");
            self.0.height(line)
        }

        fn next_line(&self, line: usize) -> usize {
            if self.1.contains(&(line + 1)) {
                self.1.end
            } else {
                line + 1
            }
        }

        fn prev_line(&self, line: usize) -> Option<usize> {
            let before = line.checked_sub(1)?;
            Some(if self.1.contains(&before) {
                self.1.start - 1
            } else {
                before
            })
        }
    }

    #[test]
    fn folded_lines_take_no_room_and_are_stepped_over_at_once() {
        // Lines 2 to 199,997 of 200,010 folded under line 1.
        let mut lines = Folded(uniform(200_010), 2..199_998);
        let anchor = at(0, 0.).scrolled_by(px(50.), &mut lines, &VP);
        assert_eq!(anchor, at(199_998, 10.));
        assert_eq!(at(0, 0.).line_at(px(45.), &mut lines), (199_998, px(5.)));
        assert_eq!(
            anchor.line_top(199_999, &mut lines, VP.height),
            Some(px(10.))
        );
        // Scrolling back up past the fold, and an anchor inside it, which a fold since hides.
        assert_eq!(anchor.scrolled_by(px(-40.), &mut lines, &VP), at(0, 10.));
        assert_eq!(at(5_000, 7.).clamped(&mut lines, &VP), at(1, 0.));
        assert!(lines.0.1 < 40, "measured {} lines", lines.0.1);
    }

    #[test]
    fn revealing_scrolls_only_when_the_rows_are_outside_the_margins() {
        let mut lines = uniform(100);
        let anchor = at(10, 0.);
        let margin = px(20.);
        let reveal = |line, rows: Range<f32>, lines: &mut Heights| {
            anchor.revealing(line, px(rows.start)..px(rows.end), margin, lines, &VP)
        };
        assert_eq!(reveal(12, 0.0..20.0, &mut lines), anchor, "already visible");
        // Line 14 is at y 80..100, inside the bottom margin: its bottom moves to y = 80.
        assert_eq!(reveal(14, 0.0..20.0, &mut lines), at(11, 0.));
        // Line 10 is at the very top: its top moves down to y = 20.
        assert_eq!(reveal(10, 0.0..20.0, &mut lines), at(9, 0.));
        // Far away in either direction, without measuring the lines in between.
        lines.1 = 0;
        assert_eq!(reveal(90, 0.0..20.0, &mut lines), at(87, 0.));
        assert_eq!(reveal(2, 10.0..30.0, &mut lines), at(1, 10.));
        assert!(lines.1 < 40, "measured {} lines", lines.1);
    }

    #[test]
    fn centering_puts_rows_outside_the_margins_in_the_middle() {
        let mut lines = uniform(100);
        let anchor = at(10, 0.);
        let margin = px(20.);
        let center =
            |line, lines: &mut Heights| anchor.centering(line, px(0.)..px(20.), margin, lines, &VP);
        assert_eq!(center(12, &mut lines), anchor, "already visible");
        // The row's middle (10 px into its line) goes to y = 50.
        assert_eq!(
            center(14, &mut lines),
            at(12, 0.),
            "inside the bottom margin"
        );
        assert_eq!(center(10, &mut lines), at(8, 0.), "inside the top margin");
        lines.1 = 0;
        assert_eq!(center(90, &mut lines), at(88, 0.), "far below");
        assert_eq!(center(3, &mut lines), at(1, 0.), "far above");
        assert!(lines.1 < 40, "measured {} lines", lines.1);
        assert_eq!(
            center(0, &mut lines),
            ScrollAnchor::top(&VP),
            "clamped at the top"
        );
    }

    #[test]
    fn hit_testing_finds_the_line_under_a_y() {
        let mut lines = Heights(vec![20., 60., 20.], 0);
        let anchor = at(1, 10.);
        assert_eq!(anchor.line_at(px(0.), &mut lines), (1, px(10.)));
        assert_eq!(anchor.line_at(px(55.), &mut lines), (2, px(5.)));
        assert_eq!(anchor.line_at(px(-15.), &mut lines), (0, px(15.)));
        assert_eq!(anchor.line_at(px(500.), &mut lines), (2, px(450.)));
    }

    fn change(start: usize, old_end: usize, new_end: usize) -> TextChange {
        let point = |line| Point::new(line, 0);
        TextChange {
            start: ByteOffset(0),
            old_end: ByteOffset(0),
            new_end: ByteOffset(0),
            start_point: point(start),
            old_end_point: point(old_end),
            new_end_point: point(new_end),
        }
    }

    #[test]
    fn edits_above_the_anchor_keep_the_same_text_on_screen() {
        let mut anchor = at(10, 5.);
        anchor.apply_change(&change(2, 2, 5));
        assert_eq!(anchor, at(13, 5.), "three lines inserted above");
        anchor.apply_change(&change(1, 4, 1));
        assert_eq!(anchor, at(10, 5.), "three lines deleted above");
        anchor.apply_change(&change(10, 10, 10));
        assert_eq!(anchor, at(10, 5.), "an edit inside the anchor line");
        anchor.apply_change(&change(8, 12, 8));
        assert_eq!(anchor, at(8, 0.), "the anchor line was deleted");
    }
}
