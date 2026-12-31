//! The conversation an agent reports through `session/update`, kept as a list of entries.

use std::path::PathBuf;

use winc_config::Json;

/// What a tool call does, for its icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
    /// Reads files or data.
    Read,
    /// Changes files.
    Edit,
    /// Deletes files.
    Delete,
    /// Moves or renames files.
    Move,
    /// Searches.
    Search,
    /// Runs a command.
    Execute,
    /// Thinks or plans.
    Think,
    /// Fetches from the network.
    Fetch,
    /// Switches the session mode.
    SwitchMode,
    /// Anything else.
    Other,
}

impl ToolKind {
    fn parse(s: &str) -> Self {
        match s {
            "read" => Self::Read,
            "edit" => Self::Edit,
            "delete" => Self::Delete,
            "move" => Self::Move,
            "search" => Self::Search,
            "execute" => Self::Execute,
            "think" => Self::Think,
            "fetch" => Self::Fetch,
            "switch_mode" => Self::SwitchMode,
            _ => Self::Other,
        }
    }
}

/// How far a tool call or plan entry has got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Not started, or waiting for approval.
    Pending,
    /// Running.
    InProgress,
    /// Done.
    Completed,
    /// Failed.
    Failed,
    /// Cancelled by the user.
    Cancelled,
}

impl Status {
    fn parse(s: &str) -> Self {
        match s {
            "in_progress" => Self::InProgress,
            "completed" => Self::Completed,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            _ => Self::Pending,
        }
    }

