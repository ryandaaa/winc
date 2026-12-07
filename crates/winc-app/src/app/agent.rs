//! The coding agent panel: a conversation with an agent that speaks the Agent Client Protocol
//! (Antigravity, Gemini CLI, Claude Code, Codex, …), shown as a tab of the aux panels.
//!
//! The agent runs as a child process (see [`winc_acp`]). Its file writes go through the editor:
//! open documents change in place and are saved, and every written file is kept for review, so
//! the user can accept the change, reject it (the old text comes back) or compare both sides.
//! With "follow" on, the editor opens the files the agent reads and edits as it works.

use std::path::{Path, PathBuf};

use cpui_render::Rect;
use winc_acp::{Agent, Event, Launch, PermissionRequest, State};

use super::*;
use crate::field::TextField;

mod files;
pub(crate) mod history;
mod input;
pub(crate) mod mention;
mod selection;
mod sign_in;

/// An agent Winc knows how to start.
pub(crate) struct Preset {
    /// The name shown in the panel.
    pub(crate) name: &'static str,
    /// The program.
    pub(crate) command: &'static str,
    /// Its arguments.
    pub(crate) args: &'static [&'static str],
}

/// The agents offered in the empty panel. A custom command can be given with `WINC_ACP_AGENT`.
pub(crate) const PRESETS: &[Preset] = &[
    Preset {
        name: "Antigravity",
        command: "agy",
        args: &["acp"],
    },
    Preset {
        name: "Gemini CLI",
        command: "gemini",
        args: &["--acp"],
    },
    Preset {
        name: "Claude Code",
        command: "npx",
        args: &["-y", "@agentclientprotocol/claude-agent-acp"],
    },
    Preset {
        name: "Codex",
        command: "npx",
        args: &["-y", "@agentclientprotocol/codex-acp"],
    },
];

/// A file the agent wrote that the user has not accepted or rejected yet.
pub(crate) struct Review {
    /// The file.
    pub(crate) path: PathBuf,
    /// Its text before the agent's first write; `None` when the agent created it.
    pub(crate) old: Option<String>,
    /// Its text now.
    pub(crate) new: String,
}

/// A clickable spot in the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentHit {
    /// Open or close a dropdown.
    Open(Picker),
    /// An item of the open dropdown.
    Choose(usize),
    /// Send the message.
    Send,
    /// Stop the running turn.
    Stop,
    /// Turn following on or off.
    Follow,
    /// Stop the agent and start over.
    New,
    /// An option of the permission card.
    Permission(usize),
    /// Open the first location of a tool call (entry index).
    Tool(usize),
    /// Show or hide the details of a tool call (entry index).
    Expand(usize),
    /// Compare the old and new text of a written file (review index).
    Review(usize),
    /// Keep the agent's change (review index).
    Accept(usize),
    /// Undo the agent's change (review index).
    Reject(usize),
    /// Keep every change.
    AcceptAll,
    /// Continue a saved conversation (index into the panel's history).
    History(usize),
    /// Forget a saved conversation.
    Forget(usize),
    /// Pick an item of the completion list.
    Mention(usize),
    /// Sign in with one of the agent's methods.
    SignIn(usize),
    /// Try again after signing in in a terminal.
    Retry,
    /// Cancel the queued message.
    Unqueue,
    /// Flip an on/off config option (index into the agent's options).
    Toggle(usize),
    /// The context usage ring (hover shows the numbers).
    Usage,
    /// A link in a message (index into the panel's targets).
    Link(usize),
    /// A choice the agent offered (index into the panel's targets): sends it.
    Answer(usize),
}

/// A toolbar button that did not fit: what it does, its label, and whether it is on.
pub(crate) type Overflow = (AgentHit, String, bool);

/// A dropdown of the message box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Picker {
    /// The agent to talk to.
    Agent,
    /// The agent's mode (ask, code, …).
    Mode,
    /// The model the agent uses.
    Model,
    /// Another config option of the agent (index into its options).
    Config(usize),
    /// The settings that did not fit in the toolbar.
    More,
}

