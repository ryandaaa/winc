//! The conversation of the agent panel, laid out from the top. The same function measures
//! (no `hits`) and draws (with `hits`), so both passes agree.

use super::*;

/// The space between two entries.
const GAP: f32 = 10.0;
/// The height of a tool call's title row.
const TOOL_ROW: f32 = 30.0;
/// The height of a line of tool output.
const OUTPUT_LINE: f32 = 17.0;
/// The most output lines shown for a tool call.
const OUTPUT_MAX: usize = 20;

/// Lays out the conversation in `area` (only its x and width count) from `top`; draws it when
/// `hits` is given. Returns the height used.
pub(super) fn layout(
    app: &App,
    frame: &mut Frame<'_>,
    area: Rect,
    top: f32,
    mut hits: Option<&mut Vec<(Rect, AgentHit)>>,
    list: &mut Vec<String>,
) -> f32 {
    let Some(agent) = &app.agent.agent else {
        return 0.0;
    };
    let p = &*app.palette;
    let clip = app.agent.feed;
    let draw = hits.is_some();
    let size = app.fonts.ui;
    let small = app.fonts.ui_small;
    let mut y = top;
    for (index, entry) in agent.thread.entries.iter().enumerate() {
        match entry {
            Entry::User(text) => {
                let lines = wrap(frame, size, text, area.w - 24.0);
                let h = lines.len() as f32 * LINE + 14.0;
                if draw {
                    let bubble = Rect::new(area.x, y, area.w, h);
                    frame.rect_clipped(bubble, 8.0, p.selected_inactive, clip);
                    for (i, line) in lines.iter().enumerate() {
                        let row = Rect::new(area.x + 12.0, y + 7.0 + i as f32 * LINE, area.w, LINE);
                        draw_mentions(app, frame, row, line, clip);
                    }
                }
                y += h + GAP;
            }
            Entry::Agent(text) => {
                // Choices are answerable only in the last message, once the turn is over.
                let last = index + 1 == agent.thread.entries.len();
                let choices = last && !agent.busy() && app.agent.permission.is_none();
                let mut targets = super::markdown::Targets {
                    list: &mut *list,
                    hits: hits.as_deref_mut(),
                };
                y += super::markdown::layout(
                    app,
                    frame,
                    area,
                    y,
                    text.trim(),
                    choices,
                    &mut targets,
                ) + GAP;
            }
            Entry::Thought(text) => {
                let mut lines = wrap(frame, small, text.trim(), area.w - 16.0);
                lines.truncate(3);
                if draw {
                    let bar = Rect::new(area.x, y + 2.0, 2.0, lines.len() as f32 * 18.0 - 4.0);
                    frame.rect_clipped(bar, 1.0, p.border, clip);
                    for (i, line) in lines.iter().enumerate() {
                        let row = Rect::new(area.x + 12.0, y + i as f32 * 18.0, area.w, 18.0);
                        let baseline = ui_baseline(app, row, small);
                        frame.text(
                            Font::ui(small).italic(),
                            (row.x, baseline),
                            line,
                            p.text_dim,
                            clip,
                        );
                    }
                }
                y += lines.len() as f32 * 18.0 + GAP;
            }
            Entry::Tool(tool) => {
                y += tool_card(app, frame, area, y, index, tool, hits.as_deref_mut()) + GAP;
            }
            Entry::Plan(steps) => {
                let h = 26.0 + steps.len() as f32 * 22.0 + 6.0;
                if draw {
                    let card = Rect::new(area.x, y, area.w, h);
                    frame.rect_clipped(card, 8.0, p.border, clip);
                    frame.rect_clipped(card.inset(1.0, 1.0), 7.0, p.editor_bg, clip);
                    let head = Rect::new(card.x + 12.0, y + 4.0, card.w, 22.0);
                    icons::list_view(frame, (head.x + 5.0, center(head).1), p.text_muted, clip);
                    ui_text_small(
                        frame,
                        app,
                        head.x + 18.0,
                        head,
                        t!("agent-plan"),
                        p.text_muted,
                        clip,
                    );
                    for (i, step) in steps.iter().enumerate() {
                        let row = Rect::new(
                            card.x + 12.0,
                            y + 26.0 + i as f32 * 22.0,
                            card.w - 24.0,
                            22.0,
                        );
                        status_mark(app, frame, step.status, (row.x + 5.0, center(row).1), clip);
                        let room = row.w - 20.0;
                        let text = ellipsize(frame, &step.content, small, room);
                        let color = match step.status {
                            Status::Completed => p.text_dim,
                            _ => p.text,
                        };
                        ui_text_small(frame, app, row.x + 18.0, row, &text, color, clip);
                    }
                }
                y += h + GAP;
            }
        }
    }
    // Still working, nothing visible yet: a "thinking" row.
    let quiet = match agent.thread.entries.last() {
        Some(Entry::Agent(_) | Entry::Thought(_)) => false,
        Some(Entry::Tool(tool)) => tool.status.finished(),
        _ => true,
    };
    if agent.busy() && app.agent.permission.is_none() && quiet {
        if draw {
            let row = Rect::new(area.x, y, area.w, LINE);
            icons::spinner(
                frame,
                (row.x + 6.0, center(row).1),
                5.0,
                icons::spin_turn(),
                p.text_muted,
                clip,
            );
            ui_text_small(
                frame,
                app,
                row.x + 18.0,
                row,
                t!("agent-thinking"),
                p.text_muted,
                clip,
            );
        }
        y += LINE + GAP;
    }
    // A message waiting for the agent to start or finish its turn: dimmed, with a label and a
    // button to take it back.
    if let Some(text) = &app.agent.queued {
        let lines = wrap(frame, size, text, area.w - 24.0);
        let h = lines.len() as f32 * LINE + 14.0 + 22.0;
        if draw {
            let head = Rect::new(area.x, y, area.w, 22.0);
            ui_text_small(
                frame,
                app,
                area.x + 2.0,
                head,
                t!("agent-queued"),
                p.text_dim,
                clip,
            );
            let close = Rect::new(head.right() - 20.0, head.y + 2.0, 18.0, 18.0);
            let hovered = app.pointer.hover == Hover::Agent(AgentHit::Unqueue);
            let ink = if hovered { p.text } else { p.text_dim };
            icons::close(frame, center(close), 9.0, ink, clip);
            if let Some(hits) = hits.as_deref_mut() {
                hits.push((close, AgentHit::Unqueue));
            }
            let bubble = Rect::new(area.x, y + 22.0, area.w, h - 22.0);
            frame.rect_clipped(bubble, 8.0, p.selected_inactive.alpha(0.5), clip);
            for (i, line) in lines.iter().enumerate() {
                let row = Rect::new(area.x + 12.0, y + 29.0 + i as f32 * LINE, area.w, LINE);
                draw_mentions(app, frame, row, line, clip);
            }
        }
        y += h + GAP;
    }
    if let Some(request) = &app.agent.permission {
        y += permission_card(app, frame, area, y, request, hits) + GAP;
    }
    if let winc_acp::State::Failed(error) = &agent.state {
        let lines = wrap(frame, small, error, area.w);
        if draw {
            for (i, line) in lines.iter().enumerate() {
                let row = Rect::new(area.x, y + i as f32 * 18.0, area.w, 18.0);
                ui_text_small(frame, app, row.x, row, line, p.error, clip);
            }
        }
        y += lines.len() as f32 * 18.0 + GAP;
    }
    y - top
}

