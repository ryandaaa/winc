//! The client side of one agent connection: the handshake, one session, prompts, and the
//! requests the agent makes of the editor.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use winc_config::Json;

use crate::terminal::{Exit, Terminals, Wake};
use crate::thread::{Applied, Mode, Thread, str_field};
use crate::transport::{Incoming, Launch, Transport};

/// The protocol version this client speaks.
pub const PROTOCOL_VERSION: f64 = 1.0;

/// JSON-RPC "method not found".
const METHOD_NOT_FOUND: f64 = -32601.0;
/// JSON-RPC: invalid params.
const INVALID_PARAMS: f64 = -32602.0;
/// JSON-RPC: internal error.
const INTERNAL_ERROR: f64 = -32603.0;

/// What a request this client sent was for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pending {
    Initialize,
    Authenticate,
    NewSession,
    LoadSession,
    Prompt,
    SetMode,
    SetConfig,
}

/// Where the connection stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// Starting up: handshake or session creation in progress.
    Starting,
    /// Waiting for the user.
    Ready,
    /// Working on a prompt.
    Busy,
    /// The agent needs the user to sign in with one of [`Agent::auth_methods`]; the text is
    /// the agent's message, or why the last attempt failed.
    SignIn(String),
    /// Failed to start or lost the connection; the text explains why.
    Failed(String),
}

/// Arguments and environment variables for terminal sign-in.
pub type TerminalAuth = (Vec<String>, Vec<(String, String)>);

/// A file attached to a prompt, maybe only some of its lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
    /// The file (absolute).
    pub path: PathBuf,
    /// The first and last line wanted (from 1), or the whole file.
    pub lines: Option<(usize, usize)>,
}

/// A way to sign in that the agent offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthMethod {
    /// Its id.
    pub id: String,
    /// Its label.
    pub name: String,
    /// What it does.
    pub description: String,
    /// For a terminal method: the arguments and environment to run the agent's own program with
    /// in a terminal, where the user signs in.
    pub terminal: Option<TerminalAuth>,
}

/// The error code of `auth_required`.
const AUTH_REQUIRED: f64 = -32000.0;

/// One choice offered by a permission request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionOption {
    /// Its id, sent back when chosen.
    pub id: String,
    /// Its label.
    pub name: String,
    /// `allow_once`, `allow_always`, `reject_once` or `reject_always`.
    pub kind: String,
}

impl PermissionOption {
    /// Whether choosing it allows the action.
    pub fn allows(&self) -> bool {
        self.kind.starts_with("allow")
    }
}

/// The agent asks before doing something.
#[derive(Debug, Clone, PartialEq)]
pub struct PermissionRequest {
    /// The request id, to answer with.
    pub id: Json,
    /// The tool call it is about.
    pub tool_call: String,
    /// What it is about, for people.
    pub title: String,
    /// The choices.
    pub options: Vec<PermissionOption>,
}

/// Something the client needs to react to.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// The session is ready for prompts.
    Ready,
    /// The conversation changed.
    Updated(Applied),
    /// The agent finished a turn, with its stop reason.
    TurnEnded(String),
    /// The agent asks for permission.
    Permission(PermissionRequest),
    /// The agent wants a text file (including unsaved changes); answer with
    /// [`Agent::reply_text`].
    ReadFile {
        /// The request id.
        id: Json,
        /// The file (absolute).
        path: PathBuf,
        /// The first line wanted, from 1.
        line: Option<usize>,
        /// How many lines.
        limit: Option<usize>,
    },
    /// The agent needs the user to sign in (see [`State::SignIn`]).
    SignIn,
    /// The agent wants to write a text file; answer with [`Agent::reply_ok`].
    WriteFile {
        /// The request id.
        id: Json,
        /// The file (absolute).
        path: PathBuf,
        /// The new text.
        content: String,
    },
    /// The connection failed.
    Failed(String),
}

/// What the agent says it can do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Capabilities {
    /// Past sessions can be loaded, with the conversation replayed (`session/load`).
    pub load_session: bool,
    /// Past sessions can be resumed without replay (`session/resume`).
    pub resume: bool,
    /// The agent lists its sessions (`session/list`).
    pub list: bool,
    /// Prompts may carry images.
    pub image: bool,
    /// Prompts may carry audio.
    pub audio: bool,
    /// Prompts may embed file contents.
    pub embedded_context: bool,
}

