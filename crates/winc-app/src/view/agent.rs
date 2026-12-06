//! The agent panel: the agent list when no agent runs, otherwise the conversation (messages,
//! plans, tool calls with their changes, the agent's questions) above the message box.
//!
//! Every icon is drawn with the line icons of [`crate::icons`]; agents have no logos.

use cpui_render::{Color, Font, Frame, Rect, Stroke};
use winc_acp::{Entry, State, Status, ToolCall, ToolKind};
use winc_i18n::t;

use super::*;
use crate::app::Focus;
use crate::app::agent::{AgentHit, agent_choices};

mod feed;

/// The space around the panel's content (logical pixels).
const PAD: f32 = 12.0;
/// The height of a line of conversation text.
const LINE: f32 = 20.0;
/// The height of the message box's button row.
const TOOLBAR: f32 = 32.0;
/// The most lines the message box grows to.
const INPUT_LINES: usize = 8;

/// Draws the agent tab; returns the caret of the message box for the input method.
pub(in crate::view) fn draw_agent(app: &mut App, frame: &mut Frame<'_>) -> Option<Rect> {
    let rect = app.agent.rect;
    if rect.w <= 0.0 || rect.h <= 0.0 {
        return None;
    }
    let mut hits = Vec::new();
    let caret = if app.agent.agent.is_none() {
        app.agent.input.view.area = Rect::default();
        draw_choices(app, frame, rect, &mut hits);
        None
    } else {
        draw_session(app, frame, rect, &mut hits)
    };
    app.agent.hits = hits;
    caret
}

/// The empty panel: a heading and the agents that can be started.
fn draw_choices(app: &App, frame: &mut Frame<'_>, rect: Rect, hits: &mut Vec<(Rect, AgentHit)>) {
    let p = &*app.palette;
    let choices = agent_choices();
    let row_h = 40.0;
    let list_h = choices.len() as f32 * (row_h + 6.0);
    let span = Rect::new(rect.x, rect.y, rect.w, (rect.h - list_h).max(80.0));
    let mut top = draw_empty_state(
        app,
        frame,
        (rect, span),
        t!("agent-empty-title"),
        Some(t!("agent-empty-detail")),
    ) + 12.0;
    if let Some(error) = &app.agent.error {
        for line in wrap(frame, app.fonts.ui_small, error, rect.w - 2.0 * PAD) {
            let row = Rect::new(rect.x + PAD, top, rect.w - 2.0 * PAD, 18.0);
            ui_text_small(frame, app, row.x, row, &line, p.error, rect);
            top += 18.0;
        }
        top += 8.0;
    }
    let w = (rect.w - 2.0 * PAD).min(360.0);
    let x = (rect.x + (rect.w - w) / 2.0).round();
    for (i, (name, launch)) in choices.iter().enumerate() {
        let row = Rect::new(x, top, w, row_h);
        let hovered = app.pointer.hover == Hover::Agent(AgentHit::Start(i));
        frame.rect_clipped(
            row,
            RADIUS_ROW,
            if hovered {
                p.hover
            } else {
                p.selected_inactive.alpha(0.5)
            },
            rect,
        );
        let badge = Rect::new(row.x + 8.0, row.y + 8.0, 24.0, 24.0);
        frame.rect_clipped(badge, 6.0, p.accent.alpha(0.14), rect);
        icons::sparkle(frame, center(badge), p.accent, rect);
        ui_text(frame, app, badge.right() + 10.0, row, name, p.text, rect);
        let command = std::iter::once(launch.command.as_str())
            .chain(
                launch
                    .args
                    .iter()
                    .map(String::as_str)
                    .filter(|a| !a.starts_with('-')),
            )
            .collect::<Vec<_>>()
            .join(" ");
        let room = row.w * 0.45;
        let command = ellipsize(frame, &command, app.fonts.ui_small, room);
        let cw = frame.measure(Font::mono(app.fonts.ui_small), &command);
        let baseline = ui_baseline(app, row, app.fonts.ui_small);
        frame.text(
            Font::mono(app.fonts.ui_small),
            (row.right() - 12.0 - cw, baseline),
            &command,
            p.text_dim,
            rect,
        );
        hits.push((row, AgentHit::Start(i)));
        top += row_h + 6.0;
    }
}

