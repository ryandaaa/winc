//! Filling in an expanded snippet: Tab and Shift+Tab visit its tab stops in order, the text of a
//! tab stop's first occurrence is copied to its mirrors as it is typed, and the session ends at the
//! final stop (`$0`), on Esc, or when an edit lands outside the current stop.

use std::ops::Range;

use ropey::Rope;
use winc_core::{Change, EditKind, Selection, Transaction};

use super::super::*;

/// An expanded snippet being filled in.
pub(super) struct Session {
    doc: DocumentId,
    /// Document revision the ranges below are for.
    revision: u64,
    /// The document text at that revision.
    text: Rope,
    /// Tab stops in visiting order, `$0` last; each holds the character ranges of its
    /// occurrences, the edited one first.
    stops: Vec<Vec<Range<usize>>>,
    /// The tab stop being filled in.
    current: usize,
}

/// Moves a range that lies after an edit at `at` that changed the length by `delta`.
fn shift(r: &mut Range<usize>, at: usize, delta: isize) {
    if r.start >= at {
        r.start = r.start.saturating_add_signed(delta);
    }
    if r.end >= at {
        r.end = r.end.saturating_add_signed(delta);
    }
}

impl App {
    /// Starts visiting the tab stops `stops` of a snippet just inserted into document `doc`,
    /// whose caret is at the first stop.
    pub(super) fn start_snippet_session(&mut self, doc: DocumentId, stops: Vec<Vec<Range<usize>>>) {
        let Some(d) = self.editor.document(doc) else {
            return;
        };
        let Some(text) = d.text().rope().cloned() else {
            return;
        };
        self.local.session = Some(Session {
            doc,
            revision: d.revision,
            text,
            stops,
            current: 0,
        });
    }

    /// Moves to the next (`forward`) or previous tab stop. Returns whether a session handled it.
    pub(super) fn snippet_session_tab(&mut self, forward: bool) -> bool {
        self.sync_snippet_session();
        let Some(session) = &mut self.local.session else {
            return false;
        };
        let last = session.stops.len().saturating_sub(1);
        let next = if forward {
            session.current + 1
        } else if session.current == 0 {
            return true;
        } else {
            session.current - 1
        };
        session.current = next.min(last);
        let Some(range) = session
            .stops
            .get(session.current)
            .and_then(|g| g.first())
            .cloned()
        else {
            self.local.session = None;
            return false;
        };
        let id = session.doc;
        let done = session.current == last;
        if done {
            self.local.session = None;
        }
        if let Some(doc) = self.editor.active_mut().filter(|d| d.id == id) {
            doc.selection = Selection::new(range.start, range.end);
        }
        self.dismiss_local_completion();
        self.request_redraw();
        true
    }

