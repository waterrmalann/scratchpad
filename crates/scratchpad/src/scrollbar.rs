//! The geometry of vertical scrollbars, shared by the note and the sidebar's list. Each paints
//! its own and keeps its own drag.

use gpui::{Bounds, Pixels, point, px, size};

/// Width of the right-edge strip that takes scrollbar clicks.
pub const TRACK_WIDTH: Pixels = px(12.);
pub const THUMB_WIDTH: Pixels = px(6.);
pub const MIN_THUMB: Pixels = px(24.);

/// A scrollbar as last laid out, for hit testing and dragging. Positions are in whatever unit
/// the scrolled view counts in: lines for the note, pixels for the sidebar's list.
#[derive(Clone, Copy, Debug)]
pub struct ScrollbarLayout {
    pub track: Bounds<Pixels>,
    pub thumb: Bounds<Pixels>,
    /// The position at which the thumb reaches the bottom of the track.
    max_position: f32,
}

impl ScrollbarLayout {
    /// The scrollbar at the right edge of `bounds`, which shows `viewport` of the content from
    /// `position` on.
    pub fn new(bounds: Bounds<Pixels>, position: f32, max_position: f32, viewport: f32) -> Self {
        let track = Bounds::new(
            point(bounds.right() - TRACK_WIDTH, bounds.top()),
            size(TRACK_WIDTH, bounds.size.height),
        );
        let content = max_position + viewport;
        let thumb_height = (track.size.height * (viewport / content).min(1.))
            .max(MIN_THUMB)
            .min(track.size.height);
        let travel = track.size.height - thumb_height;
        let thumb_top = track.top() + travel * (position / max_position).clamp(0., 1.);
        let inset = (TRACK_WIDTH - THUMB_WIDTH) / 2.;
        Self {
            track,
            thumb: Bounds::new(
                point(track.left() + inset, thumb_top),
                size(THUMB_WIDTH, thumb_height),
            ),
            max_position,
        }
    }

    /// Where a press at `y` grabs the thumb, below its top: grabbing the thumb keeps it under
    /// the pointer; pressing the track centres it there.
    pub fn grab(&self, y: Pixels) -> Pixels {
        if (self.thumb.top()..self.thumb.bottom()).contains(&y) {
            y - self.thumb.top()
        } else {
            self.thumb.size.height / 2.
        }
    }

    /// The position at the top of the viewport when the thumb's top is at `top`.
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
