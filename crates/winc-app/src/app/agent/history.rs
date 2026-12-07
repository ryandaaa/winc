//! Past conversations, kept in `agent-history.json` next to the state file: which agent, its
//! session id, a title and the folder. A past conversation continues through `session/load`
//! when the agent supports it.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use winc_config::Json;

use super::*;

/// How many conversations are kept.
const KEEP: usize = 200;

/// A past conversation.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Saved {
    /// The agent's name in the agent list.
    pub(crate) agent: String,
    /// The agent's session id.
    pub(crate) session: String,
    /// What it was about.
    pub(crate) title: String,
    /// The project folder.
    pub(crate) cwd: PathBuf,
    /// When it last changed (seconds since the epoch).
    pub(crate) updated: u64,
}

/// The history file.
fn history_path() -> Option<PathBuf> {
    Some(
        winc_config::state_path()?
            .parent()?
            .join("agent-history.json"),
    )
}

/// Seconds since the epoch.
pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Every saved conversation, newest first.
pub(crate) fn load_history() -> Vec<Saved> {
    let Some(text) = history_path().and_then(|p| winc_backend::fs::read_to_string(p).ok()) else {
        return Vec::new();
    };
    let Some(json) = Json::parse(&text) else {
        return Vec::new();
    };
    let field = |j: &Json, k: &str| {
        j.get(k)
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let mut list: Vec<Saved> = (json.as_array().unwrap_or(&[]).iter())
        .map(|j| Saved {
            agent: field(j, "agent"),
            session: field(j, "session"),
            title: field(j, "title"),
            cwd: PathBuf::from(field(j, "cwd")),
            updated: j.get("updated").and_then(Json::as_number).unwrap_or(0.0) as u64,
        })
        .filter(|s| !s.session.is_empty())
        .collect();
    list.sort_by_key(|s| std::cmp::Reverse(s.updated));
    list
}

/// Writes `list` (newest first) to the history file.
fn store_history(list: &[Saved]) {
    let Some(path) = history_path() else {
        return;
    };
    let items = (list.iter().take(KEEP))
        .map(|s| {
            Json::object([
                ("agent", Json::String(s.agent.clone())),
                ("session", Json::String(s.session.clone())),
                ("title", Json::String(s.title.clone())),
                ("cwd", Json::String(s.cwd.to_string_lossy().into_owned())),
                ("updated", Json::Number(s.updated as f64)),
            ])
        })
        .collect();
    if let Some(dir) = path.parent() {
        let _ = winc_backend::fs::create_dir_all(dir);
    }
    let _ = winc_backend::fs::write(&path, Json::Array(items).compact());
}

/// A short "how long ago" for `updated`.
pub(crate) fn ago(updated: u64) -> String {
    let secs = now().saturating_sub(updated);
    match secs {
        0..60 => winc_i18n::t!("agent-ago-now").to_owned(),
        60..3600 => winc_i18n::t!("agent-ago-minutes", n = secs / 60),
        3600..86_400 => winc_i18n::t!("agent-ago-hours", n = secs / 3600),
        _ => winc_i18n::t!("agent-ago-days", n = secs / 86_400),
    }
}

impl App {
    /// The saved conversations of this project folder, newest first.
    pub(crate) fn agent_history_here(&self) -> Vec<(usize, &Saved)> {
        let root = self.agent_cwd();
        (self.agent.history.iter().enumerate())
            .filter(|(_, s)| s.cwd == root)
            .collect()
    }

    /// The folder agents work in: the project, or the current directory.
    pub(in crate::app) fn agent_cwd(&self) -> PathBuf {
        self.editor
            .root()
            .map(Path::to_path_buf)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default()
    }

    /// Records the current conversation (after each turn and when the agent retitles it).
    pub(in crate::app) fn save_agent_thread(&mut self) {
        let Some(agent) = &self.agent.agent else {
            return;
        };
        let Some(session) = agent.session_id().map(str::to_owned) else {
            return;
        };
        let first = agent.thread.entries.iter().find_map(|e| match e {
            winc_acp::Entry::User(text) => Some(text.lines().next().unwrap_or_default().to_owned()),
            _ => None,
        });
        let Some(title) = agent.thread.title.clone().or(first) else {
            return;
        };
        let title: String = title.chars().take(120).collect();
        let name = agent_choices()
            .get(self.agent.choice)
            .map_or_else(String::new, |(name, _)| name.clone());
        let saved = Saved {
            agent: name,
            session: session.clone(),
            title,
            cwd: self.agent_cwd(),
            updated: now(),
        };
        let mut list = load_history();
        list.retain(|s| s.session != session);
        list.insert(0, saved);
        store_history(&list);
        self.agent.history = list;
    }

    /// Continues saved conversation `index` with its agent.
    pub(in crate::app) fn resume_agent_thread(&mut self, index: usize) {
        let Some(saved) = self.agent.history.get(index).cloned() else {
            return;
        };
        if let Some(choice) = agent_choices()
            .iter()
            .position(|(name, _)| *name == saved.agent)
        {
            self.agent.choice = choice;
        }
        self.new_agent_thread();
        self.start_agent_session(self.agent.choice, Some(saved.session));
    }

    /// Forgets saved conversation `index`.
    pub(in crate::app) fn forget_agent_thread(&mut self, index: usize) {
        let Some(saved) = self.agent.history.get(index).cloned() else {
            return;
        };
        let mut list = load_history();
        list.retain(|s| s.session != saved.session);
        store_history(&list);
        self.agent.history = list;
        self.request_redraw();
    }
}

/// The commands file: each agent's last known slash commands, so `/` lists them before the
/// agent has started.
fn commands_path() -> Option<PathBuf> {
    Some(
        winc_config::state_path()?
            .parent()?
            .join("agent-commands.json"),
    )
}

/// The last known slash commands of agent `name`.
pub(crate) fn known_commands(name: &str) -> Vec<winc_acp::Command> {
    let Some(text) = commands_path().and_then(|p| winc_backend::fs::read_to_string(p).ok()) else {
        return Vec::new();
    };
    let field = |j: &Json, k: &str| j.get(k).and_then(Json::as_str).map(str::to_owned);
    (Json::parse(&text).as_ref())
        .and_then(|json| json.get(name)?.as_array().map(<[Json]>::to_vec))
        .unwrap_or_default()
        .iter()
        .filter_map(|c| {
            Some(winc_acp::Command {
                name: field(c, "name")?,
                description: field(c, "description").unwrap_or_default(),
                hint: field(c, "hint"),
            })
        })
        .collect()
}

/// Remembers `commands` as agent `name`'s slash commands.
pub(crate) fn remember_commands(name: &str, commands: &[winc_acp::Command]) {
    let Some(path) = commands_path() else {
        return;
    };
    let mut root = (winc_backend::fs::read_to_string(&path).ok())
        .and_then(|t| Json::parse(&t))
        .and_then(|j| match j {
            Json::Object(map) => Some(map),
            _ => None,
        })
        .unwrap_or_default();
    let list = (commands.iter())
        .map(|c| {
            let mut fields = vec![
                ("name", Json::String(c.name.clone())),
                ("description", Json::String(c.description.clone())),
            ];
            if let Some(hint) = &c.hint {
                fields.push(("hint", Json::String(hint.clone())));
            }
            Json::object(fields)
        })
        .collect();
    root.insert(name.to_owned(), Json::Array(list));
    if let Some(dir) = path.parent() {
        let _ = winc_backend::fs::create_dir_all(dir);
    }
    let _ = winc_backend::fs::write(&path, Json::Object(root).compact());
}
