//! Mentioning the editor's selection in the agent's message box: `@path#L5-12` for the selected
//! lines, `@path` for the whole file without a selection. Mentions with lines send just those
//! lines to agents that take file contents.

use super::*;

impl App {
    /// Adds the active editor's selection (or file) to the agent's message box and shows the
    /// panel with the box focused.
    pub(in crate::app) fn add_selection_to_agent(&mut self) {
        let Some(doc) = self.editor.active() else {
            return;
        };
        let Some(path) = doc.path.clone() else {
            return;
        };
        let lines = (!doc.selection.is_empty()).then(|| {
            let range = doc.selection.range();
            let text = doc.text();
            let first = text.line_of(range.start);
            // A selection ending at the start of a line does not take that line.
            let mut last = text.line_of(range.end);
            if last > first && text.line_span(last).start == range.end {
                last -= 1;
            }
            (first + 1, last + 1)
        });
        let name = match self.editor.root() {
            Some(root) => path.strip_prefix(root).unwrap_or(&path).to_path_buf(),
            None => path,
        };
        let name = name.to_string_lossy().replace('\\', "/");
        let mention = match lines {
            Some((a, b)) if a == b => format!("@{name}#L{a}"),
            Some((a, b)) => format!("@{name}#L{a}-{b}"),
            None => format!("@{name}"),
        };
        if !self.agent_tab_shown() {
            self.show_agent_tab();
        }
        let field = &mut self.agent.input;
        let before = &field.text()[..field.caret()];
        let space = if before.is_empty() || before.ends_with(char::is_whitespace) {
            ""
        } else {
            " "
        };
        field.insert(&format!("{space}{mention} "));
        self.focus = Focus::Agent;
        self.request_redraw();
    }
}

/// Splits a mention into its path and line range: `src/a.rs#L5-12` gives `src/a.rs` and lines
/// 5 to 12 (from 1); `#L5` is one line.
pub(crate) fn split_lines(mention: &str) -> (&str, Option<(usize, usize)>) {
    let Some((path, lines)) = mention.rsplit_once("#L") else {
        return (mention, None);
    };
    let range = match lines.split_once('-') {
        Some((a, b)) => a.parse().ok().zip(b.trim_start_matches('L').parse().ok()),
        None => lines.parse().ok().map(|a| (a, a)),
    };
    match range {
        Some((a, b)) if a >= 1 && a <= b => (path, Some((a, b))),
        _ => (mention, None),
    }
}

#[cfg(test)]
mod tests {
    use super::split_lines;

    #[test]
    fn mentions_carry_line_ranges() {
        assert_eq!(split_lines("src/a.rs#L5-12"), ("src/a.rs", Some((5, 12))));
        assert_eq!(split_lines("src/a.rs#L7"), ("src/a.rs", Some((7, 7))));
        assert_eq!(split_lines("src/a.rs"), ("src/a.rs", None));
        assert_eq!(split_lines("a#Lx"), ("a#Lx", None));
    }
}
