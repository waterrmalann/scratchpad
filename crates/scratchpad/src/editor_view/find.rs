//! In-document search (PLAN §29, ADR 0100): the matches of the find bar's query, kept up to date
//! with the text, stepping through them and replacing them (ADR 0140). The query may be a regular
//! expression (ADR 0197).

use std::ops::Range;
use std::time::Duration;

use gpui::{Context, Task};
use scratchpad_editor::search::{
    self, CaseSensitivity, Limits, PatternError, Query, SearchOptions,
};
use scratchpad_editor::{Bias, Buffer, ByteOffset, Selection};

use super::{Autoscroll, EditorView};

/// How long the query and the text must stay unchanged before they are searched again, so that
/// neither typing in the note nor typing the query waits for a search (PLAN rule 8).
pub const SEARCH_DEBOUNCE: Duration = Duration::from_millis(120);
/// Larger documents are copied and searched on the background executor: a 10 MB note takes
/// tens of milliseconds.
pub const BACKGROUND_SEARCH_BYTES: usize = 256 * 1024;
/// A new query in a note up to this size is searched at once, without waiting for the query to
/// settle: it takes well under a millisecond.
const INSTANT_SEARCH_BYTES: usize = 64 * 1024;
/// Where a regular expression search for the find bar stops (ADR 0197). Most patterns search a 10 MB
/// note in well under a second; a pathological one is cut short rather than keep a thread busy,
/// and a pattern matching nearly everywhere (`.`, `a*`) does not take hundreds of megabytes.
const REGEX_LIMITS: Limits = Limits {
    max_matches: 1_000_000,
    time: Some(Duration::from_secs(2)),
};
/// How long a regular expression is searched on the UI thread before the search moves to the
/// background executor. The searches without waiting for the query to settle take this at most.
const INSTANT_REGEX_TIME: Duration = Duration::from_millis(20);
/// The largest compiled regular expression made on the UI thread, as the query is typed: at most
/// ~15 ms to compile. Larger ones (`\w{50}`) are compiled by the search, in the background, which
/// takes up to ~150 ms (ADR 0197).
const UI_COMPILE_BYTES: usize = 1 << 20;

/// The find bar's query, ready to search with.
enum Compiled {
    Ready(Query),
    /// A regular expression that does not compile.
    Invalid(PatternError),
    /// A regular expression too large to compile on the UI thread; the next search compiles it.
    Pending,
}

impl Compiled {
    fn new(query: &str, options: SearchOptions) -> Self {
        match Query::with_size_limit(query, options, UI_COMPILE_BYTES) {
            Ok(query) => Self::Ready(query),
            Err(error) if error.is_too_large() => Self::Pending,
            Err(error) => Self::Invalid(error),
        }
    }
}

impl From<Result<Query, PatternError>> for Compiled {
    fn from(compiled: Result<Query, PatternError>) -> Self {
        match compiled {
            Ok(query) => Self::Ready(query),
            Err(error) => Self::Invalid(error),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Next,
    Previous,
}

/// What the find bar shows about the matches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FindStatus {
    /// The index of the match that is selected, if any.
    pub current: Option<usize>,
    pub total: usize,
    /// How many matches the last Replace All replaced, until the next step, query or edit.
    pub replaced: Option<usize>,
    /// False if a regular expression search stopped at [`REGEX_LIMITS`]: `total` is a lower bound.
    pub complete: bool,
}

pub(super) struct Find {
    query: String,
    options: SearchOptions,
    /// The query as searched, or why it does not compile.
    compiled: Compiled,
    /// Sorted, non-overlapping matches in buffer version `version`. Between searches they follow
    /// edits; after a query change they are the previous query's until the new search lands, so
    /// the highlights do not flicker while typing.
    pub(super) matches: Vec<Range<ByteOffset>>,
    version: u64,
    /// Whether a search has finished since the find bar opened.
    searched: bool,
    /// The last search found every match; see [`FindStatus::complete`].
    complete: bool,
    /// The query changed: select the first match from the cursor when the search lands.
    select_first: bool,
    /// Next or previous was asked for while a search was pending; done when it lands.
    pending_step: Option<Direction>,
    /// The pending search. Replacing it cancels the previous one, so only the latest query and
    /// text are ever searched to the end.
    task: Option<Task<()>>,
    /// See [`FindStatus::replaced`].
    replaced: Option<usize>,
    #[cfg(feature = "test-support")]
    background_searches: usize,
}

impl Find {
    /// The match that is the selection. The selection may reach further, to the end of a grapheme
    /// cluster (see `select_found`), so only the start has to agree.
    ///
    /// A regular expression can match nothing at all (`^`, `\b`): such a match is current when
    /// the cursor is where it is.
    fn current(&self, selection: Selection) -> Option<usize> {
        let index = self
            .matches
            .partition_point(|m| m.start < selection.start());
        let found = self.matches.get(index)?;
        (found.start == selection.start() && found.is_empty() == selection.is_empty())
            .then_some(index)
    }