    /// Whether the call or entry has finished, one way or another.
    pub fn finished(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

/// A file change proposed or made by a tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diff {
    /// The file (absolute).
    pub path: PathBuf,
    /// Its text before; `None` for a new file.
    pub old: Option<String>,
    /// Its text after.
    pub new: String,
}

impl Diff {
    /// Lines added and removed, counted by a simple line comparison.
    pub fn counts(&self) -> (usize, usize) {
        let old: Vec<&str> = self.old.as_deref().unwrap_or("").lines().collect();
        let new: Vec<&str> = self.new.lines().collect();
        let common = lcs(&old, &new);
        (new.len() - common, old.len() - common)
    }
}

impl Diff {
    /// The changed lines with `context` unchanged lines around them: `' '`, `'+'` or `'-'` and
    /// the line. Changes far apart are separated by a `'~'` line.
    pub fn lines(&self, context: usize) -> Vec<(char, String)> {
        let old: Vec<&str> = self.old.as_deref().unwrap_or("").lines().collect();
        let new: Vec<&str> = self.new.lines().collect();
        let all = edit_script(&old, &new);
        // Keep each line within `context` of a change.
        let changed: Vec<usize> = (all.iter().enumerate())
            .filter(|(_, (kind, _))| *kind != ' ')
            .map(|(i, _)| i)
            .collect();
        let near = |i: usize| {
            let at = changed.partition_point(|&c| c < i.saturating_sub(context));
            changed.get(at).is_some_and(|&c| c <= i + context)
        };
        let mut out = Vec::new();
        let mut last = None;
        for (i, (kind, line)) in all.into_iter().enumerate() {
            if !near(i) {
                continue;
            }
            if last.is_some_and(|l| l + 1 < i) {
                out.push(('~', String::new()));
            }
            out.push((kind, line.to_owned()));
            last = Some(i);
        }
        out
    }
}

/// Every line of `a` and `b` in order, marked `' '` (both), `'-'` (only `a`) or `'+'` (only
/// `b`). A very large change in the middle is shown as all removed, then all added.
fn edit_script<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<(char, &'a str)> {
    let head = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let tail = (a[head..].iter().rev())
        .zip(b[head..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (ma, mb) = (&a[head..a.len() - tail], &b[head..b.len() - tail]);
    let mut out: Vec<(char, &str)> = a[..head].iter().map(|l| (' ', *l)).collect();
    if ma.len() * mb.len() > 4_000_000 {
        out.extend(ma.iter().map(|l| ('-', *l)));
        out.extend(mb.iter().map(|l| ('+', *l)));
    } else {
        // table[i][j]: common lines of ma[i..] and mb[j..].
        let w = mb.len() + 1;
        let mut table = vec![0u32; (ma.len() + 1) * w];
        for i in (0..ma.len()).rev() {
            for j in (0..mb.len()).rev() {
                table[i * w + j] = if ma[i] == mb[j] {
                    table[(i + 1) * w + j + 1] + 1
                } else {
                    table[(i + 1) * w + j].max(table[i * w + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < ma.len() || j < mb.len() {
            if i < ma.len() && j < mb.len() && ma[i] == mb[j] {
                out.push((' ', ma[i]));
                i += 1;
                j += 1;
            } else if i < ma.len()
                && (j == mb.len() || table[(i + 1) * w + j] >= table[i * w + j + 1])
            {
                out.push(('-', ma[i]));
                i += 1;
            } else {
                out.push(('+', mb[j]));
                j += 1;
            }
        }
    }
    out.extend(a[a.len() - tail..].iter().map(|l| (' ', *l)));
    out
}

/// Length of the longest common subsequence of two line lists (bounded work for big files).
fn lcs(a: &[&str], b: &[&str]) -> usize {
    // Trim the common head and tail first: most edits are local.
    let head = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let (a, b) = (&a[head..], &b[head..]);
    let tail = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (a, b) = (&a[..a.len() - tail], &b[..b.len() - tail]);
    if a.len() * b.len() > 4_000_000 {
        return head + tail;
    }
    let mut row = vec![0usize; b.len() + 1];
    for x in a {
        let mut prev = 0;
        for (j, y) in b.iter().enumerate() {
            let keep = row[j + 1];
            row[j + 1] = if x == y {
                prev + 1
            } else {
                row[j + 1].max(row[j])
            };
            prev = keep;
        }
    }
    head + tail + row[b.len()]
}

/// A place in a file a tool call works on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    /// The file (absolute).
    pub path: PathBuf,
    /// The line, from 1.
    pub line: Option<u32>,
}

/// One tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCall {
    /// The agent's id for it.
    pub id: String,
    /// What it does, for people.
    pub title: String,
    /// Its kind.
    pub kind: ToolKind,
    /// How far it has got.
    pub status: Status,
    /// File changes it carries.
    pub diffs: Vec<Diff>,
    /// Text content it carries (output, results).
    pub text: String,
    /// Where it works.
    pub locations: Vec<Location>,
    /// The terminal (Winc runs it) whose output belongs to this call.
    pub terminal: Option<String>,
}

/// One entry of a plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanEntry {
    /// What the step is.
    pub content: String,
    /// How far it has got.
    pub status: Status,
}

/// One entry of the conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    /// A message from the user.
    User(String),
    /// Text from the agent (Markdown).
    Agent(String),
    /// The agent's visible reasoning.
    Thought(String),
    /// A tool call.
    Tool(ToolCall),
    /// The agent's plan.
    Plan(Vec<PlanEntry>),
}

/// A session mode the agent offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mode {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
}

/// A session setting the agent offers (`configOptions`): a choice or an on/off switch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigOption {
    /// Its id.
    pub id: String,
    /// Its label.
    pub name: String,
    /// `mode`, `model`, `thought_level`, `speed`, ... or empty.
    pub category: String,
    /// The choices of a select option; empty for a switch.
    pub choices: Vec<Mode>,
    /// The current value (`true`/`false` for a switch).
    pub current: String,
    /// Whether it is an on/off switch.
    pub boolean: bool,
}

/// A slash command the agent offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    /// Its name, without the slash.
    pub name: String,
    /// What it does.
    pub description: String,
    /// A hint for its argument, when it takes one.
    pub hint: Option<String>,
}

/// What an update changed, for the client to react to.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Applied {
    /// Locations the agent just started working on, for "follow the agent".
    pub locations: Vec<Location>,
}

