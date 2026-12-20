//! The open note's lifecycle: loading it into the editor, autosave, giving new notes a file,
//! keeping file names in step with titles, changes made by other programs and crash recovery
//! (PLAN §7, §9, §30, §40, §44, §56). See ADRs 0060-0064 and 0066. Files opened from outside
//! the notes folder get the same guarantees (ADR 0145), and Save As writes a copy elsewhere
//! (ADR 0146).
//!
//! [`Session`] follows the notes model's [`NotesEvent`]s and the editor's
//! [`EditorEvent::Changed`]. Every file operation goes through one ordered queue (see
//! [`writer`]), so the editor never waits for the disk and the disk never sees writes out of
//! order.

mod watch;
mod writer;

use std::collections::VecDeque;
use std::mem;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui::{AppContext, Context, Entity, Focusable, Subscription, Task, Window};
use scratchpad_core::{
    FileLimits, Note, NoteEvent, NoteText, RecoveryStore, UNTITLED, is_note_path,
    sanitize_file_stem, title_from_content,
};
use scratchpad_editor::{Buffer, TextSnapshot};

use crate::app::Storage;
use crate::editor_view::{EditorEvent, EditorView};
use crate::notes::{DraftId, Notes, NotesEvent, same_file, title_of};
use crate::{settings, toast};
pub use watch::POLL_INTERVAL;
use writer::{Job, Loaded, Moved, Outcome, Running, SaveText, TooLarge, Writer};

/// Quiet time after the last edit before the note is saved (PLAN §7).
pub const AUTOSAVE_DELAY: Duration = Duration::from_millis(300);
/// The longest a change waits for a save while the user keeps typing without pausing.
pub const MAX_AUTOSAVE_DELAY: Duration = Duration::from_secs(2);
/// While the user keeps typing, unsaved text goes to a recovery snapshot this often, so a crash
/// loses at most about this much typing; a pause saves it sooner (PLAN §40, ADR 0064).
pub const SNAPSHOT_INTERVAL: Duration = Duration::from_millis(500);
/// Quiet time after changes by other programs before the note list is re-read.
const REFRESH_DELAY: Duration = Duration::from_millis(250);
/// Titles are looked for this far into a note, so a keystroke never scans a huge document.
const TITLE_SEARCH_LINES: usize = 200;
/// Recovery snapshots of new notes that have no file yet are keyed by a path in the notes
/// folder starting with this; it is hidden and not `.md`, so it can never be a note.
const DRAFT_KEY_PREFIX: &str = ".draft-";
/// What a new note starts with: an empty heading for the title.
const NEW_NOTE_TEXT: &str = "# ";

/// What the editor shows.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    None,
    /// Being read; the editor is read-only and still shows the previous note.
    Loading(PathBuf),
    /// A new note without a file; `key` names its recovery snapshot.
    Draft {
        id: DraftId,
        key: PathBuf,
    },
    Note(PathBuf),
}

/// The note in the editor and how it relates to its file.
struct Document {
    target: Target,
    /// Edits not yet handed to the writer (or whose save failed).
    dirty: bool,
    /// The note's content as we last read or wrote it, to tell other programs' changes from
    /// our own saves.
    disk_text: Arc<str>,
    /// The title as loaded or as last renamed to. The file is renamed only when the title line
    /// is changed (ADR 0061).
    title: Option<String>,
    notice: Option<DocumentNotice>,
    /// A recovery snapshot of this note may exist.
    snapshot: bool,
    /// The next save writes even if the file changed since we last read or wrote it: the user
    /// chose their version.
    overwrite: bool,
    /// A file from outside the notes folder, or one in it that is not a note: it is never
    /// renamed after its title and is not in the note list (ADR 0145).
    external: bool,
}

impl Document {
    fn new(target: Target) -> Self {
        Self {
            target,
            dirty: false,
            disk_text: Arc::from(""),
            title: None,
            notice: None,
            snapshot: false,
            overwrite: false,
            external: false,
        }
    }

    fn is_note(&self, path: &Path) -> bool {
        matches!(&self.target, Target::Note(open) if open == path)
    }
}

/// Something about the open note that needs a decision before it is saved.
#[derive(Clone, Debug, PartialEq, Eq)]
enum DocumentNotice {
    /// Not valid UTF-8: read-only until the user agrees to replace the unreadable bytes.
    NotUtf8,
    /// Another program changed the file while there were unsaved edits. `lossy`: their
    /// version is not valid UTF-8.
    Conflict { disk: Arc<str>, lossy: bool },
    /// Another program deleted the file.
    Deleted,
    /// Too large to edit: open read-only, without Markdown, spell check or saving (ADR 0193).
    /// `changed`: another program changed it since it was read.
    TooLarge { file: TooLarge, changed: bool },
}

/// What the notice bar above the editor shows, most urgent first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    /// The file is too large to edit and is shown read-only; `bytes` is its size, `shown` how
    /// much of its start is shown when not all, and `changed` whether another program changed
    /// it since.
    TooLarge {
        bytes: u64,
        shown: Option<u64>,
        changed: bool,
    },
    NotUtf8,
    ChangedOnDisk,
    DeletedOnDisk,
    /// Unsaved text from a run that crashed. `title` is the note's, or the new note's first
    /// line.
    Recovered {
        title: String,
        new_note: bool,
    },
}

/// The buttons of the notice bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    EditAnyway,
    KeepMine,
    LoadDisk,
    KeepDeleted,
    CloseDeleted,
    Restore,
    Discard,
    /// Reads a file too large to edit again, after another program changed it.
    Reload,
}

/// Unsaved text offered like recovered text.
struct Offer {
    /// The note it belongs to, or a new note's draft key.
    note_path: PathBuf,
    text: Arc<str>,
    /// The recovery snapshot that holds it: its note's, until the note's own saves or
    /// snapshots would replace that; then one of its own (see [`Session::enqueue`]).
    key: PathBuf,
}

/// How far Save As has got (ADR 0146).
#[derive(Clone, Debug, PartialEq, Eq)]
enum SaveAs {
    /// The dialog is open.
    Picking,
    /// The text is being written to this file; the editor is read-only meanwhile.
    Writing(PathBuf),
}

/// Recovered text waiting for its note (or a new note) to open.
struct Restore {
    offer: Offer,
    /// Into its note; otherwise into a new note.
    into_note: bool,
}

