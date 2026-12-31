//! The agent process and its newline-delimited JSON-RPC stream.

use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;

use winc_config::Json;

/// How to start an agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    /// The program to run.
    pub command: String,
    /// Its arguments.
    pub args: Vec<String>,
    /// Extra environment variables.
    pub env: Vec<(String, String)>,
    /// The working directory (the project root).
    pub cwd: PathBuf,
}

/// What the reader threads hand to the client.
#[derive(Debug)]
pub(crate) enum Incoming {
    /// One JSON message from the agent's standard output.
    Message(Json),
    /// Standard output closed: the agent exited or closed the stream.
    Closed,
}

/// The number of standard error lines kept to explain a failure.
const STDERR_LINES: usize = 40;

/// A running agent: its process, the pipe to its standard input and the messages it sent.
pub(crate) struct Transport {
    child: Child,
    stdin: ChildStdin,
    pub(crate) incoming: Receiver<Incoming>,
    /// The last lines the agent wrote to standard error.
    pub(crate) stderr: Arc<Mutex<VecDeque<String>>>,
    killed: bool,
}

impl Transport {
    /// Starts the agent. `wake` is called from the reader thread after each message, so the
    /// owner can poll.
    pub(crate) fn spawn(launch: &Launch, wake: impl Fn() + Send + 'static) -> io::Result<Self> {
        let mut command = Command::new(&launch.command);
        command
            .args(&launch.args)
            .envs(launch.env.iter().map(|(k, v)| (k, v)))
            .current_dir(&launch.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
        let mut child = command.spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("no stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("no stdout"))?;
        let stderr_pipe = child.stderr.take();

        let (tx, rx) = channel();
        spawn_reader(BufReader::new(stdout), tx, wake);
        let stderr = Arc::new(Mutex::new(VecDeque::new()));
        if let Some(pipe) = stderr_pipe {
            let lines = Arc::clone(&stderr);
            thread::Builder::new()
                .name("acp-stderr".into())
                .spawn(move || {
                    for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                        let mut kept = lines.lock().unwrap_or_else(|e| e.into_inner());
                        if kept.len() == STDERR_LINES {
                            kept.pop_front();
                        }
                        kept.push_back(line);
                    }
                })?;
        }
        Ok(Self {
            child,
            stdin,
            incoming: rx,
            stderr,
            killed: false,
        })
    }

    /// Writes one message, followed by a newline.
    pub(crate) fn send(&mut self, message: &Json) -> io::Result<()> {
        let mut line = message.compact();
        line.push('\n');
        self.stdin.write_all(line.as_bytes())?;
        self.stdin.flush()
    }

    /// The standard error lines kept so far, joined.
    pub(crate) fn stderr_tail(&self) -> String {
        let kept = self.stderr.lock().unwrap_or_else(|e| e.into_inner());
        kept.iter().cloned().collect::<Vec<_>>().join("\n")
    }

    /// Ends the agent and everything it started.
    #[allow(unsafe_code, reason = "signal the agent's process group")]
    pub(crate) fn kill(&mut self) {
        if std::mem::replace(&mut self.killed, true) {
            return;
        }
        #[cfg(unix)]
        if matches!(self.child.try_wait(), Ok(None))
            && let Ok(group) = libc::pid_t::try_from(self.child.id())
        {
            // SAFETY: a negative pid names the process group the agent leads; `kill` only sends
            // a signal.
            unsafe { libc::kill(-group, libc::SIGKILL) };
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Transport {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Reads one JSON message per line until the stream ends; lines that are not JSON are skipped.
fn spawn_reader(
    reader: impl BufRead + Send + 'static,
    tx: Sender<Incoming>,
    wake: impl Fn() + Send + 'static,
) {
    let _ = thread::Builder::new()
        .name("acp-reader".into())
        .spawn(move || {
            for line in reader.lines() {
                let Ok(line) = line else { break };
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                if let Some(json) = Json::parse(line) {
                    if tx.send(Incoming::Message(json)).is_err() {
                        return;
                    }
                    wake();
                }
            }
            let _ = tx.send(Incoming::Closed);
            wake();
        });
}