/// A running agent: the conversation and the message box.
fn draw_session(
    app: &mut App,
    frame: &mut Frame<'_>,
    rect: Rect,
    hits: &mut Vec<(Rect, AgentHit)>,
) -> Option<Rect> {
    let p = &*app.palette;
    let focused = app.focus == Focus::Agent;
    let box_w = rect.w - 2.0 * PAD;
    let mut field = std::mem::take(&mut app.agent.input);
    let wrap_ = wrap_area_field(app, frame, box_w - 20.0, &mut field, focused);
    let lines = wrap_.lines().clamp(1, INPUT_LINES);
    let box_h = lines as f32 * AREA_LINE + 14.0 + TOOLBAR;
    let compose = Rect::new(rect.x + PAD, rect.bottom() - PAD - box_h, box_w, box_h);
    field_box(app, frame, compose, p.editor_bg, focused, false);
    let area = Rect::new(
        compose.x + 10.0,
        compose.y + 8.0,
        compose.w - 20.0,
        lines as f32 * AREA_LINE,
    );
    let placeholder = t!("agent-placeholder");
    let caret = frame.within(compose, |frame| {
        draw_area_field(app, frame, area, &mut field, wrap_, placeholder, focused)
    });
    app.agent.input = field;
    draw_toolbar(app, frame, compose, hits);

    // The changes waiting for review sit right above the message box.
    let mut bottom = compose.y - 8.0;
    let reviews = app.agent.reviews.len();
    if reviews > 0 {
        let bar = Rect::new(compose.x, bottom - 30.0, compose.w, 30.0);
        frame.rect_clipped(bar, RADIUS_ROW, p.selected_inactive.alpha(0.6), rect);
        icons::compare(frame, (bar.x + 14.0, center(bar).1), p.text_muted, bar);
        let text = t!("agent-changes", count = reviews);
        ui_text_small(frame, app, bar.x + 26.0, bar, &text, p.text, bar);
        let label = t!("agent-accept-all");
        let w = frame.measure(Font::ui(app.fonts.ui_small), label) + 16.0;
        let button = Rect::new(bar.right() - 4.0 - w, bar.y + 4.0, w, 22.0);
        small_button(app, frame, button, label, AgentHit::AcceptAll, true, hits);
        bottom = bar.y - 6.0;
    }

    let feed = Rect::new(rect.x, rect.y, rect.w, (bottom - rect.y).max(0.0));
    app.agent.feed = feed;
    let inner = Rect::new(feed.x + PAD, feed.y, feed.w - 2.0 * PAD, feed.h);
    let height = feed::layout(app, frame, inner, 0.0, None) + PAD;
    app.agent.content = height;
    let max = (height - feed.h).max(0.0);
    app.agent.scroll = app.agent.scroll.min(max);
    let top = if height <= feed.h {
        feed.y + PAD
    } else {
        feed.bottom() - height + app.agent.scroll + PAD
    };
    frame.within(feed, |frame| {
        feed::layout(app, frame, inner, top, Some(hits));
    });
    caret
}

/// The button row of the message box: agent and mode on the left; follow, new thread and
/// send or stop on the right.
fn draw_toolbar(app: &App, frame: &mut Frame<'_>, compose: Rect, hits: &mut Vec<(Rect, AgentHit)>) {
    let p = &*app.palette;
    let row = Rect::new(compose.x, compose.bottom() - TOOLBAR, compose.w, TOOLBAR);
    let Some(agent) = &app.agent.agent else {
        return;
    };
    let mut x = row.x + 10.0;
    let state = match &agent.state {
        State::Starting => Some(t!("agent-starting", name = app.agent.name.as_str())),
        State::Failed(_) => Some(t!("agent-stopped").to_owned()),
        _ => None,
    };
    let cy = center(row).1;
    if matches!(agent.state, State::Starting) {
        icons::spinner(
            frame,
            (x + 6.0, cy),
            5.0,
            icons::spin_turn(),
            p.text_muted,
            row,
        );
    } else {
        icons::sparkle(frame, (x + 6.0, cy), p.accent, row);
    }
    x += 18.0;
    let name = agent.name.as_deref().unwrap_or(app.agent.name.as_str());
    let name = state.as_deref().unwrap_or(name);
    x = ui_text_small(frame, app, x, row, name, p.text_muted, row) + 8.0;
    if let Some(mode) =
        (agent.thread.mode.as_ref()).and_then(|m| agent.modes().iter().find(|x| &x.id == m))
    {
        let w = frame.measure(Font::ui(app.fonts.ui_small), &mode.name) + 28.0;
        let button = Rect::new(x, row.y + 5.0, w, 22.0);
        let hovered = app.pointer.hover == Hover::Agent(AgentHit::Mode);
        draw_button(frame, p, button, row, hovered, true);
        ui_text_small(
            frame,
            app,
            button.x + 8.0,
            button,
            &mode.name,
            p.text,
            button,
        );
        icons::chevron(
            frame,
            (button.right() - 9.0, cy),
            6.0,
            icons::Direction::Down,
            p.text_dim,
            button,
        );
        hits.push((button, AgentHit::Mode));
    }

    let busy = agent.busy() || app.agent.permission.is_some();
    let send = Rect::new(row.right() - 6.0 - 24.0, row.y + 4.0, 24.0, 24.0);
    let can_send = agent.state == State::Ready && !app.agent.input.text().trim().is_empty();
    if busy {
        let hovered = app.pointer.hover == Hover::Agent(AgentHit::Stop);
        frame.rounded(send, 12.0, if hovered { p.error } else { p.text_muted });
        let square = Rect::new(send.x + 8.0, send.y + 8.0, 8.0, 8.0);
        frame.rect_clipped(square, 1.5, p.editor_bg, send);
        hits.push((send, AgentHit::Stop));
    } else {
        let fill = if can_send { p.accent_fill } else { p.hover };
        frame.rounded(send, 12.0, fill);
        let ink = if can_send {
            p.text_on_accent
        } else {
            p.text_dim
        };
        icons::chevron(frame, center(send), 9.0, icons::Direction::Up, ink, send);
        hits.push((send, AgentHit::Send));
    }
    let mut slot = send.x - 4.0;
    let mut button = |hit: AgentHit, frame: &mut Frame<'_>| {
        let rect = Rect::new(
            slot - BUTTON,
            row.y + (row.h - BUTTON) / 2.0,
            BUTTON,
            BUTTON,
        );
        slot = rect.x - 2.0;
        let hovered = app.pointer.hover == Hover::Agent(hit);
        let on = hit == AgentHit::Follow && app.agent.follow;
        draw_button(frame, p, rect, row, hovered, on);
        let color = if hovered || on { p.text } else { p.text_muted };
        match hit {
            AgentHit::Follow => icons::eye(frame, center(rect), 1.0, color, row),
            _ => icons::plus(frame, center(rect), 9.0, color, row),
        }
        hits.push((rect, hit));
    };
    button(AgentHit::Follow, frame);
    button(AgentHit::New, frame);
}

