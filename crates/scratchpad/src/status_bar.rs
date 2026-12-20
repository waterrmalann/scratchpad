//! The status bar under the note, as in Notepad: where the caret is and how many characters
//! the note has on the left; the zoom level, line endings and encoding on the right. See
//! ADR 0137. Clicking the count shows words, then reading time, then characters again.
//!
//! A document with images also has an Images item on the right, which says which images it shows
//! and opens a small menu to choose (ADR 0200), and while it fetches images from the web a button
//! to fetch them again.

use std::ops::Range;
use std::time::Duration;

use gpui::{
    Action, Anchor, Context, Entity, FocusHandle, Focusable, IntoElement, Pixels, Role,
    SharedString, Subscription, Task, Window, accesskit, anchored, deferred, div, prelude::*, px,
};
use scratchpad_core::ImageMode;
use scratchpad_editor::{ByteOffset, LineEnding};

use crate::a11y::A11yExt;
use crate::actions::view::{ImagesDefault, ImagesLocal, ImagesNetworked, ImagesNone, ReloadImages};
use crate::editor_view::{EditorView, MAX_ZOOM, MIN_ZOOM};
use crate::menu::{
    self, ActivateItem, CONTEXT_MENU_CONTEXT, CloseMenu, Row, SelectNextItem, SelectPreviousItem,
};
use crate::session::{Notice, Session};
use crate::settings;
use crate::theme::{ActiveTheme, Theme, typography};
use crate::web_images;

const HEIGHT: Pixels = px(26.);
/// Segoe MDL2 Assets "Refresh"; a plain arrow elsewhere.
const RELOAD_ICON: &str = if cfg!(windows) {
    "\u{E72C}"
} else {
    "\u{21BB}"
};

/// Words read in a minute, for the reading time: a usual figure for prose read silently.
const WORDS_PER_MINUTE: usize = 230;

/// Notes longer than this, in bytes, have their words counted again once typing pauses rather
/// than on every keystroke, so typing stays as fast in a note of any length (PLAN §37).
const COUNT_NOW_BYTES: usize = 1 << 20;
const COUNT_DELAY: Duration = Duration::from_millis(300);

/// What the count on the left shows; a click moves to the next.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Count {
    #[default]
    Characters,
    Words,
    ReadingTime,
}

impl Count {
    fn next(self) -> Self {
        match self {
            Count::Characters => Count::Words,
            Count::Words => Count::ReadingTime,
            Count::ReadingTime => Count::Characters,
        }
    }
}

/// Words in the note and in the selection, as of a buffer version and selection.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Words {
    version: u64,
    selection: Range<ByteOffset>,
    total: usize,
    selected: usize,
}

impl Words {
    fn of(editor: &EditorView) -> Self {
        let editor = editor.editor();
        let buffer = editor.buffer();
        let selection = editor.selection().range();
        Self {
            version: buffer.version(),
            total: buffer.word_count_in(ByteOffset(0)..buffer.end()),
            selected: if selection.is_empty() {
                0
            } else {
                buffer.word_count_in(selection.clone())
            },
            selection,
        }
    }

    fn is_current(&self, editor: &EditorView) -> bool {
        let editor = editor.editor();
        self.version == editor.buffer().version() && self.selection == editor.selection().range()
    }
}

/// What the status bar says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    /// `Ln 44, Col 10`: the caret's line and column, from 1. The column counts characters
    /// (Unicode scalar values) from the start of the line.
    pub position: String,
    /// `2,421 characters`, or `12 of 2,421 characters` while text is selected. A line break
    /// counts as one character. After a click, words (`380 words`, `12 of 380 words`), and
    /// after another the time they take to read (`2 min read`, `< 1 of 2 min read`).
    pub characters: String,
    /// The note's text size, `100%` when not zoomed (ADR 0131); at the smallest and largest
    /// sizes, with an ant and a telescope.
    pub zoom: String,
    /// The line breaks the note is saved with: `Windows (CRLF)` or `Unix (LF)`.
    pub line_ending: &'static str,
    /// `UTF-8`, what notes are saved in, or `Not UTF-8` while a note that is not valid UTF-8 is
    /// shown read-only (ADR 0066).
    pub encoding: &'static str,
    /// `Images: Local (default)`, or `Images: None` for a document with its own choice: which
    /// images the document shows (ADR 0200). Only for a document with images, in live preview.
    pub images: Option<String>,
    /// Reload images is offered: the document shows images from the web and has some.
    pub reload_images: bool,
}