/// The conversation of one session.
#[derive(Debug, Clone, Default)]
pub struct Thread {
    /// Entries, oldest first.
    pub entries: Vec<Entry>,
    /// Modes the agent offers.
    pub modes: Vec<Mode>,
    /// The current mode's id.
    pub mode: Option<String>,
    /// Slash commands the agent offers.
    pub commands: Vec<Command>,
    /// Models the agent offers.
    pub models: Vec<Mode>,
    /// The current model's id.
    pub model: Option<String>,
    /// The title the agent gave the session.
    pub title: Option<String>,
    /// Tokens in the context and the context window's size.
    pub usage: Option<(u64, u64)>,
    /// The id of the config option that picks the model, when the agent offers models that way
    /// rather than through `session/set_model`.
    pub model_option: Option<String>,
    /// The id of the config option that picks the mode, likewise.
    pub mode_option: Option<String>,
    /// Every config option, in the agent's order.
    pub options: Vec<ConfigOption>,
}

impl Thread {
    /// Reads the models of a `session/new` result (`models`, or a config option of category
    /// `model`) and its modes.
    pub(crate) fn read_session(&mut self, result: &Json) {
        if let Some(modes) = result.get("modes") {
            self.mode = modes
                .get("currentModeId")
                .and_then(Json::as_str)
                .map(str::to_owned);
            self.modes = list(modes.get("availableModes"), "id", "name");
        }
        if let Some(models) = result.get("models") {
            self.model = models
                .get("currentModelId")
                .and_then(Json::as_str)
                .map(str::to_owned);
            self.models = list(models.get("availableModels"), "modelId", "name");
        }
        if let Some(options) = result.get("configOptions") {
            self.read_config_options(options);
        }
    }

    /// Reads the session config options, taking the model and mode pickers from them.
    fn read_config_options(&mut self, options: &Json) {
        self.options = (options.as_array().unwrap_or(&[]).iter())
            .map(read_option)
            .filter(|o| !o.id.is_empty())
            .collect();
        let find = |category: &str| {
            (self.options.iter())
                .find(|o| !o.boolean && (o.category == category || o.id == category))
                .cloned()
        };
        if let Some(model) = find("model") {
            self.model_option = Some(model.id);
            self.model = Some(model.current);
            self.models = model.choices;
        }
        if let Some(mode) = find("mode") {
            self.mode_option = Some(mode.id);
            self.mode = Some(mode.current);
            self.modes = mode.choices;
        }
    }

    /// The config options shown as their own dropdowns: all but the model and the mode.
    pub fn extra_options(&self) -> impl Iterator<Item = (usize, &ConfigOption)> {
        let skip = [self.model_option.as_deref(), self.mode_option.as_deref()];
        (self.options.iter().enumerate()).filter(move |(_, o)| !skip.contains(&Some(o.id.as_str())))
    }

    /// Adds a message the user sent.
    pub fn push_user(&mut self, text: &str) {
        self.entries.push(Entry::User(text.to_owned()));
    }

    /// The tool call with `id`.
    pub fn tool(&self, id: &str) -> Option<&ToolCall> {
        self.entries.iter().rev().find_map(|e| match e {
            Entry::Tool(t) if t.id == id => Some(t),
            _ => None,
        })
    }

    fn tool_mut(&mut self, id: &str) -> Option<&mut ToolCall> {
        self.entries.iter_mut().rev().find_map(|e| match e {
            Entry::Tool(t) if t.id == id => Some(t),
            _ => None,
        })
    }

    /// Marks every unfinished tool call cancelled (after the user stops the turn).
    pub fn cancel_running(&mut self) {
        for entry in &mut self.entries {
            if let Entry::Tool(t) = entry
                && !t.status.finished()
            {
                t.status = Status::Cancelled;
            }
        }
    }

