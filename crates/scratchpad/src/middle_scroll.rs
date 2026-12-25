//! Scrolling with the middle mouse button, as browsers do on Windows (ADR 0201).
//!
//! A middle click over the note or the sidebar's list puts an anchor there, and the pane under it
//! scrolls towards the pointer, faster the further away it is, until the next click, key or wheel
//! step. Holding the button and moving does the same until it is released.
//!
//! The panes only say where a middle press starts it ([`MiddleScrollEvent`]) and move by the
//! distances they are given. [`MiddleScroll`], one per window and drawn over all of it, does the
//! rest, so only one pane scrolls at a time. Unless it is scrolling nothing runs.

use std::time::{Duration, Instant};

use gpui::{
    Context, CursorStyle, DispatchPhase, Entity, HitboxBehavior, Hsla, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Point, ScrollEvent, Subscription, Window,
    canvas, div, fill, point, prelude::*, px, size,
};

use crate::editor_view::EditorView;
use crate::sidebar::Sidebar;
use crate::theme::ActiveTheme;

/// How far from the anchor, along either axis, the pointer can be without anything moving.
const DEAD_ZONE: f32 = 15.;
/// The speed in pixels per second is `SPEED * distance.powf(SPEED_EXPONENT)`, for the distance in
/// pixels beyond the dead zone: about 45 at 50 px, 200 at 100 px and 2,200 at 300 px.
const SPEED: f32 = 0.008;
const SPEED_EXPONENT: f32 = 2.2;
const MAX_SPEED: f32 = 30_000.;
/// The longest time one frame scrolls for: after a hitch the text goes on from where it was rather
/// than jumping.
const MAX_STEP: Duration = Duration::from_millis(100);

const ICON_SIZE: Pixels = px(28.);

/// The directions a pane can scroll in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Axes {
    pub horizontal: bool,
    pub vertical: bool,
}

impl Axes {
    pub fn any(self) -> bool {
        self.horizontal || self.vertical
    }
}

/// Emitted by the panes that scroll with the middle button.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MiddleScrollEvent {
    /// The middle button was pressed at `position`, and the pane can scroll along `axes`.
    Start { position: Point<Pixels>, axes: Axes },
    /// The pane shows something else now (another note, other rows).
    Stop,
}

#[derive(Clone)]
enum Pane {
    Note(Entity<EditorView>),
    List(Entity<Sidebar>),
}

/// The middle button since the press that started the scrolling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Button {
    /// `dragged` once the pointer has left the dead zone: releasing it then ends the scrolling.
    Held { dragged: bool },
    /// Released where it was pressed: scrolling goes on until something ends it.
    Released,
}

struct Active {
    pane: Pane,
    axes: Axes,
    anchor: Point<Pixels>,
    pointer: Point<Pixels>,
    button: Button,
    /// When the pane last moved; `None` while the pointer is in the dead zone, when no frames are
    /// asked for.
    last_step: Option<Instant>,
}

impl Active {
    /// How fast the pane scrolls towards the pointer, in pixels per second.
    fn velocity(&self) -> Point<f32> {
        let offset = self.pointer - self.anchor;
        let along = |scrolls: bool, distance: Pixels| if scrolls { speed(distance) } else { 0. };
        point(
            along(self.axes.horizontal, offset.x),
            along(self.axes.vertical, offset.y),
        )
    }

    fn in_dead_zone(&self) -> bool {
        let offset = self.pointer - self.anchor;
        offset.x.abs() <= px(DEAD_ZONE) && offset.y.abs() <= px(DEAD_ZONE)
    }
}

pub struct MiddleScroll {
    active: Option<Active>,
    /// A callback for the next frame is waiting: never more than one, or each would go on asking
    /// for the next.
    frame_requested: bool,
    _subscriptions: [Subscription; 4],
}

impl MiddleScroll {
    pub fn new(
        editor: &Entity<EditorView>,
        sidebar: &Entity<Sidebar>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let this = cx.weak_entity();
        let this_window = window.window_handle();
        let subscriptions = [
            cx.subscribe(editor, |this, editor, event, cx| {
                this.on_pane_event(Pane::Note(editor), event, cx)
            }),
            cx.subscribe(sidebar, |this, sidebar, event, cx| {
                this.on_pane_event(Pane::List(sidebar), event, cx)
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() {
                    this.stop(cx);
                }
            }),
            // Before the key does anything else, wherever the focus is.
            cx.intercept_keystrokes(move |event, window, cx| {
                if window.window_handle() != this_window {
                    return;
                }
                let stopped = this.update(cx, |this, cx| this.stop(cx)).unwrap_or(false);
                // Escape only ends the scrolling. Any other key does what it always does too: a
                // typed letter must not be lost.
                if stopped && event.keystroke.key == "escape" {
                    cx.stop_propagation();
                }
            }),
        ];
        Self {
            active: None,
            frame_requested: false,
            _subscriptions: subscriptions,
        }
    }

