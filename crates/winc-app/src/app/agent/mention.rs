//! Completion in the agent's message box: `/` at the start lists the agent's slash commands,
//! `@` lists project files. The list follows the word before the caret.

use super::*;

/// How many items the list shows.
const SHOWN: usize = 8;

/// One item of the completion list.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Mention {
    /// What the list shows.
    pub(crate) label: String,
    /// A dim detail after it.
    pub(crate) detail: String,
    /// What replaces the word before the caret.
    pub(crate) insert: String,
}

/// The word being completed: its start (byte offset) and text, when it starts with `/` (and is
/// the first word) or `@`.
fn current_word(text: &str, caret: usize) -> Option<(usize, &str)> {
    let before = text.get(..caret)?;
    let start = before.rfind(char::is_whitespace).map_or(0, |i| i + 1);
    let word = &before[start..];
    match word.chars().next() {
        Some('/') if start == 0 => Some((start, word)),
        Some('@') => Some((start, word)),
        _ => None,
    }
}

impl App {
    /// Recomputes the completion list after the message box changed.
    pub(in crate::app) fn refresh_agent_mentions(&mut self) {
        let text = self.agent.input.text().to_owned();
        let caret = self.agent.input.caret();
        let word = current_word(&text, caret);
        let key = word.map(|(start, w)| (start, w.to_owned()));
        if key == self.agent.mention_word {
            return;
        }
        self.agent.mention_word = key;
        self.agent.mention = 0;
        self.agent.mentions = match word {
            Some((_, w)) if w.starts_with('/') => self.command_mentions(&w[1..]),
            Some((_, w)) => self.file_mentions(&w[1..]),
            None => Vec::new(),
        };
    }

    /// The chosen agent's name.
    fn chosen_agent_name(&self) -> String {
        agent_choices()
            .get(self.agent.choice)
            .map_or_else(String::new, |(name, _)| name.clone())
    }

    /// Saves the running agent's slash commands when they changed.
    pub(in crate::app) fn remember_agent_commands(&mut self) {
        let Some(agent) = &self.agent.agent else {
            return;
        };
        let commands = &agent.thread.commands;
        if commands.is_empty() || *commands == self.agent.remembered {
            return;
        }
        let commands = commands.clone();
        history::remember_commands(&self.chosen_agent_name(), &commands);
        self.agent.remembered = commands;
    }

    /// The agent's slash commands that start with (then contain) `query`: the running agent's,
    /// or the ones it had last time. Without any, one row explains when they come.
    fn command_mentions(&self, query: &str) -> Vec<Mention> {
        let running = (self.agent.agent.as_ref()).map(|a| a.thread.commands.clone());
        let commands = match running {
            Some(list) if !list.is_empty() => list,
            _ => history::known_commands(&self.chosen_agent_name()),
        };
        if commands.is_empty() {
            return vec![Mention {
                label: winc_i18n::t!("agent-no-commands").to_owned(),
                detail: winc_i18n::t!("agent-no-commands-detail").to_owned(),
                insert: String::new(),
            }];
        }
        let query = query.to_lowercase();
        let mut list: Vec<(bool, Mention)> = (commands.iter())
            .filter_map(|c| {
                let name = c.name.to_lowercase();
                let prefix = name.starts_with(&query);
                (prefix || name.contains(&query)).then(|| {
                    let detail = match &c.hint {
                        Some(hint) if c.description.is_empty() => hint.clone(),
                        _ => c.description.clone(),
                    };
                    let mention = Mention {
                        label: format!("/{}", c.name),
                        detail,
                        insert: format!("/{} ", c.name),
                    };
                    (!prefix, mention)
                })
            })
            .collect();
        list.sort_by_key(|(later, _)| *later);
        list.into_iter().map(|(_, m)| m).take(SHOWN).collect()
    }

    /// Project files matching `query`, best first.
    fn file_mentions(&mut self, query: &str) -> Vec<Mention> {
        if self.editor.root().is_none() {
            return Vec::new();
        }
        self.prepare_index();
        let index = &mut self.overlays.picker.index;
        let hits = index.search(query);
        index.forget_query();
        (hits.into_iter().take(SHOWN))
            .filter_map(|i| {
                let file = index.file(i)?;
                let dir = file.path.strip_suffix(file.name).unwrap_or_default();
                Some(Mention {
                    label: file.name.to_owned(),
                    detail: dir.trim_end_matches('/').to_owned(),
                    insert: format!("@{} ", file.path),
                })
            })
            .collect()
    }

    /// Whether the completion list is showing.
    pub(crate) fn agent_mentions_shown(&self) -> bool {
        self.focus == Focus::Agent && !self.agent.mentions.is_empty()
    }

    /// Moves the list's selection by `delta`, wrapping.
    pub(in crate::app) fn move_agent_mention(&mut self, delta: isize) {
        let n = self.agent.mentions.len() as isize;
        if n > 0 {
            self.agent.mention = (self.agent.mention as isize + delta).rem_euclid(n) as usize;
        }
    }

    /// Replaces the word before the caret with item `index`.
    pub(in crate::app) fn accept_agent_mention(&mut self, index: usize) {
        let Some(mention) = self.agent.mentions.get(index).cloned() else {
            return;
        };
        if mention.insert.is_empty() {
            return self.dismiss_agent_mentions();
        }
        let Some((start, _)) = self.agent.mention_word.clone() else {
            return;
        };
        let caret = self.agent.input.caret();
        self.agent.input.set_caret(start, false);
        self.agent.input.set_caret(caret, true);
        self.agent.input.insert(&mention.insert);
        self.agent.mentions.clear();
        self.refresh_agent_mentions();
        self.request_redraw();
    }

    /// Pastes an image on the clipboard (when it holds no text) into the message box: saved as a
    /// PNG file and attached as `@path`, sent as an image to agents that take images.
    pub(in crate::app) fn paste_agent_image(&mut self) -> bool {
        if self.clipboard_text().is_some_and(|t| !t.is_empty()) {
            return false;
        }
        let Some(image) = self.clipboard.image() else {
            return false;
        };
        use crate::app::terminal::local_paste::{paste_dir, save};
        match save(&paste_dir(), image) {
            Ok(path) => {
                let text = format!("@{} ", path.to_string_lossy());
                self.edit_field(|field| field.insert(&text));
            }
            Err(error) => self.agent.error = Some(error.to_string()),
        }
        true
    }

    /// Hides the list until the word changes.
    pub(in crate::app) fn dismiss_agent_mentions(&mut self) {
        self.agent.mentions.clear();
        self.request_redraw();
    }
}

#[cfg(test)]
mod tests {
    use super::current_word;

    #[test]
    fn completes_commands_first_and_files_anywhere() {
        assert_eq!(current_word("/he", 3), Some((0, "/he")));
        assert_eq!(current_word("x /he", 5), None);
        assert_eq!(current_word("look at @src/ma", 15), Some((8, "@src/ma")));
        assert_eq!(current_word("look at @src x", 14), None);
    }
}
