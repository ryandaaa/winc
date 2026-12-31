//! Commands the agent runs through Winc (`terminal/*`): each runs as a child process whose
//! output is collected so the conversation can show it as it comes.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// Called from a background thread when a command printed something or ended.
pub(crate) type Wake = Arc<dyn Fn() + Send + Sync>;

/// How a command ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exit {
    /// The exit code, unless a signal ended it.
    pub code: Option<i32>,
    /// The signal that ended it.
    pub signal: Option<String>,
}

/// What a command printed so far.
#[derive(Debug, Default)]
struct Output {
    text: String,
    truncated: bool,
    exit: Option<Exit>,
}

/// A command the agent started.
struct Terminal {
    output: Arc<Mutex<Output>>,
    child: Arc<Mutex<Option<Child>>>,
    /// The command line, for display.
    command: String,
}

/// The commands of one connection.
#[derive(Default)]
pub(crate) struct Terminals {
    next: u64,
    map: HashMap<String, Terminal>,
}

impl Terminals {
    /// Starts `command` with `args` in `cwd`; the agent keeps at most `limit` bytes of output.
    pub(crate) fn create(
        &mut self,
        command: &str,
        args: &[String],
        env: &[(String, String)],
        cwd: &Path,
        limit: Option<usize>,
        wake: &Wake,
    ) -> std::io::Result<String> {
        let mut cmd = Command::new(command);
        cmd.args(args)
            .envs(env.iter().map(|(k, v)| (k, v)))
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);
        let mut child = cmd.spawn()?;
        let output = Arc::new(Mutex::new(Output::default()));
        let limit = limit.unwrap_or(1 << 20);
        for stream in [
            child
                .stdout
                .take()
                .map(|s| Box::new(s) as Box<dyn Read + Send>),
            child
                .stderr
                .take()
                .map(|s| Box::new(s) as Box<dyn Read + Send>),
        ]
        .into_iter()
        .flatten()
        {
            let (output, wake) = (output.clone(), wake.clone());
            let _ = thread::Builder::new()
                .name("acp-terminal".into())
                .spawn(move || {
                    read_into(stream, &output, limit, &*wake);
                });
        }
        let child = Arc::new(Mutex::new(Some(child)));
        {
            let (child, output, wake) = (child.clone(), output.clone(), wake.clone());
            let _ = thread::Builder::new()
                .name("acp-terminal-wait".into())
                .spawn(move || {
                    watch(&child, &output, &*wake);
                });
        }
        let id = format!("term-{}", self.next);
        self.next += 1;
        let line = std::iter::once(command)
            .chain(args.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" ");
        self.map.insert(
            id.clone(),
            Terminal {
                output,
                child,
                command: line,
            },
        );
        Ok(id)
    }

    /// The output so far, whether its start was cut, and the exit once it ended.
    pub(crate) fn output(&self, id: &str) -> Option<(String, bool, Option<Exit>)> {
        let terminal = self.map.get(id)?;
        let out = terminal.output.lock().ok()?;
        Some((out.text.clone(), out.truncated, out.exit.clone()))
    }

    /// The command line of terminal `id`.
    pub(crate) fn command(&self, id: &str) -> Option<&str> {
        self.map.get(id).map(|t| t.command.as_str())
    }

    /// Ends the command (its whole process group).
    #[allow(unsafe_code, reason = "signal the command's process group")]
    pub(crate) fn kill(&self, id: &str) {
        if let Some(terminal) = self.map.get(id)
            && let Ok(mut child) = terminal.child.lock()
            && let Some(child) = child.as_mut()
        {
            #[cfg(unix)]
            if let Ok(pid) = i32::try_from(child.id()) {
                // SAFETY: signalling a process group we started; no memory is involved.
                unsafe {
                    libc::kill(-pid, libc::SIGKILL);
                }
            }
            let _ = child.kill();
        }
    }

    /// Ends every command (the connection closes).
    pub(crate) fn kill_all(&self) {
        for id in self.map.keys() {
            self.kill(id);
        }
    }
}

/// Appends what `stream` yields to `output`, keeping its last `limit` bytes.
fn read_into(
    mut stream: Box<dyn Read + Send>,
    output: &Mutex<Output>,
    limit: usize,
    wake: &(dyn Fn() + Send + Sync),
) {
    let mut buf = [0u8; 8192];
    loop {
        let n = match stream.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        if let Ok(mut out) = output.lock() {
            out.text.push_str(&String::from_utf8_lossy(&buf[..n]));
            if out.text.len() > limit {
                let mut cut = out.text.len() - limit;
                while !out.text.is_char_boundary(cut) {
                    cut += 1;
                }
                out.text.drain(..cut);
                out.truncated = true;
            }
        }
        wake();
    }
}

/// Waits for the command to end and records how.
fn watch(child: &Mutex<Option<Child>>, output: &Mutex<Output>, wake: &(dyn Fn() + Send + Sync)) {
    loop {
        let status = match child.lock() {
            Ok(mut child) => match child.as_mut().map(Child::try_wait) {
                Some(Ok(Some(status))) => Some(status),
                Some(Ok(None)) => None,
                _ => return,
            },
            Err(_) => return,
        };
        if let Some(status) = status {
            #[cfg(unix)]
            let signal = std::os::unix::process::ExitStatusExt::signal(&status)
                .map(|s| format!("signal {s}"));
            #[cfg(not(unix))]
            let signal = None;
            // Let the readers drain what is left before the exit shows.
            thread::sleep(Duration::from_millis(30));
            if let Ok(mut out) = output.lock() {
                out.exit = Some(Exit {
                    code: status.code(),
                    signal,
                });
            }
            wake();
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
}