pub struct Session {
    notes: Entity<Notes>,
    editor: Entity<EditorView>,
    notes_dir: PathBuf,
    recovery: Option<RecoveryStore>,
    doc: Document,
    writer: Writer,
    autosave: Option<Task<()>>,
    /// When the oldest unsaved edit must be saved by, however busy the typing.
    autosave_deadline: Option<Instant>,
    snapshot_timer: Option<Task<()>>,
    refresh: Option<Task<()>>,
    /// Unsaved text from crashed runs, or that could not be saved to a note the user left,
    /// offered one at a time.
    recovered: VecDeque<Offer>,
    restore: Option<Restore>,
    /// Counts the draft keys made, so two made at the same moment differ.
    draft_keys: u64,
    /// Called once the first note (or new note) is in the editor, to log startup timing.
    first_load: Option<Box<dyn FnOnce()>>,
    /// Watches the notes folder; `None` when [`Storage::watch`] is off.
    watcher: Option<Task<()>>,
    /// Watches the open file from outside the notes folder.
    file_watcher: Option<Task<()>>,
    save_as: Option<SaveAs>,
    file_limits: FileLimits,
    /// A note being opened from a search hit, and the query to select in it once it is read.
    reveal: Option<(PathBuf, String)>,
    _find_recovered: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl Session {
    pub fn new(
        notes: Entity<Notes>,
        editor: Entity<EditorView>,
        storage: &Storage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // Nothing is open until the notes model opens something.
        editor.update(cx, |editor, cx| editor.set_read_only(true, cx));
        let subscriptions = vec![
            cx.subscribe_in(&notes, window, Self::on_notes_event),
            cx.subscribe(&editor, |this, _, event: &EditorEvent, cx| match event {
                EditorEvent::Changed => this.edited(cx),
            }),
            // GPUI reports switching to another window as the window losing activation.
            cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() {
                    this.flush(cx);
                }
            }),
        ];
        let recovery = storage.recovery_dir.clone().map(RecoveryStore::new);
        let find_recovered = recovery
            .clone()
            .map(|recovery| Self::find_recovered(recovery, cx));
        let watcher = storage
            .watch
            .then(|| watch::start_folder(storage.notes.dir.clone(), cx));
        Self {
            notes,
            editor,
            notes_dir: storage.notes.dir.clone(),
            recovery,
            doc: Document::new(Target::None),
            writer: Writer::default(),
            autosave: None,
            autosave_deadline: None,
            snapshot_timer: None,
            refresh: None,
            recovered: VecDeque::new(),
            restore: None,
            draft_keys: 0,
            first_load: None,
            watcher,
            file_watcher: None,
            save_as: None,
            file_limits: storage.file_limits,
            reveal: None,
            _find_recovered: find_recovered,
            _subscriptions: subscriptions,
        }
    }

    /// Whether the open note has edits that are not on disk yet (or not handed to the writer).
    pub fn is_dirty(&self) -> bool {
        self.doc.dirty
    }

    /// Whether the open document is a file from outside the notes folder (ADR 0145).
    pub fn is_external(&self) -> bool {
        self.doc.external
    }

    /// Whether a file operation is running on a background thread, for tests that interleave
    /// with one.
    #[doc(hidden)]
    pub fn is_writing(&self) -> bool {
        self.writer.running.is_some()
    }

    /// Calls `callback` once, when the first note opened is in the editor.
    pub fn on_first_load(&mut self, callback: impl FnOnce() + 'static) {
        self.first_load = Some(Box::new(callback));
    }

    /// Selects the first occurrence of `query` in the note at `path`: now if it is open, or
    /// once it is read if it is being opened. A search hit chosen in the sidebar leads to the
    /// match, not just to the note.
    pub fn reveal_in(&mut self, path: &Path, query: &str, cx: &mut Context<Self>) {
        let query = query.split_whitespace().collect::<Vec<_>>().join(" ");
        if query.is_empty() {
            return;
        }
        match &self.doc.target {
            Target::Note(open) if open == path => {
                self.editor
                    .update(cx, |editor, cx| editor.select_first_occurrence(&query, cx));
            }
            Target::Loading(loading) if loading == path => {
                self.reveal = Some((path.to_owned(), query));
            }
            _ => {}
        }
    }

    /// The decisions waiting for the user.
    /// The document the editor shows, once it is read: the file of a note or of a file from
    /// outside the notes folder, or a new note.
    pub fn document(&self) -> Option<Result<&Path, DraftId>> {
        match &self.doc.target {
            Target::Note(path) => Some(Ok(path)),
            Target::Draft { id, .. } => Some(Err(*id)),
            Target::Loading(_) | Target::None => None,
        }
    }

    pub fn notices(&self) -> Vec<Notice> {
        let document = self.doc.notice.as_ref().map(|notice| match notice {
            DocumentNotice::NotUtf8 => Notice::NotUtf8,
            DocumentNotice::Conflict { .. } => Notice::ChangedOnDisk,
            DocumentNotice::Deleted => Notice::DeletedOnDisk,
            DocumentNotice::TooLarge { file, changed } => Notice::TooLarge {
                bytes: file.bytes,
                shown: file.shown,
                changed: *changed,
            },
        });
        let recovered = self.recovered.front().map(|offer| {
            let new_note = is_draft_key(&offer.note_path);
            let title = if new_note {
                title_from_content(&offer.text).unwrap_or_else(|| UNTITLED.to_owned())
            } else {
                name_of(&offer.note_path)
            };
            Notice::Recovered { title, new_note }
        });
        document.into_iter().chain(recovered).collect()
    }

    fn on_notes_event(
        &mut self,
        _: &Entity<Notes>,
        event: &NotesEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            NotesEvent::OpenNote(path) => {
                self.leave(cx);
                self.open(path.clone(), false, cx);
            }
            NotesEvent::OpenFile(path) => {
                self.leave(cx);
                self.open(path.clone(), true, cx);
            }
            NotesEvent::OpenDraft(id) => {
                self.leave(cx);
                self.start_draft(*id, window, cx);
            }
            NotesEvent::Renamed { from, to } => self.renamed(from, to, cx),
            NotesEvent::Deleted(path) => self.deleted(path, cx),
        }
    }

    /// Saves the open note before another one opens. Text that cannot go to a file is offered
    /// like recovered text: edits waiting for the user's decision about a change by another
    /// program (the question goes with the note, and their snapshot alone would be removed by
    /// the note's next save), and a new note whose file could not be created (its snapshot
    /// alone would only be offered after a restart).
    fn leave(&mut self, cx: &mut Context<Self>) {
        self.flush(cx);
        if !self.doc.dirty {
            return;
        }
        let undecided = matches!(
            self.doc.notice,
            Some(DocumentNotice::Conflict { .. } | DocumentNotice::Deleted)
        );
        let key = match &self.doc.target {
            Target::Note(path) if undecided => path.clone(),
            // Still a draft after the flush: creating its file failed.
            Target::Draft { key, .. } => key.clone(),
            _ => return,
        };
        let text = self.editor.read(cx).text().into();
        self.offer_unsaved(key, text, cx);
    }

    /// Opens a note, or with `external` a file from outside the notes folder.
    fn open(&mut self, path: PathBuf, external: bool, cx: &mut Context<Self>) {
        // The previous note stays visible, read-only, until this one is read.
        self.doc = Document {
            external,
            ..Document::new(Target::Loading(path.clone()))
        };
        self.save_as = None;
        self.reveal = None;
        self.watch_file(external.then_some(&path), cx);
        self.editor
            .update(cx, |editor, cx| editor.set_read_only(true, cx));
        self.enqueue(Job::Load(path), cx);
        cx.notify();
    }

    /// Watches `file` for changes by other programs, and no other file, if the notes folder is
    /// watched ([`Storage::watch`]).
    fn watch_file(&mut self, file: Option<&Path>, cx: &mut Context<Self>) {
        self.file_watcher = file
            .filter(|_| self.watcher.is_some())
            .map(|file| watch::start_file(file.to_owned(), cx));
    }

    fn loaded(
        &mut self,
        path: PathBuf,
        result: scratchpad_core::Result<Loaded>,
        cx: &mut Context<Self>,
    ) {
        if self.doc.target != Target::Loading(path.clone()) {
            // Another note was opened meanwhile.
            return;
        }
        let external = self.doc.external;
        match result {
            Ok(loaded) => {
                let Loaded {
                    buffer,
                    disk_text,
                    lossy,
                    too_large,
                } = loaded;
                // Too large to edit: plain text, which also turns spell check off.
                let markdown = too_large.is_none() && (!external || is_markdown_file(&path));
                self.editor.update(cx, |editor, cx| {
                    editor.set_markdown(markdown, cx);
                    // Before the text: images are never fetched for a document that does not
                    // ask for it (ADR 0200).
                    let choice = settings::document_image_mode(&path, cx);
                    editor.set_image_mode(choice, settings::default_image_mode(cx), cx);
                    editor.set_buffer(buffer, cx);
                    editor.set_read_only(lossy || too_large.is_some(), cx);
                });
                let notice = match too_large {
                    Some(file) => Some(DocumentNotice::TooLarge {
                        file,
                        changed: false,
                    }),
                    None => lossy.then_some(DocumentNotice::NotUtf8),
                };
                self.doc = Document {
                    title: self.current_title(cx),
                    disk_text,
                    notice,
                    external,
                    ..Document::new(Target::Note(path.clone()))
                };
                if let Some(restore) = self
                    .restore
                    .take_if(|r| r.into_note && r.offer.note_path == path)
                {
                    self.apply_restore(restore, cx);
                }
                if let Some((_, query)) = self.reveal.take().filter(|(p, _)| *p == path) {
                    self.editor
                        .update(cx, |editor, cx| editor.select_first_occurrence(&query, cx));
                }
                if let Some(first_load) = self.first_load.take() {
                    first_load();
                }
            }
            Err(error) => {
                toast::show_file_error(&name_of(&path), &error, cx);
                self.close_document(cx);
                self.notes.update(cx, |notes, cx| match external {
                    true => notes.forget(&path, cx),
                    false => notes.refresh(cx),
                });
            }
        }
        cx.notify();
    }

    fn start_draft(&mut self, id: DraftId, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.new_draft_key();
        self.doc = Document::new(Target::Draft { id, key });
        self.save_as = None;
        self.watch_file(None, cx);
        self.editor.update(cx, |editor, cx| {
            editor.set_markdown(true, cx);
            editor.set_image_mode(None, settings::default_image_mode(cx), cx);
            // A new note starts as a heading, which the user can backspace away.
            editor.set_text(NEW_NOTE_TEXT, cx);
            editor.move_cursor_to_end(cx);
            editor.set_read_only(false, cx);
        });
        window.focus(&self.editor.focus_handle(cx), cx);
        if let Some(restore) = self.restore.take_if(|restore| !restore.into_note) {
            self.apply_restore(restore, cx);
        }
        if let Some(first_load) = self.first_load.take() {
            first_load();
        }
        cx.notify();
    }

    /// Shows nothing: the open note was deleted or could not be read.
    fn close_document(&mut self, cx: &mut Context<Self>) {
        self.doc = Document::new(Target::None);
        self.save_as = None;
        self.watch_file(None, cx);
        self.autosave = None;
        self.editor.update(cx, |editor, cx| {
            editor.set_text("", cx);
            editor.set_read_only(true, cx);
        });
        self.notes
            .update(cx, |notes, cx| notes.set_open_title(None, cx));
    }

    // --- Saving ---

    fn edited(&mut self, cx: &mut Context<Self>) {
        if matches!(self.doc.target, Target::None | Target::Loading(_)) {
            return;
        }
        self.doc.dirty = true;
        self.show_title(cx);
        self.schedule_autosave(cx);
        if self.snapshot_timer.is_none() {
            let timer = cx.background_executor().timer(SNAPSHOT_INTERVAL);
            self.snapshot_timer = Some(cx.spawn(async move |this, cx| {
                timer.await;
                this.update(cx, |this, cx| this.snapshot_unsaved(cx)).ok();
            }));
        }
    }

    /// Keeps edits that are not saved yet in a recovery snapshot: release builds abort on a
    /// panic, so only what is on disk survives a crash (ADR 0064).
    fn snapshot_unsaved(&mut self, cx: &mut Context<Self>) {
        self.snapshot_timer = None;
        let key = match &self.doc.target {
            Target::Note(path) => path.clone(),
            Target::Draft { key, .. } => key.clone(),
            Target::None | Target::Loading(_) => return,
        };
        if self.doc.dirty {
            self.keep_in_snapshot(key, cx);
        }
    }

    /// Writes the editor's text to the recovery snapshot `key`.
    fn keep_in_snapshot(&mut self, key: PathBuf, cx: &mut Context<Self>) {
        self.doc.snapshot = true;
        let text = SaveText::snapshot(self.text_snapshot(cx));
        self.enqueue(Job::Snapshot { key, text }, cx);
    }

    /// The editor's text for a save or a recovery snapshot. These run while the user types, so
    /// the text is not copied here (megabytes for a large note) but serialized by the writer,
    /// off the UI thread.
    fn text_snapshot(&self, cx: &Context<Self>) -> TextSnapshot {
        self.editor.read(cx).editor().buffer().snapshot()
    }

    /// Saves after [`AUTOSAVE_DELAY`] without edits, or [`MAX_AUTOSAVE_DELAY`] after the
    /// first unsaved edit, whichever comes first.
    fn schedule_autosave(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let deadline = *self
            .autosave_deadline
            .get_or_insert(now + MAX_AUTOSAVE_DELAY);
        let timer = cx
            .background_executor()
            .timer(AUTOSAVE_DELAY.min(deadline.saturating_duration_since(now)));
        self.autosave = Some(cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, |this, cx| this.persist(false, cx)).ok();
        }));
    }

    /// Saves now, e.g. on Ctrl+S, when switching notes or when the window loses focus. Also
    /// renames the file if the title line changed.
    pub fn flush(&mut self, cx: &mut Context<Self>) {
        self.persist(true, cx);
    }

    /// Hands unsaved edits to the writer. `flush` marks the moments the user leaves the note
    /// (or asks to save): a new note then gets its file even if its title line is unfinished,
    /// and a changed title renames the file.
    fn persist(&mut self, flush: bool, cx: &mut Context<Self>) {
        self.autosave = None;
        self.autosave_deadline = None;
        self.snapshot_timer = None;
        match self.doc.target.clone() {
            Target::Draft { id, key } => self.persist_draft(id, key, flush, cx),
            Target::Note(path) => self.persist_note(path, flush, cx),
            Target::None | Target::Loading(_) => {}
        }
    }

    fn persist_note(&mut self, path: PathBuf, flush: bool, cx: &mut Context<Self>) {
        let blocked = self.doc.notice.is_some();
        if self.doc.dirty {
            if blocked {
                // Keep the edits safe until the user decides.
                self.keep_in_snapshot(path, cx);
                return;
            }
            let text = SaveText::snapshot(self.text_snapshot(cx));
            self.doc.dirty = false;
            let expected = if mem::take(&mut self.doc.overwrite) {
                None
            } else {
                // What the file holds once the saves before this one are done.
                let pending = self.writer.pending_save(&path);
                Some(pending.unwrap_or_else(|| self.doc.disk_text.clone().into()))
            };
            self.enqueue(
                Job::Save {
                    path: path.clone(),
                    text,
                    expected,
                },
                cx,
            );
        }
        if flush && !blocked && !self.doc.external {
            let title = self.current_title(cx);
            if title.is_some() && title != self.doc.title {
                self.doc.title = title.clone();
                self.enqueue(
                    Job::Rename {
                        path,
                        title: title.unwrap_or_default(),
                    },
                    cx,
                );
            }
        }
    }

    /// A new note gets its file once its title line is finished (followed by another line) or
    /// the user leaves it; until then it lives in memory and in a recovery snapshot (ADR 0061).
    fn persist_draft(&mut self, id: DraftId, key: PathBuf, flush: bool, cx: &mut Context<Self>) {
        if !self.doc.dirty {
            return;
        }
        let editor = self.editor.read(cx);
        let text: Arc<str> = editor.text().into();
        let title = title_in(editor.editor().buffer());
        let title_finished = title_line_finished(editor.editor().buffer());
        if text.trim().is_empty() || text.trim() == "#" {
            // Nothing worth a file.
            self.doc.dirty = false;
            if self.doc.snapshot {
                self.doc.snapshot = false;
                self.enqueue(Job::RemoveSnapshot(key), cx);
            }
            return;
        }
        // During Save As it gets the file the user picks instead of one of its own.
        if !(flush || title_finished) || self.save_as.is_some() {
            self.keep_in_snapshot(key, cx);
            return;
        }
        match self
            .notes
            .update(cx, |notes, cx| notes.save_draft(id, title.as_deref(), cx))
        {
            Ok(note) => {
                let had_snapshot = self.doc.snapshot;
                self.doc = Document {
                    title,
                    ..Document::new(Target::Note(note.path.clone()))
                };
                self.notes
                    .update(cx, |notes, cx| notes.set_open_title(None, cx));
                self.enqueue(
                    Job::Save {
                        path: note.path,
                        text: text.into(),
                        expected: Some(Arc::<str>::from("").into()),
                    },
                    cx,
                );
                if had_snapshot {
                    self.enqueue(Job::RemoveSnapshot(key), cx);
                }
            }
            Err(error) => {
                let name = title.as_deref().unwrap_or(UNTITLED);
                toast::show_file_error(name, &error, cx);
                self.keep_in_snapshot(key, cx);
            }
        }
    }

    fn saved(
        &mut self,
        path: PathBuf,
        text: SaveText,
        expected: Option<SaveText>,
        result: scratchpad_core::Result<Note>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(note) => {
                if self.doc.is_note(&path) {
                    self.doc.disk_text = text.get().clone();
                    self.doc.snapshot = false;
                }
                self.notes
                    .update(cx, |notes, cx| notes.note_saved(note, cx));
            }
            Err(error) => {
                toast::show_file_error(&name_of(&path), &error, cx);
                self.writer.set_expected(&path, expected);
                if self.doc.is_note(&path) {
                    // Saved again after the next edit or flush; the text is in a snapshot.
                    self.doc.dirty = true;
                    self.doc.snapshot = true;
                } else {
                    self.offer_unsaved(path, text.get().clone(), cx);
                }
            }
        }
    }

    // --- Renames and deletes from the sidebar ---

    /// The note `path` was renamed or deleted from the sidebar while a save of `text` to it ran.
    /// The save may have brought the old file back, or found it gone and kept the text in a
    /// snapshot under the old name: both go. After a rename the text is saved again under the
    /// new name, expecting that file to hold `holds` (`None`: whatever it holds, i.e. its text
    /// from before or after the save, depending on which came first); after a delete it is
    /// dropped, as the delete asked.
    fn moved_while_saving(
        &mut self,
        path: PathBuf,
        text: SaveText,
        moved: Moved,
        holds: Option<SaveText>,
        cx: &mut Context<Self>,
    ) {
        let written = text.get().clone();
        self.enqueue(
            Job::RemoveIfUnchanged {
                path: path.clone(),
                text: written,
            },
            cx,
        );
        self.enqueue(Job::RemoveSnapshot(path), cx);
        if let Moved::Renamed(to) = moved {
            if self.writer.has_save_for(&to) {
                // Newer text, queued after the rename.
                self.writer.set_expected(&to, holds);
            } else {
                let save = Job::Save {
                    path: to,
                    text,
                    expected: holds,
                };
                self.enqueue(save, cx);
            }
        }
    }

    fn renamed(&mut self, from: &Path, to: &Path, cx: &mut Context<Self>) {
        self.writer.retarget(from, to);
        if let Some(running) = &mut self.writer.running
            && running.saving_to() == Some(from)
            && let Job::Save { path: saving, .. } = &running.job
        {
            // Back at the name it saves to (in any spelling), the save writes to the note again.
            running.moved =
                (!same_name_ignoring_case(saving, to)).then(|| Moved::Renamed(to.to_owned()));
        }
        // A load running now reads the old name, so its result would not be taken.
        let load_again = matches!(
            &self.writer.running,
            Some(Running { job: Job::Load(path), .. }) if path == from
        );
        match &mut self.doc.target {
            Target::Note(path) | Target::Loading(path) if path == from => *path = to.to_owned(),
            _ => return,
        }
        if load_again {
            self.enqueue(Job::Load(to.to_owned()), cx);
        }
        if self.doc.snapshot {
            self.enqueue(Job::RemoveSnapshot(from.to_owned()), cx);
            // Written again under the new name with the next save or snapshot.
            self.doc.dirty = true;
            self.schedule_autosave(cx);
        }
        self.show_title(cx);
    }

    /// The note is gone (to the recycle bin): its buffer is dropped unsaved, as the notes
    /// model's contract asks; a save would bring the file back.
    fn deleted(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.writer
            .retain_for(path, |job| matches!(job, Job::RemoveIfUnchanged { .. }));
        if let Some(running) = &mut self.writer.running
            && running.saving_to() == Some(path)
        {
            running.moved = Some(Moved::Deleted);
        }
        self.enqueue(Job::RemoveSnapshot(path.to_owned()), cx);
        if matches!(&self.doc.target, Target::Note(open) | Target::Loading(open) if open == path) {
            self.close_document(cx);
            cx.notify();
        }
    }

    fn rename_now(&mut self, path: PathBuf, title: String, cx: &mut Context<Self>) {
        match self
            .notes
            .update(cx, |notes, cx| notes.rename(&path, &title, cx))
        {
            // Retarget now: jobs after this one may already be queued for the old name. The
            // `Renamed` event that follows then finds nothing left to do.
            Ok(to) => self.renamed(&path, &to, cx),
            Err(error) => toast::show_file_error(&title_of(&path), &error, cx),
        }
    }

    // --- Changes by other programs ---

    /// Filesystem events from the watcher (tests inject them here). Changes to the open note
    /// are checked against the disk; others re-read the note list.
    pub fn disk_events(&mut self, events: Vec<NoteEvent>, cx: &mut Context<Self>) {
        let open = match &self.doc.target {
            // A load may have read the file before this change: checked after it.
            Target::Note(path) | Target::Loading(path) => Some(path.clone()),
            Target::Draft { .. } | Target::None => None,
        };
        let (open_changed, others): (Vec<_>, Vec<_>) = events
            .iter()
            .partition(|event| Some(event.path()) == open.as_deref());
        if let (Some(open), false) = (open, open_changed.is_empty()) {
            if let Some(DocumentNotice::TooLarge { changed, .. }) = &mut self.doc.notice {
                // Reading it again would take as long as opening it: the user decides when.
                *changed = true;
                cx.notify();
            } else {
                self.enqueue(Job::Check(open), cx);
            }
        }
        if !others.is_empty() {
            self.refresh_list(cx);
        }
    }

    fn refresh_list(&mut self, cx: &mut Context<Self>) {
        let timer = cx.background_executor().timer(REFRESH_DELAY);
        let notes = self.notes.clone();
        self.refresh = Some(cx.spawn(async move |_, cx| {
            timer.await;
            notes.update(cx, |notes, cx| notes.refresh(cx));
        }));
    }

    fn checked(
        &mut self,
        path: PathBuf,
        result: std::io::Result<Option<NoteText>>,
        cx: &mut Context<Self>,
    ) {
        if !self.doc.is_note(&path) {
            return;
        }
        let disk = match result {
            Ok(Some(disk)) => disk,
            Ok(None) => {
                self.doc.notice = Some(DocumentNotice::Deleted);
                self.refresh_list(cx);
                cx.notify();
                return;
            }
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "could not check the open note");
                return;
            }
        };
        if self.doc.notice == Some(DocumentNotice::Deleted) {
            // It came back.
            self.doc.notice = None;
        }
        let disk_text: Arc<str> = disk.text.into();
        if disk_text == self.doc.disk_text {
            // Our own save, or a change that was undone: nothing to reload.
            if matches!(self.doc.notice, Some(DocumentNotice::Conflict { .. })) {
                self.doc.notice = None;
            }
            if self.doc.dirty {
                self.schedule_autosave(cx);
            }
        } else if self.doc.dirty || self.writer.has_save_for(&path) {
            // Never overwrite either version without asking (PLAN §30).
            self.writer
                .retain_for(&path, |job| !matches!(job, Job::Save { .. }));
            self.doc.dirty = true;
            self.doc.notice = Some(DocumentNotice::Conflict {
                disk: disk_text,
                lossy: disk.lossy,
            });
            self.persist(false, cx);
            self.refresh_list(cx);
        } else {
            self.editor.update(cx, |editor, cx| {
                editor.reload_text(&disk_text, cx);
                editor.set_read_only(disk.lossy, cx);
            });
            self.doc.disk_text = disk_text;
            self.doc.title = self.current_title(cx);
            self.doc.notice = disk.lossy.then_some(DocumentNotice::NotUtf8);
            self.refresh_list(cx);
        }
        cx.notify();
    }

    /// Another program made the open note too large to edit. Without unsaved edits it is opened
    /// again, read-only; edits are kept and saved as usual, replacing that file.
    fn grew_too_large(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let unchanged = !self.doc.dirty && !self.writer.has_save_for(&path);
        if self.doc.is_note(&path) && unchanged && self.doc.notice.is_none() {
            let external = self.doc.external;
            self.open(path, external, cx);
        }
    }

    /// A save found the file changed or deleted by another program since we last read or wrote
    /// it, so it did not write (and kept the text in a snapshot instead).
    fn changed_before_save(
        &mut self,
        path: PathBuf,
        text: &SaveText,
        disk: Option<NoteText>,
        cx: &mut Context<Self>,
    ) {
        if self.doc.is_note(&path) {
            self.writer
                .retain_for(&path, |job| !matches!(job, Job::Save { .. }));
            self.doc.dirty = true;
            self.doc.snapshot = true;
            self.doc.notice = Some(match disk {
                Some(disk) => DocumentNotice::Conflict {
                    disk: disk.text.into(),
                    lossy: disk.lossy,
                },
                None => DocumentNotice::Deleted,
            });
        } else {
            self.offer_unsaved(path, text.get().clone(), cx);
        }
        self.refresh_list(cx);
        cx.notify();
    }

    // --- Decisions ---

    /// Acts on a button of the notice bar.
    pub fn choose(&mut self, choice: Choice, window: &mut Window, cx: &mut Context<Self>) {
        let notice = self.doc.notice.clone();
        match (choice, notice) {
            (Choice::EditAnyway, Some(DocumentNotice::NotUtf8)) => {
                self.doc.notice = None;
                self.editor
                    .update(cx, |editor, cx| editor.set_read_only(false, cx));
            }
            (Choice::KeepMine, Some(DocumentNotice::Conflict { disk, .. })) => {
                // Their version stays one undo away.
                let mine = self.editor.read(cx).text();
                self.editor.update(cx, |editor, cx| {
                    editor.replace_text(&disk, cx);
                    editor.replace_text(&mine, cx);
                });
                self.save_over_disk(cx);
            }
            (Choice::KeepDeleted, Some(DocumentNotice::Deleted)) => self.save_over_disk(cx),
            (Choice::LoadDisk, Some(DocumentNotice::Conflict { disk, lossy })) => {
                // Like opening it: their version is read-only if not valid UTF-8 (ADR 0066).
                self.doc.notice = lossy.then_some(DocumentNotice::NotUtf8);
                self.doc.dirty = false;
                // My version stays one undo away.
                self.editor.update(cx, |editor, cx| {
                    editor.replace_text(&disk, cx);
                    editor.set_read_only(lossy, cx);
                });
                self.doc.disk_text = disk;
                self.doc.title = self.current_title(cx);
                if let (Target::Note(path), true) = (&self.doc.target, self.doc.snapshot) {
                    self.doc.snapshot = false;
                    self.enqueue(Job::RemoveSnapshot(path.clone()), cx);
                }
                self.show_title(cx);
            }
            (Choice::CloseDeleted, Some(DocumentNotice::Deleted)) => {
                if let Target::Note(path) = self.doc.target.clone() {
                    self.enqueue(Job::RemoveSnapshot(path.clone()), cx);
                    self.close_document(cx);
                    self.notes.update(cx, |notes, cx| notes.forget(&path, cx));
                }
            }
            (Choice::Reload, Some(DocumentNotice::TooLarge { .. })) => {
                if let Target::Note(path) = self.doc.target.clone() {
                    let external = self.doc.external;
                    // Freed first, so the old and new text are never in memory together.
                    self.editor.update(cx, |editor, cx| editor.set_text("", cx));
                    self.open(path, external, cx);
                }
            }
            (Choice::Restore, _) => {
                if let Some(offer) = self.recovered.pop_front() {
                    self.restore(offer, cx);
                }
            }
            (Choice::Discard, _) => {
                if let Some(offer) = self.recovered.pop_front()
                    // Then the snapshot holds the open note's unsaved text instead.
                    && !(self.doc.is_note(&offer.key) && self.doc.snapshot)
                {
                    self.enqueue(Job::RemoveSnapshot(offer.key), cx);
                }
            }
            _ => {}
        }
        window.focus(&self.editor.focus_handle(cx), cx);
        cx.notify();
    }

    /// Saves the editor's text over whatever the file holds now, or recreates it.
    fn save_over_disk(&mut self, cx: &mut Context<Self>) {
        self.doc.notice = None;
        self.doc.dirty = true;
        self.doc.overwrite = true;
        self.persist(false, cx);
    }

    // --- Crash recovery ---

    fn find_recovered(recovery: RecoveryStore, cx: &mut Context<Self>) -> Task<()> {
        // Only what instances that are gone left behind: other running instances (ADR 0155)
        // keep their snapshots.
        let scan = cx.background_spawn(async move { recovery.leftovers() });
        cx.spawn(async move |this, cx| {
            let leftovers = scan.await;
            if leftovers.is_empty() {
                return;
            }
            tracing::info!(count = leftovers.len(), "found unsaved text from a crash");
            this.update(cx, |this, cx| {
                this.recovered
                    .extend(leftovers.into_iter().map(|snapshot| Offer {
                        key: snapshot.note_path.clone(),
                        note_path: snapshot.note_path,
                        text: snapshot.text.into(),
                    }));
                cx.notify();
            })
            .ok();
        })
    }

    fn restore(&mut self, offer: Offer, cx: &mut Context<Self>) {
        let path = offer.note_path.clone();
        // A note of a folder used before the notes folder was changed is not opened from
        // there: renaming it would move it into this folder. Its text becomes a new note here.
        // Files that are not notes (and the open one) are never renamed, so they open in place.
        let open = matches!(&self.doc.target, Target::Note(p) | Target::Loading(p) if *p == path);
        let into_note = !is_draft_key(&path)
            && path.is_file()
            && (open || !is_note_path(&path) || self.notes.read(cx).note_path(&path).is_some());
        if !into_note && !is_draft_key(&path) {
            // The notice named the file; say where its text went instead.
            let name = name_of(&path);
            toast::show_error(
                format!("Restored \"{name}\" as a new note; its file was not changed."),
                cx,
            );
        }
        let restore = Restore { offer, into_note };
        if into_note && self.doc.is_note(&path) {
            self.apply_restore(restore, cx);
            return;
        }
        // Applied once the note (or the new note) is open.
        self.restore = Some(restore);
        self.notes.update(cx, |notes, cx| {
            if into_note {
                notes.open_file(&path, cx);
            } else {
                notes.new_note(cx);
            }
        });
    }

    fn apply_restore(&mut self, restore: Restore, cx: &mut Context<Self>) {
        // What it replaces stays one undo away.
        self.editor.update(cx, |editor, cx| {
            editor.replace_text(&restore.offer.text, cx);
            editor.set_read_only(false, cx);
        });
        self.doc.notice = None;
        self.doc.dirty = true;
        self.show_title(cx);
        // Saved (or snapshotted under its own key) before the old snapshot goes. The note's
        // own snapshot goes with that save.
        self.persist(false, cx);
        let Offer { note_path, key, .. } = restore.offer;
        if !(restore.into_note && key == note_path) {
            self.enqueue(Job::RemoveSnapshot(key), cx);
        }
    }

    /// Offers text that could not be saved to a note the user has left like recovered text:
    /// its snapshot alone would be removed by the note's next save. That snapshot (`key`, the
    /// note's path or a new note's key) holds `text` now, so an older offer from it goes.
    fn offer_unsaved(&mut self, key: PathBuf, text: Arc<str>, cx: &mut Context<Self>) {
        self.recovered.retain(|offer| offer.key != key);
        self.recovered.push_back(Offer {
            note_path: key.clone(),
            text,
            key,
        });
        cx.notify();
    }

    /// A key for a new note's recovery snapshot, unique in this run and across runs.
    fn new_draft_key(&mut self) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        self.draft_keys += 1;
        let name = format!("{DRAFT_KEY_PREFIX}{nanos}-{}", self.draft_keys);
        self.notes_dir.join(name)
    }

    // --- Closing ---

    /// Writes everything still pending, on this thread, before the window closes or the app
    /// quits: tasks do not run after that.
    pub fn flush_sync(&mut self, cx: &mut Context<Self>) {
        if let Some(Running {
            job: Job::Save { path, text, .. },
            moved: Some(moved),
            ..
        }) = &self.writer.running
        {
            // Its jobs run below, after the save if that is writing right now. Whether it wrote
            // is not known, so the new name may hold its text.
            let (path, text, moved) = (path.clone(), text.clone(), moved.clone());
            self.moved_while_saving(path, text, moved, None, cx);
        }
        self.persist(true, cx);
        let flushed = self.writer.flush_marker();
        // Waits for a background job that is writing right now.
        let mut flushed = flushed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut jobs = self.writer.take_unfinished(*flushed);
        // Background jobs started before now will skip themselves.
        *flushed = self.writer.next_number();
        let store = self.notes.read(cx).store().cloned();
        for ix in 0..jobs.len() {
            match jobs[ix].clone() {
                Job::Rename { path, title } => {
                    match self
                        .notes
                        .update(cx, |notes, cx| notes.rename(&path, &title, cx))
                    {
                        Ok(to) => writer::retarget(jobs[ix + 1..].iter_mut(), &path, &to),
                        Err(error) => tracing::warn!(%error, "could not rename on exit"),
                    }
                }
                Job::Load(_) | Job::Check(_) => {}
                Job::SaveAs { path, text } => {
                    let outcome = writer::run(
                        &jobs[ix],
                        store.as_ref(),
                        self.recovery.as_ref(),
                        self.file_limits,
                    );
                    if let Outcome::SavedAs(result) = outcome {
                        self.saved_as(path, text, result, cx);
                    }
                }
                job => {
                    let outcome = writer::run(
                        &job,
                        store.as_ref(),
                        self.recovery.as_ref(),
                        self.file_limits,
                    );
                    // The text is in a recovery snapshot, so it is offered on the next start;
                    // and now, in case the app goes on with another notes folder.
                    if let Job::Save { path, text, .. } = job {
                        match outcome {
                            Outcome::Saved(Err(error)) => {
                                tracing::error!(%error, "could not save while flushing");
                                toast::show_file_error(&name_of(&path), &error, cx);
                            }
                            Outcome::ChangedOnDisk(_) => {}
                            _ => continue,
                        }
                        self.offer_unsaved(path, text.get().clone(), cx);
                    }
                }
            }
        }
        self.doc.dirty = false;
    }

    // --- Changing the notes folder ---

    /// Writes everything for the current folder, on this thread, and closes the open note before
    /// the notes model switches to `dir`: saves, renames and new notes' files must land in the
    /// folder they belong to. Edits waiting for a decision about a change by another program
    /// are offered like recovered text, as when switching notes. See ADR 0081.
    pub fn change_folder(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        if self.doc.external {
            // Not a note of either folder: it stays open, edits waiting for a decision too.
            let undecided = self.doc.dirty && self.doc.notice.is_some();
            self.flush_sync(cx);
            self.doc.dirty = undecided;
            if matches!(self.save_as, Some(SaveAs::Writing(_))) {
                // The flush took over the copy's write; whether it was written is not known.
                self.save_as = None;
                self.end_writing(cx);
            }
            // The flush took over its load or check, if one was queued.
            match self.doc.target.clone() {
                Target::Loading(path) => self.enqueue(Job::Load(path), cx),
                Target::Note(path) => self.enqueue(Job::Check(path), cx),
                Target::Draft { .. } | Target::None => {}
            }
        } else {
            self.leave(cx);
            self.flush_sync(cx);
            self.close_document(cx);
        }
        if let Some(restore) = self.restore.take() {
            // Its note never opened; it is offered again in the new folder.
            self.recovered.push_front(restore.offer);
        }
        self.refresh = None;
        if self.watcher.is_some() {
            // Replacing the task stops the old watcher.
            self.watcher = Some(watch::start_folder(dir.clone(), cx));
        }
        self.notes_dir = dir;
        cx.notify();
    }

    // --- Save As ---

    /// Starts Save As: returns the folder the dialog starts in and the name it suggests, or
    /// `None` with nothing open, a Save As under way or a document that is not valid UTF-8 and
    /// not edited anyway. The open note is saved first, so it keeps what it holds now; a new
    /// note is kept in a recovery snapshot instead, so it never gets a file of its own.
    pub fn begin_save_as(&mut self, cx: &mut Context<Self>) -> Option<(PathBuf, String)> {
        if self.save_as.is_some() {
            return None;
        }
        if let (Some(DocumentNotice::TooLarge { .. }), Target::Note(path)) =
            (&self.doc.notice, &self.doc.target)
        {
            // What is shown may be only its start, with its line breaks normalized.
            toast::show_error(
                format!(
                    "\"{}\" is too large to edit, so Scratchpad cannot save it as another file.",
                    name_of(path)
                ),
                cx,
            );
            return None;
        }
        if let (Some(DocumentNotice::NotUtf8), Target::Note(path)) =
            (&self.doc.notice, &self.doc.target)
        {
            // The copy would hold replacement characters: the same decision as editing it.
            toast::show_error(
                format!(
                    "Saving \"{}\" as another file replaces the characters that are not valid \
                     UTF-8. Choose Edit Anyway first.",
                    name_of(path)
                ),
                cx,
            );
            return None;
        }
        let title = self
            .current_title(cx)
            .as_deref()
            .and_then(sanitize_file_stem);
        let (dir, name) = match &self.doc.target {
            Target::Draft { .. } => (
                self.notes_dir.clone(),
                format!("{}.md", title.as_deref().unwrap_or(UNTITLED)),
            ),
            Target::Note(path) if self.doc.external => (
                path.parent()?.to_owned(),
                path.file_name()?.to_string_lossy().into_owned(),
            ),
            Target::Note(path) => {
                let extension = path.extension().unwrap_or_default().to_string_lossy();
                let title = title.unwrap_or_else(|| title_of(path));
                (self.notes_dir.clone(), format!("{title}.{extension}"))
            }
            Target::Loading(_) | Target::None => return None,
        };
        self.save_as = Some(SaveAs::Picking);
        self.flush(cx);
        Some((dir, name))
    }

    /// Ends Save As with the file picked in the dialog (`None`: cancelled): writes the text
    /// there and, once it is written, edits that file instead. A note of the notes folder is
    /// edited as a note, any other file in place (ADR 0146).
    pub fn finish_save_as(&mut self, path: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.save_as != Some(SaveAs::Picking) {
            // Another note was opened while the dialog was open.
            return;
        }
        let Some(path) = path else {
            self.save_as = None;
            // A new note goes on getting saved as usual.
            if self.doc.dirty {
                self.schedule_autosave(cx);
            }
            return;
        };
        let path = self.notes.read(cx).note_path(&path).unwrap_or(path);
        if matches!(&self.doc.target, Target::Note(open) if same_file(open, &path)) {
            self.save_as = None;
            self.flush(cx);
            return;
        }
        self.save_as = Some(SaveAs::Writing(path.clone()));
        // Text typed now would belong to neither file.
        self.editor
            .update(cx, |editor, cx| editor.set_read_only(true, cx));
        let text = SaveText::snapshot(self.text_snapshot(cx));
        self.enqueue(Job::SaveAs { path, text }, cx);
        cx.notify();
    }

    fn saved_as(
        &mut self,
        path: PathBuf,
        text: SaveText,
        result: scratchpad_core::Result<Note>,
        cx: &mut Context<Self>,
    ) {
        let current = self.save_as == Some(SaveAs::Writing(path.clone()));
        if current {
            self.save_as = None;
        }
        let note = match result {
            Ok(note) => note,
            Err(error) => {
                toast::show_file_error(&name_of(&path), &error, cx);
                if current {
                    self.end_writing(cx);
                }
                return;
            }
        };
        if !current {
            // The user has moved on to another note; the copy is written all the same.
            self.notes
                .update(cx, |notes, cx| notes.note_saved(note, cx));
            return;
        }
        // Unsaved text of the document left behind is in the new file now.
        if self.doc.snapshot {
            match self.doc.target.clone() {
                Target::Note(key) | Target::Draft { key, .. } => {
                    self.enqueue(Job::RemoveSnapshot(key), cx)
                }
                Target::Loading(_) | Target::None => {}
            }
        }
        let external = self.notes.read(cx).note_path(&path).is_none();
        self.doc = Document {
            title: self.current_title(cx),
            disk_text: text.get().clone(),
            external,
            ..Document::new(Target::Note(path.clone()))
        };
        self.editor.update(cx, |editor, cx| {
            editor.set_markdown(!external || is_markdown_file(&path), cx);
            editor.set_read_only(false, cx);
        });
        self.watch_file(external.then_some(&path), cx);
        self.notes.update(cx, |notes, cx| notes.saved_as(note, cx));
        cx.notify();
    }

    /// Goes on editing the document Save As started from.
    fn end_writing(&mut self, cx: &mut Context<Self>) {
        let not_utf8 = self.doc.notice == Some(DocumentNotice::NotUtf8);
        self.editor
            .update(cx, |editor, cx| editor.set_read_only(not_utf8, cx));
        if self.doc.dirty {
            self.schedule_autosave(cx);
        }
    }

    // --- Writer ---

    /// Queues `job`. Text offered to the user whose snapshot `job` would replace or remove
    /// (e.g. recovered text of a note edited without restoring it) first gets a snapshot of its
    /// own, so it is never lost.
    fn enqueue(&mut self, job: Job, cx: &mut Context<Self>) {
        if let Some(key) = job.snapshot_key() {
            for ix in 0..self.recovered.len() {
                if self.recovered[ix].key == key {
                    let own = self.new_draft_key();
                    let offer = &mut self.recovered[ix];
                    let text = SaveText::from(offer.text.clone());
                    offer.key = own.clone();
                    self.writer.push(Job::Snapshot { key: own, text });
                }
            }
        }
        self.writer.push(job);
        if self.writer.busy {
            return;
        }
        self.writer.busy = true;
        cx.spawn(async move |this, cx| {
            loop {
                let Ok(Some(started)) = this.update(cx, |this, cx| this.start_next_job(cx)) else {
                    break;
                };
                let outcome = started.await;
                if this
                    .update(cx, |this, cx| this.finish_job(outcome, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    /// Starts the next job on a background thread, running renames (UI-thread work) inline.
    /// `None` when the queue is empty.
    fn start_next_job(&mut self, cx: &mut Context<Self>) -> Option<Task<Outcome>> {
        loop {
            let Some(job) = self.writer.pop() else {
                self.writer.busy = false;
                return None;
            };
            if let Job::Rename { path, title } = job {
                self.rename_now(path, title, cx);
                continue;
            }
            let number = self.writer.next_number();
            let flushed = self.writer.flush_marker();
            let store = self.notes.read(cx).store().cloned();
            let recovery = self.recovery.clone();
            let limits = self.file_limits;
            let running = job.clone();
            self.writer.running = Some(Running {
                job,
                moved: None,
                number,
            });
            return Some(cx.background_spawn(async move {
                writer::run_in_order(
                    &running,
                    number,
                    &flushed,
                    store.as_ref(),
                    recovery.as_ref(),
                    limits,
                )
            }));
        }
    }

    fn finish_job(&mut self, outcome: Outcome, cx: &mut Context<Self>) {
        let Some(Running { job, moved, .. }) = self.writer.running.take() else {
            // Taken over by a synchronous flush.
            return;
        };
        match (job, outcome, moved) {
            (Job::Load(path), Outcome::Loaded(result), _) => self.loaded(path, result, cx),
            (Job::Check(path), Outcome::Checked(result), _) => self.checked(path, result, cx),
            (Job::Check(path), Outcome::CheckedTooLarge, _) => self.grew_too_large(path, cx),
            (
                Job::Save {
                    path,
                    text,
                    expected,
                },
                outcome @ (Outcome::Saved(_) | Outcome::ChangedOnDisk(_)),
                Some(moved),
            ) => {
                // Unless it wrote, the note holds what the save expected.
                let holds = match outcome {
                    Outcome::Saved(Ok(_)) => None,
                    _ => expected,
                };
                self.moved_while_saving(path, text, moved, holds, cx);
            }
            (
                Job::Save {
                    path,
                    text,
                    expected,
                },
                Outcome::Saved(result),
                None,
            ) => self.saved(path, text, expected, result, cx),
            (Job::Save { path, text, .. }, Outcome::ChangedOnDisk(disk), None) => {
                self.changed_before_save(path, &text, disk, cx)
            }
            (Job::SaveAs { path, text }, Outcome::SavedAs(result), _) => {
                self.saved_as(path, text, result, cx)
            }
            _ => {}
        }
    }

    // --- Titles ---

    fn current_title(&self, cx: &Context<Self>) -> Option<String> {
        title_in(self.editor.read(cx).editor().buffer())
    }

    /// The sidebar shows the draft's title, and a note's new title until its file is renamed.
    fn show_title(&mut self, cx: &mut Context<Self>) {
        let title = self.current_title(cx);
        let shown = match &self.doc.target {
            Target::Draft { .. } => title,
            Target::Note(_) if !self.doc.external && title.is_some() && title != self.doc.title => {
                title
            }
            _ => None,
        };
        self.notes
            .update(cx, |notes, cx| notes.set_open_title(shown, cx));
    }
}

/// The note's title: its first meaningful line (see [`title_from_content`]).
fn title_in(buffer: &Buffer) -> Option<String> {
    title_line(buffer).map(|(_, title)| title)
}

/// Whether the title line has a line after it, i.e. the user moved on from typing it.
fn title_line_finished(buffer: &Buffer) -> bool {
    match title_line(buffer) {
        Some((line, _)) => line + 1 < buffer.line_count(),
        None => buffer.line_count() > 1,
    }
}

fn title_line(buffer: &Buffer) -> Option<(usize, String)> {
    (0..buffer.line_count().min(TITLE_SEARCH_LINES))
        .find_map(|line| title_from_content(&buffer.line_text(line)).map(|title| (line, title)))
}

/// How messages name a file: a note by its title, any other file by its name.
fn name_of(path: &Path) -> String {
    match path.file_name() {
        Some(name) if !is_note_path(path) => name.to_string_lossy().into_owned(),
        _ => title_of(path),
    }
}

/// Files that are not notes are edited with Markdown styling only if they are named like
/// Markdown (ADR 0147).
fn is_markdown_file(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("md") || extension.eq_ignore_ascii_case("markdown")
    })
}

fn is_draft_key(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with(DRAFT_KEY_PREFIX))
}

/// On case-insensitive filesystems a case-only rename keeps the same file, which a save to the
/// old spelling then still updates in place.
fn same_name_ignoring_case(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}