/// Draws a line of the user's message; `@path` words are drawn as file chips.
fn draw_mentions(app: &App, frame: &mut Frame<'_>, row: Rect, line: &str, clip: Rect) {
    let p = &*app.palette;
    let mut x = row.x;
    for word in line.split_inclusive(' ') {
        if word.starts_with('@') && word.trim().len() > 1 {
            let name = word.trim_end();
            let w = frame.measure(Font::ui(app.fonts.ui), name);
            let chip = Rect::new(x - 3.0, row.y + 1.0, w + 6.0, row.h - 2.0);
            frame.rect_clipped(chip, 4.0, p.accent.alpha(0.16), clip);
            ui_text(frame, app, x, row, name, p.accent, clip);
            x += frame.measure(Font::ui(app.fonts.ui), word);
        } else {
            x = ui_text(frame, app, x, row, word, p.text, clip);
        }
    }
}

/// A tool call: icon, title, line counts of its changes and status; then its output and, for
/// written files still waiting, the review buttons. Returns the height.
fn tool_card(
    app: &App,
    frame: &mut Frame<'_>,
    area: Rect,
    y: f32,
    index: usize,
    tool: &ToolCall,
    hits: Option<&mut Vec<(Rect, AgentHit)>>,
) -> f32 {
    let p = &*app.palette;
    let clip = app.agent.feed;
    let small = app.fonts.ui_small;
    let expanded = crate::app::agent::tool_expanded(&app.agent, tool);
    // A command run through Winc shows its live output, then how it ended.
    let terminal =
        (tool.terminal.as_deref()).and_then(|id| app.agent.agent.as_ref()?.terminal_output(id));
    let mut details = match &terminal {
        Some((text, _)) => text.clone(),
        None => tool.text.clone(),
    };
    if let Some((_, Some(exit))) = &terminal {
        let end = match (exit.code, &exit.signal) {
            (Some(code), _) => t!("agent-exit-code", code = code),
            (None, Some(signal)) => signal.clone(),
            (None, None) => String::new(),
        };
        details = format!("{}\n{end}", details.trim_end());
    }
    // An edit shows its changed lines, a command or anything else its text.
    let diff = terminal.is_none() && !tool.diffs.is_empty();
    if diff {
        details = String::from("diff");
    }
    let output: Vec<(char, String)> = match (expanded, diff) {
        (false, _) => Vec::new(),
        (true, true) => diff_lines(tool),
        (true, false) => (details.trim_end().lines())
            .map(|l| (' ', l.to_owned()))
            .collect(),
    };
    // Command output keeps its end, a diff its start.
    let extra = output.len().saturating_sub(OUTPUT_MAX);
    let output = match diff {
        true => &output[..output.len() - extra],
        false => &output[extra..],
    };
    let reviews: Vec<usize> = (app.agent.reviews.iter().enumerate())
        .filter(|(_, r)| touches(tool, &r.path))
        .map(|(i, _)| i)
        .collect();
    let output_h = match output.is_empty() {
        true => 0.0,
        false => output.len() as f32 * OUTPUT_LINE + 10.0,
    };
    let h = TOOL_ROW + output_h + reviews.len() as f32 * 32.0;
    let Some(hits) = hits else {
        return h;
    };
    let card = Rect::new(area.x, y, area.w, h);
    frame.rect_clipped(card, 8.0, p.border, clip);
    frame.rect_clipped(card.inset(1.0, 1.0), 7.0, p.editor_bg, clip);
    let head = Rect::new(card.x, y, card.w, TOOL_ROW);
    let hover_head = matches!(app.pointer.hover, Hover::Agent(AgentHit::Expand(i) | AgentHit::Tool(i)) if i == index);
    let has_details = !details.trim().is_empty();
    if hover_head && has_details {
        let bottom = if h > TOOL_ROW { 0.0 } else { 7.0 };
        frame.rect_corners(
            head.inset(1.0, 1.0),
            [7.0, 7.0, bottom, bottom],
            p.hover,
            clip,
        );
    }
    let cy = center(head).1;
    if has_details {
        let direction = if expanded {
            icons::Direction::Down
        } else {
            icons::Direction::Right
        };
        icons::chevron(frame, (head.x + 13.0, cy), 6.0, direction, p.text_dim, clip);
    }
    tool_icon(frame, tool.kind, (head.x + 30.0, cy), p.text_muted, clip);
    // The right end: +added −removed, then the status mark.
    let mut right = head.right() - 16.0;
    status_mark(app, frame, tool.status, (right, cy), clip);
    right -= 14.0;
    let (added, removed) = tool.diffs.iter().fold((0, 0), |(a, r), d| {
        let (da, dr) = d.counts();
        (a + da, r + dr)
    });
    if added + removed > 0 {
        let minus = format!("\u{2212}{removed}");
        let w = frame.measure(Font::ui(small), &minus);
        right -= w;
        ui_text_small(frame, app, right, head, &minus, p.git_deleted, clip);
        let plus = format!("+{added}");
        let w = frame.measure(Font::ui(small), &plus) + 6.0;
        right -= w;
        ui_text_small(frame, app, right, head, &plus, p.git_added, clip);
        right -= 8.0;
    }
    // Opening the file the call is about.
    if !tool.locations.is_empty() || !tool.diffs.is_empty() {
        let button = Rect::new(
            right - BUTTON + 4.0,
            head.y + (head.h - BUTTON + 4.0) / 2.0,
            BUTTON - 4.0,
            BUTTON - 4.0,
        );
        let hovered = app.pointer.hover == Hover::Agent(AgentHit::Tool(index));
        draw_button(frame, p, button, clip, hovered, false);
        let color = if hovered { p.text } else { p.text_dim };
        icons::external(frame, center(button), color, clip);
        hits.push((button, AgentHit::Tool(index)));
        right = button.x - 6.0;
    }
    let title_x = head.x + 44.0;
    let title = ellipsize(frame, &tool.title, small, (right - title_x).max(0.0));
    ui_text_small(frame, app, title_x, head, &title, p.text, clip);
    if has_details {
        hits.push((head, AgentHit::Expand(index)));
    }

    let mut y = head.bottom();
    if !output.is_empty() {
        let well = Rect::new(card.x + 8.0, y, card.w - 16.0, output_h - 6.0);
        frame.rect_clipped(well, 5.0, p.selected_inactive.alpha(0.5), clip);
        for (i, (kind, line)) in output.iter().enumerate() {
            let row = Rect::new(
                well.x + 8.0,
                y + 2.0 + i as f32 * OUTPUT_LINE,
                well.w - 16.0,
                OUTPUT_LINE,
            );
            let (color, tint) = match kind {
                '+' => (p.git_added, Some(p.git_added.alpha(0.12))),
                '-' => (p.git_deleted, Some(p.git_deleted.alpha(0.12))),
                '#' => (p.text, None),
                '~' => (p.text_dim, None),
                _ => (p.text_muted, None),
            };
            if let Some(tint) = tint {
                let band = Rect::new(well.x, row.y, well.w, row.h);
                frame.rect_clipped(band, 0.0, tint, clip.intersect(well));
            }
            let shown = match kind {
                '+' | '-' => format!("{kind} {line}"),
                '~' => "\u{22ef}".to_owned(),
                _ if diff && *kind == ' ' => format!("  {line}"),
                _ => line.clone(),
            };
            let text = ellipsize(frame, &shown, small, row.w);
            let baseline = ui_baseline(app, row, small);
            let font = if *kind == '#' {
                Font::ui(small)
            } else {
                Font::mono(small)
            };
            frame.text(font, (row.x, baseline), &text, color, clip.intersect(well));
        }
        y += output_h;
    }
    for review in reviews {
        let row = Rect::new(card.x + 12.0, y, card.w - 24.0, 32.0);
        let name = (app.agent.reviews[review].path.file_name())
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let label = format!("{name} \u{00b7} {}", t!("agent-awaiting-review"));
        let mut x = row.right();
        let mut button = |text: &str, hit: AgentHit, primary: bool, frame: &mut Frame<'_>| {
            let w = frame.measure(Font::ui(small), text) + 16.0;
            x -= w;
            let rect = Rect::new(x, row.y + 5.0, w, 22.0);
            small_button(app, frame, rect, text, hit, primary, hits);
            x -= 6.0;
        };
        button(t!("agent-accept"), AgentHit::Accept(review), true, frame);
        button(t!("agent-reject"), AgentHit::Reject(review), false, frame);
        button(t!("agent-review"), AgentHit::Review(review), false, frame);
        let text = ellipsize(frame, &label, small, (x - row.x - 4.0).max(0.0));
        ui_text_small(frame, app, row.x, row, &text, p.warning, clip);
        y += 32.0;
    }
    h
}