/// The state of the agent panel.
pub(crate) struct AgentPanel {
    /// The tab exists.
    pub(crate) open: bool,
    /// The tab is the one shown in its dock.
    pub(crate) in_panel: bool,
    /// The tab sits in the right dock.
    pub(crate) right: bool,
    /// The message being written.
    pub(crate) input: TextField,
    /// The running agent.
    pub(crate) agent: Option<Agent>,
    /// The name of the running agent.
    pub(crate) name: String,
    /// Why the agent could not start or stopped.
    pub(crate) error: Option<String>,
    /// The question the agent is waiting on.
    pub(crate) permission: Option<PermissionRequest>,
    /// Written files waiting for review.
    pub(crate) reviews: Vec<Review>,
    /// Open the files the agent works on.
    pub(crate) follow: bool,
    /// How far the conversation is scrolled up from its end (logical pixels).
    pub(crate) scroll: f32,
    /// The height of the conversation at the last frame.
    pub(crate) content: f32,
    /// The panel body (window coordinates).
    pub(crate) rect: Rect,
    /// The conversation area at the last frame.
    pub(crate) feed: Rect,
    /// Clickable spots at the last frame.
    pub(crate) hits: Vec<(Rect, AgentHit)>,
    /// The agent the next conversation starts with (index into [`agent_choices`]).
    pub(crate) choice: usize,
    /// Tool calls (ids) shown the other way round from their default: details hidden, except
    /// for failed calls.
    pub(crate) toggled: std::collections::HashSet<String>,
    /// Saved conversations, newest first (read when the panel opens).
    pub(crate) history: Vec<history::Saved>,
    /// The completion list of the message box, and its selected item.
    pub(crate) mentions: Vec<mention::Mention>,
    pub(crate) mention: usize,
    /// The word the list was made for: its start and text.
    pub(crate) mention_word: Option<(usize, String)>,
    /// A terminal sign-in was started: offer to try again.
    pub(crate) signing_in: bool,
    /// The toolbar buttons that did not fit, listed by the "more" dropdown.
    pub(crate) overflow: Vec<Overflow>,
    /// The slash commands last saved for the running agent.
    pub(crate) remembered: Vec<winc_acp::Command>,
    /// Link addresses and choice texts of the last frame; [`AgentHit::Link`] and
    /// [`AgentHit::Answer`] index into it.
    pub(crate) targets: Vec<String>,
    /// The open dropdown.
    pub(crate) picker: Option<Picker>,
    /// The first message, sent once the agent has started.
    pub(crate) queued: Option<String>,
    /// The caret of the message box at the last frame, for the input method.
    pub(crate) caret: Option<Rect>,
}

impl Default for AgentPanel {
    fn default() -> Self {
        Self {
            open: false,
            in_panel: false,
            right: true,
            input: TextField::multiline(),
            agent: None,
            name: String::new(),
            error: None,
            permission: None,
            reviews: Vec::new(),
            follow: true,
            scroll: 0.0,
            content: 0.0,
            rect: Rect::default(),
            feed: Rect::default(),
            hits: Vec::new(),
            caret: None,
            choice: 0,
            picker: None,
            targets: Vec::new(),
            history: Vec::new(),
            mentions: Vec::new(),
            mention: 0,
            mention_word: None,
            signing_in: false,
            overflow: Vec::new(),
            remembered: Vec::new(),
            toggled: std::collections::HashSet::new(),
            queued: None,
        }
    }
}

/// The agents offered: the presets, then `WINC_ACP_AGENT` when set.
pub(crate) fn agent_choices() -> Vec<(String, Launch)> {
    let mut list: Vec<(String, Launch)> = PRESETS
        .iter()
        .map(|p| {
            let launch = Launch {
                command: p.command.to_owned(),
                args: p.args.iter().map(|a| (*a).to_owned()).collect(),
                env: Vec::new(),
                cwd: PathBuf::new(),
            };
            (p.name.to_owned(), launch)
        })
        .collect();
    if let Ok(custom) = std::env::var("WINC_ACP_AGENT") {
        let mut words = custom.split_whitespace().map(str::to_owned);
        if let Some(command) = words.next() {
            let name = Path::new(&command)
                .file_name()
                .map_or(command.clone(), |n| n.to_string_lossy().into_owned());
            let launch = Launch {
                command,
                args: words.collect(),
                env: Vec::new(),
                cwd: PathBuf::new(),
            };
            list.insert(0, (name, launch));
        }
    }
    list
}

/// Whether the details of `tool` show.
pub(crate) fn tool_expanded(panel: &AgentPanel, tool: &winc_acp::ToolCall) -> bool {
    // Failed calls and commands still running open by default.
    let running = tool.terminal.is_some() && !tool.status.finished();
    // An edit waiting for permission shows what it would change.
    let asking = (panel.permission.as_ref()).is_some_and(|r| r.tool_call == tool.id);
    (tool.status == winc_acp::Status::Failed || running || asking)
        != panel.toggled.contains(&tool.id)
}

