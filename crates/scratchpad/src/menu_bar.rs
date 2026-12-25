//! The menu bar under the title bar, as in Windows 11 Notepad: File, Edit and View. See ADR 0150.
//!
//! GPUI 0.2.2 keeps application menus (`cx.set_menus`) but does not show them on Windows, so the
//! bar is drawn in the window. Each command is an action: choosing it puts focus back where it
//! was before the menu opened and dispatches the action there, exactly as its key would, except
//! that Edit's editing commands always go to the note, as Notepad's edit the document. The keys
//! shown beside the commands are read from the keymap.
//!
//! Pressing a title opens its menu, moving the pointer to another title switches to it, clicking
//! an item runs it and clicking anywhere else only closes the menu. Alt+F, Alt+E, Alt+V and F10
//! open a menu from the keyboard; then Up and Down choose an item, Left and Right go to the
//! neighbouring menu or into and out of Zoom, Enter runs the item and Escape closes.

use gpui::{
    Action, AnyElement, App, Context, Entity, FocusHandle, Focusable, KeyBinding, MouseButton,
    MouseDownEvent, Pixels, Role, Stateful, Subscription, WeakFocusHandle, Window, accesskit,
    actions, anchored, deferred, div, point, prelude::*, px, relative,
};

use crate::a11y::A11yExt;
use crate::actions::editor::{
    Copy, Cut, Delete, FoldAll, FoldSection, Paste, Redo, SelectAll, ToggleSourceMode, Undo,
    UnfoldAll, UnfoldSection,
};
use crate::actions::view::{
    ImagesDefault, ImagesLocal, ImagesNetworked, ImagesNone, ReloadImages, ResetZoom,
    ToggleAutoReplace, ToggleAutocorrect, ToggleMiddleClickScroll, ToggleSpellCheck,
    ToggleWordWrap, ZoomIn, ZoomOut, markdown_toggles,
};
use crate::actions::{
    ImportFromNotepad, NewNote, OpenFile, OpenSettings, Quit, SaveAs, SaveNote, ToggleSidebar,
    ToggleStatusBar,
};
use crate::editor_view::EditorView;
use crate::find_bar::{FindInNote, FindNext, FindPrevious, ReplaceInNote};
use crate::go_to_line::GoToLine;
pub use crate::menu::ShownItem;
use crate::menu::{
    self, ActivateItem, CloseMenu, MENU_BAR_CONTEXT as CONTEXT, NextMenu, PreviousMenu,
    SelectNextItem, SelectPreviousItem, panel, separator,
};
use crate::theme::{ActiveTheme, Theme};
use crate::{settings, spelling};
use scratchpad_core::ImageMode;

actions!(
    menu_bar,
    [
        /// Opens the File menu (Alt+F, F10).
        OpenFileMenu,
        /// Opens the Edit menu (Alt+E).
        OpenEditMenu,
        /// Opens the View menu (Alt+V).
        OpenViewMenu,
    ]
);

/// The keys that open the menus; those inside an open menu are [`menu::key_bindings`].
pub fn key_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("alt-f", OpenFileMenu, None),
        KeyBinding::new("f10", OpenFileMenu, None),
        KeyBinding::new("alt-e", OpenEditMenu, None),
        KeyBinding::new("alt-v", OpenViewMenu, None),
    ]
}

const BAR_HEIGHT: Pixels = px(30.);
const TITLES: [&str; 3] = ["File", "Edit", "View"];
/// The keys that open each menu, for screen readers.
const MENU_KEYS: [&str; 3] = ["Alt+F", "Alt+E", "Alt+V"];

/// One line of a menu.
enum Entry {
    Item(Item),
    Separator,
}

struct Item {
    label: &'static str,
    command: Command,
    enabled: bool,
    /// `Some` for an item that is ticked while its setting is on.
    checked: Option<bool>,
    /// The action is the note's: it runs there, and the note gets focus.
    on_note: bool,
}

enum Command {
    Action(Box<dyn Action>),
    Submenu(Vec<Entry>),
}

fn item(label: &'static str, action: impl Action) -> Item {
    boxed_item(label, Box::new(action))
}

fn boxed_item(label: &'static str, action: Box<dyn Action>) -> Item {
    Item {
        label,
        command: Command::Action(action),
        enabled: true,
        checked: None,
        on_note: false,
    }
}