impl Capabilities {
    /// Reads `agentCapabilities` of an `initialize` result.
    fn read(caps: Option<&Json>) -> Self {
        let flag = |a: Option<&Json>, key: &str| {
            a.and_then(|a| a.get(key))
                .and_then(Json::as_bool)
                .unwrap_or(false)
        };
        let session = caps.and_then(|c| c.get("sessionCapabilities"));
        let prompt = caps.and_then(|c| c.get("promptCapabilities"));
        let has = |key: &str| {
            session
                .and_then(|s| s.get(key))
                .is_some_and(|v| !matches!(v, Json::Null | Json::Bool(false)))
        };
        Self {
            load_session: flag(caps, "loadSession"),
            resume: has("resume"),
            list: has("list"),
            image: flag(prompt, "image"),
            audio: flag(prompt, "audio"),
            embedded_context: flag(prompt, "embeddedContext"),
        }
    }
}

/// A connection to one agent with one session.
pub struct Agent {
    transport: Transport,
    cwd: PathBuf,
    next_id: u64,
    pending: HashMap<u64, Pending>,
    session: Option<String>,
    auth_methods: Vec<AuthMethod>,
    tried_auth: bool,
    /// The program the agent runs as, for terminal sign-in.
    launch: Launch,
    /// Commands the agent runs through Winc.
    terminals: Terminals,
    /// `terminal/wait_for_exit` requests not answered yet: request id and terminal.
    waiting: Vec<(Json, String)>,
    wake: Wake,
    /// The session to continue instead of starting a new one.
    resume: Option<String>,
    /// What the agent can do.
    pub capabilities: Capabilities,
    /// The agent's name as it reports it.
    pub name: Option<String>,
    /// The conversation.
    pub thread: Thread,
    /// Where the connection stands.
    pub state: State,
}

impl Agent {
    /// Starts the agent and begins the handshake. `wake` is called from a background thread
    /// whenever [`Agent::poll`] has something new.
    ///
    /// # Errors
    ///
    /// The program cannot be started.
    pub fn start(launch: &Launch, wake: impl Fn() + Send + Sync + 'static) -> io::Result<Self> {
        Self::start_session(launch, None, wake)
    }

    /// Like [`Agent::start`], continuing session `resume` when the agent can (the conversation
    /// is replayed into [`Agent::thread`]); otherwise a new session starts.
    ///
    /// # Errors
    ///
    /// The program cannot be started.
    pub fn start_session(
        launch: &Launch,
        resume: Option<String>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let wake: Wake = Arc::new(wake);
        let transport = {
            let wake = wake.clone();
            Transport::spawn(launch, move || wake())?
        };
        let mut agent = Self {
            transport,
            cwd: launch.cwd.clone(),
            next_id: 0,
            pending: HashMap::new(),
            session: None,
            auth_methods: Vec::new(),
            tried_auth: false,
            launch: launch.clone(),
            terminals: Terminals::default(),
            waiting: Vec::new(),
            wake,
            resume,
            capabilities: Capabilities::default(),
            name: None,
            thread: Thread::default(),
            state: State::Starting,
        };
        let params = Json::object([
            ("protocolVersion", Json::Number(PROTOCOL_VERSION)),
            (
                "clientCapabilities",
                Json::object([
                    (
                        "fs",
                        Json::object([
                            ("readTextFile", Json::Bool(true)),
                            ("writeTextFile", Json::Bool(true)),
                        ]),
                    ),
                    ("terminal", Json::Bool(true)),
                    ("auth", Json::object([("terminal", Json::Bool(true))])),
                ]),
            ),
            (
                "clientInfo",
                Json::object([
                    ("name", Json::String("winc".into())),
                    ("title", Json::String("Winc".into())),
                    ("version", Json::String(env!("CARGO_PKG_VERSION").into())),
                ]),
            ),
        ]);
        agent.request("initialize", params, Pending::Initialize);
        Ok(agent)
    }

    /// The ways to sign in the agent offers.
    pub fn auth_methods(&self) -> &[AuthMethod] {
        &self.auth_methods
    }

    /// Signs in with method `id`; a session starts once it succeeds.
    pub fn authenticate(&mut self, id: &str) {
        self.state = State::Starting;
        let params = Json::object([("methodId", Json::String(id.into()))]);
        self.request("authenticate", params, Pending::Authenticate);
    }