/// The agent's question: what it wants to do and the answers it offers. Returns the height.
fn permission_card(
    app: &App,
    frame: &mut Frame<'_>,
    area: Rect,
    y: f32,
    request: &winc_acp::PermissionRequest,
    hits: Option<&mut Vec<(Rect, AgentHit)>>,
) -> f32 {
    let p = &*app.palette;
    let clip = app.agent.feed;
    let small = app.fonts.ui_small;
    let inner = area.w - 24.0;
    let lines = wrap(frame, app.fonts.ui, &request.title, inner - 22.0);
    // The answers are laid out in rows that fit the card.
    let mut rows: Vec<Vec<(usize, f32)>> = vec![Vec::new()];
    let mut used = 0.0;
    for (i, option) in request.options.iter().enumerate() {
        let w = frame.measure(Font::ui(small), &option.name) + 20.0;
        if used + w > inner && !rows.last().is_some_and(Vec::is_empty) {
            rows.push(Vec::new());
            used = 0.0;
        }
        if let Some(row) = rows.last_mut() {
            row.push((i, w));
        }
        used += w + 6.0;
    }
    let h = 12.0 + lines.len() as f32 * LINE + 8.0 + rows.len() as f32 * 30.0 + 6.0;
    let Some(hits) = hits else {
        return h;
    };
    let card = Rect::new(area.x, y, area.w, h);
    frame.rect_clipped(card, 8.0, p.accent.alpha(0.7), clip);
    frame.rect_clipped(card.inset(1.0, 1.0), 7.0, p.editor_bg, clip);
    let first = Rect::new(card.x + 12.0, y + 12.0, inner, LINE);
    icons::lock(frame, (first.x + 6.0, center(first).1), p.accent, clip);
    for (i, line) in lines.iter().enumerate() {
        let row = Rect::new(
            first.x + 20.0,
            first.y + i as f32 * LINE,
            inner - 20.0,
            LINE,
        );
        ui_text(frame, app, row.x, row, line, p.text, clip);
    }
    let mut ry = first.y + lines.len() as f32 * LINE + 8.0;
    for row in rows {
        let mut x = first.x;
        for (i, w) in row {
            let option = &request.options[i];
            let rect = Rect::new(x, ry, w, 24.0);
            let primary = option.kind == "allow_once";
            small_button(
                app,
                frame,
                rect,
                &option.name,
                AgentHit::Permission(i),
                primary,
                hits,
            );
            x += w + 6.0;
        }
        ry += 30.0;
    }
    h
}

/// The changed lines of an edit's diffs, each file under its name when there are several.
fn diff_lines(tool: &ToolCall) -> Vec<(char, String)> {
    let several = tool.diffs.len() > 1;
    let mut out = Vec::new();
    for diff in &tool.diffs {
        if several {
            let name = (diff.path.file_name())
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            out.push(('#', name));
        }
        out.extend(diff.lines(2));
    }
    out
}