/// An item that opens `entries` beside the menu.
fn submenu(label: &'static str, entries: Vec<Entry>) -> Item {
    Item {
        label,
        command: Command::Submenu(entries),
        enabled: true,
        checked: None,
        on_note: false,
    }
}

/// One of Edit's editing commands, which act on the note (see [`Item::on_note`]).
fn edit(label: &'static str, action: impl Action) -> Item {
    Item {
        on_note: true,
        ..item(label, action)
    }
}

impl Item {
    fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    fn checked(mut self, checked: bool) -> Self {
        self.checked = Some(checked);
        self
    }

    fn submenu(&self) -> Option<&[Entry]> {
        match &self.command {
            Command::Submenu(entries) => Some(entries),
            Command::Action(_) => None,
        }
    }
}

impl From<Item> for Entry {
    fn from(item: Item) -> Self {
        Entry::Item(item)
    }
}

fn enabled_item(entries: &[Entry], ix: usize) -> Option<&Item> {
    match entries.get(ix) {
        Some(Entry::Item(item)) if item.enabled => Some(item),
        _ => None,
    }
}

/// The enabled item after (or before) `from`, wrapping around; the first (or last) without one.
fn next_enabled(entries: &[Entry], from: Option<usize>, forward: bool) -> Option<usize> {
    menu::next_enabled(entries.len(), from, forward, |ix| {
        enabled_item(entries, ix).is_some()
    })
}

/// The bar and, while one is open, its menu.
pub struct MenuBar {
    editor: Entity<EditorView>,
    sidebar_shown: bool,
    /// Held by the open menu, so its keys reach it.
    focus_handle: FocusHandle,
    open: Option<OpenMenu>,
}

struct OpenMenu {
    /// Index into [`TITLES`].
    index: usize,
    /// By the pointer or the arrow keys.
    highlighted: Option<usize>,
    /// The highlighted item's submenu is shown.
    submenu: Option<Submenu>,
    /// Where focus was when the menu opened, and where it goes back to unless that is gone (Go
    /// to line closes when the menu takes focus); then it goes to the note.
    restore_focus: Option<WeakFocusHandle>,
    _blur: Subscription,
}

#[derive(Default)]
struct Submenu {
    highlighted: Option<usize>,
}

impl MenuBar {
    pub fn new(editor: Entity<EditorView>, sidebar_shown: bool, cx: &mut Context<Self>) -> Self {
        Self {
            editor,
            sidebar_shown,
            focus_handle: cx.focus_handle(),
            open: None,
        }
    }

