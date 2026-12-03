//! Bringing Notepad's unsaved tabs in as notes (ADR 0191): offered once at startup, when
//! Notepad has any, and at any time with File > Import from Notepad. The user is asked first,
//! with the system's own dialog; Notepad's files are only read.

use gpui::{AppContext, Context, PromptLevel, Window};
use scratchpad_core::{NotepadImport, NotepadTab, import_notepad_tabs, unsaved_notepad_tabs};

use super::AppWindow;
use crate::actions::ImportFromNotepad;
use crate::notes::folder_name;
use crate::{settings, toast};

/// Why the import is looked for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Asked {
    /// The app is starting and has not offered it before: quiet unless there is something.
    AtStartup,
    /// The user chose File > Import from Notepad: always says what came of it.
    ByUser,
}

impl AppWindow {
    /// At startup: offers Notepad's unsaved tabs unless that was done before.
    pub(super) fn offer_notepad_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !settings::get(cx).notepad_import_offered {
            self.look_for_notepad_tabs(Asked::AtStartup, window, cx);
        }
    }

    pub(super) fn import_from_notepad(
        &mut self,
        _: &ImportFromNotepad,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The dialog leaves focus where it is: the settings would stay over the note.
        self.close_settings(window, cx);
        self.look_for_notepad_tabs(Asked::ByUser, window, cx);
    }

    /// Whether Notepad's tabs are being looked for, offered or imported.
    pub fn is_importing_from_notepad(&self) -> bool {
        self.notepad_import.is_some()
    }

    /// Reads Notepad's unsaved tabs in the background, then asks whether to import them. One
    /// run at a time: asking again while one runs does nothing.
    fn look_for_notepad_tabs(&mut self, asked: Asked, window: &mut Window, cx: &mut Context<Self>) {
        if self.notepad_import.is_some() {
            return;
        }
        let Some(dir) = self.notepad_tab_dir.clone() else {
            if asked == Asked::ByUser {
                toast::show_error("Notepad's tabs cannot be read here.", cx);
            }
            return;
        };
        let scan = cx.background_spawn(async move { unsaved_notepad_tabs(&dir) });
        self.notepad_import = Some(cx.spawn_in(window, async move |this, cx| {
            let tabs = scan.await;
            let answer = this.update_in(cx, |this, window, cx| {
                if tabs.is_empty() {
                    this.notepad_import = None;
                    if asked == Asked::ByUser {
                        toast::show_message("Notepad has no unsaved tabs to import.", cx);
                    }
                    settings::update(cx, |config| config.notepad_import_offered = true);
                    return None;
                }
                let (message, detail) = question(&tabs);
                Some(window.prompt(
                    PromptLevel::Info,
                    &message,
                    Some(&detail),
                    &["Import", "Not now"],
                    cx,
                ))
            });
            let Ok(Some(answer)) = answer else {
                return;
            };
            // Escape and the close button answer Not now. A dialog gone with its window is no
            // answer: then it is offered again next time.
            let Ok(answer) = answer.await else {
                this.update(cx, |this, _| this.notepad_import = None).ok();
                return;
            };
            let location = this.update(cx, |this, cx| {
                settings::update(cx, |config| config.notepad_import_offered = true);
                if answer != 0 {
                    this.notepad_import = None;
                    return None;
                }
                Some(this.notes.read(cx).location().clone())
            });
            let Ok(Some(location)) = location else {
                return;
            };
            let importing = cx.background_spawn(async move {
                let store = location.open_writable()?;
                scratchpad_core::Result::Ok(import_notepad_tabs(&store, &tabs))
            });
            let imported = importing.await;
            this.update(cx, |this, cx| {
                this.notepad_import = None;
                match imported {
                    Ok(import) => {
                        if !import.imported.is_empty() {
                            this.notes.update(cx, |notes, cx| notes.refresh(cx));
                        }
                        report(&import, cx);
                    }
                    Err(error) => {
                        let folder = folder_name(&this.notes.read(cx).location().dir);
                        toast::show_file_error(&folder, &error, cx);
                    }
                }
            })
            .ok();
        }));
    }
}

/// The question about importing `tabs` and its explanation.
fn question(tabs: &[NotepadTab]) -> (String, String) {
    let message = match tabs.len() {
        1 => "Bring your unsaved Notepad tab into Scratchpad?".to_owned(),
        _ => "Bring your unsaved Notepad tabs into Scratchpad?".to_owned(),
    };
    let found = match tabs.len() {
        1 => "Notepad has a tab whose text is not saved in a file".to_owned(),
        count => format!("Notepad has {count} tabs whose text is not saved in a file"),
    };
    let detail = format!(
        "{found}. Each becomes a note here, dated when it was last changed. Notepad keeps its \
         tabs as they are."
    );
    (message, detail)
}

/// Says what the import did.
fn report(import: &NotepadImport, cx: &mut Context<AppWindow>) {
    let notes = |count: usize| match count {
        1 => "1 note".to_owned(),
        count => format!("{count} notes"),
    };
    let mut message = match import.imported.len() {
        0 => "Nothing new to import from Notepad".to_owned(),
        count => format!("Imported {} from Notepad", notes(count)),
    };
    if import.already_there > 0 {
        let already = match import.already_there {
            1 => "1 tab was already a note".to_owned(),
            count => format!("{count} tabs were already notes"),
        };
        message = format!("{message}; {already}");
    }
    message.push('.');
    if import.failed.is_empty() {
        toast::show_message(message, cx);
    } else {
        let failed = match import.failed.len() {
            1 => "1 tab could not be imported".to_owned(),
            count => format!("{count} tabs could not be imported"),
        };
        let scratchpad_core::Error::Io { source, .. } = &import.failed[0];
        let why = toast::describe(source);
        toast::show_error(format!("{message} {failed}. {why}"), cx);
    }
}