impl App {
    /// The agent tab is shown in its dock.
    pub(crate) fn agent_tab_shown(&self) -> bool {
        self.agent.open
            && self.agent.in_panel
            && self.terminal.dock_visible(self.aux_tab_dock(AuxTab::Agent))
    }

    /// The panel shows a spinner: the agent is starting or working.
    pub(in crate::app) fn agent_animating(&self) -> bool {
        self.agent_tab_shown()
            && self.animations_on()
            && (self.agent.agent.as_ref()).is_some_and(|a| a.busy() || a.state == State::Starting)
    }

    /// Shows the agent panel, or hides it when it has the focus.
    pub(in crate::app) fn toggle_agent_panel(&mut self) {
        if self.agent_tab_shown() && self.focus == Focus::Agent {
            self.hide_agent_panel();
        } else {
            self.show_agent_tab();
        }
    }

    /// The status bar button: hides the panel while it shows, otherwise shows it.
    pub(in crate::app) fn click_agent_button(&mut self) {
        if self.agent_tab_shown() {
            self.hide_agent_panel();
        } else {
            self.show_agent_tab();
        }
    }

    /// Hides the agent tab (the agent keeps running); its dock closes when nothing else is in it.
    fn hide_agent_panel(&mut self) {
        {
            let dock = self.aux_tab_dock(AuxTab::Agent);
            self.agent.in_panel = false;
            let others = self.aux_tabs_in(dock).iter().any(|t| *t != AuxTab::Agent);
            if self.terminal.dock(dock).open && !others && !self.terminal.dock_has_tabs(dock) {
                self.set_dock_open(dock, false);
            }
            if self.editor.active.is_some() {
                self.focus = Focus::Editor;
            }
            self.relayout();
            self.request_redraw();
        }
    }

    /// Shows the agent tab in its dock and gives its input the focus.
    pub(in crate::app) fn show_agent_tab(&mut self) {
        self.agent.open = true;
        self.agent.history = history::load_history();
        let dock = self.aux_tab_dock(AuxTab::Agent);
        self.hide_aux_tab(dock);
        self.agent.in_panel = true;
        self.reveal_aux_panel(dock);
        self.focus = Focus::Agent;
        self.relayout();
        self.request_redraw();
    }

    /// Closes the agent tab and stops the agent.
    pub(in crate::app) fn close_agent_tab(&mut self) {
        if let Some(agent) = &mut self.agent.agent {
            agent.stop();
        }
        self.agent.agent = None;
        self.agent.permission = None;
        self.agent.open = false;
        self.agent.in_panel = false;
        if self.focus == Focus::Agent && self.editor.active.is_some() {
            self.focus = Focus::Editor;
        }
        let dock = self.aux_tab_dock(AuxTab::Agent);
        self.after_aux_tab_closed(dock);
        self.relayout();
        self.request_redraw();
    }

    /// Lays out the agent tab: the dock's card below its tab row.
    pub(in crate::app) fn place_agent(&mut self) {
        self.agent.rect = Rect::default();
        if !self.agent_tab_shown() {
            return;
        }
        let card = self.terminal_dock_card(self.aux_tab_dock(AuxTab::Agent));
        let top = card.y + crate::app::terminal::header_height(card);
        self.agent.rect = Rect::new(card.x, top, card.w, (card.bottom() - top).max(0.0));
    }

    /// Starts agent `index` of [`agent_choices`] in the project folder.
    pub(in crate::app) fn start_agent(&mut self, index: usize) {
        self.start_agent_session(index, None);
    }

    /// Starts agent `index`, continuing session `resume` when given.
    pub(in crate::app) fn start_agent_session(&mut self, index: usize, resume: Option<String>) {
        let Some((name, mut launch)) = agent_choices().into_iter().nth(index) else {
            return;
        };
        launch.cwd = self.agent_cwd();
        let proxy = self.link.proxy.clone();
        let wake = move || {
            if let Some(proxy) = &proxy {
                let _ = proxy.send_event(UserEvent::Agent);
            }
        };
        self.agent.name = name;
        self.agent.scroll = 0.0;
        match Agent::start_session(&launch, resume, wake) {
            Ok(agent) => {
                self.agent.agent = Some(agent);
                self.agent.error = None;
            }
            Err(e) => {
                let command = launch.command;
                self.agent.error = Some(winc_i18n::t!(
                    "agent-start-failed",
                    command = command,
                    error = e.to_string()
                ));
            }
        }
        self.focus = Focus::Agent;
        self.request_redraw();
    }