    /// What to run in a terminal for terminal method `id`: the agent's program with the
    /// method's arguments and environment added.
    pub fn auth_launch(&self, id: &str) -> Option<Launch> {
        let method = self.auth_methods.iter().find(|m| m.id == id)?;
        let (args, env) = method.terminal.clone()?;
        let mut launch = self.launch.clone();
        launch.args.extend(args);
        launch.env.extend(env);
        Some(launch)
    }

    /// Tries to start the session again (after signing in in a terminal).
    pub fn retry_session(&mut self) {
        self.state = State::Starting;
        self.new_session();
    }

    /// Whether a prompt is in progress.
    pub fn busy(&self) -> bool {
        self.state == State::Busy
    }

    /// Sends a prompt: `text`, plus links to `files` (absolute paths) the user attached.
    pub fn prompt(&mut self, text: &str, files: &[Attachment]) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let mut blocks = vec![Json::object([
            ("type", Json::String("text".into())),
            ("text", Json::String(text.into())),
        ])];
        for file in files {
            blocks.push(self.file_block(file));
        }
        self.thread.push_user(text);
        let params = Json::object([
            ("sessionId", Json::String(session)),
            ("prompt", Json::Array(blocks)),
        ]);
        self.request("session/prompt", params, Pending::Prompt);
        self.state = State::Busy;
    }

    /// The prompt block for an attached file: an image when the agent takes images, the file's
    /// text when it takes embedded context, otherwise a link it reads itself.
    fn file_block(&self, file: &Attachment) -> Json {
        let path = file.path.as_path();
        let mut uri = file_uri(path);
        if let Some((first, last)) = file.lines {
            uri = format!("{uri}#L{first}:{last}");
        }
        let name = path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let image = image_mime(path).filter(|_| self.capabilities.image && file.lines.is_none());
        if let Some(mime) = image
            && let Ok(bytes) = std::fs::read(path)
            && bytes.len() <= MAX_EMBED * 8
        {
            return Json::object([
                ("type", Json::String("image".into())),
                ("data", Json::String(base64(&bytes))),
                ("mimeType", Json::String(mime.into())),
                ("uri", Json::String(uri)),
            ]);
        }
        if self.capabilities.embedded_context
            && let Ok(bytes) = std::fs::read(path)
            && bytes.len() <= MAX_EMBED
            && let Ok(text) = String::from_utf8(bytes)
        {
            let text = match file.lines {
                Some((first, last)) => (text.split_inclusive('\n'))
                    .skip(first - 1)
                    .take(last + 1 - first)
                    .collect(),
                None => text,
            };
            let resource = Json::object([("uri", Json::String(uri)), ("text", Json::String(text))]);
            return Json::object([
                ("type", Json::String("resource".into())),
                ("resource", resource),
            ]);
        }
        Json::object([
            ("type", Json::String("resource_link".into())),
            ("uri", Json::String(uri)),
            ("name", Json::String(name)),
        ])
    }

    /// Stops the current turn. The agent still ends the turn, with stop reason `cancelled`.
    pub fn cancel(&mut self) {
        let Some(session) = self.session.clone() else {
            return;
        };
        self.notify(
            "session/cancel",
            Json::object([("sessionId", Json::String(session))]),
        );
        self.thread.cancel_running();
    }

    /// Switches the session to the mode `id`.
    pub fn set_mode(&mut self, id: &str) {
        let Some(session) = self.session.clone() else {
            return;
        };
        if let Some(option) = self.thread.mode_option.clone() {
            self.set_option(&option, id);
            return;
        }
        let params = Json::object([
            ("sessionId", Json::String(session)),
            ("modeId", Json::String(id.into())),
        ]);
        self.request("session/set_mode", params, Pending::SetMode);
        self.thread.mode = Some(id.to_owned());
    }

    /// Switches the session to the model `id`.
    pub fn set_model(&mut self, id: &str) {
        let Some(session) = self.session.clone() else {
            return;
        };
        match self.thread.model_option.clone() {
            Some(option) => self.set_option(&option, id),
            None => {
                let params = Json::object([
                    ("sessionId", Json::String(session)),
                    ("modelId", Json::String(id.into())),
                ]);
                self.request("session/set_model", params, Pending::SetMode);
            }
        }
        self.thread.model = Some(id.to_owned());
    }

    /// Sets config option `id` to `value` (`true`/`false` for a switch). The agent answers
    /// with every option's new state.
    pub fn set_option(&mut self, id: &str, value: &str) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let Some(option) = self.thread.options.iter_mut().find(|o| o.id == id) else {
            return;
        };
        option.current = value.to_owned();
        let value = match option.boolean {
            true => Json::Bool(value == "true"),
            false => Json::String(value.into()),
        };
        if self.thread.model_option.as_deref() == Some(id) {
            self.thread.model = Some(option.current.clone());
        }
        if self.thread.mode_option.as_deref() == Some(id) {
            self.thread.mode = Some(option.current.clone());
        }
        let params = Json::object([
            ("sessionId", Json::String(session)),
            ("configId", Json::String(id.into())),
            ("value", value),
        ]);
        self.request("session/set_config_option", params, Pending::SetConfig);
    }

    /// Answers a permission request with the chosen option, or `None` for cancelled.
    pub fn answer_permission(&mut self, id: Json, option: Option<&str>) {
        let outcome = match option {
            Some(option) => Json::object([
                ("outcome", Json::String("selected".into())),
                ("optionId", Json::String(option.into())),
            ]),
            None => Json::object([("outcome", Json::String("cancelled".into()))]),
        };
        self.reply(id, Json::object([("outcome", outcome)]));
    }

    /// Answers a [`Event::ReadFile`] with the file's text, or an error message.
    pub fn reply_text(&mut self, id: Json, text: Result<String, String>) {
        match text {
            Ok(content) => self.reply(id, Json::object([("content", Json::String(content))])),
            Err(message) => self.reply_error(id, -32603.0, &message),
        }
    }

    /// Answers a [`Event::WriteFile`]: done, or an error message.
    pub fn reply_ok(&mut self, id: Json, result: Result<(), String>) {
        match result {
            Ok(()) => self.reply(id, Json::object::<&str>([])),
            Err(message) => self.reply_error(id, -32603.0, &message),
        }
    }

    /// The session's id, once there is one.
    pub fn session_id(&self) -> Option<&str> {
        self.session.as_deref()
    }

    /// The modes the agent offers.
    pub fn modes(&self) -> &[Mode] {
        &self.thread.modes
    }

    /// Handles everything the agent sent since the last call.
    pub fn poll(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        while let Ok(incoming) = self.transport.incoming.try_recv() {
            match incoming {
                Incoming::Message(message) => self.handle(&message, &mut events),
                Incoming::Closed => {
                    if !matches!(self.state, State::Failed(_)) {
                        let mut why = "the agent exited".to_owned();
                        let tail = self.transport.stderr_tail();
                        if !tail.is_empty() {
                            why = format!("{why}:\n{tail}");
                        }
                        self.state = State::Failed(why.clone());
                        events.push(Event::Failed(why));
                    }
                }
            }
        }
        self.answer_waiting();
        events
    }

    /// The output of terminal `id` so far and how it ended, for showing it.
    pub fn terminal_output(&self, id: &str) -> Option<(String, Option<Exit>)> {
        self.terminals
            .output(id)
            .map(|(text, _, exit)| (text, exit))
    }

    /// The command line of terminal `id`.
    pub fn terminal_command(&self, id: &str) -> Option<&str> {
        self.terminals.command(id)
    }

    /// Answers `terminal/wait_for_exit` for commands that ended.
    fn answer_waiting(&mut self) {
        let waiting = std::mem::take(&mut self.waiting);
        for (id, terminal) in waiting {
            match self.terminals.output(&terminal) {
                Some((_, _, Some(exit))) => self.reply(id, exit_json(&exit)),
                Some(_) => self.waiting.push((id, terminal)),
                None => self.reply_error(id, INVALID_PARAMS, "unknown terminal"),
            }
        }
    }

    /// Ends the agent process.
    pub fn stop(&mut self) {
        self.terminals.kill_all();
        self.transport.kill();
    }

    fn handle(&mut self, message: &Json, events: &mut Vec<Event>) {
        let method = message.get("method").and_then(Json::as_str);
        let id = message.get("id").cloned();
        let params = message.get("params");
        match (method, id) {
            (Some(method), Some(id)) => self.agent_request(method, id, params, events),
            (Some("session/update"), None) => {
                if let Some(update) = params.and_then(|p| p.get("update")) {
                    let applied = self.thread.apply(update);
                    events.push(Event::Updated(applied));
                }
            }
            (Some(_), None) => {}
            (None, Some(id)) => self.response(&id, message, events),
            (None, None) => {}
        }
    }

    fn agent_request(
        &mut self,
        method: &str,
        id: Json,
        params: Option<&Json>,
        events: &mut Vec<Event>,
    ) {
        let empty = Json::object::<&str>([]);
        let params = params.unwrap_or(&empty);
        match method {
            "session/request_permission" => {
                let call = params.get("toolCall");
                let tool_call = call.map(|c| str_field(c, "toolCallId")).unwrap_or_default();
                let mut title = call.map(|c| str_field(c, "title")).unwrap_or_default();
                if title.is_empty() {
                    title = self
                        .thread
                        .tool(&tool_call)
                        .map(|t| t.title.clone())
                        .unwrap_or_default();
                }
                // The request may carry the tool call's latest fields (a diff, say).
                if let Some(call) = call
                    && !tool_call.is_empty()
                {
                    let mut update = call.clone();
                    if let Json::Object(map) = &mut update {
                        map.insert(
                            "sessionUpdate".into(),
                            Json::String(
                                if self.thread.tool(&tool_call).is_some() {
                                    "tool_call_update"
                                } else {
                                    "tool_call"
                                }
                                .into(),
                            ),
                        );
                    }
                    let applied = self.thread.apply(&update);
                    events.push(Event::Updated(applied));
                }
                let options = params
                    .get("options")
                    .and_then(Json::as_array)
                    .unwrap_or(&[])
                    .iter()
                    .map(|o| PermissionOption {
                        id: str_field(o, "optionId"),
                        name: str_field(o, "name"),
                        kind: str_field(o, "kind"),
                    })
                    .collect();
                events.push(Event::Permission(PermissionRequest {
                    id,
                    tool_call,
                    title,
                    options,
                }));
            }
            "fs/read_text_file" => events.push(Event::ReadFile {
                id,
                path: PathBuf::from(str_field(params, "path")),
                line: params
                    .get("line")
                    .and_then(Json::as_number)
                    .map(|n| n as usize),
                limit: params
                    .get("limit")
                    .and_then(Json::as_number)
                    .map(|n| n as usize),
            }),
            "fs/write_text_file" => events.push(Event::WriteFile {
                id,
                path: PathBuf::from(str_field(params, "path")),
                content: str_field(params, "content"),
            }),
            "terminal/create" => {
                let args: Vec<String> = (params
                    .get("args")
                    .and_then(Json::as_array)
                    .unwrap_or(&[])
                    .iter())
                .filter_map(|a| a.as_str().map(str::to_owned))
                .collect();
                let env: Vec<(String, String)> = (params
                    .get("env")
                    .and_then(Json::as_array)
                    .unwrap_or(&[])
                    .iter())
                .map(|e| (str_field(e, "name"), str_field(e, "value")))
                .collect();
                let cwd = match params.get("cwd").and_then(Json::as_str) {
                    Some(cwd) if !cwd.is_empty() => PathBuf::from(cwd),
                    _ => self.cwd.clone(),
                };
                let limit = params
                    .get("outputByteLimit")
                    .and_then(Json::as_number)
                    .map(|n| n as usize);
                let command = str_field(params, "command");
                match self
                    .terminals
                    .create(&command, &args, &env, &cwd, limit, &self.wake)
                {
                    Ok(terminal) => {
                        self.reply(id, Json::object([("terminalId", Json::String(terminal))]))
                    }
                    Err(error) => self.reply_error(
                        id,
                        INTERNAL_ERROR,
                        &format!("cannot run {command}: {error}"),
                    ),
                }
            }
            "terminal/output" => match self.terminals.output(&str_field(params, "terminalId")) {
                Some((output, truncated, exit)) => {
                    let exit = exit.as_ref().map_or(Json::Null, exit_json);
                    self.reply(
                        id,
                        Json::object([
                            ("output", Json::String(output)),
                            ("truncated", Json::Bool(truncated)),
                            ("exitStatus", exit),
                        ]),
                    );
                }
                None => self.reply_error(id, INVALID_PARAMS, "unknown terminal"),
            },
            "terminal/wait_for_exit" => {
                self.waiting.push((id, str_field(params, "terminalId")));
                self.answer_waiting();
            }
            "terminal/kill" | "terminal/release" => {
                // Released terminals keep their output, so the conversation still shows it.
                self.terminals.kill(&str_field(params, "terminalId"));
                self.reply(id, Json::object::<&str>([]));
            }
            _ => self.reply_error(id, METHOD_NOT_FOUND, "method not supported by Winc"),
        }
    }

    fn response(&mut self, id: &Json, message: &Json, events: &mut Vec<Event>) {
        let Some(kind) = id
            .as_number()
            .and_then(|n| self.pending.remove(&(n as u64)))
        else {
            return;
        };
        let auth_required = (message.get("error").and_then(|e| e.get("code")))
            .and_then(Json::as_number)
            == Some(AUTH_REQUIRED);
        let error = message.get("error").map(|e| {
            let text = str_field(e, "message");
            if text.is_empty() { e.compact() } else { text }
        });
        let empty = Json::object::<&str>([]);
        let result = message.get("result").unwrap_or(&empty);
        match (kind, error) {
            (Pending::Initialize, None) => {
                let version = result.get("protocolVersion").and_then(Json::as_number);
                if version.is_some_and(|v| v != PROTOCOL_VERSION) {
                    self.fail(
                        format!("unsupported protocol version {}", version.unwrap_or(0.0)),
                        events,
                    );
                    return;
                }
                self.name = result.get("agentInfo").map(|i| {
                    let title = str_field(i, "title");
                    if title.is_empty() {
                        str_field(i, "name")
                    } else {
                        title
                    }
                });
                self.capabilities = Capabilities::read(result.get("agentCapabilities"));
                self.auth_methods = result
                    .get("authMethods")
                    .and_then(Json::as_array)
                    .unwrap_or(&[])
                    .iter()
                    .map(read_auth_method)
                    .filter(|m| !m.id.is_empty())
                    .collect();
                self.new_session();
            }
            (Pending::NewSession, None) => {
                self.session = result
                    .get("sessionId")
                    .and_then(Json::as_str)
                    .map(str::to_owned);
                self.thread.read_session(result);
                if self.session.is_some() {
                    self.state = State::Ready;
                    events.push(Event::Ready);
                } else {
                    self.fail("the agent did not create a session".into(), events);
                }
            }
            (Pending::LoadSession, None) => {
                self.thread.read_session(result);
                self.state = State::Ready;
                events.push(Event::Ready);
            }
            (Pending::LoadSession, Some(_)) => {
                // The old session is gone (or needs signing in): start a fresh one.
                self.session = None;
                self.thread = Thread::default();
                self.new_session();
            }
            (Pending::NewSession, Some(error)) => {
                // Not signed in. One plain method is tried once by itself; otherwise the user
                // picks how to sign in.
                let plain = match self.auth_methods.as_slice() {
                    [only] => only.terminal.is_none().then(|| only.id.clone()),
                    _ => None,
                };
                if auth_required || !self.auth_methods.is_empty() {
                    match plain {
                        Some(id) if !self.tried_auth => {
                            self.tried_auth = true;
                            self.authenticate(&id);
                        }
                        _ if !self.auth_methods.is_empty() => {
                            self.state = State::SignIn(error);
                            events.push(Event::SignIn);
                        }
                        _ => self.fail(error, events),
                    }
                } else {
                    self.fail(error, events);
                }
            }
            (Pending::Authenticate, None) => self.new_session(),
            (Pending::Authenticate, Some(error)) => {
                self.state = State::SignIn(error);
                events.push(Event::SignIn);
            }
            (Pending::Prompt, outcome) => {
                self.state = State::Ready;
                let reason = match outcome {
                    Some(error) => {
                        self.thread.cancel_running();
                        self.thread
                            .entries
                            .push(crate::thread::Entry::Agent(format!("Error: {error}")));
                        "error".to_owned()
                    }
                    None => str_field(result, "stopReason"),
                };
                events.push(Event::TurnEnded(reason));
            }
            (Pending::SetMode, _) => {}
            (Pending::SetConfig, None) => {
                self.thread.read_session(result);
                events.push(Event::Updated(crate::thread::Applied::default()));
            }
            (Pending::SetConfig, Some(_)) => {}
            (_, Some(error)) => self.fail(error, events),
        }
    }

    fn new_session(&mut self) {
        if let Some(id) = self.resume.take() {
            let caps = &self.capabilities;
            let method = if caps.load_session {
                Some("session/load")
            } else if caps.resume {
                Some("session/resume")
            } else {
                None
            };
            if let Some(method) = method {
                self.session = Some(id.clone());
                let params = Json::object([
                    ("sessionId", Json::String(id)),
                    ("cwd", Json::String(self.cwd.to_string_lossy().into_owned())),
                    ("mcpServers", Json::Array(Vec::new())),
                ]);
                self.request(method, params, Pending::LoadSession);
                return;
            }
        }
        let params = Json::object([
            ("cwd", Json::String(self.cwd.to_string_lossy().into_owned())),
            ("mcpServers", Json::Array(Vec::new())),
        ]);
        self.request("session/new", params, Pending::NewSession);
    }

    fn fail(&mut self, why: String, events: &mut Vec<Event>) {
        self.state = State::Failed(why.clone());
        events.push(Event::Failed(why));
    }

    fn request(&mut self, method: &str, params: Json, kind: Pending) {
        let id = self.next_id;
        self.next_id += 1;
        self.pending.insert(id, kind);
        self.write(Json::object([
            ("jsonrpc", Json::String("2.0".into())),
            ("id", Json::Number(id as f64)),
            ("method", Json::String(method.into())),
            ("params", params),
        ]));
    }

    fn notify(&mut self, method: &str, params: Json) {
        self.write(Json::object([
            ("jsonrpc", Json::String("2.0".into())),
            ("method", Json::String(method.into())),
            ("params", params),
        ]));
    }

    fn reply(&mut self, id: Json, result: Json) {
        self.write(Json::object([
            ("jsonrpc", Json::String("2.0".into())),
            ("id", id),
            ("result", result),
        ]));
    }

    fn reply_error(&mut self, id: Json, code: f64, message: &str) {
        self.write(Json::object([
            ("jsonrpc", Json::String("2.0".into())),
            ("id", id),
            (
                "error",
                Json::object([
                    ("code", Json::Number(code)),
                    ("message", Json::String(message.into())),
                ]),
            ),
        ]));
    }

    fn write(&mut self, message: Json) {
        if let Err(error) = self.transport.send(&message)
            && !matches!(self.state, State::Failed(_))
        {
            self.state = State::Failed(format!("cannot write to the agent: {error}"));
        }
    }
}

