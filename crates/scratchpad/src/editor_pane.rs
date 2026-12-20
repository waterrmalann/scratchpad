use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, Focusable, FontWeight, Pixels, Role,
    SharedString, Subscription, Window, div, prelude::*, px,
};

use crate::a11y::A11yExt;
use crate::editor_view::{Direction, EditorView};
use crate::find_bar::{CloseFind, FindBar};
use crate::go_to_line::{Dismissed, GoToLineBox};
use crate::session::{Choice, Notice, Session};
use crate::settings;
use crate::sidebar::sidebar_toggle_button;
use crate::status_bar::StatusBar;
use crate::theme::ActiveTheme;

/// The narrowest the note gets beside the docked sidebar, which narrows instead (ADR 0135).
pub const MIN_NOTE_WIDTH: Pixels = px(460.);

/// Hosts the editor for the open note (PLAN §42), with a bar above it for decisions about the
/// note: a conflict with another program, a deleted file, unreadable characters, a file too
/// large to edit, or text recovered after a crash. The find bar floats over the editor's top right corner, Go to line
/// over its top centre (under the find bar) and, while the sidebar is hidden, the button that
/// shows it over the top left one. The status bar runs along the bottom unless the user hid it.
pub struct EditorPane {
    editor: Entity<EditorView>,
    session: Entity<Session>,
    find_bar: Entity<FindBar>,
    status_bar: Entity<StatusBar>,
    sidebar_button: bool,
    /// Go to line, while it asks for a line number.
    go_to_line: Option<(Entity<GoToLineBox>, Subscription)>,
    _session_changed: Subscription,
}

impl EditorPane {
    pub fn new(
        editor: Entity<EditorView>,
        session: Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            _session_changed: cx.observe(&session, |_, _, cx| cx.notify()),
            find_bar: cx.new(|cx| FindBar::new(editor.clone(), window, cx)),
            status_bar: cx.new(|cx| StatusBar::new(editor.clone(), session.clone(), cx)),
            go_to_line: None,
            editor,
            session,
            sidebar_button: false,
        }
    }

    /// Shows the button that brings back the hidden sidebar.
    pub fn set_sidebar_button(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.sidebar_button != visible {
            self.sidebar_button = visible;
            cx.notify();
        }
    }

    pub fn editor(&self) -> &Entity<EditorView> {
        &self.editor
    }

    pub fn find_bar(&self) -> &Entity<FindBar> {
        &self.find_bar
    }

    pub fn status_bar(&self) -> &Entity<StatusBar> {
        &self.status_bar
    }

    /// Ctrl+F: opens the find bar, or moves focus back to it.
    pub fn find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find_bar.update(cx, |bar, cx| bar.open(window, cx));
    }

    /// Ctrl+H: opens the find bar with its replace row, in the replacement.
    pub fn replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find_bar
            .update(cx, |bar, cx| bar.open_replace(window, cx));
    }

    /// The Go to line box, while it is shown.
    pub fn go_to_line_box(&self) -> Option<&Entity<GoToLineBox>> {
        self.go_to_line.as_ref().map(|(go_to_line, _)| go_to_line)
    }

    /// Ctrl+G: asks for a line number, starting afresh from the cursor's line if already asking.
    pub fn go_to_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let go_to_line = cx.new(|cx| GoToLineBox::new(self.editor.clone(), window, cx));
        let dismissed = cx.subscribe(&go_to_line, |this, _, _: &Dismissed, cx| {
            this.go_to_line = None;
            cx.notify();
        });
        self.go_to_line = Some((go_to_line, dismissed));
        cx.notify();
    }

    /// F3 / Shift+F3: selects the next or previous match, reopening the find bar if needed.
    pub fn select_match(
        &mut self,
        direction: Direction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.find_bar
            .update(cx, |bar, cx| bar.select_match(direction, window, cx));
    }

    /// Escape in the note closes the find bar; with the bar closed it means nothing here.
    fn close_find(&mut self, _: &CloseFind, window: &mut Window, cx: &mut Context<Self>) {
        if self.find_bar.read(cx).is_open() {
            self.find_bar.update(cx, |bar, cx| bar.close(window, cx));
        } else {
            cx.propagate();
        }
    }

    fn render_notice(&self, notice: &Notice, cx: &App) -> AnyElement {
        // A file from outside the notes folder is not called a note (ADR 0145).
        let file = self.session.read(cx).is_external();
        let noun = if file { "file" } else { "note" };
        let (selector, message, choices): (_, String, &[(Choice, &str)]) = match notice {
            Notice::TooLarge {
                bytes,
                shown,
                changed,
            } => (
                "notice:too-large",
                {
                    let mut message = format!(
                        "This {noun} is too large to edit ({}), so it is open read-only, \
                         without formatting or spell check.",
                        format_size(*bytes)
                    );
                    if let Some(shown) = shown {
                        message += &format!(" Only the first {} is shown.", format_size(*shown));
                    }
                    if *changed {
                        message += " Another program has changed it since.";
                    }
                    message
                },
                if *changed {
                    &[(Choice::Reload, "Reload")]
                } else {
                    &[]
                },
            ),
            Notice::NotUtf8 => (
                "notice:not-utf8",
                format!(
                    "This {noun} contains characters that are not valid UTF-8 (shown as \
                     \u{FFFD}). Editing it replaces them when it is saved."
                ),
                &[(Choice::EditAnyway, "Edit Anyway")],
            ),
            Notice::ChangedOnDisk => (
                "notice:changed",
                format!("This {noun} was changed by another program while you were editing it."),
                &[
                    (Choice::KeepMine, "Keep My Version"),
                    (Choice::LoadDisk, "Load Their Version"),
                ],
            ),
            Notice::DeletedOnDisk => (
                "notice:deleted",
                format!("This {noun} was deleted by another program."),
                if file {
                    &[
                        (Choice::KeepDeleted, "Keep File"),
                        (Choice::CloseDeleted, "Close File"),
                    ]
                } else {
                    &[
                        (Choice::KeepDeleted, "Keep Note"),
                        (Choice::CloseDeleted, "Close Note"),
                    ]
                },
            ),
            Notice::Recovered { title, new_note } => (
                "notice:recovered",
                if *new_note {
                    format!("Scratchpad recovered an unsaved new note, \u{201C}{title}\u{201D}.")
                } else {
                    format!("Scratchpad recovered unsaved changes to \u{201C}{title}\u{201D}.")
                },
                &[(Choice::Restore, "Restore"), (Choice::Discard, "Discard")],
            ),
        };
        let theme = cx.theme();
        let buttons = choices.iter().map(|&(choice, label)| {
            div()
                .id(label)
                .debug_selector(move || format!("choice:{label}"))
                .role(Role::Button)
                .aria_label(label)
                .flex_none()
                .px_3()
                .py(px(3.))
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .text_color(theme.foreground)
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .hover(|style| style.border_color(theme.accent))
                .on_click({
                    let session = self.session.clone();
                    move |_, window, cx| {
                        session.update(cx, |session, cx| session.choose(choice, window, cx))
                    }
                })
                .child(label)
        });
        // Read out as soon as it shows (an assertive live region), then its buttons (ADR 0196).
        let message = SharedString::from(message);
        div()
            .id(selector)
            .debug_selector(move || selector.into())
            .role(Role::Alert)
            .aria_label(message.clone())
            .a11y_node(|node| node.set_live(gpui::accesskit::Live::Assertive))
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.surface)
            .text_color(theme.foreground)
            .child(div().flex_1().min_w_0().child(message))
            .children(buttons)
            .into_any_element()
    }
}