    /// The current match, if the selection is that match and nothing more: what Replace replaces.
    fn selected_match(&self, selection: Selection, buffer: &Buffer) -> Option<Range<ByteOffset>> {
        let found = &self.matches[self.current(selection)?];
        (buffer.clip_offset(found.end, Bias::Right) == selection.end()).then(|| found.clone())
    }

    /// The query, compiled now if its compiling was left to the next search: replacing cannot
    /// wait for it. `None` if it does not compile.
    fn ready(&mut self) -> Option<&Query> {
        if matches!(self.compiled, Compiled::Pending) {
            self.compiled = Query::new(&self.query, self.options).into();
        }
        match &self.compiled {
            Compiled::Ready(query) => Some(query),
            _ => None,
        }
    }
}

impl EditorView {
    /// Highlights the matches of `query` and, once they are found, selects the first one from the
    /// cursor. Searches at once in a short note, else after [`SEARCH_DEBOUNCE`], and again after
    /// every change to the text, until [`end_find`](Self::end_find). A regular expression that
    /// does not compile matches nothing; [`find_error`](Self::find_error) says why.
    pub fn find(&mut self, query: &str, options: SearchOptions, cx: &mut Context<Self>) {
        if self
            .find
            .as_ref()
            .is_some_and(|find| find.query == query && find.options == options)
        {
            return;
        }
        let compiled = Compiled::new(query, options);
        let version = self.editor.buffer().version();
        let find = self.find.get_or_insert_with(|| Find {
            query: String::new(),
            options,
            compiled: Compiled::Pending,
            matches: Vec::new(),
            version,
            searched: false,
            complete: true,
            select_first: false,
            pending_step: None,
            task: None,
            replaced: None,
            #[cfg(feature = "test-support")]
            background_searches: 0,
        });
        find.query = query.to_owned();
        find.options = options;
        find.compiled = compiled;
        find.select_first = true;
        find.pending_step = None;
        find.replaced = None;
        let compiled = match &find.compiled {
            Compiled::Ready(compiled) if !query.is_empty() => compiled,
            Compiled::Pending => {
                self.schedule_search(cx);
                return;
            }
            // Nothing to find.
            _ => {
                find.matches.clear();
                find.task = None;
                cx.notify();
                return;
            }
        };
        if self.editor.buffer().len() <= INSTANT_SEARCH_BYTES {
            let buffer = self.editor.buffer();
            let limits = Limits {
                time: Some(INSTANT_REGEX_TIME),
                ..REGEX_LIMITS
            };
            let found = compiled.find_all_within(&buffer.normalized_text(), limits);
            if found.complete {
                find.task = None;
                let version = buffer.version();
                self.search_finished(None, found, version, cx);
            } else {
                self.schedule_search(cx);
            }
        } else {
            self.schedule_search(cx);
        }
    }

    /// Stops searching and removes the highlights. The selection stays.
    pub fn end_find(&mut self, cx: &mut Context<Self>) {
        if self.find.take().is_some() {
            cx.notify();
        }
    }

    /// The matches found for the query; `None` while there is no query or before its first
    /// search has finished.
    pub fn find_status(&self) -> Option<FindStatus> {
        let find = self.find.as_ref().filter(|find| {
            find.searched && !find.query.is_empty() && matches!(find.compiled, Compiled::Ready(_))
        })?;
        Some(FindStatus {
            current: find.current(self.editor.selection()),
            total: find.matches.len(),
            replaced: find.replaced,
            complete: find.complete,
        })
    }

    /// Why the find bar's regular expression does not compile, if it does not.
    pub fn find_error(&self) -> Option<String> {
        match &self.find.as_ref()?.compiled {
            Compiled::Invalid(error) => Some(error.to_string()),
            _ => None,
        }
    }

