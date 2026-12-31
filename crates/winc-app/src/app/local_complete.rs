//! Completion without a language server: Java completion from the JDK's class files and the
//! project's sources, and snippets with tab stops for any language (see `winc_complete`).
//!
//! It takes over only in documents that no language server is attached to, and shows its
//! candidates in the same list as language server completion. The class index is built in the
//! background the first time a Java file is edited, and refreshed per file on save.
//!
//! An accepted snippet starts a session (`session`): Tab and Shift+Tab move between its tab
//! stops, and typing in a stop updates its mirrors.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use winc_complete::java::engine::{self, Request};
use winc_complete::java::{Index, source};
use winc_complete::snippet::{self, Snippet, Variables};
use winc_complete::{Insert, Item};
use winc_core::{Change, EditKind, Selection, Transaction};

use super::*;
use crate::app::lsp::CompletionRow;
use crate::app::preview::markdown::suggest::{Hit, Kind};

mod session;

/// Wait after typing before listing candidates (milliseconds, 30): long enough to merge a burst
/// of keys, short enough to feel immediate.
const DEBOUNCE: Duration = Duration::from_millis(30);

/// Documents larger than this get no local completion (characters).
const MAX_CHARS: usize = 2_000_000;

/// How long loaded snippets are reused before the files are read again (seconds, 5), so edits
/// to a snippet file take effect without a restart.
const SNIPPET_TTL: Duration = Duration::from_secs(5);

/// The list currently shown.
struct List {
    doc: DocumentId,
    /// Character offset where the replaced prefix starts.
    start: usize,
    items: Vec<Item>,
}

/// A class index being built or built, for one project root.
type Built = Arc<Mutex<Option<(Option<PathBuf>, Index)>>>;

/// Snippets loaded for a language: the language, the root and time they were loaded for, and the
/// snippets.
type LoadedSnippets = (String, Option<PathBuf>, Instant, Arc<Vec<Snippet>>);

/// State of local completion.
#[derive(Default)]
pub(crate) struct LocalComplete {
    /// Last seen document, revision and caret.
    seen: Option<(DocumentId, u64, usize)>,
    /// When to list candidates, and whether the user asked explicitly.
    due: Option<(Instant, bool)>,
    list: Option<List>,
    /// The Java class index and the root it was built for.
    index: Option<(Option<PathBuf>, Index)>,
    /// Root of an index being built.
    building: Option<Option<PathBuf>>,
    built: Built,
    /// Snippets per language, with the root and time they were loaded.
    snippets: Vec<LoadedSnippets>,
    /// The snippet whose tab stops are being visited.
    session: Option<session::Session>,
}

/// Whether `c` can be part of a Java identifier.
fn word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