/// A `file://` URI for an absolute path, with characters outside the unreserved set escaped.
pub fn file_uri(path: &Path) -> String {
    let mut out = String::from("file://");
    for b in path.to_string_lossy().bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// The `{exitCode, signal}` object of a terminal exit.
fn exit_json(exit: &Exit) -> Json {
    Json::object([
        (
            "exitCode",
            exit.code.map_or(Json::Null, |c| Json::Number(f64::from(c))),
        ),
        (
            "signal",
            exit.signal.clone().map_or(Json::Null, Json::String),
        ),
    ])
}

/// The largest text file embedded in a prompt (images may be eight times this).
const MAX_EMBED: usize = 512 * 1024;

/// The MIME type of an image file, judged by its extension.
fn image_mime(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => return None,
    })
}

/// Standard base64 with padding.
pub(crate) fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ABC[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Reads one entry of `authMethods`.
fn read_auth_method(m: &Json) -> AuthMethod {
    let strings = |key: &str| -> Vec<String> {
        (m.get(key).and_then(Json::as_array).unwrap_or(&[]).iter())
            .filter_map(|a| a.as_str().map(str::to_owned))
            .collect()
    };
    let env = match m.get("env") {
        Some(Json::Object(map)) => (map.iter())
            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
            .collect(),
        Some(Json::Array(list)) => (list.iter())
            .map(|e| (str_field(e, "name"), str_field(e, "value")))
            .collect(),
        _ => Vec::new(),
    };
    let terminal = (str_field(m, "type") == "terminal").then(|| (strings("args"), env));
    AuthMethod {
        id: str_field(m, "id"),
        name: str_field(m, "name"),
        description: str_field(m, "description"),
        terminal,
    }
}