impl Status {
    /// Counts with the rope's indexes, so a keystroke costs the same in a note of any length.
    /// Words are counted by the caller, who knows when.
    fn of(editor: &EditorView, not_utf8: bool, count: Count, words: Option<&Words>) -> Self {
        let zoom = editor.zoom_percent();
        let summary = editor.image_summary();
        let shows_images = editor.is_markdown() && !editor.source_mode() && summary.any();
        let mode = editor.image_mode();
        let images = shows_images.then(|| match editor.image_choice() {
            Some(_) => format!("Images: {}", mode.label()),
            None => format!("Images: {} (default)", mode.label()),
        });
        let reload_images = shows_images && mode == ImageMode::Networked && summary.web;
        let editor = editor.editor();
        let buffer = editor.buffer();
        let head = editor.selection().head;
        let line = buffer.line_of(head);
        let column = buffer.char_count_in(buffer.line_start(line)..head);
        let characters = match (count, words) {
            (Count::Words, Some(words)) => {
                let noun = if words.total == 1 { "word" } else { "words" };
                of_total(words.selected, words.total, &with_separators, noun)
            }
            (Count::ReadingTime, Some(words)) => {
                of_total(words.selected, words.total, &reading_minutes, "min read")
            }
            _ => {
                let total = buffer.char_count();
                let selected = buffer.char_count_in(editor.selection().range());
                let noun = if total == 1 {
                    "character"
                } else {
                    "characters"
                };
                of_total(selected, total, &with_separators, noun)
            }
        };
        Self {
            position: format!(
                "Ln {}, Col {}",
                with_separators(line + 1),
                with_separators(column + 1)
            ),
            characters,
            zoom: match zoom {
                MIN_ZOOM => format!("{zoom}% 🐜"),
                MAX_ZOOM => format!("{zoom}% 🔭"),
                _ => format!("{zoom}%"),
            },
            line_ending: match buffer.line_ending() {
                LineEnding::Crlf => "Windows (CRLF)",
                LineEnding::Lf => "Unix (LF)",
            },
            encoding: if not_utf8 { "Not UTF-8" } else { "UTF-8" },
            images,
            reload_images,
        }
    }
}

/// `2,421 characters`, or `12 of 2,421 characters` with something selected.
fn of_total(selected: usize, total: usize, number: &dyn Fn(usize) -> String, noun: &str) -> String {
    if selected == 0 {
        format!("{} {noun}", number(total))
    } else {
        format!("{} of {} {noun}", number(selected), number(total))
    }
}

/// How many minutes `words` take to read, to the nearest minute: `< 1` under half a minute.
fn reading_minutes(words: usize) -> String {
    match (words + WORDS_PER_MINUTE / 2) / WORDS_PER_MINUTE {
        0 => "< 1".to_owned(),
        minutes => with_separators(minutes),
    }
}

