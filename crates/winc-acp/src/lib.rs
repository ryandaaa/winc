//! Agent Client Protocol (ACP) client.
//!
//! Winc starts a coding agent (Antigravity, Gemini CLI, Claude Code through its adapter, …) as a
//! child process and speaks JSON-RPC with it over standard input and output, one message per line.
//! The agent owns the model and its credentials; Winc shows the conversation, answers the
//! agent's file requests and asks the user before the agent acts.

mod client;
mod terminal;
mod thread;
mod transport;

pub use client::{
    Agent, Attachment, AuthMethod, Capabilities, Event, PROTOCOL_VERSION, PermissionOption,
    PermissionRequest, State, file_uri,
};
pub use terminal::Exit;
pub use thread::{
    Applied, Command, ConfigOption, Diff, Entry, Location, Mode, PlanEntry, Status, Thread,
    ToolCall, ToolKind,
};
pub use transport::Launch;

#[cfg(test)]
mod tests;