    /// Replaces the selected match with `replacement` and selects the next match, wrapping around.
    /// If the selection is not a match, only selects the next one, so that what Replace changes is
    /// always on screen first (as in Notepad and VS Code). Does nothing in a read-only note.
    pub fn replace_match(&mut self, replacement: &str, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        self.search_if_stale();
        let Some(find) = &self.find else {
            return;
        };
        if let Some(found) = find.selected_match(self.editor.selection(), self.editor.buffer()) {
            let replacement = match &find.compiled {
                Compiled::Ready(Query::Regex(pattern)) => {
                    // The lines of the match and the line breaks around them: what the pattern
                    // needs to find it again, with its groups.
                    let buffer = self.editor.buffer();
                    let start = buffer.line_start(buffer.line_of(found.start)).0;
                    let start = start.saturating_sub(1);
                    let end = buffer.line_end(buffer.line_of(found.end)).0;
                    let end = (end + 1).min(buffer.len());
                    let haystack = buffer.text_for_range(ByteOffset(start)..ByteOffset(end));
                    let found = found.start.0 - start..found.end.0 - start;
                    pattern.replacer(replacement).replacement(&haystack, found)
                }
                _ => replacement.to_owned(),
            };
            // The cursor goes after the replacement, so a replacement containing the query is
            // stepped over rather than found again.
            self.edit(cx, |editor| editor.replace_range(found, &replacement));
        }
        self.step(Direction::Next, cx);
    }

    /// Replaces every match of the query, searched afresh, as one undo step. Does nothing in a
    /// read-only note.
    pub fn replace_all(&mut self, replacement: &str, cx: &mut Context<Self>) {
        let Some(query) = self.find.as_mut().and_then(Find::ready).cloned() else {
            return;
        };
        let mut replaced = 0;
        self.edit(cx, |editor| {
            replaced = editor.replace_all_matching(&query, replacement)
        });
        if let Some(find) = &mut self.find
            && replaced > 0
        {
            find.replaced = Some(replaced);
        }
    }

    /// Searches now unless the matches are the query's in the text as it is: a pending search may
    /// be for an older query, and the matches an edit moved miss those it created. Replacing must
    /// not act on either.
    fn search_if_stale(&mut self) {
        let Some(find) = &mut self.find else {
            return;
        };
        let buffer = self.editor.buffer();
        if find.searched && find.task.is_none() && find.version == buffer.version() {
            return;
        }
        let found = match find.ready() {
            Some(query) => query.find_all_within(&buffer.normalized_text(), REGEX_LIMITS),
            None => search::Found::default(),
        };
        find.matches = found.matches;
        find.complete = found.complete;
        find.version = buffer.version();
        find.searched = true;
        find.task = None;
        find.select_first = false;
        find.pending_step = None;
    }

    /// Selects the next or previous match from the selection, wrapping around, and scrolls it
    /// into view. While a search is pending, this happens when it lands.
    pub fn select_match(&mut self, direction: Direction, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else {
            return;
        };
        if find.task.is_some() {
            find.pending_step = Some(direction);
        } else {
            self.step(direction, cx);
        }
    }

    /// Selects the first case-insensitive occurrence of `query` and scrolls it into view, without
    /// highlighting the other matches. Returns whether there was one. Used when a note is opened
    /// from a search hit in the sidebar.
    pub fn select_first_occurrence(&mut self, query: &str, cx: &mut Context<Self>) -> bool {
        let text = self.editor.buffer().normalized_text();
        let Some(found) = search::find_all(&text, query, CaseSensitivity::Insensitive)
            .into_iter()
            .next()
        else {
            return false;
        };
        self.select_found(found, cx);
        true
    }

    /// Number of searches that ran on the background executor.
    #[cfg(feature = "test-support")]
    pub fn background_search_count(&self) -> usize {
        self.find
            .as_ref()
            .map_or(0, |find| find.background_searches)
    }

    fn step(&mut self, direction: Direction, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else {
            return;
        };
        find.replaced = None;
        let selection = self.editor.selection();
        let index = match direction {
            Direction::Next => {
                search::next_match(&find.matches, selection.end()).map(|index| {
                    // An empty match where the cursor is would be found again and again.
                    let found = &find.matches[index];
                    if selection.is_empty() && found.is_empty() && found.start == selection.end() {
                        (index + 1) % find.matches.len()
                    } else {
                        index
                    }
                })
            }
            Direction::Previous => search::prev_match(&find.matches, selection.start()),
        };
        if let Some(index) = index {
            let found = find.matches[index].clone();
            self.select_found(found, cx);
        }
    }