/// `1234567` as `1,234,567`.
fn with_separators(n: usize) -> String {
    let digits = n.to_string();
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

/// Shows the [`Status`] of the open note.
pub struct StatusBar {
    editor: Entity<EditorView>,
    not_utf8: bool,
    count: Count,
    /// Counted while the count shows words or reading time; out of date while `recount` waits
    /// for typing in a long note to pause.
    words: Option<Words>,
    recount: Option<Task<()>>,
    status: Status,
    /// The Images menu, while it is open.
    images_menu: Option<ImagesMenu>,
    _subscriptions: [Subscription; 2],
}

/// The menu the Images item opens (ADR 0200).
struct ImagesMenu {
    focus: FocusHandle,
    highlighted: Option<usize>,
    /// Another window or a shortcut took the focus.
    _blur: Subscription,
}

/// An item of the Images menu: its label, what it runs and whether it is the document's choice.
struct ImagesItem {
    label: &'static str,
    action: Box<dyn Action>,
    checked: bool,
}

impl StatusBar {
    pub fn new(
        editor: Entity<EditorView>,
        session: Entity<Session>,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = [
            // The editor notifies on every edit and caret move (and blink); the status is only
            // redrawn when it reads differently.
            cx.observe(&editor, |this, _, cx| this.refresh(cx)),
            cx.observe(&session, |this, session, cx| {
                this.not_utf8 = session
                    .read(cx)
                    .notices()
                    .iter()
                    .any(|notice| matches!(notice, Notice::NotUtf8));
                this.refresh(cx);
            }),
        ];
        let status = Status::of(editor.read(cx), false, Count::Characters, None);
        Self {
            editor,
            not_utf8: false,
            count: Count::Characters,
            words: None,
            recount: None,
            status,
            images_menu: None,
            _subscriptions: subscriptions,
        }
    }

    /// Whether the Images menu is open.
    pub fn images_menu_open(&self) -> bool {
        self.images_menu.is_some()
    }

    /// The items of the Images menu, as shown, for tests.
    pub fn images_menu_items(&self, cx: &gpui::App) -> Vec<(String, bool)> {
        self.images_items(cx)
            .into_iter()
            .map(|item| (item.label.to_owned(), item.checked))
            .collect()
    }

    fn images_items(&self, cx: &gpui::App) -> Vec<ImagesItem> {
        let choice = self.editor.read(cx).image_choice();
        let item = |label, action: Box<dyn Action>, checked| ImagesItem {
            label,
            action,
            checked,
        };
        let mut items = vec![
            item(
                settings::default_image_mode(cx).default_label(),
                Box::new(ImagesDefault),
                choice.is_none(),
            ),
            item(
                "None",
                Box::new(ImagesNone),
                choice == Some(ImageMode::None),
            ),
            item(
                "Local",
                Box::new(ImagesLocal),
                choice == Some(ImageMode::Local),
            ),
        ];
        if web_images::AVAILABLE {
            items.push(item(
                "Networked",
                Box::new(ImagesNetworked),
                choice == Some(ImageMode::Networked),
            ));
        }
        items
    }

    /// Opens the Images menu with the document's choice highlighted, and gives it the focus so
    /// the arrow keys move in it.
    fn open_images_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let highlighted = self.images_items(cx).iter().position(|item| item.checked);
        self.images_menu = Some(ImagesMenu {
            _blur: cx.on_blur(&focus, window, |this, _, cx| {
                this.images_menu = None;
                cx.notify();
            }),
            focus,
            highlighted,
        });
        cx.notify();
    }

    /// Closes the Images menu and gives the note its focus back.
    fn close_images_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.images_menu.take().is_some() {
            window.focus(&self.editor.focus_handle(cx), cx);
            cx.notify();
        }
    }

    fn run_images_item(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.images_items(cx).into_iter().nth(ix) else {
            return;
        };
        self.close_images_menu(window, cx);
        // From the note, so that it reaches the main window as the menu bar's would.
        window.dispatch_action(item.action, cx);
    }

    fn move_images_highlight(&mut self, forward: bool, cx: &mut Context<Self>) {
        let count = self.images_items(cx).len();
        if let Some(menu) = &mut self.images_menu {
            menu.highlighted = menu::next_enabled(count, menu.highlighted, forward, |_| true);
            cx.notify();
        }
    }

    fn images_previous(&mut self, _: &SelectPreviousItem, _: &mut Window, cx: &mut Context<Self>) {
        self.move_images_highlight(false, cx);
    }

    fn images_next(&mut self, _: &SelectNextItem, _: &mut Window, cx: &mut Context<Self>) {
        self.move_images_highlight(true, cx);
    }

    fn images_activate(&mut self, _: &ActivateItem, window: &mut Window, cx: &mut Context<Self>) {
        match self.images_menu.as_ref().and_then(|menu| menu.highlighted) {
            Some(ix) => self.run_images_item(ix, window, cx),
            None => self.close_images_menu(window, cx),
        }
    }

    fn images_close(&mut self, _: &CloseMenu, window: &mut Window, cx: &mut Context<Self>) {
        self.close_images_menu(window, cx);
    }

    fn render_images_menu(&self, cx: &Context<Self>) -> Option<gpui::AnyElement> {
        let menu = self.images_menu.as_ref()?;
        let theme = cx.theme().clone();
        let rows =
            self.images_items(cx)
                .into_iter()
                .enumerate()
                .map(|(ix, item)| {
                    let highlighted = menu.highlighted == Some(ix);
                    let row = Row {
                        id: ("images-menu-item", ix).into(),
                        selector: format!("images-menu-item:{}", item.label),
                        label: item.label.into(),
                        shortcut: None,
                        enabled: true,
                        checked: Some(item.checked),
                        submenu: false,
                        strong: false,
                    };
                    menu::row(row, highlighted, true, &theme)
                        .when(highlighted, |row| row.aria_active_descendant())
                        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                            if let Some(menu) = &mut this.images_menu
                                && *hovered
                            {
                                menu.highlighted = Some(ix);
                                cx.notify();
                            }
                        }))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.run_images_item(ix, window, cx)
                        }))
                })
                .collect::<Vec<_>>();
        let panel = menu::panel("images-menu", "Images", &theme)
            .debug_selector(|| "images-menu".into())
            .track_focus(&menu.focus)
            .key_context(CONTEXT_MENU_CONTEXT)
            .on_action(cx.listener(Self::images_previous))
            .on_action(cx.listener(Self::images_next))
            .on_action(cx.listener(Self::images_activate))
            .on_action(cx.listener(Self::images_close))
            .children(rows);
        // Above the item, kept inside the window.
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .child(
                    deferred(
                        anchored()
                            .anchor(Anchor::BottomLeft)
                            .offset(gpui::point(px(0.), px(-4.)))
                            .snap_to_window_with_margin(px(8.))
                            .child(panel),
                    )
                    .with_priority(2),
                )
                .into_any_element(),
        )
    }

    pub fn status(&self) -> &Status {
        &self.status
    }

    /// Shows the next [`Count`]: characters, words, reading time, and round again.
    pub fn next_count(&mut self, cx: &mut Context<Self>) {
        self.count = self.count.next();
        if self.count == Count::Characters {
            self.words = None;
            self.recount = None;
        }
        self.refresh(cx);
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.count != Count::Characters {
            self.count_words(cx);
        }
        let status = Status::of(
            self.editor.read(cx),
            self.not_utf8,
            self.count,
            self.words.as_ref(),
        );
        if status != self.status {
            self.status = status;
            cx.notify();
        }
    }

    /// Counts the words again if the text or selection changed: at once in a short note (or when
    /// none were counted yet), once typing pauses in a long one.
    fn count_words(&mut self, cx: &mut Context<Self>) {
        let editor = self.editor.read(cx);
        if self
            .words
            .as_ref()
            .is_some_and(|words| words.is_current(editor))
        {
            return;
        }
        if self.words.is_none() || editor.editor().buffer().len() <= COUNT_NOW_BYTES {
            self.words = Some(Words::of(editor));
            self.recount = None;
            return;
        }
        self.recount = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COUNT_DELAY).await;
            let _ = this.update(cx, |this, cx| {
                this.words = Some(Words::of(this.editor.read(cx)));
                this.recount = None;
                this.refresh(cx);
            });
        }));
    }
}

