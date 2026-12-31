//! The agent's file requests and the review of what it wrote.

use std::path::Path;

use winc_core::{EditKind, Selection, Transaction};
use winc_editor::diff_view::{DiffSide, DiffView};

use std::sync::Arc;

use super::*;

impl App {
    /// The text of `path` as the editor has it (unsaved changes included), lines `line` (from 1)
    /// to `line + limit`.
    pub(super) fn agent_read(
        &self,
        path: &Path,
        line: Option<usize>,
        limit: Option<usize>,
    ) -> Result<String, String> {
        let text = match self.open_text(path) {
            Some(text) => text,
            None => winc_backend::fs::read_to_string(path).map_err(|e| e.to_string())?,
        };
        if line.is_none() && limit.is_none() {
            return Ok(text);
        }
        let skip = line.unwrap_or(1).saturating_sub(1);
        let take = limit.unwrap_or(usize::MAX);
        Ok(text.split_inclusive('\n').skip(skip).take(take).collect())
    }

    /// The text of the open document of `path`.
    fn open_text(&self, path: &Path) -> Option<String> {
        let doc = (self.editor.documents.iter())
            .find(|d| d.path.as_deref() == Some(path) && !d.is_pending())?;
        doc.text().rope().map(ToString::to_string)
    }

    /// Writes `content` to `path`: in the open document (then saved) or on disk. The change is
    /// kept for review.
    pub(super) fn agent_write(&mut self, path: &Path, content: &str) -> Result<(), String> {
        let old = match self.open_text(path) {
            Some(text) => Some(text),
            None => winc_backend::fs::read_to_string(path).ok(),
        };
        self.put_text(path, content)?;
        match self.agent.reviews.iter_mut().find(|r| r.path == path) {
            Some(review) => content.clone_into(&mut review.new),
            None if old.as_deref() != Some(content) => self.agent.reviews.push(Review {
                path: path.to_path_buf(),
                old,
                new: content.to_owned(),
            }),
            None => {}
        }
        self.sync_agent_bases();
        Ok(())
    }

    /// Marks every file awaiting review in the editor against its text before the agent, so
    /// the gutter shows each change and its card can roll a single one back.
    fn sync_agent_bases(&mut self) {
        let bases = (self.agent.reviews.iter())
            .map(|r| (r.path.clone(), Arc::from(r.old.as_deref().unwrap_or(""))))
            .collect();
        self.git.changes.set_agent_bases(bases);
    }

    /// Keeps change `hunk` of document `id`: the text before the agent takes it in, so only the
    /// other changes still await review. With none left, the file's review is done.
    pub(in crate::app) fn keep_agent_hunk(&mut self, id: winc_editor::DocumentId, hunk: usize) {
        let Some(doc) = self.editor.documents.iter().find(|d| d.id == id) else {
            return;
        };
        let Some((base, h)) = self.git.changes.agent_hunk(doc, hunk) else {
            return;
        };
        let now = doc
            .text()
            .rope()
            .map(ToString::to_string)
            .unwrap_or_default();
        let lines = |text: &str, range: std::ops::Range<usize>| -> String {
            text.split_inclusive('\n')
                .skip(range.start)
                .take(range.len())
                .collect()
        };
        let total = base.split_inclusive('\n').count();
        let kept = lines(&base, 0..h.old.start)
            + &lines(&now, h.new.clone())
            + &lines(&base, h.old.end..total);
        let path = doc.path.clone();
        if let Some(index) = self
            .agent
            .reviews
            .iter()
            .position(|r| Some(&r.path) == path.as_ref())
        {
            if kept == now {
                self.agent.reviews.remove(index);
            } else {
                self.agent.reviews[index].old = Some(kept);
            }
        }
        self.sync_agent_bases();
        self.request_redraw();
    }

    /// Opens the review of the file of document `id`.
    pub(in crate::app) fn review_agent_change_of(&mut self, id: winc_editor::DocumentId) {
        let path = (self.editor.documents.iter())
            .find(|d| d.id == id)
            .and_then(|d| d.path.clone());
        if let Some(index) = self
            .agent
            .reviews
            .iter()
            .position(|r| Some(&r.path) == path.as_ref())
        {
            self.review_agent_change(index);
        }
    }

    /// Replaces the text of `path` with `content`.
    fn put_text(&mut self, path: &Path, content: &str) -> Result<(), String> {
        let open = (self.editor.documents.iter())
            .find(|d| d.path.as_deref() == Some(path) && !d.is_pending());
        if let Some(doc) = open {
            let id = doc.id;
            let old = doc
                .text()
                .rope()
                .map(ToString::to_string)
                .unwrap_or_default();
            let changes = winc_core::diff::line_changes(&old, content);
            if let Some(doc) = self.editor.documents.iter_mut().find(|d| d.id == id)
                && !changes.is_empty()
            {
                let before = doc.selection;
                let mapped =
                    winc_core::diff::map_positions(&changes, &[before.anchor, before.head]);
                let after = Selection::new(mapped[0], mapped[1]);
                doc.apply(Transaction::new(changes, before, after, EditKind::Other));
            }
            if self.save_document(id, None) {
                return Ok(());
            }
            return Err(winc_i18n::t!("agent-save-failed").to_owned());
        }
        if let Some(parent) = path.parent() {
            winc_backend::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        winc_backend::fs::write(path, content).map_err(|e| e.to_string())
    }

    /// Keeps the change of review `index`.
    pub(in crate::app) fn accept_agent_change(&mut self, index: usize) {
        if index < self.agent.reviews.len() {
            self.agent.reviews.remove(index);
        }
        self.sync_agent_bases();
        self.request_redraw();
    }

    /// Keeps every change.
    pub(in crate::app) fn accept_all_agent_changes(&mut self) {
        self.agent.reviews.clear();
        self.sync_agent_bases();
        self.request_redraw();
    }

    /// Undoes the change of review `index`: the old text comes back, a created file goes away.
    pub(in crate::app) fn reject_agent_change(&mut self, index: usize) {
        if index >= self.agent.reviews.len() {
            return;
        }
        let review = self.agent.reviews.remove(index);
        self.sync_agent_bases();
        let result = match &review.old {
            Some(old) => self.put_text(&review.path, old),
            None => {
                let open = (self.editor.documents.iter())
                    .position(|d| d.path.as_deref() == Some(review.path.as_path()));
                if let Some(index) = open {
                    self.editor.close(index);
                }
                winc_backend::fs::remove_file(&review.path).map_err(|e| e.to_string())
            }
        };
        if let Err(error) = result {
            self.agent.error = Some(error);
        }
        self.relayout();
        self.request_redraw();
    }

    /// Opens the old and new text of review `index` side by side.
    pub(in crate::app) fn review_agent_change(&mut self, index: usize) {
        let Some(review) = self.agent.reviews.get(index) else {
            return;
        };
        let name = (review.path.file_name())
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let rope = ropey::Rope::from_str(&review.new);
        let language = winc_editor::usages::language_of(&review.path, &rope);
        let old = DiffSide::new(
            winc_i18n::t!("agent-review-before"),
            review.old.as_deref().unwrap_or_default(),
            None,
            language,
        );
        let new = DiffSide::new(
            winc_i18n::t!("agent-review-after"),
            &review.new,
            Some(review.path.clone()),
            language,
        );
        let title = winc_i18n::t!("agent-review-title", name = name);
        self.show_compare(&title, DiffView::new(old, new));
    }
}
