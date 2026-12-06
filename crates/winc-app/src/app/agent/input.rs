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
            Key::Named(NamedKey::Escape) if self.agent.picker => self.agent.picker = false,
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
        if self.agent.picker && !matches!(target, Some(AgentHit::Picker | AgentHit::Choose(_))) {
            self.agent.picker = false;
            self.request_redraw();
            return true;
        }
        if self.agent.input.view.area.contains(x, y) {
            self.click_field(x, y);
            self.request_redraw();
            return true;
        }
        match target {
            Some(AgentHit::Picker) => self.agent.picker = !self.agent.picker,
            Some(AgentHit::Choose(index)) => self.choose_agent(index),
            Some(AgentHit::Send) => self.send_agent_message(),
            Some(AgentHit::Stop) => self.stop_agent_turn(),
            Some(AgentHit::Mode) => self.next_agent_mode(),
            Some(AgentHit::Follow) => self.agent.follow = !self.agent.follow,
            Some(AgentHit::New) => self.new_agent_thread(),
            Some(AgentHit::Permission(index)) => self.answer_agent(index),
            Some(AgentHit::Tool(entry)) => self.open_tool_location(entry),
            Some(AgentHit::Review(index)) => self.review_agent_change(index),
            Some(AgentHit::Accept(index)) => self.accept_agent_change(index),
            Some(AgentHit::Reject(index)) => self.reject_agent_change(index),
            Some(AgentHit::AcceptAll) => self.accept_all_agent_changes(),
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
            MouseScrollDelta::PixelDelta(p) => p.y as f32,
        };
        let max = (self.agent.content - self.agent.feed.h).max(0.0);
        self.agent.scroll = (self.agent.scroll + dy).clamp(0.0, max);
        self.request_redraw();
        true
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