    /// The directions being scrolled in; `None` while not scrolling.
    pub fn axes(&self) -> Option<Axes> {
        self.active.as_ref().map(|active| active.axes)
    }

    fn on_pane_event(&mut self, pane: Pane, event: &MiddleScrollEvent, cx: &mut Context<Self>) {
        match *event {
            MiddleScrollEvent::Start { position, axes } => {
                self.active = Some(Active {
                    pane,
                    axes,
                    anchor: position,
                    pointer: position,
                    button: Button::Held { dragged: false },
                    last_step: None,
                });
                cx.notify();
            }
            MiddleScrollEvent::Stop => {
                let scrolling = self.active.as_ref().map(|active| &active.pane);
                if matches!(
                    (scrolling, &pane),
                    (Some(Pane::Note(_)), Pane::Note(_)) | (Some(Pane::List(_)), Pane::List(_))
                ) {
                    self.stop(cx);
                }
            }
        }
    }

    /// Ends the scrolling; returns whether there was any.
    pub fn stop(&mut self, cx: &mut Context<Self>) -> bool {
        let stopped = self.active.take().is_some();
        if stopped {
            cx.notify();
        }
        stopped
    }

    fn button_released(&mut self, cx: &mut Context<Self>) {
        let Some(active) = &mut self.active else {
            return;
        };
        match active.button {
            Button::Held { dragged: true } => {
                self.stop(cx);
            }
            Button::Held { dragged: false } => active.button = Button::Released,
            Button::Released => {}
        }
    }

    fn mouse_moved(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.pressed_button != Some(MouseButton::Middle) {
            // Released where the window could not see it, if it was still held.
            self.button_released(cx);
        }
        let Some(active) = &mut self.active else {
            return;
        };
        let cursor = cursor_style(active);
        active.pointer = event.position;
        if active.button == (Button::Held { dragged: false }) && !active.in_dead_zone() {
            active.button = Button::Held { dragged: true };
        }
        if cursor_style(active) != cursor {
            cx.notify();
        }
        if active.last_step.is_none() && active.velocity() != Point::default() {
            active.last_step = Some(cx.background_executor().now());
            self.request_frame(window, cx);
        }
    }

    fn request_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.frame_requested {
            self.frame_requested = true;
            cx.on_next_frame(window, Self::step);
        }
    }

    /// Scrolls by the time since the last frame, just before the next one is drawn.
    fn step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.frame_requested = false;
        let Some(active) = &mut self.active else {
            return;
        };
        let velocity = active.velocity();
        if velocity == Point::default() {
            active.last_step = None;
            return;
        }
        // The executor's clock, which tests can advance.
        let now = cx.background_executor().now();
        let elapsed = active
            .last_step
            .replace(now)
            .map_or(Duration::ZERO, |last| now.duration_since(last))
            .min(MAX_STEP)
            .as_secs_f32();
        let delta = velocity.map(|speed| px(speed * elapsed));
        match active.pane.clone() {
            Pane::Note(editor) => {
                editor.update(cx, |editor, cx| editor.scroll_by(delta, window, cx));
            }
            Pane::List(sidebar) => {
                sidebar.update(cx, |sidebar, cx| sidebar.scroll_by(delta.y, cx));
            }
        }
        self.request_frame(window, cx);
    }
}

fn speed(distance: Pixels) -> f32 {
    let distance = f32::from(distance);
    let beyond = (distance.abs() - DEAD_ZONE).max(0.);
    (SPEED * beyond.powf(SPEED_EXPONENT)).min(MAX_SPEED) * distance.signum()
}

/// The resize arrows along the direction scrolled in: GPUI has no cursors for this, and Windows
/// draws the ones it has with an arrow at both ends.
fn cursor_style(active: &Active) -> CursorStyle {
    let velocity = active.velocity();
    let sign = |speed: f32| speed.partial_cmp(&0.).map_or(0, |ordering| ordering as i8);
    match (sign(velocity.x), sign(velocity.y)) {
        (0, 0) => match active.axes {
            Axes {
                horizontal: false, ..
            } => CursorStyle::ResizeUpDown,
            Axes {
                vertical: false, ..
            } => CursorStyle::ResizeLeftRight,
            _ => CursorStyle::Arrow,
        },
        (0, -1) => CursorStyle::ResizeUp,
        (0, _) => CursorStyle::ResizeDown,
        (-1, 0) => CursorStyle::ResizeLeft,
        (_, 0) => CursorStyle::ResizeRight,
        (x, y) if x == y => CursorStyle::ResizeUpLeftDownRight,
        _ => CursorStyle::ResizeUpRightDownLeft,
    }
}

