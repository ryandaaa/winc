//! Keys, clicks and the wheel in the agent panel.

use winit::event::{KeyEvent, MouseScrollDelta};
use winit::keyboard::{Key, NamedKey};

use super::*;
use crate::layout::hit;

impl App {
    /// A key with the focus in the agent's input.
    pub(in crate::app) fn on_key_agent(&mut self, event: &KeyEvent, base: &str, cmd: bool) {
        let shift = self.pointer.modifiers.shift_key();
        match &event.logical_key {
            Key::Named(NamedKey::Escape) if self.agent.picker.is_some() => self.agent.picker = None,
            Key::Named(NamedKey::Escape) if self.agent_mentions_shown() => {
                self.dismiss_agent_mentions();
                return;
            }
            Key::Named(NamedKey::ArrowUp) if self.agent_mentions_shown() => {
                self.move_agent_mention(-1);
            }
            Key::Named(NamedKey::ArrowDown) if self.agent_mentions_shown() => {
                self.move_agent_mention(1);
            }
            Key::Named(NamedKey::Enter | NamedKey::Tab)
                if self.agent_mentions_shown() && !shift =>
            {
                self.accept_agent_mention(self.agent.mention);
                return;
            }
            Key::Named(NamedKey::Enter) if self.agent.permission.is_some() && !shift => {
                let allow = (self.agent.permission.as_ref())
                    .and_then(|r| r.options.iter().position(|o| o.allows()))
                    .unwrap_or(0);
                self.answer_agent(allow);
            }
            Key::Named(NamedKey::Escape) if self.agent.permission.is_some() => {
                let reject = (self.agent.permission.as_ref())
                    .and_then(|r| r.options.iter().position(|o| !o.allows()));
                match reject {
                    Some(index) => self.answer_agent(index),
                    None => self.stop_agent_turn(),
                }
            }
            Key::Named(NamedKey::Enter) if shift => self.edit_field(|f| f.insert("\n")),
            Key::Named(NamedKey::Enter) => self.send_agent_message(),
            Key::Named(NamedKey::Escape) if self.agent.agent.as_ref().is_some_and(Agent::busy) => {
                self.stop_agent_turn();
            }
            Key::Named(NamedKey::Escape) => {
                self.ime.field_preedit.clear();
                if self.editor.active.is_some() {
                    self.focus = Focus::Editor;
                }
            }
            _ => self.on_key_field(event, base, cmd),
        }
        self.refresh_agent_mentions();
        self.request_redraw();
    }

    /// What the pointer at (`x`, `y`) is over in the agent panel; `None` outside it.
    pub(in crate::app) fn agent_hover_at(&self, x: f32, y: f32) -> Option<Hover> {
        if !self.agent_tab_shown() || !self.agent.rect.contains(x, y) {
            return None;
        }
        Some(hit(&self.agent.hits, x, y).map_or(Hover::None, Hover::Agent))
    }

    /// Handles a press at (`x`, `y`); returns whether it was in the agent panel.
    pub(in crate::app) fn click_agent(&mut self, x: f32, y: f32) -> bool {
        if !self.agent_tab_shown() || !self.agent.rect.contains(x, y) {
            return false;
        }
        self.focus = Focus::Agent;
        let target = hit(&self.agent.hits, x, y);
        let in_picker = matches!(target, Some(AgentHit::Open(_) | AgentHit::Choose(_)));
        if self.agent.picker.is_some() && !in_picker {
            self.agent.picker = None;
            self.request_redraw();
            return true;
        }
        if self.agent.input.view.area.contains(x, y) {
            self.click_field(x, y);
            self.refresh_agent_mentions();
            self.request_redraw();
            return true;
        }
        match target {
            Some(AgentHit::Open(picker)) => {
                self.agent.picker = (self.agent.picker != Some(picker)).then_some(picker);
            }
            Some(AgentHit::Choose(index)) => self.pick_agent_item(index),
            Some(AgentHit::Send) => self.send_agent_message(),
            Some(AgentHit::Stop) => self.stop_agent_turn(),
            Some(AgentHit::Follow) => self.agent.follow = !self.agent.follow,
            Some(AgentHit::New) => self.new_agent_thread(),
            Some(AgentHit::Permission(index)) => self.answer_agent(index),
            Some(AgentHit::Tool(entry)) => self.open_tool_location(entry),
            Some(AgentHit::Expand(entry)) => self.toggle_tool(entry),
            Some(AgentHit::Review(index)) => self.review_agent_change(index),
            Some(AgentHit::Accept(index)) => self.accept_agent_change(index),
            Some(AgentHit::Reject(index)) => self.reject_agent_change(index),
            Some(AgentHit::AcceptAll) => self.accept_all_agent_changes(),
            Some(AgentHit::History(i)) => self.resume_agent_thread(i),
            Some(AgentHit::Mention(i)) => self.accept_agent_mention(i),
            Some(AgentHit::SignIn(i)) => self.sign_in_agent(i),
            Some(AgentHit::Retry) => self.retry_agent_session(),
            Some(AgentHit::Toggle(i)) => self.toggle_agent_option(i),
            Some(AgentHit::Usage) => {}
            Some(AgentHit::Unqueue) => self.unqueue_agent_message(),
            Some(AgentHit::Forget(i)) => self.forget_agent_thread(i),
            Some(AgentHit::Link(i)) => {
                if let Some(url) = self.agent.targets.get(i).cloned() {
                    self.open_agent_link(&url);
                }
            }
            Some(AgentHit::Answer(i)) => {
                if let Some(text) = self.agent.targets.get(i).cloned() {
                    self.agent.input.set_text(&text);
                    self.send_agent_message();
                }
            }
            None => {}
        }
        self.request_redraw();
        true
    }