    /// Brings the session up to date with edits made since it last looked: edits inside the
    /// current stop grow or shrink it and are copied to its mirrors; anything else ends it.
    pub(in crate::app) fn sync_snippet_session(&mut self) {
        let Some(session) = self.local.session.as_mut() else {
            return;
        };
        let Some(doc) = self.editor.document(session.doc) else {
            self.local.session = None;
            return;
        };
        let active = self.editor.active().is_some_and(|d| d.id == session.doc);
        if !active {
            self.local.session = None;
            return;
        }
        let Some(rope) = doc.text().rope().cloned() else {
            self.local.session = None;
            return;
        };
        let head = doc.selection.head;
        if doc.revision != session.revision {
            let Some(edits) = doc.byte_edits_since(session.revision) else {
                self.local.session = None;
                return;
            };
            let Some(primary) = session
                .stops
                .get(session.current)
                .and_then(|g| g.first())
                .cloned()
            else {
                self.local.session = None;
                return;
            };
            // The current stop in bytes of the old text, followed through each edit.
            let old = &session.text;
            let (Ok(mut start), Ok(mut end)) = (
                old.try_char_to_byte(primary.start),
                old.try_char_to_byte(primary.end),
            ) else {
                self.local.session = None;
                return;
            };
            for edit in &edits {
                if edit.old.start < start || edit.old.end > end {
                    self.local.session = None;
                    return;
                }
                end = (end + edit.new.end).saturating_sub(edit.old.end);
                start = start.min(edit.new.start);
            }
            let (Ok(new_start), Ok(new_end)) =
                (rope.try_byte_to_char(start), rope.try_byte_to_char(end))
            else {
                self.local.session = None;
                return;
            };
            let delta = new_end as isize
                - primary.end as isize
                - (new_start as isize - primary.start as isize);
            let current = session.current;
            for (g, group) in session.stops.iter_mut().enumerate() {
                for (i, r) in group.iter_mut().enumerate() {
                    if (g, i) == (current, 0) {
                        *r = new_start..new_end;
                    } else if r.start >= primary.end {
                        shift(r, primary.end, delta);
                    } else if r.end > primary.start && r.start <= primary.start {
                        // A stop enclosing the current one (a default containing it).
                        r.end = r.end.saturating_add_signed(delta);
                    }
                }
            }
            session.revision = doc.revision;
            session.text = rope.clone();
            self.update_snippet_mirrors();
        }
        let Some(session) = self.local.session.as_ref() else {
            return;
        };
        let inside = session
            .stops
            .get(session.current)
            .and_then(|g| g.first())
            .is_some_and(|r| r.start <= head && head <= r.end);
        if !inside {
            self.local.session = None;
        }
    }

    /// Copies the current stop's text into its other occurrences, as part of the same undo step.
    fn update_snippet_mirrors(&mut self) {
        let Some(session) = self.local.session.as_mut() else {
            return;
        };
        let Some(group) = session.stops.get(session.current) else {
            return;
        };
        if group.len() < 2 {
            return;
        }
        let primary = group[0].clone();
        let value = session.text.slice(primary.clone()).to_string();
        let mut mirrors: Vec<(usize, Range<usize>)> =
            group.iter().cloned().enumerate().skip(1).collect();
        if mirrors
            .iter()
            .all(|(_, r)| session.text.slice(r.clone()) == value.as_str())
        {
            return;
        }
        // Later ranges first so earlier positions stay valid.
        mirrors.sort_by_key(|(_, r)| std::cmp::Reverse(r.start));
        let changes: Vec<Change> = mirrors
            .iter()
            .map(|(_, r)| Change {
                start: r.start,
                removed: session.text.slice(r.clone()).to_string(),
                inserted: value.clone(),
            })
            .collect();
        let Some(doc) = self.editor.document_mut(session.doc) else {
            return;
        };
        let before = doc.selection;
        let after = winc_core::edit::shift_selection(before, &changes);
        doc.amend(Transaction::new(changes, before, after, EditKind::Other));
        // Move every range past each mirror edit, from the first position on.
        let value_len = value.chars().count();
        let mut ordered = mirrors.clone();
        ordered.sort_by_key(|(_, r)| r.start);
        let current = session.current;
        let edits: Vec<(usize, isize)> = ordered
            .iter()
            .map(|(_, r)| (r.end, value_len as isize - r.len() as isize))
            .collect();
        for (g, group) in session.stops.iter_mut().enumerate() {
            for (i, r) in group.iter_mut().enumerate() {
                let original = r.clone();
                let mut moved = 0isize;
                let mut grow = 0isize;
                for (at, delta) in &edits {
                    if g == current && i > 0 && original.end == *at {
                        grow += *delta;
                    } else if original.start >= *at {
                        moved += *delta;
                    } else if original.end >= *at && g != current {
                        grow += *delta;
                    }
                }
                r.start = original.start.saturating_add_signed(moved);
                r.end = original.end.saturating_add_signed(moved + grow);
            }
        }
        session.revision = doc.revision;
        if let Some(rope) = doc.text().rope() {
            session.text = rope.clone();
        }
        let head = doc.selection.head;
        self.local.seen = Some((session.doc, session.revision, head));
    }
}