    /// Keeps the tick of View > Sidebar in step with the window.
    pub fn set_sidebar_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        if self.sidebar_shown != shown {
            self.sidebar_shown = shown;
            cx.notify();
        }
    }

    /// The title of the open menu.
    pub fn open_menu(&self) -> Option<&'static str> {
        self.open.as_ref().map(|open| TITLES[open.index])
    }

    /// The items of the open menu, or of its open submenu, without separators.
    pub fn shown_items(&self, submenu: bool, window: &Window, cx: &App) -> Vec<ShownItem> {
        let entries = self.entries(cx);
        let shown = match &self.open {
            Some(open) if submenu && open.submenu.is_some() => open
                .highlighted
                .and_then(|ix| enabled_item(&entries, ix))
                .and_then(Item::submenu)
                .unwrap_or_default(),
            _ if submenu => &[],
            _ => &entries,
        };
        shown
            .iter()
            .filter_map(|entry| match entry {
                Entry::Item(item) => Some(ShownItem {
                    label: item.label.to_owned(),
                    shortcut: self.shortcut(item, window, cx),
                    enabled: item.enabled,
                    checked: item.checked,
                }),
                Entry::Separator => None,
            })
            .collect()
    }

    /// The open menu's entries, with what can be chosen and what is ticked right now.
    fn entries(&self, cx: &App) -> Vec<Entry> {
        let Some(open) = &self.open else {
            return Vec::new();
        };
        match open.index {
            0 => vec![
                item("New note", NewNote).into(),
                item("Open\u{2026}", OpenFile).into(),
                item("Save", SaveNote).into(),
                item("Save as\u{2026}", SaveAs).into(),
                Entry::Separator,
                item("Import from Notepad\u{2026}", ImportFromNotepad).into(),
                Entry::Separator,
                item("Settings", OpenSettings).into(),
                Entry::Separator,
                item("Exit", Quit).into(),
            ],
            1 => {
                // The note's selection and history are kept while focus is elsewhere, e.g. in
                // the find bar after Replace all, so they can be used from there too.
                let editor = self.editor.read(cx);
                let engine = editor.editor();
                let writable = !editor.is_read_only();
                let selected = !engine.selection().is_empty();
                vec![
                    edit("Undo", Undo)
                        .enabled(writable && engine.can_undo())
                        .into(),
                    edit("Redo", Redo)
                        .enabled(writable && engine.can_redo())
                        .into(),
                    Entry::Separator,
                    edit("Cut", Cut).enabled(writable && selected).into(),
                    edit("Copy", Copy).enabled(selected).into(),
                    edit("Paste", Paste).enabled(writable).into(),
                    edit("Delete", Delete).enabled(writable && selected).into(),
                    Entry::Separator,
                    item("Find", FindInNote).into(),
                    item("Find next", FindNext).into(),
                    item("Find previous", FindPrevious).into(),
                    item("Replace", ReplaceInNote).into(),
                    item("Go to", GoToLine).into(),
                    Entry::Separator,
                    edit("Select all", SelectAll).into(),
                ]
            }
            _ => vec![
                submenu(
                    "Zoom",
                    vec![
                        item("Zoom in", ZoomIn).into(),
                        item("Zoom out", ZoomOut).into(),
                        item("Restore default zoom", ResetZoom).into(),
                    ],
                )
                .into(),
                item("Status bar", ToggleStatusBar)
                    .checked(!settings::get(cx).status_bar_hidden)
                    .into(),
                item("Word wrap", ToggleWordWrap)
                    .checked(self.editor.read(cx).soft_wrap())
                    .into(),
                item("Middle-click scrolling", ToggleMiddleClickScroll)
                    .checked(settings::middle_click_scroll(cx))
                    .into(),
                item("Spell check", ToggleSpellCheck)
                    .checked(self.editor.read(cx).spell_check())
                    .enabled(spelling::is_available(cx))
                    .into(),
                item("Autocorrect", ToggleAutocorrect)
                    .checked(self.editor.read(cx).autocorrect())
                    .enabled(spelling::is_available(cx) && self.editor.read(cx).spell_check())
                    .into(),
                item("Auto-replace symbols", ToggleAutoReplace)
                    .checked(self.editor.read(cx).auto_replace())
                    .into(),
                {
                    let options = self.editor.read(cx).markdown_options();
                    let entries = markdown_toggles()
                        .into_iter()
                        .map(|(option, action)| {
                            boxed_item(option.label(), action)
                                .checked(options.get(option))
                                .into()
                        })
                        .collect();
                    submenu("Markdown Extensions", entries).into()
                },
                edit("Source mode", ToggleSourceMode)
                    .checked(self.editor.read(cx).source_mode())
                    .into(),
                {
                    let markdown = self.editor.read(cx).is_markdown();
                    let entries = vec![
                        edit("Fold section", FoldSection).enabled(markdown).into(),
                        edit("Unfold section", UnfoldSection)
                            .enabled(markdown)
                            .into(),
                        Entry::Separator,
                        edit("Fold all", FoldAll).enabled(markdown).into(),
                        edit("Unfold all", UnfoldAll).enabled(markdown).into(),
                    ];
                    submenu("Folding", entries).into()
                },
                submenu("Images", self.image_entries(cx)).into(),
                item("Sidebar", ToggleSidebar)
                    .checked(self.sidebar_shown)
                    .into(),
            ],
        }
    }

    /// View > Images: which images the open document shows (ADR 0200), as the status bar's
    /// Images menu offers it, for the keyboard.
    fn image_entries(&self, cx: &App) -> Vec<Entry> {
        let editor = self.editor.read(cx);
        let (choice, mode) = (editor.image_choice(), editor.image_mode());
        let markdown = editor.is_markdown();
        let mut entries = vec![
            item(
                settings::default_image_mode(cx).default_label(),
                ImagesDefault,
            )
            .checked(choice.is_none())
            .enabled(markdown)
            .into(),
            item("None", ImagesNone)
                .checked(choice == Some(ImageMode::None))
                .enabled(markdown)
                .into(),
            item("Local", ImagesLocal)
                .checked(choice == Some(ImageMode::Local))
                .enabled(markdown)
                .into(),
        ];
        if crate::web_images::AVAILABLE {
            entries.push(
                item("Networked", ImagesNetworked)
                    .checked(choice == Some(ImageMode::Networked))
                    .enabled(markdown)
                    .into(),
            );
        }
        entries.push(Entry::Separator);
        let web = editor.image_summary().web;
        entries.push(
            item("Reload images", ReloadImages)
                .enabled(markdown && mode == ImageMode::Networked && web)
                .into(),
        );
        entries
    }

    /// The key bound to the item's action where the note has focus (window-wide keys work there
    /// too), as Windows writes it.
    fn shortcut(&self, item: &Item, window: &Window, cx: &App) -> Option<String> {
        let Command::Action(action) = &item.command else {
            return None;
        };
        menu::shortcut(action.as_ref(), &self.editor.focus_handle(cx), window)
    }

    // --- Opening and closing ---

    /// Opens menu `index`, or switches to it if another is open. From the keyboard, its first
    /// item is highlighted.
    pub fn open(
        &mut self,
        index: usize,
        from_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.open.is_none() {
            self.open = Some(OpenMenu {
                index,
                highlighted: None,
                submenu: None,
                restore_focus: window.focused(cx).map(|focus| focus.downgrade()),
                // Another window or a shortcut (Ctrl+N) took focus. Focus is put back only when
                // the window was left, for when the user comes back.
                _blur: cx.on_blur(&self.focus_handle, window, |this, window, cx| {
                    this.close(!window.is_window_active(), window, cx)
                }),
            });
            window.focus(&self.focus_handle, cx);
        }
        self.switch(index, from_keyboard, cx);
    }

    fn switch(&mut self, index: usize, from_keyboard: bool, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        open.index = index;
        open.highlighted = None;
        open.submenu = None;
        if from_keyboard {
            let first = next_enabled(&self.entries(cx), None, true);
            if let Some(open) = &mut self.open {
                open.highlighted = first;
            }
        }
        cx.notify();
    }

    /// Makes the open menu put focus in the note when it closes, rather than back where it was:
    /// that is going away. Its commands then run from the note too; from something no longer
    /// shown, they would reach none of the window's handlers.
    pub fn return_focus_to_note(&mut self) {
        if let Some(open) = &mut self.open {
            open.restore_focus = None;
        }
    }

    /// Closes the menu, putting focus back where it was if `restore_focus`.
    fn close(&mut self, restore_focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = self.open.take() {
            if restore_focus {
                let focus = open.restore_focus.and_then(|focus| focus.upgrade());
                window.focus(&focus.unwrap_or_else(|| self.editor.focus_handle(cx)), cx);
            }
            cx.notify();
        }
    }

    /// Runs item `ix` of the menu (`sub` of its submenu) if it is enabled.
    fn run(&mut self, ix: usize, sub: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let entries = self.entries(cx);
        let item = enabled_item(&entries, ix).and_then(|item| match (sub, item.submenu()) {
            (None, _) => Some(item),
            (Some(sub), Some(entries)) => enabled_item(entries, sub),
            (Some(_), None) => None,
        });
        let Some((Command::Action(action), on_note)) =
            item.map(|item| (&item.command, item.on_note))
        else {
            return;
        };
        // Focus first: the action goes where its key would have gone, or to the note.
        self.close(!on_note, window, cx);
        if on_note {
            window.focus(&self.editor.focus_handle(cx), cx);
        }
        window.dispatch_action(action.boxed_clone(), cx);
    }

    /// Shows the submenu of item `ix`, highlighting its first item when asked from the keyboard.
    fn enter_submenu(&mut self, ix: usize, from_keyboard: bool, cx: &mut Context<Self>) {
        let entries = self.entries(cx);
        let Some(submenu) = enabled_item(&entries, ix).and_then(Item::submenu) else {
            return;
        };
        let highlighted = from_keyboard
            .then(|| next_enabled(submenu, None, true))
            .flatten();
        if let Some(open) = &mut self.open {
            open.highlighted = Some(ix);
            open.submenu = Some(Submenu { highlighted });
            cx.notify();
        }
    }

    // --- Keyboard ---

    /// The keyboard is in the submenu: one of its items is highlighted.
    fn in_submenu(&self) -> bool {
        self.open
            .as_ref()
            .and_then(|open| open.submenu.as_ref())
            .is_some_and(|submenu| submenu.highlighted.is_some())
    }

    fn move_highlight(&mut self, forward: bool, cx: &mut Context<Self>) {
        let entries = self.entries(cx);
        let in_submenu = self.in_submenu();
        let Some(open) = &mut self.open else {
            return;
        };
        if in_submenu {
            let submenu = open
                .highlighted
                .and_then(|ix| enabled_item(&entries, ix))
                .and_then(Item::submenu);
            if let (Some(entries), Some(state)) = (submenu, &mut open.submenu) {
                state.highlighted = next_enabled(entries, state.highlighted, forward);
            }
        } else {
            open.submenu = None;
            open.highlighted = next_enabled(&entries, open.highlighted, forward);
        }
        cx.notify();
    }

    fn select_previous(&mut self, _: &SelectPreviousItem, _: &mut Window, cx: &mut Context<Self>) {
        self.move_highlight(false, cx);
    }

    fn select_next(&mut self, _: &SelectNextItem, _: &mut Window, cx: &mut Context<Self>) {
        self.move_highlight(true, cx);
    }

    fn previous_menu(&mut self, _: &PreviousMenu, _: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        if open.submenu.take().is_some() {
            cx.notify();
        } else {
            let index = (open.index + TITLES.len() - 1) % TITLES.len();
            self.switch(index, true, cx);
        }
    }

    fn next_menu(&mut self, _: &NextMenu, _: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        let (index, highlighted) = (open.index, open.highlighted);
        if !self.in_submenu()
            && let Some(ix) = highlighted
            && enabled_item(&self.entries(cx), ix).is_some_and(|item| item.submenu().is_some())
        {
            self.enter_submenu(ix, true, cx);
        } else {
            self.switch((index + 1) % TITLES.len(), true, cx);
        }
    }

    fn activate(&mut self, _: &ActivateItem, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        let Some(ix) = open.highlighted else {
            return;
        };
        if self.in_submenu() {
            let sub = open
                .submenu
                .as_ref()
                .and_then(|submenu| submenu.highlighted);
            self.run(ix, sub, window, cx);
        } else if enabled_item(&self.entries(cx), ix).is_some_and(|item| item.submenu().is_some()) {
            self.enter_submenu(ix, true, cx);
        } else {
            self.run(ix, None, window, cx);
        }
    }

    fn close_menu(&mut self, _: &CloseMenu, window: &mut Window, cx: &mut Context<Self>) {
        match &mut self.open {
            Some(open) if open.submenu.is_some() => {
                open.submenu = None;
                cx.notify();
            }
            _ => self.close(true, window, cx),
        }
    }

    // --- Pointer ---

    fn hover_item(&mut self, ix: usize, hovered: bool, cx: &mut Context<Self>) {
        let entries = self.entries(cx);
        let Some(open) = &mut self.open else {
            return;
        };
        let has_submenu = enabled_item(&entries, ix).is_some_and(|item| item.submenu().is_some());
        if hovered && open.highlighted != Some(ix) {
            open.highlighted = Some(ix);
            open.submenu = has_submenu.then(Submenu::default);
        } else if !hovered && open.highlighted == Some(ix) && open.submenu.is_none() {
            // A submenu stays while the pointer moves over to it.
            open.highlighted = None;
        }
        cx.notify();
    }

    fn hover_submenu_item(&mut self, sub: usize, hovered: bool, cx: &mut Context<Self>) {
        if let Some(submenu) = self.open.as_mut().and_then(|open| open.submenu.as_mut()) {
            if hovered {
                submenu.highlighted = Some(sub);
            } else if submenu.highlighted == Some(sub) {
                submenu.highlighted = None;
            }
            cx.notify();
        }
    }

    // --- Rendering ---

    fn render_title(
        &self,
        index: usize,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let title = TITLES[index];
        let is_open = self.open.as_ref().is_some_and(|open| open.index == index);
        let pressed = theme.foreground.opacity(0.08);
        let hovered = theme.foreground.opacity(0.05);
        div()
            .id(title)
            .debug_selector(move || format!("menu:{title}"))
            .role(Role::MenuItem)
            .aria_label(title)
            .aria_expanded(is_open)
            .a11y_keys(MENU_KEYS[index])
            .a11y_node(|node| node.set_has_popup(accesskit::HasPopup::Menu))
            // Opened by the mouse below; a screen reader expands or clicks it instead.
            .when(window.is_a11y_active(), |title| {
                let action = |open: Option<bool>| {
                    let this = cx.entity().downgrade();
                    move |_: Option<&accesskit::ActionData>, window: &mut Window, cx: &mut App| {
                        this.update(cx, |this, cx| {
                            let is_open = this.open.as_ref().is_some_and(|o| o.index == index);
                            match open.unwrap_or(!is_open) {
                                true if !is_open => this.open(index, true, window, cx),
                                false if is_open => this.close(true, window, cx),
                                _ => {}
                            }
                        })
                        .ok();
                    }
                };
                title
                    .on_a11y_action(accesskit::Action::Click, action(None))
                    .on_a11y_action(accesskit::Action::Expand, action(Some(true)))
                    .on_a11y_action(accesskit::Action::Collapse, action(Some(false)))
            })
            .relative()
            .h(px(24.))
            .px(px(10.))
            .flex()
            .items_center()
            .rounded(px(4.))
            .map(|title| {
                if is_open {
                    title.bg(pressed)
                } else {
                    title.hover(move |style| style.bg(hovered))
                }
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    // Not also focusing the window's root, or closing the menu just opened.
                    window.prevent_default();
                    cx.stop_propagation();
                    if this.open.as_ref().is_some_and(|open| open.index == index) {
                        this.close(true, window, cx);
                    } else {
                        this.open(index, false, window, cx);
                    }
                }),
            )
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered && this.open.as_ref().is_some_and(|open| open.index != index) {
                    this.switch(index, false, cx);
                }
            }))
            .child(title)
            .when(is_open, |title| {
                title.child(
                    div().absolute().left_0().top(relative(1.)).child(
                        deferred(
                            anchored()
                                .offset(point(px(0.), px(3.)))
                                .snap_to_window_with_margin(px(8.))
                                .child(self.render_menu(theme, window, cx)),
                        )
                        .with_priority(2),
                    ),
                )
            })
            .into_any_element()
    }

    fn render_menu(
        &self,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<gpui::Div> {
        let Some(open) = &self.open else {
            return div().id("menu");
        };
        let entries = self.entries(cx);
        let submenu = open.submenu.as_ref();
        let check_column = has_checks(&entries);
        let rows = entries.iter().enumerate().map(|(ix, entry)| {
            let Entry::Item(item) = entry else {
                return separator(theme).into_any_element();
            };
            let highlighted = open.highlighted == Some(ix);
            let in_submenu = submenu.is_some_and(|submenu| submenu.highlighted.is_some());
            self.render_item(item, highlighted, check_column, theme, window, cx)
                // The item a screen reader reads as focused, unless one of its submenu's is.
                .when(highlighted && !in_submenu, |row| {
                    row.aria_active_descendant()
                })
                .when(item.submenu().is_some(), |row| {
                    let row = row.aria_expanded(highlighted && submenu.is_some());
                    if !window.is_a11y_active() {
                        return row;
                    }
                    // A screen reader opens and closes the submenu as Right and Left do.
                    let (this, other) = (cx.entity().downgrade(), cx.entity().downgrade());
                    row.on_a11y_action(accesskit::Action::Expand, move |_, _, cx| {
                        this.update(cx, |this, cx| this.enter_submenu(ix, true, cx))
                            .ok();
                    })
                    .on_a11y_action(
                        accesskit::Action::Collapse,
                        move |_, _, cx| {
                            other
                                .update(cx, |this, cx| {
                                    if let Some(open) = &mut this.open {
                                        open.submenu = None;
                                        cx.notify();
                                    }
                                })
                                .ok();
                        },
                    )
                })
                .when(item.enabled, |row| {
                    row.on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        this.hover_item(ix, *hovered, cx)
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let has_submenu = enabled_item(&this.entries(cx), ix)
                            .is_some_and(|item| item.submenu().is_some());
                        if has_submenu {
                            this.enter_submenu(ix, false, cx);
                        } else {
                            this.run(ix, None, window, cx);
                        }
                    }))
                })
                .when_some(
                    item.submenu().filter(|_| highlighted).zip(submenu),
                    |row, (entries, state)| {
                        row.child(
                            div()
                                .absolute()
                                .top(px(-5.))
                                .left(relative(1.))
                                .ml(px(2.))
                                .child(self.render_submenu(
                                    (ix, item.label),
                                    entries,
                                    state,
                                    theme,
                                    window,
                                    cx,
                                )),
                        )
                    },
                )
                .into_any_element()
        });
        let rows: Vec<_> = rows.collect();
        panel("menu", TITLES[open.index], theme)
            .debug_selector(|| "menu-dropdown".into())
            .track_focus(&self.focus_handle)
            .key_context(CONTEXT)
            .on_action(cx.listener(Self::select_previous))
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::previous_menu))
            .on_action(cx.listener(Self::next_menu))
            .on_action(cx.listener(Self::activate))
            .on_action(cx.listener(Self::close_menu))
            .children(rows)
    }

    /// The submenu of the item `parent` (its index and label).
    fn render_submenu(
        &self,
        (parent, label): (usize, &'static str),
        entries: &[Entry],
        state: &Submenu,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let check_column = has_checks(entries);
        let rows = entries.iter().enumerate().map(|(ix, entry)| {
            let Entry::Item(item) = entry else {
                return separator(theme).into_any_element();
            };
            let highlighted = state.highlighted == Some(ix);
            self.render_item(item, highlighted, check_column, theme, window, cx)
                .when(highlighted, |row| row.aria_active_descendant())
                .when(item.enabled, |row| {
                    row.on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        this.hover_submenu_item(ix, *hovered, cx)
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.run(parent, Some(ix), window, cx)
                    }))
                })
                .into_any_element()
        });
        panel("submenu", label, theme).children(rows)
    }

    fn render_item(
        &self,
        item: &Item,
        highlighted: bool,
        check_column: bool,
        theme: &Theme,
        window: &Window,
        cx: &App,
    ) -> Stateful<gpui::Div> {
        let label = item.label;
        let row = menu::Row {
            id: label.into(),
            selector: format!("menu-item:{label}"),
            label: label.into(),
            shortcut: self.shortcut(item, window, cx),
            enabled: item.enabled,
            checked: item.checked,
            submenu: item.submenu().is_some(),
            strong: false,
        };
        menu::row(row, highlighted, check_column, theme)
    }
}