/// A thin line between two parts of the bar.
fn divider(theme: &Theme) -> impl IntoElement {
    div().mx_3().w(px(1.)).h(px(12.)).bg(theme.border)
}

impl Render for StatusBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let status = &self.status;
        // Read out by a screen reader's "read status bar" key (ADR 0196).
        let label = window.is_a11y_active().then(|| {
            let images = status
                .images
                .as_ref()
                .map(|images| format!(", {images}"))
                .unwrap_or_default();
            SharedString::from(format!(
                "{}, {}{images}, {}, {}, {}",
                status.position,
                status.characters,
                status.zoom,
                status.line_ending,
                status.encoding
            ))
        });
        let images = status.images.clone().map(|text| {
            let open = self.images_menu.is_some();
            div()
                .flex()
                .items_center()
                .child(
                    div()
                        .id("status-images")
                        .debug_selector(|| "status-images".into())
                        .relative()
                        .role(Role::Button)
                        .aria_label(SharedString::from(text.clone()))
                        .aria_description("Chooses which images this document shows")
                        .aria_expanded(open)
                        .a11y_node(|node| node.set_has_popup(accesskit::HasPopup::Menu))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this.images_menu.is_some() {
                                this.close_images_menu(window, cx);
                            } else {
                                this.open_images_menu(window, cx);
                            }
                        }))
                        .child(text)
                        .children(self.render_images_menu(cx)),
                )
                .when(status.reload_images, |item| {
                    item.child(
                        div()
                            .id("status-reload-images")
                            .debug_selector(|| "status-reload-images".into())
                            .role(Role::Button)
                            .aria_label("Reload images")
                            .ml_1()
                            .px_1()
                            .rounded(px(3.))
                            .cursor_pointer()
                            .font_family(typography::ICON_FONT_FAMILY)
                            .text_size(px(10.))
                            .hover({
                                let hover = theme.foreground;
                                move |style| style.text_color(hover)
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                window.focus(&this.editor.focus_handle(cx), cx);
                                window.dispatch_action(Box::new(ReloadImages), cx);
                            }))
                            .child(RELOAD_ICON),
                    )
                })
                .child(divider(theme))
        });
        div()
            .id("status-bar")
            .debug_selector(|| "status-bar".into())
            .role(Role::Status)
            .when_some(label.clone(), |bar, label| bar.aria_label(label))
            .flex_none()
            .h(HEIGHT)
            .px_4()
            .flex()
            .items_center()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.surface)
            .text_xs()
            .text_color(theme.muted)
            .whitespace_nowrap()
            .overflow_hidden()
            .child(status.position.clone())
            .child(divider(theme))
            .child(
                div()
                    .id("status-count")
                    .debug_selector(|| "status-count".into())
                    .role(Role::Button)
                    .when(label.is_some(), |count| {
                        count.aria_label(SharedString::from(status.characters.clone()))
                    })
                    .aria_description("Switches between characters, words and reading time")
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, window, cx| {
                        // The click is no reason to stop typing in the note.
                        window.focus(&this.editor.focus_handle(cx), cx);
                        this.next_count(cx);
                    }))
                    .child(status.characters.clone()),
            )
            .child(div().flex_1())
            .children(images)
            .child(status.zoom.clone())
            .child(divider(theme))
            .child(status.line_ending)
            .child(divider(theme))
            .child(status.encoding)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thousands_are_separated_by_commas() {
        assert_eq!(with_separators(0), "0");
        assert_eq!(with_separators(999), "999");
        assert_eq!(with_separators(1_000), "1,000");
        assert_eq!(with_separators(2_421), "2,421");
        assert_eq!(with_separators(100_000), "100,000");
        assert_eq!(with_separators(1_234_567), "1,234,567");
    }

    #[test]
    fn reading_time_is_to_the_nearest_minute() {
        assert_eq!(reading_minutes(0), "< 1");
        assert_eq!(reading_minutes(114), "< 1");
        assert_eq!(reading_minutes(115), "1");
        assert_eq!(reading_minutes(460), "2");
        assert_eq!(reading_minutes(230 * 1_500), "1,500");
    }
}