    /// Selects a match, widened to whole grapheme clusters: "e" matches the start of "e\u{301}".
    /// Selections never end inside a cluster, and one cut short there could end where the next
    /// step searches from and find the same match again, forever.
    fn select_found(&mut self, found: Range<ByteOffset>, cx: &mut Context<Self>) {
        let end = self.editor.buffer().clip_offset(found.end, Bias::Right);
        self.editor.set_selection(Selection::new(found.start, end));
        self.autoscroll = Some(Autoscroll::Center);
        self.selection_changed(cx);
    }

    /// Called after every change to the text: moves the matches along with it until it is
    /// searched again. A `new_document` has nothing in common with the old matches.
    pub(super) fn find_text_changed(&mut self, new_document: bool, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else {
            return;
        };
        // Someone typing in the note (or opening another) does not want the cursor taken to a
        // match, not even by a step asked for before.
        find.select_first = false;
        find.pending_step = None;
        find.replaced = None;
        let buffer = self.editor.buffer();
        match buffer.changes_since(find.version).filter(|_| !new_document) {
            Some(changes) => {
                for change in changes {
                    search::adjust_matches(&mut find.matches, change);
                }
            }
            None => {
                find.matches.clear();
                // Not "No results" before the search has even run.
                find.searched = false;
            }
        }
        find.version = buffer.version();
        if !find.query.is_empty() {
            self.schedule_search(cx);
        }
    }

    fn schedule_search(&mut self, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else {
            return;
        };
        if matches!(find.compiled, Compiled::Invalid(_)) {
            find.task = None;
            return;
        }
        find.task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_DEBOUNCE).await;
            let snapshot = this.update(cx, |this, _| {
                let find = this.find.as_mut()?;
                let buffer = this.editor.buffer();
                // The query, or what to compile it from.
                let query = match &find.compiled {
                    Compiled::Ready(query) => Ok(query.clone()),
                    Compiled::Pending => Err((find.query.clone(), find.options)),
                    Compiled::Invalid(_) => return None,
                };
                // A regular expression may take long even in a short note.
                let background = buffer.len() > BACKGROUND_SEARCH_BYTES
                    || !matches!(query, Ok(Query::Text { .. }));
                #[cfg(feature = "test-support")]
                if background {
                    find.background_searches += 1;
                }
                // A rope clone is cheap; turning it into one string is not, for large notes.
                Some((buffer.clone(), query, background))
            });
            let Ok(Some((buffer, query, background))) = snapshot else {
                return;
            };
            let version = buffer.version();
            let search = move || {
                let compiled = query.is_err();
                let query = query.or_else(|(source, options)| Query::new(&source, options));
                let found = match &query {
                    Ok(query) => query.find_all_within(&buffer.normalized_text(), REGEX_LIMITS),
                    Err(_) => search::Found::default(),
                };
                (compiled.then_some(query), found)
            };
            let (compiled, found) = if background {
                cx.background_executor()
                    .spawn(async move { search() })
                    .await
            } else {
                search()
            };
            this.update(cx, |this, cx| {
                this.search_finished(compiled, found, version, cx)
            })
            .ok();
        }));
    }

    /// Takes the matches a search found, and the query if the search compiled it.
    fn search_finished(
        &mut self,
        compiled: Option<Result<Query, PatternError>>,
        found: search::Found,
        version: u64,
        cx: &mut Context<Self>,
    ) {
        let Some(find) = &mut self.find else {
            return;
        };
        // The search is cancelled when the query changes, so this is the query's.
        if let Some(compiled) = compiled {
            find.compiled = compiled.into();
        }
        // Every change searches again, which cancels this search, so this does not happen; if
        // it did, the matches could be for other text.
        if version != self.editor.buffer().version() {
            self.schedule_search(cx);
            return;
        }
        find.task = None;
        find.matches = found.matches;
        find.complete = found.complete;
        find.version = version;
        find.searched = true;
        let select_first = std::mem::take(&mut find.select_first);
        match find.pending_step.take() {
            Some(direction) => self.step(direction, cx),
            None if select_first => {
                let start = self.editor.selection().start();
                if let Some(index) = search::next_match(&find.matches, start) {
                    let found = find.matches[index].clone();
                    self.select_found(found, cx);
                }
            }
            None => {}
        }
        cx.notify();
    }
}