/// Menus with ticks keep a column for them, so that the labels line up.
fn has_checks(entries: &[Entry]) -> bool {
    entries
        .iter()
        .any(|entry| matches!(entry, Entry::Item(item) if item.checked.is_some()))
}

impl Render for MenuBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let below_bar = window.viewport_size().height - BAR_HEIGHT;
        div()
            .id("menu-bar")
            .debug_selector(|| "menu-bar".into())
            .role(Role::MenuBar)
            .relative()
            .flex_none()
            .h(BAR_HEIGHT)
            .px_1()
            .flex()
            .items_center()
            .bg(theme.surface)
            .border_b_1()
            .border_color(theme.border)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    // The bar is not a place to put focus.
                    window.prevent_default();
                    this.close(true, window, cx);
                }),
            )
            .children((0..TITLES.len()).map(|index| self.render_title(index, &theme, window, cx)))
            // While a menu is open, a click anywhere under the bar only closes it.
            .when(self.open.is_some(), |bar| {
                bar.child(
                    deferred(
                        div()
                            .id("menu-backdrop")
                            .debug_selector(|| "menu-backdrop".into())
                            .absolute()
                            .top(relative(1.))
                            .left_0()
                            .right_0()
                            .h(below_bar)
                            .occlude()
                            .on_any_mouse_down(cx.listener(
                                |this, _: &MouseDownEvent, window, cx| this.close(true, window, cx),
                            )),
                    )
                    .with_priority(1),
                )
            })
    }
}