    /// Applies one `session/update` payload (`params.update`).
    pub fn apply(&mut self, update: &Json) -> Applied {
        let mut applied = Applied::default();
        let kind = update
            .get("sessionUpdate")
            .and_then(Json::as_str)
            .unwrap_or("");
        match kind {
            "user_message_chunk" | "agent_message_chunk" | "agent_thought_chunk" => {
                let text = update.get("content").map(block_text).unwrap_or_default();
                self.append(kind, &text);
            }
            "tool_call" => {
                let id = str_field(update, "toolCallId");
                let mut call = ToolCall {
                    id: id.clone(),
                    title: str_field(update, "title"),
                    kind: ToolKind::parse(&str_field(update, "kind")),
                    status: Status::parse(&str_field(update, "status")),
                    diffs: Vec::new(),
                    text: String::new(),
                    locations: Vec::new(),
                    terminal: None,
                };
                fill_tool(&mut call, update);
                applied.locations = call.locations.clone();
                match self.tool_mut(&id) {
                    Some(existing) => *existing = call,
                    None => self.entries.push(Entry::Tool(call)),
                }
            }
            "tool_call_update" => {
                let id = str_field(update, "toolCallId");
                if self.tool(&id).is_none() {
                    self.entries.push(Entry::Tool(ToolCall {
                        id: id.clone(),
                        title: String::new(),
                        kind: ToolKind::Other,
                        status: Status::Pending,
                        diffs: Vec::new(),
                        text: String::new(),
                        locations: Vec::new(),
                        terminal: None,
                    }));
                }
                if let Some(call) = self.tool_mut(&id) {
                    if let Some(title) = update.get("title").and_then(Json::as_str) {
                        call.title = title.to_owned();
                    }
                    if let Some(kind) = update.get("kind").and_then(Json::as_str) {
                        call.kind = ToolKind::parse(kind);
                    }
                    if let Some(status) = update.get("status").and_then(Json::as_str) {
                        call.status = Status::parse(status);
                    }
                    let before = call.locations.clone();
                    fill_tool(call, update);
                    if call.locations != before {
                        applied.locations = call.locations.clone();
                    }
                }
            }
            "plan" => {
                let entries = update
                    .get("entries")
                    .and_then(Json::as_array)
                    .unwrap_or(&[])
                    .iter()
                    .map(|e| PlanEntry {
                        content: str_field(e, "content"),
                        status: Status::parse(&str_field(e, "status")),
                    })
                    .collect();
                match self
                    .entries
                    .iter_mut()
                    .find(|e| matches!(e, Entry::Plan(_)))
                {
                    Some(plan) => *plan = Entry::Plan(entries),
                    None => self.entries.push(Entry::Plan(entries)),
                }
            }
            "session_info_update" => {
                if let Some(title) = update.get("title") {
                    self.title = title.as_str().map(str::to_owned);
                }
            }
            "usage_update" => {
                let n = |k: &str| update.get(k).and_then(Json::as_number).map(|n| n as u64);
                if let (Some(used), Some(size)) = (n("used"), n("size")) {
                    self.usage = Some((used, size));
                }
            }
            "config_option_update" => {
                if let Some(options) = update.get("configOptions") {
                    self.read_config_options(options);
                }
            }
            "current_mode_update" => {
                self.mode = update
                    .get("currentModeId")
                    .and_then(Json::as_str)
                    .map(str::to_owned);
            }
            "available_commands_update" => {
                self.commands = update
                    .get("availableCommands")
                    .and_then(Json::as_array)
                    .unwrap_or(&[])
                    .iter()
                    .map(|c| Command {
                        name: str_field(c, "name"),
                        description: str_field(c, "description"),
                        hint: (c.get("input").and_then(|i| i.get("hint")))
                            .and_then(Json::as_str)
                            .map(str::to_owned),
                    })
                    .filter(|c| !c.name.is_empty())
                    .collect();
            }
            _ => {}
        }
        applied
    }