/// A dot with an arrowhead in each direction the pane scrolls, around `center`.
fn paint_arrows(axes: Axes, center: Point<Pixels>, color: Hsla, window: &mut Window) {
    let dot = px(4.);
    let dot_bounds = gpui::Bounds::new(center - point(dot / 2., dot / 2.), size(dot, dot));
    window.paint_quad(fill(dot_bounds, color).corner_radii(dot / 2.));
    let directions = [
        (axes.vertical, (0., -1.)),
        (axes.vertical, (0., 1.)),
        (axes.horizontal, (-1., 0.)),
        (axes.horizontal, (1., 0.)),
    ];
    for (_, (x, y)) in directions.into_iter().filter(|(scrolls, _)| *scrolls) {
        // `along` the direction from the centre, and `across` it.
        let at = |along: f32, across: f32| {
            center + point(px(x * along + y * across), px(y * along + x * across))
        };
        let mut path = PathBuilder::fill();
        path.move_to(at(10., 0.));
        path.line_to(at(6., 4.));
        path.line_to(at(6., -4.));
        path.close();
        if let Ok(path) = path.build() {
            window.paint_path(path, color);
        }
    }
}

impl Render for MiddleScroll {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let icon = self.active.as_ref().map(|active| {
            let (axes, color) = (active.axes, theme.foreground.opacity(0.75));
            div()
                .debug_selector(|| "middle-scroll-icon".into())
                .absolute()
                .left(active.anchor.x - ICON_SIZE / 2.)
                .top(active.anchor.y - ICON_SIZE / 2.)
                .size(ICON_SIZE)
                .rounded_full()
                .border_1()
                .border_color(theme.muted)
                .bg(theme.background)
                .shadow_md()
                .child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, window, _| {
                            paint_arrows(axes, bounds.center(), color, window)
                        },
                    )
                    .size_full(),
                )
        });
        let cursor = self.active.as_ref().map(cursor_style);
        let this = cx.entity();
        let input = canvas(
            move |bounds, window, _| {
                if cursor.is_some() {
                    // Nothing the pointer passes over lights up or takes clicks; the wheel still
                    // scrolls what is under it.
                    window.insert_hitbox(bounds, HitboxBehavior::BlockMouseExceptScroll);
                }
            },
            move |_, _, window, _| {
                if let Some(cursor) = cursor {
                    window.set_window_cursor_style(cursor);
                }
                listen(this, window);
            },
        );
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .child(input.size_full())
            .children(icon)
    }
}

/// Listens to the mouse before anything under it does. Also while not scrolling: the button may be
/// released before the first frame that shows the scrolling is drawn.
fn listen(this: Entity<MiddleScroll>, window: &mut Window) {
    let view = this.clone();
    window.on_mouse_event(move |_: &MouseDownEvent, phase, window, cx| {
        // The click that ends it does nothing else.
        if phase == DispatchPhase::Capture && view.update(cx, |this, cx| this.stop(cx)) {
            window.prevent_default();
            cx.stop_propagation();
        }
    });
    let view = this.clone();
    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
        if phase == DispatchPhase::Capture && event.button == MouseButton::Middle {
            view.update(cx, |this, cx| this.button_released(cx));
        }
    });
    let view = this.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
        if phase == DispatchPhase::Capture && view.read(cx).active.is_some() {
            view.update(cx, |this, cx| this.mouse_moved(event, window, cx));
        }
    });
    window.on_mouse_event(move |_: &ScrollEvent, phase, _, cx| {
        if phase == DispatchPhase::Capture {
            this.update(cx, |this, cx| this.stop(cx));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_is_zero_in_the_dead_zone_and_grows_beyond_it() {
        assert_eq!(speed(px(DEAD_ZONE)), 0.);
        assert_eq!(speed(px(-DEAD_ZONE)), 0.);
        let speeds: Vec<f32> = [16., 40., 100., 300., 600.]
            .map(|distance| speed(px(distance)))
            .into();
        assert!(speeds[0] > 0.);
        assert!(speeds.is_sorted_by(|a, b| a < b), "{speeds:?}");
        assert_eq!(speed(px(-300.)), -speed(px(300.)));
        assert_eq!(speed(px(1e6)), MAX_SPEED);
    }
}