    /// Scrolls the conversation; returns whether the pointer was over it.
    pub(in crate::app) fn agent_wheel(&mut self, delta: MouseScrollDelta) -> bool {
        let (x, y) = self.pointer.mouse;
        if !self.agent_tab_shown() || !self.agent.feed.contains(x, y) {
            return false;
        }
        let dy = match delta {
            MouseScrollDelta::LineDelta(_, dy) => dy * 48.0,
            MouseScrollDelta::PixelDelta(p) => {
                let scale = (self.frame.renderer.as_ref()).map_or(1.0, |r| r.scale());
                p.y as f32 / scale
            }
        };
        let max = (self.agent.content - self.agent.feed.h).max(0.0);
        self.agent.scroll = (self.agent.scroll + dy).clamp(0.0, max);
        self.request_redraw();
        true
    }

    /// Opens link `url` of a message: files (`file://`, or paths relative to the project, with an
    /// optional `#L12` line) in the editor, anything else in the browser.
    fn open_agent_link(&mut self, url: &str) {
        let (target, line) = match url.rsplit_once("#L") {
            Some((target, line)) => (
                target,
                line.split(['-', 'C'])
                    .next()
                    .and_then(|l| l.parse::<usize>().ok()),
            ),
            None => (url, None),
        };
        let web = target.starts_with("http://")
            || target.starts_with("https://")
            || target.starts_with("mailto:");
        if web {
            if let Err(e) = crate::system::open_url(url) {
                self.agent.error = Some(e.to_string());
            }
            return;
        }
        let path = match target.strip_prefix("file://") {
            Some(rest) => std::path::PathBuf::from(percent_decode(rest)),
            None => match self.editor.root() {
                Some(root) if std::path::Path::new(target).is_relative() => {
                    root.join(percent_decode(target))
                }
                _ => std::path::PathBuf::from(percent_decode(target)),
            },
        };
        if !winc_backend::fs::is_file(&path) {
            return;
        }
        self.open_path_then(&path, move |app| {
            if let Some(line) = line {
                app.go_to(line.saturating_sub(1), 0, 0);
            }
        });
    }

    /// Shows or hides the details of the tool call at entry `index`.
    fn toggle_tool(&mut self, index: usize) {
        let Some(agent) = &self.agent.agent else {
            return;
        };
        if let Some(winc_acp::Entry::Tool(tool)) = agent.thread.entries.get(index) {
            let id = tool.id.clone();
            if !self.agent.toggled.remove(&id) {
                self.agent.toggled.insert(id);
            }
        }
    }

    /// Opens the first location of the tool call at entry `index`, or its first written file.
    fn open_tool_location(&mut self, index: usize) {
        let Some(agent) = &self.agent.agent else {
            return;
        };
        let Some(winc_acp::Entry::Tool(tool)) = agent.thread.entries.get(index) else {
            return;
        };
        let target = (tool.locations.first())
            .map(|l| (l.path.clone(), l.line))
            .or_else(|| tool.diffs.first().map(|d| (d.path.clone(), None)));
        if let Some((path, line)) = target {
            let line = line.map(|l| l.saturating_sub(1) as usize);
            self.open_path_then(&path, move |app| {
                if let Some(line) = line {
                    app.go_to(line, 0, 0);
                }
            });
        }
    }
}

/// Decodes `%xx` escapes in a link.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%'
            && let (Some(h), Some(l)) = (
                bytes.get(i + 1).and_then(|b| hex(*b)),
                bytes.get(i + 2).and_then(|b| hex(*b)),
            )
        {
            out.push((h * 16 + l) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}