impl App {
    /// The active document's language id when local completion applies to it.
    fn local_language(&self) -> Option<&'static str> {
        if self.focus != Focus::Editor
            || !self.vim_typing()
            || self.modal_open()
            || self.overlays.picker.open
        {
            return None;
        }
        let doc = self.editor.active()?;
        if doc.lsp_attached()
            || doc.readonly_reason().is_some()
            || !doc.extra_selections().is_empty()
        {
            return None;
        }
        if doc.text().rope()?.len_chars() > MAX_CHARS {
            return None;
        }
        Some(doc.highlighter.language().id)
    }

    /// Project root for project files (snippets, sources, jars); none for remote folders.
    fn local_root(&self) -> Option<PathBuf> {
        self.editor
            .root()
            .filter(|root| !winc_backend::is_remote(root))
            .map(Path::to_path_buf)
    }

    /// Snippets for `language`, reloaded when older than [`SNIPPET_TTL`].
    fn local_snippets(&mut self, language: &str) -> Arc<Vec<Snippet>> {
        let root = self.local_root();
        let now = Instant::now();
        let cache = &mut self.local.snippets;
        if let Some((_, _, _, list)) = cache.iter().find(|(lang, r, at, _)| {
            lang == language && *r == root && now.duration_since(*at) < SNIPPET_TTL
        }) {
            return Arc::clone(list);
        }
        cache.retain(|(lang, ..)| lang != language);
        let user = winc_config::files::user_config_root();
        let list = Arc::new(snippet::load(language, user.as_deref(), root.as_deref()));
        cache.push((language.to_owned(), root, now, Arc::clone(&list)));
        list
    }

    /// Starts building the Java class index for the current root when it is missing.
    fn ensure_java_index(&mut self) {
        let root = self.local_root();
        let current = self.local.index.as_ref().map(|(r, _)| r);
        if current == Some(&root) || self.local.building.as_ref() == Some(&root) {
            return;
        }
        self.local.building = Some(root.clone());
        let slot = Arc::clone(&self.local.built);
        self.spawn_blocking_then(UserEvent::JavaIndexed, move || {
            let index = Index::build(root.as_deref(), None);
            *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some((root, index));
        });
    }

    /// Takes the index built in the background and lists candidates again with it.
    pub(in crate::app) fn poll_java_index(&mut self) {
        let built = self
            .local
            .built
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some((root, index)) = built {
            if self.local.building.as_ref() == Some(&root) {
                self.local.building = None;
            }
            self.local.index = Some((root, index));
            if self.local.list.is_some() {
                self.local.due = Some((Instant::now(), false));
                self.request_redraw();
            }
        }
    }

    /// After saving document `id`: refreshes what the class index knows of it.
    pub(in crate::app) fn local_saved(&mut self, id: DocumentId) {
        let Some(doc) = self.editor.document(id) else {
            return;
        };
        if doc.highlighter.language().id != "java" {
            return;
        }
        let (Some(path), Some(rope)) = (doc.path.clone(), doc.text().rope()) else {
            return;
        };
        let model = source::parse(&rope.to_string());
        if let Some((_, index)) = &mut self.local.index {
            index.update_source(&path, &model);
        }
    }

    /// Ctrl+Space: lists candidates now, even with nothing typed. Returns whether local
    /// completion applies to the active document.
    pub(in crate::app) fn show_local_completion(&mut self) -> bool {
        if self.local_language().is_none() {
            return false;
        }
        self.local.due = Some((Instant::now(), true));
        self.local_complete_tick(Instant::now());
        true
    }

    /// Follows edits and caret moves: keeps the snippet session in step, and lists candidates
    /// after typing. Returns when to be called again.
    pub(in crate::app) fn local_complete_tick(&mut self, now: Instant) -> Option<Instant> {
        let language = self.local_language();
        let seen = self
            .editor
            .active()
            .map(|doc| (doc.id, doc.revision, doc.selection.head));
        let before = std::mem::replace(&mut self.local.seen, seen);
        if seen != before {
            self.sync_snippet_session();
            let Some(((doc, revision, head), language)) = seen.zip(language) else {
                self.dismiss_local_completion();
                return None;
            };
            if language == "java" {
                self.ensure_java_index();
            }
            let typed = before.is_some_and(|(d, r, h)| d == doc && r != revision && h < head);
            let shown = self
                .local
                .list
                .as_ref()
                .is_some_and(|l| l.doc == doc && head >= l.start);
            let after = self
                .editor
                .active()
                .and_then(|d| d.text().rope()?.get_char(head.checked_sub(1)?));
            let wordy = after.is_some_and(|c| word_char(c) || c == '.' && language == "java");
            if typed && wordy || shown && after.is_some_and(word_char) {
                self.local.due = Some((now + DEBOUNCE, false));
            } else if shown && after == Some('.') && language == "java" {
                self.local.due = Some((now, false));
            } else {
                self.dismiss_local_completion();
            }
        }
        let (due, explicit) = self.local.due?;
        if now < due {
            return Some(due);
        }
        self.local.due = None;
        self.list_local_candidates(explicit);
        None
    }

    /// Runs the completion for the active document and shows the result.
    fn list_local_candidates(&mut self, explicit: bool) {
        let Some(language) = self.local_language() else {
            return self.dismiss_local_completion();
        };
        let snippets = self.local_snippets(language);
        let Some(doc) = self.editor.active() else {
            return;
        };
        let Some(rope) = doc.text().rope() else {
            return;
        };
        let head = doc.selection.head.min(rope.len_chars());
        let id = doc.id;
        let completion = if language == "java" {
            let src = rope.to_string();
            let cursor = rope.char_to_byte(head);
            let empty = Index::default();
            let index = self.local.index.as_ref().map_or(&empty, |(_, i)| i);
            engine::complete(
                &Request {
                    src: &src,
                    cursor,
                    snippets: &snippets,
                    explicit,
                },
                index,
            )
            .map(|c| (rope.byte_to_char(c.start), c.items))
        } else {
            snippet_candidates(rope, head, &snippets, explicit)
        };
        let Some((start, items)) = completion else {
            return self.dismiss_local_completion();
        };
        let hits = items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                Hit::LanguageServer(CompletionRow {
                    index,
                    label: item.label.clone(),
                    suffix: item.suffix.clone(),
                    detail: item.detail.clone(),
                    kind: Some(item.kind),
                })
            })
            .collect();
        self.local.list = Some(List {
            doc: id,
            start,
            items,
        });
        let suggest = &mut self.preview.markdown.suggest;
        suggest.at = Some((id, start, Kind::Local));
        (suggest.hits, suggest.selected, suggest.first) = (hits, 0, 0);
        self.request_redraw();
    }

    /// Closes the local list.
    pub(in crate::app) fn dismiss_local_completion(&mut self) {
        self.local.list = None;
        self.local.due = None;
        let suggest = &mut self.preview.markdown.suggest;
        if matches!(suggest.at, Some((_, _, Kind::Local))) {
            suggest.at = None;
            suggest.hits.clear();
            self.hits.suggest_card = None;
            self.request_redraw();
        }
    }

    /// Esc: closes the list or ends the snippet session. Returns whether there was either.
    pub(in crate::app) fn escape_local_completion(&mut self) -> bool {
        let open = self.local.list.is_some() || self.local.due.is_some();
        self.dismiss_local_completion();
        let session = self.local.session.take().is_some();
        open || session
    }

    /// Accepts candidate `index` of the shown list.
    pub(in crate::app) fn accept_local_completion(&mut self, index: usize) {
        let Some(list) = self.local.list.take() else {
            return;
        };
        self.dismiss_local_completion();
        let Some(item) = list.items.into_iter().nth(index) else {
            return;
        };
        let Some(doc) = self.editor.active() else {
            return;
        };
        if doc.id != list.doc {
            return;
        }
        let head = doc.selection.head;
        if head < list.start {
            return;
        }
        self.insert_local(list.start, head, &item.insert, item.import.as_deref());
    }

    /// Replaces characters `start..end` of the active document by `insert` (expanding a snippet
    /// and starting its session), adding `import` at the top when given.
    fn insert_local(&mut self, start: usize, end: usize, insert: &Insert, import: Option<&str>) {
        let Some(doc) = self.editor.active() else {
            return;
        };
        let Some(rope) = doc.text().rope() else {
            return;
        };
        let line = rope.char_to_line(start);
        let line_start = rope.line_to_char(line);
        let indent: String = rope
            .slice(line_start..start)
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        let unit = doc.indent().unit();
        let selected = if doc.selection.is_empty() {
            String::new()
        } else {
            rope.slice(doc.selection.range()).to_string()
        };
        let vars = Variables {
            file_name: doc
                .path
                .as_deref()
                .and_then(Path::file_name)
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            selected,
        };
        let expanded = match insert {
            Insert::Text(text) => snippet::Expanded {
                stops: vec![vec![text.len()..text.len()]],
                text: text.clone(),
            },
            Insert::Snippet(body) => snippet::expand(body, &vars, &indent, unit),
        };
        let import = import.and_then(|name| {
            let src = rope.to_string();
            let (at, text) = engine::import_edit(&src, name)?;
            let at = rope.byte_to_char(at);
            (at <= start).then_some((at, text))
        });
        let shift = import.as_ref().map_or(0, |(_, text)| text.chars().count());
        let mut changes = vec![Change {
            start,
            removed: rope.slice(start..end).to_string(),
            inserted: expanded.text.clone(),
        }];
        if let Some((at, text)) = import {
            changes.push(Change {
                start: at,
                removed: String::new(),
                inserted: text,
            });
        }
        // Tab stops as character ranges in the edited document.
        let base = start + shift;
        let to_chars = |byte: usize| base + expanded.text[..byte].chars().count();
        let stops: Vec<Vec<std::ops::Range<usize>>> = expanded
            .stops
            .iter()
            .map(|group| {
                group
                    .iter()
                    .map(|r| to_chars(r.start)..to_chars(r.end))
                    .collect()
            })
            .collect();
        let first = stops
            .first()
            .and_then(|g| g.first())
            .cloned()
            .unwrap_or(base..base);
        let after = Selection::new(first.start, first.end);
        let Some(doc) = self.editor.active_mut() else {
            return;
        };
        let before = doc.selection;
        doc.apply(Transaction::new(changes, before, after, EditKind::Other));
        let (id, revision) = (doc.id, doc.revision);
        self.local.seen = Some((id, revision, after.head));
        if stops.len() > 1 {
            self.start_snippet_session(id, stops);
        }
        self.relayout();
        self.request_redraw();
    }

    /// Tab with no list shown: expands the snippet whose trigger is the word before the caret,
    /// or moves to the next tab stop of the snippet being filled in. Shift+Tab moves back.
    /// Returns whether the key was used.
    pub(in crate::app) fn local_tab_key(&mut self, key: &winit::keyboard::Key) -> bool {
        use winit::keyboard::{Key, NamedKey};
        if !matches!(key, Key::Named(NamedKey::Tab))
            || self.focus != Focus::Editor
            || !self.vim_typing()
        {
            return false;
        }
        let m = self.pointer.modifiers;
        if m.control_key() || m.alt_key() || m.super_key() {
            return false;
        }
        if !self.preedit_at(Focus::Editor).is_empty() {
            return false;
        }
        if self.snippet_session_tab(!m.shift_key()) {
            return true;
        }
        if m.shift_key() {
            return false;
        }
        let Some(language) = self.local_language() else {
            return false;
        };
        let snippets = self.local_snippets(language);
        let Some(doc) = self.editor.active() else {
            return false;
        };
        if !doc.selection.is_empty() {
            return false;
        }
        let Some(rope) = doc.text().rope() else {
            return false;
        };
        let head = doc.selection.head;
        let mut start = head;
        while start > 0 && rope.get_char(start - 1).is_some_and(word_char) {
            start -= 1;
        }
        // Only a whole word: `x.sout` or `asout` is not a trigger.
        if start == head || start > 0 && rope.get_char(start - 1).is_some_and(|c| c == '.') {
            return false;
        }
        let word = rope.slice(start..head).to_string();
        let Some(found) = snippets.iter().rev().find(|s| s.prefix == word) else {
            return false;
        };
        let body = found.body.clone();
        self.dismiss_local_completion();
        self.insert_local(start, head, &Insert::Snippet(body), None);
        true
    }
}

/// Snippets matching the word before the caret, for languages without Java completion.
fn snippet_candidates(
    rope: &ropey::Rope,
    head: usize,
    snippets: &[Snippet],
    explicit: bool,
) -> Option<(usize, Vec<Item>)> {
    let mut start = head;
    while start > 0 && rope.get_char(start - 1).is_some_and(word_char) {
        start -= 1;
    }
    let prefix = rope.slice(start..head).to_string();
    if prefix.is_empty() && !explicit {
        return None;
    }
    let mut items: Vec<Item> = snippets
        .iter()
        .filter(|s| winc_complete::matches(&s.prefix, &prefix))
        .map(|s| Item {
            label: s.prefix.clone(),
            suffix: String::new(),
            detail: s.description.clone(),
            kind: winc_complete::kind::SNIPPET,
            insert: Insert::Snippet(s.body.clone()),
            import: None,
        })
        .collect();
    items.sort_by_key(|i| winc_complete::rank(&i.label, &prefix));
    (!items.is_empty()).then_some((start, items))
}