/// A small text button; `primary` fills it with the accent.
fn small_button(
    app: &App,
    frame: &mut Frame<'_>,
    rect: Rect,
    text: &str,
    hit: AgentHit,
    primary: bool,
    hits: &mut Vec<(Rect, AgentHit)>,
) {
    let p = &*app.palette;
    let hovered = app.pointer.hover == Hover::Agent(hit);
    let (fill, ink) = match (primary, hovered) {
        (true, false) => (p.accent_fill, p.text_on_accent),
        (true, true) => (p.accent_fill.alpha(0.85), p.text_on_accent),
        (false, false) => (p.hover, p.text),
        (false, true) => (p.selected_inactive, p.text),
    };
    frame.rounded(rect, RADIUS_ROW, fill);
    let w = frame.measure(Font::ui(app.fonts.ui_small), text);
    ui_text_small(
        frame,
        app,
        (center(rect).0 - w / 2.0).round(),
        rect,
        text,
        ink,
        rect,
    );
    hits.push((rect, hit));
}

/// Breaks `text` into lines no wider than `width` at size `size`, at spaces where it can.
fn wrap(frame: &mut Frame<'_>, size: f32, text: &str, width: f32) -> Vec<String> {
    let font = Font::ui(size);
    let mut out = Vec::new();
    for para in text.split('\n') {
        let mut line = String::new();
        for word in para.split_inclusive(' ') {
            let joined = format!("{line}{word}");
            if frame.measure(font, joined.trim_end()) <= width || line.is_empty() {
                line = joined;
            } else {
                out.push(std::mem::take(&mut line).trim_end().to_owned());
                line = word.to_owned();
            }
            // A word wider than the line is cut between characters.
            while frame.measure(font, line.trim_end()) > width && line.chars().count() > 1 {
                let mut cut = String::new();
                for c in line.chars() {
                    cut.push(c);
                    if frame.measure(font, &cut) > width {
                        cut.pop();
                        break;
                    }
                }
                if cut.is_empty() {
                    break;
                }
                out.push(cut.clone());
                line = line[cut.len()..].to_owned();
            }
        }
        out.push(line.trim_end().to_owned());
    }
    out
}

/// The icon of a tool call of kind `kind`.
fn tool_icon(frame: &mut Frame<'_>, kind: ToolKind, at: (f32, f32), color: Color, clip: Rect) {
    match kind {
        ToolKind::Read => icons::open_file(frame, at, color, clip),
        ToolKind::Edit => icons::format(frame, at, color, clip),
        ToolKind::Delete => icons::trash(frame, at, color, clip),
        ToolKind::Move => icons::external(frame, at, color, clip),
        ToolKind::Search => icons::magnifier(frame, at, color, clip),
        ToolKind::Execute => icons::terminal(frame, at, color, clip),
        ToolKind::Think => icons::sparkle(frame, at, color, clip),
        ToolKind::Fetch => icons::globe(frame, at, 1.0, color, clip),
        ToolKind::SwitchMode => icons::sync(frame, at, color, clip),
        ToolKind::Other => icons::code(frame, at, color, clip),
    }
}

/// The status mark of a tool call or plan step.
fn status_mark(app: &App, frame: &mut Frame<'_>, status: Status, at: (f32, f32), clip: Rect) {
    let p = &*app.palette;
    match status {
        Status::Pending => {
            let ring = Stroke::Arc(at.0, at.1, 4.5, 0.0, std::f32::consts::TAU);
            frame.stroke(&[ring], 1.2, p.text_dim, clip);
        }
        Status::InProgress => icons::spinner(frame, at, 4.5, icons::spin_turn(), p.accent, clip),
        Status::Completed => icons::check(frame, at, 9.0, p.git_added, clip),
        Status::Failed => icons::error(frame, at, p.error, clip),
        Status::Cancelled => icons::close(frame, at, 7.0, p.text_dim, clip),
    }
}

/// Whether tool call `tool` carries a change of `path`.
fn touches(tool: &ToolCall, path: &std::path::Path) -> bool {
    tool.diffs.iter().any(|d| d.path == path)
}