    /// Stops the agent and empties the conversation; the agent list shows again.
    pub(in crate::app) fn new_agent_thread(&mut self) {
        if let Some(agent) = &mut self.agent.agent {
            agent.stop();
        }
        self.agent.agent = None;
        self.agent.permission = None;
        self.agent.error = None;
        self.agent.queued = None;
        self.agent.scroll = 0.0;
        self.request_redraw();
    }

    /// Picks agent `index` in the dropdown; a running agent of another kind is replaced.
    pub(in crate::app) fn choose_agent(&mut self, index: usize) {
        self.agent.picker = None;
        let changed = index != self.agent.choice;
        self.agent.choice = index;
        if changed && self.agent.agent.is_some() {
            self.new_agent_thread();
            self.start_agent(index);
        }
        self.request_redraw();
    }

    /// With the window in the background, asks for attention and keeps `message` to show when
    /// the user comes back (like long terminal commands).
    fn agent_attention(&mut self, message: impl Into<String>) {
        if self.window.focused {
            return;
        }
        self.terminal.pending_notice = Some(message.into());
        if let Some(window) = &self.window.handle {
            window.request_user_attention(Some(winit::window::UserAttentionType::Informational));
        }
    }

    /// Cancels the message waiting for the turn to end; its text goes back to the box.
    pub(in crate::app) fn unqueue_agent_message(&mut self) {
        if let Some(text) = self.agent.queued.take()
            && self.agent.input.text().trim().is_empty()
        {
            self.agent.input.set_text(&text);
        }
        self.request_redraw();
    }

    /// Handles what the agent sent.
    pub(in crate::app) fn poll_agent(&mut self) {
        let Some(agent) = &mut self.agent.agent else {
            return;
        };
        let events = agent.poll();
        for event in events {
            match event {
                Event::SignIn => {}
                Event::Ready => {
                    if let Some(text) = self.agent.queued.take() {
                        let files = self.agent_files(&text);
                        if let Some(agent) = &mut self.agent.agent {
                            agent.prompt(&text, &files);
                        }
                    }
                }
                Event::TurnEnded(reason) => {
                    self.save_agent_thread();
                    self.agent_attention(winc_i18n::t!("agent-done"));
                    match self.agent.queued.take() {
                        // Stopped by the user: the waiting message goes back to the box.
                        Some(text) if reason == "cancelled" => {
                            if self.agent.input.text().trim().is_empty() {
                                self.agent.input.set_text(&text);
                            }
                        }
                        Some(text) => {
                            let files = self.agent_files(&text);
                            if let Some(agent) = &mut self.agent.agent {
                                agent.prompt(&text, &files);
                            }
                        }
                        None => {}
                    }
                }
                Event::Updated(applied) => {
                    if let Some(at) = applied.locations.last() {
                        self.follow_agent(&at.path.clone(), at.line);
                    }
                    self.remember_agent_commands();
                }
                Event::Permission(request) => {
                    self.agent_attention(winc_i18n::t!(
                        "agent-asks",
                        title = request.title.clone()
                    ));
                    self.agent.permission = Some(request);
                    self.agent.scroll = 0.0;
                }
                Event::ReadFile {
                    id,
                    path,
                    line,
                    limit,
                } => {
                    let text = self.agent_read(&path, line, limit);
                    if let Some(agent) = &mut self.agent.agent {
                        agent.reply_text(id, text);
                    }
                }
                Event::WriteFile { id, path, content } => {
                    let result = self.agent_write(&path, &content);
                    if result.is_ok() {
                        self.follow_agent(&path, None);
                    }
                    if let Some(agent) = &mut self.agent.agent {
                        agent.reply_ok(id, result);
                    }
                }
                Event::Failed(error) => {
                    if let Some(text) = self.agent.queued.take() {
                        self.agent.input.set_text(&text);
                    }
                    self.agent.error = Some(error);
                    self.agent.permission = None;
                }
            }
        }
        self.request_redraw();
    }

