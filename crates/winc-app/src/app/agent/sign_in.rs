//! Signing in to an agent that asks for it (`auth_required`): one button per method. A
//! terminal method runs the agent's own login in a Winc terminal, then the user retries.

use super::*;

impl App {
    /// Signs in with method `index` of the running agent.
    pub(in crate::app) fn sign_in_agent(&mut self, index: usize) {
        let Some(agent) = &mut self.agent.agent else {
            return;
        };
        let Some(method) = agent.auth_methods().get(index).cloned() else {
            return;
        };
        match agent.auth_launch(&method.id) {
            Some(launch) => {
                let line = shell_line(&launch);
                self.agent.signing_in = self.terminal_enabled();
                self.run_in_terminal(&line);
            }
            None => agent.authenticate(&method.id),
        }
        self.request_redraw();
    }

    /// Tries to start the session again after signing in in a terminal.
    pub(in crate::app) fn retry_agent_session(&mut self) {
        self.agent.signing_in = false;
        if let Some(agent) = &mut self.agent.agent {
            agent.retry_session();
        }
        self.request_redraw();
    }
}

/// The command line of `launch` for a POSIX shell: environment, program and arguments.
fn shell_line(launch: &Launch) -> String {
    let quote = |s: &str| {
        if !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_./=:@".contains(c))
        {
            s.to_owned()
        } else {
            format!("'{}'", s.replace('\'', r"'\''"))
        }
    };
    (launch.env.iter())
        .map(|(k, v)| format!("{k}={}", quote(v)))
        .chain(std::iter::once(quote(&launch.command)))
        .chain(launch.args.iter().map(|a| quote(a)))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_what_the_shell_would_split() {
        let launch = Launch {
            command: "agy".into(),
            args: vec!["acp".into(), "--login".into(), "it's".into()],
            env: vec![("MODE".into(), "a b".into())],
            cwd: PathBuf::new(),
        };
        assert_eq!(shell_line(&launch), r"MODE='a b' agy acp --login 'it'\''s'");
    }
}