    /// Appends a message chunk, joining it to the previous entry of the same kind.
    fn append(&mut self, kind: &str, text: &str) {
        let last = self.entries.last_mut();
        match (kind, last) {
            ("agent_message_chunk", Some(Entry::Agent(s)))
            | ("agent_thought_chunk", Some(Entry::Thought(s)))
            | ("user_message_chunk", Some(Entry::User(s))) => s.push_str(text),
            ("agent_message_chunk", _) => self.entries.push(Entry::Agent(text.to_owned())),
            ("agent_thought_chunk", _) => self.entries.push(Entry::Thought(text.to_owned())),
            _ => self.entries.push(Entry::User(text.to_owned())),
        }
    }
}

/// Reads `content` and `locations` of a tool call or update into `call`; each replaces the
/// previous value when present.
fn fill_tool(call: &mut ToolCall, update: &Json) {
    if let Some(content) = update.get("content").and_then(Json::as_array) {
        call.diffs.clear();
        call.text.clear();
        for item in content {
            match item.get("type").and_then(Json::as_str) {
                Some("diff") => call.diffs.push(Diff {
                    path: PathBuf::from(str_field(item, "path")),
                    old: item
                        .get("oldText")
                        .and_then(Json::as_str)
                        .map(str::to_owned),
                    new: str_field(item, "newText"),
                }),
                Some("content") => {
                    if let Some(block) = item.get("content") {
                        if !call.text.is_empty() {
                            call.text.push('\n');
                        }
                        call.text.push_str(&block_text(block));
                    }
                }
                Some("terminal") => call.terminal = Some(str_field(item, "terminalId")),
                _ => {}
            }
        }
    }
    if let Some(locations) = update.get("locations").and_then(Json::as_array) {
        call.locations = locations
            .iter()
            .map(|l| Location {
                path: PathBuf::from(str_field(l, "path")),
                line: l.get("line").and_then(Json::as_number).map(|n| n as u32),
            })
            .filter(|l| !l.path.as_os_str().is_empty())
            .collect();
    }
}

/// The text of a content block: text as is, links and resources by name or URI.
pub(crate) fn block_text(block: &Json) -> String {
    match block.get("type").and_then(Json::as_str) {
        Some("text") => str_field(block, "text"),
        Some("resource_link") => {
            let name = str_field(block, "name");
            if name.is_empty() {
                str_field(block, "uri")
            } else {
                name
            }
        }
        Some("resource") => block
            .get("resource")
            .map(|r| str_field(r, "text"))
            .unwrap_or_default(),
        _ => String::new(),
    }
}

/// A string field, or empty.
pub(crate) fn str_field(json: &Json, key: &str) -> String {
    json.get(key)
        .and_then(Json::as_str)
        .unwrap_or("")
        .to_owned()
}

/// The `{id, name}` items of the array `array`, with the id under key `id`.
fn list(array: Option<&Json>, id: &str, name: &str) -> Vec<Mode> {
    let one = |m: &Json| Mode {
        id: m
            .get(id)
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_owned(),
        name: m
            .get(name)
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_owned(),
    };
    match array {
        Some(Json::Array(items)) => items.iter().map(one).collect(),
        Some(item @ Json::Object(_)) => vec![one(item)],
        _ => Vec::new(),
    }
}

/// Reads one entry of `configOptions`; its choices come flat or in groups.
fn read_option(option: &Json) -> ConfigOption {
    let boolean = str_field(option, "type") == "boolean";
    let current = match option.get("currentValue") {
        Some(Json::Bool(b)) => b.to_string(),
        Some(value) => value.as_str().unwrap_or_default().to_owned(),
        None => String::new(),
    };
    let mut choices = Vec::new();
    for item in option
        .get("options")
        .and_then(Json::as_array)
        .unwrap_or(&[])
    {
        match item.get("options") {
            Some(group) => choices.extend(list(Some(group), "value", "name")),
            None => choices.extend(list(Some(item), "value", "name")),
        }
    }
    ConfigOption {
        id: str_field(option, "id"),
        name: str_field(option, "name"),
        category: str_field(option, "category"),
        choices,
        current,
        boolean,
    }
}