    /// Sends the message in the input, with the files named `@path` attached. With no agent
    /// running, the chosen agent starts and gets the message once it is ready.
    pub(in crate::app) fn send_agent_message(&mut self) {
        let text = self.agent.input.text().trim().to_owned();
        if text.is_empty() {
            return;
        }
        if self.agent.agent.is_none() {
            self.start_agent(self.agent.choice);
            if self.agent.agent.is_some() {
                self.agent.queued = Some(text);
                self.agent.input.set_text("");
            }
            return;
        }
        let Some(agent) = &mut self.agent.agent else {
            return;
        };
        // While the agent works (or starts), the message waits and goes when the turn ends.
        if agent.busy() || agent.state == State::Starting {
            self.agent.queued = Some(match self.agent.queued.take() {
                Some(earlier) => format!("{earlier}\n\n{text}"),
                None => text,
            });
            self.agent.input.set_text("");
            return self.request_redraw();
        }
        if agent.state != State::Ready {
            return;
        }
        let files = self.agent_files(&text);
        let Some(agent) = &mut self.agent.agent else {
            return;
        };
        agent.prompt(&text, &files);
        self.agent.input.set_text("");
        self.agent.scroll = 0.0;
        self.request_redraw();
    }

    /// The existing files named `@path` (or `@path#L5-12`) in `text`, relative to the project
    /// folder.
    fn agent_files(&self, text: &str) -> Vec<winc_acp::Attachment> {
        let root = self.editor.root().map(Path::to_path_buf);
        text.split_whitespace()
            .filter_map(|word| word.strip_prefix('@'))
            .map(|name| name.trim_end_matches([',', '.', ';', ':', ')']))
            .filter(|name| !name.is_empty())
            .map(selection::split_lines)
            .map(|(name, lines)| winc_acp::Attachment {
                path: match &root {
                    Some(root) if Path::new(name).is_relative() => root.join(name),
                    _ => PathBuf::from(name),
                },
                lines,
            })
            .filter(|file| winc_backend::fs::is_file(&file.path))
            .collect()
    }

    /// Stops the running turn; a pending question is answered "cancelled".
    pub(in crate::app) fn stop_agent_turn(&mut self) {
        let permission = self.agent.permission.take();
        if let Some(agent) = &mut self.agent.agent {
            if let Some(request) = permission {
                agent.answer_permission(request.id, None);
            }
            agent.cancel();
        }
        self.request_redraw();
    }

    /// Answers the pending question with option `index`.
    pub(in crate::app) fn answer_agent(&mut self, index: usize) {
        let Some(request) = self.agent.permission.take() else {
            return;
        };
        let option = request.options.get(index).map(|o| o.id.clone());
        if let Some(agent) = &mut self.agent.agent {
            agent.answer_permission(request.id, option.as_deref());
        }
        self.request_redraw();
    }

    /// Picks item `index` of the open dropdown.
    pub(in crate::app) fn pick_agent_item(&mut self, index: usize) {
        let picker = self.agent.picker.take();
        if picker == Some(Picker::Agent) {
            return self.choose_agent(index);
        }
        if picker == Some(Picker::More) {
            match self.agent.overflow.get(index).map(|(hit, _, _)| *hit) {
                Some(AgentHit::Toggle(i)) => self.toggle_agent_option(i),
                Some(AgentHit::Open(kind)) => self.agent.picker = Some(kind),
                _ => {}
            }
            return self.request_redraw();
        }
        let Some(agent) = &mut self.agent.agent else {
            return;
        };
        match picker {
            Some(Picker::Mode) => {
                if let Some(id) = agent.modes().get(index).map(|m| m.id.clone()) {
                    agent.set_mode(&id);
                }
            }
            Some(Picker::Model) => {
                if let Some(id) = agent.thread.models.get(index).map(|m| m.id.clone()) {
                    agent.set_model(&id);
                }
            }
            Some(Picker::Config(option)) => {
                let value = (agent.thread.options.get(option))
                    .and_then(|o| Some((o.id.clone(), o.choices.get(index)?.id.clone())));
                if let Some((id, value)) = value {
                    agent.set_option(&id, &value);
                }
            }
            _ => {}
        }
        self.request_redraw();
    }

    /// Flips on/off config option `index`.
    pub(in crate::app) fn toggle_agent_option(&mut self, index: usize) {
        let Some(agent) = &mut self.agent.agent else {
            return;
        };
        let Some(option) = agent.thread.options.get(index) else {
            return;
        };
        let (id, value) = (option.id.clone(), (option.current != "true").to_string());
        agent.set_option(&id, &value);
        self.request_redraw();
    }

    /// With following on, opens `path` and shows `line` (from 1) or the first change.
    fn follow_agent(&mut self, path: &Path, line: Option<u32>) {
        if !self.agent.follow || !winc_backend::fs::is_file(path) {
            return;
        }
        let keep = self.focus;
        let line = line.map(|l| l.saturating_sub(1) as usize);
        self.open_path_then(path, move |app| {
            if let Some(line) = line {
                app.go_to(line, 0, 0);
            }
            app.focus = keep;
        });
    }
}