impl Focusable for EditorPane {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.editor.focus_handle(cx)
    }
}

impl Render for EditorPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let notices = self.session.read(cx).notices();
        let find_bar = self
            .find_bar
            .read(cx)
            .is_open()
            .then(|| self.find_bar.clone());
        let go_to_line = self.go_to_line_box().cloned();
        div()
            .id("editor-pane")
            .debug_selector(|| "editor-pane".into())
            .role(Role::Main)
            .on_action(cx.listener(Self::close_find))
            .flex_1()
            .h_full()
            .min_w(MIN_NOTE_WIDTH)
            .flex()
            .flex_col()
            .children(notices.iter().map(|notice| self.render_notice(notice, cx)))
            .child(
                div()
                    .debug_selector(|| "note-area".into())
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(self.editor.clone())
                    // In the editor's top padding, clear of the text.
                    .when(self.sidebar_button, |editor| {
                        editor.child(
                            sidebar_toggle_button("show-sidebar", cx.theme())
                                .absolute()
                                .top(px(4.))
                                .left(px(4.))
                                // Its clicks would also place the caret in the note under it.
                                .block_mouse_except_scroll(),
                        )
                    })
                    // Clear of the scrollbar on the right edge, and no wider than the editor. Go to
                    // line goes under the find bar while both are open.
                    .child(
                        div()
                            .absolute()
                            .top(px(8.))
                            .left(px(8.))
                            .right(px(20.))
                            .flex()
                            .flex_col()
                            .gap_2()
                            .children(find_bar.map(|bar| div().flex().justify_end().child(bar)))
                            .children(
                                go_to_line.map(|go_to_line| {
                                    div().flex().justify_center().child(go_to_line)
                                }),
                            ),
                    ),
            )
            .when(!settings::get(cx).status_bar_hidden, |pane| {
                pane.child(self.status_bar.clone())
            })
    }
}

/// A file size as File Explorer writes it: binary units, at most one decimal (`1.5 GB`, `300 MB`).
fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["bytes", "KB", "MB", "GB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024. && unit + 1 < UNITS.len() {
        size /= 1024.;
        unit += 1;
    }
    let tenths = (size * 10.).round() / 10.;
    if unit == 0 || size >= 100. || tenths.fract() == 0. {
        format!("{size:.0} {}", UNITS[unit])
    } else {
        format!("{tenths:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::format_size;

    #[test]
    fn sizes_read_like_file_explorer() {
        assert_eq!(format_size(512), "512 bytes");
        assert_eq!(format_size(64 * 1024 * 1024), "64 MB");
        assert_eq!(format_size(256 * 1024 * 1024), "256 MB");
        assert_eq!(format_size(1536 * 1024 * 1024), "1.5 GB");
        assert_eq!(format_size(150 * 1024 * 1024 + 300_000), "150 MB");
        assert_eq!(format_size(1023 * 1024 * 1024), "1023 MB");
        assert_eq!(format_size(2 * 1024 * 1024 * 1024 - 1024 * 1024), "2 GB");
        assert_eq!(format_size(5 * 1024 * 1024 * 1024 * 1024), "5120 GB");
    }
}
