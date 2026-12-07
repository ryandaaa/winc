//! The agent panel: the agent list when no agent runs, otherwise the conversation (messages,
//! plans, tool calls with their changes, the agent's questions) above the message box.
//!
//! Every icon is drawn with the line icons of [`crate::icons`]; agents have no logos.

use cpui_render::{Color, Font, Frame, Rect, Stroke};
use winc_acp::{Entry, State, Status, ToolCall, ToolKind};
use winc_i18n::t;

use super::*;
use crate::app::Focus;
use crate::app::agent::{AgentHit, Overflow, Picker, agent_choices};

mod feed;
mod markdown;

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
    let caret = draw_session(app, frame, rect, &mut hits);
    app.agent.hits = hits;
    caret
}

/// No agent yet: a mark, what the panel is for, how `/` and `@` help, and recent conversations.
/// The block sits a little above the middle; with history it starts higher.
fn draw_empty(app: &App, frame: &mut Frame<'_>, feed: Rect, hits: &mut Vec<(Rect, AgentHit)>) {
    let p = &*app.palette;
    let small = app.fonts.ui_small;
    let width = feed.w - 2.0 * PAD;
    let history = app.agent_history_here();
    let shown = history.len().min(5);
    let errors = (app.agent.error.as_deref())
        .map(|e| wrap(frame, small, e, width))
        .unwrap_or_default();
    let block = 40.0
        + 16.0
        + 22.0
        + 20.0
        + 18.0
        + 26.0
        + errors.len() as f32 * 18.0
        + if shown > 0 {
            36.0 + 24.0 + shown as f32 * 32.0
        } else {
            0.0
        };
    let mut top = (feed.y + (feed.h - block) * 0.4).max(feed.y + 16.0);
    let cx = feed.x + feed.w / 2.0;

    // The mark: the sparkle on a soft accent tile.
    let tile = Rect::new(cx - 20.0, top, 40.0, 40.0);
    frame.rect_clipped(tile, 10.0, p.accent.alpha(0.14), feed);
    icons::sparkle(frame, center(tile), p.accent, feed);
    top += 40.0 + 16.0;

    let centered = |frame: &mut Frame<'_>, size: f32, text: &str, color, y: f32| {
        let text = ellipsize(frame, text, size, width);
        let w = frame.measure(Font::ui(size), &text);
        let row = Rect::new(feed.x, y, feed.w, 22.0);
        label(frame, app, size, (cx - w / 2.0, row), &text, color, feed);
    };
    centered(frame, app.fonts.ui, t!("agent-empty-title"), p.text, top);
    top += 22.0;
    centered(frame, small, t!("agent-empty-detail"), p.text_dim, top);
    top += 20.0 + 18.0;

    // Key hints: a keycap and what it does, side by side.
    let hints = [
        ("/", t!("agent-hint-commands")),
        ("@", t!("agent-hint-files")),
    ];
    let cap_w = 20.0;
    let gap = 18.0;
    let total: f32 = (hints.iter())
        .map(|(_, text)| cap_w + 6.0 + frame.measure(Font::ui(small), text))
        .sum::<f32>()
        + gap * (hints.len() - 1) as f32;
    let mut x = cx - total / 2.0;
    for (key, text) in hints {
        let cap = Rect::new(x, top, cap_w, 20.0);
        frame.rect_clipped(cap, 5.0, p.border, feed);
        frame.rect_clipped(cap.inset(1.0, 1.0), 4.0, p.editor_bg, feed);
        let kw = frame.measure(Font::mono(small), key);
        let baseline = ui_baseline(app, cap, small);
        frame.text(
            Font::mono(small),
            (center(cap).0 - kw / 2.0, baseline),
            key,
            p.text,
            feed,
        );
        x = ui_text_small(frame, app, cap.right() + 6.0, cap, text, p.text_muted, feed) + gap;
    }
    top += 26.0;

    for line in &errors {
        centered(frame, small, line, p.error, top);
        top += 18.0;
    }
    if shown == 0 {
        return;
    }

    // Recent conversations: a quiet header, then rows in one rounded card.
    top += 36.0;
    let list_x = feed.x + PAD;
    let header = Rect::new(list_x, top, width, 20.0);
    ui_text_small(
        frame,
        app,
        list_x + 2.0,
        header,
        t!("agent-history"),
        p.text_dim,
        feed,
    );
    top += 24.0;
    let card = Rect::new(list_x, top, width, shown as f32 * 32.0);
    frame.rect_clipped(card, 8.0, p.border, feed);
    frame.rect_clipped(card.inset(1.0, 1.0), 7.0, p.editor_bg, feed);
    for (n, (index, saved)) in history.into_iter().take(shown).enumerate() {
        let row = Rect::new(card.x + 1.0, top + n as f32 * 32.0, card.w - 2.0, 32.0);
        if n > 0 {
            let rule = Rect::new(row.x + 12.0, row.y, row.w - 24.0, 1.0);
            frame.rect_clipped(rule, 0.0, p.border.alpha(0.6), feed);
        }
        let forget_hovered = app.pointer.hover == Hover::Agent(AgentHit::Forget(index));
        let hovered = forget_hovered || app.pointer.hover == Hover::Agent(AgentHit::History(index));
        if hovered {
            let radius = if n == 0 || n + 1 == shown { 7.0 } else { 0.0 };
            frame.rect_clipped(row.inset(0.0, 1.0), radius, p.hover, feed);
        }
        let cy = center(row).1;
        icons::history(frame, (row.x + 18.0, cy), p.text_dim, feed);
        let close = Rect::new(row.right() - 28.0, row.y + 6.0, 20.0, 20.0);
        let when = crate::app::agent::history::ago(saved.updated);
        let when_w = frame.measure(Font::ui(small), &when);
        let text_x = row.x + 34.0;
        let end = if hovered {
            close.x - 4.0
        } else {
            row.right() - 12.0
        };
        let title_room = (end - when_w - 12.0 - text_x).max(0.0);
        let title = ellipsize(frame, &saved.title, small, title_room);
        ui_text_small(frame, app, text_x, row, &title, p.text, feed);
        ui_text_small(frame, app, end - when_w, row, &when, p.text_dim, feed);
        if hovered {
            let color = if forget_hovered { p.text } else { p.text_muted };
            icons::close(frame, center(close), 9.0, color, feed);
            hits.push((close, AgentHit::Forget(index)));
        }
        hits.push((row, AgentHit::History(index)));
    }
}

/// The agent asks to sign in: its message and one button per method.
fn draw_sign_in(
    app: &App,
    frame: &mut Frame<'_>,
    feed: Rect,
    message: &str,
    hits: &mut Vec<(Rect, AgentHit)>,
) {
    let p = &*app.palette;
    let Some(agent) = &app.agent.agent else {
        return;
    };
    let name = (agent.name.clone()).unwrap_or_else(|| {
        agent_choices()
            .get(app.agent.choice)
            .map_or_else(String::new, |(n, _)| n.clone())
    });
    let detail = t!("agent-sign-in-detail");
    let mut top = draw_empty_state(
        app,
        frame,
        (feed, feed),
        &t!("agent-sign-in-title", name = name),
        Some(detail),
    ) + 4.0;
    let width = feed.w - 2.0 * PAD;
    for line in wrap(frame, app.fonts.ui_small, message, width) {
        let w = frame.measure(Font::ui(app.fonts.ui_small), &line);
        let row = Rect::new(feed.x, top, feed.w, 18.0);
        let x = feed.x + ((feed.w - w) / 2.0).max(PAD);
        ui_text_small(frame, app, x, row, &line, p.text_muted, feed);
        top += 18.0;
    }
    top += 10.0;
    let button_w = width.min(280.0);
    let x = feed.x + (feed.w - button_w) / 2.0;
    for (i, method) in agent.auth_methods().iter().enumerate() {
        let rect = Rect::new(x, top, button_w, 28.0);
        small_button(
            app,
            frame,
            rect,
            &method.name,
            AgentHit::SignIn(i),
            i == 0,
            hits,
        );
        top += 34.0;
        if !method.description.is_empty() {
            for line in wrap(frame, app.fonts.ui_small, &method.description, button_w) {
                ui_text_small(
                    frame,
                    app,
                    x,
                    Rect::new(x, top, button_w, 18.0),
                    &line,
                    p.text_dim,
                    feed,
                );
                top += 18.0;
            }
            top += 6.0;
        }
    }
    if app.agent.signing_in {
        let rect = Rect::new(x, top + 4.0, button_w, 28.0);
        small_button(
            app,
            frame,
            rect,
            t!("agent-sign-in-retry"),
            AgentHit::Retry,
            true,
            hits,
        );
    }
}

/// The items of dropdown `picker`: name, a dim detail, and whether it is the current one.
fn picker_items(app: &App, picker: Picker) -> Vec<(String, String, bool)> {
    let agent = app.agent.agent.as_ref();
    let list = |items: &[winc_acp::Mode], current: Option<&String>| {
        (items.iter())
            .map(|m| (m.name.clone(), String::new(), current == Some(&m.id)))
            .collect()
    };
    match picker {
        Picker::Agent => (agent_choices().into_iter().enumerate())
            .map(|(i, (name, launch))| {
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
                (name, command, i == app.agent.choice)
            })
            .collect(),
        Picker::Mode => agent.map_or_else(Vec::new, |a| list(a.modes(), a.thread.mode.as_ref())),
        Picker::Model => agent.map_or_else(Vec::new, |a| {
            list(&a.thread.models, a.thread.model.as_ref())
        }),
        Picker::More => (app.agent.overflow.iter())
            .map(|(hit, name, on)| {
                let detail = match hit {
                    AgentHit::Open(Picker::Config(i)) => (agent
                        .and_then(|a| a.thread.options.get(*i)))
                    .map_or_else(String::new, |o| o.name.clone()),
                    _ => String::new(),
                };
                (name.clone(), detail, *on)
            })
            .collect(),
        Picker::Config(i) => {
            let Some(option) = agent.and_then(|a| a.thread.options.get(i)) else {
                return Vec::new();
            };
            list(&option.choices, Some(&option.current))
        }
    }
}

/// How full the context is: "48k / 200k".
pub(crate) fn usage_label(agent: &winc_acp::Agent) -> Option<String> {
    let (used, size) = agent.thread.usage?;
    (size > 0).then(|| format!("{} / {}", tokens(used), tokens(size)))
}

/// A token count, short: 950, 12k, 1.2M.
fn tokens(n: u64) -> String {
    match n {
        0..1000 => n.to_string(),
        1000..1_000_000 => format!("{}k", n / 1000),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

/// The open dropdown, opened upwards from the top of `button`. Its spots go first in `hits`:
/// it lies on top of everything else.
fn draw_picker(
    app: &App,
    frame: &mut Frame<'_>,
    picker: Picker,
    button: Rect,
    clip: Rect,
    hits: &mut Vec<(Rect, AgentHit)>,
) {
    let p = &*app.palette;
    let items = picker_items(app, picker);
    let small = app.fonts.ui_small;
    let row_h = 28.0;
    let widest = (items.iter())
        .map(|(name, detail, _)| {
            let detail = match detail.is_empty() {
                true => 0.0,
                false => frame.measure(Font::mono(small), detail) + 20.0,
            };
            frame.measure(Font::ui(small), name) + detail
        })
        .fold(0.0, f32::max);
    let w = match picker {
        Picker::Agent => 340.0,
        _ => widest + 52.0,
    }
    .min(clip.w - 2.0 * PAD);
    let x = button.x.min(clip.right() - PAD - w);
    // Long lists (models) scroll in the space above the button.
    let room = ((button.y - clip.y - 12.0) / row_h).floor().max(1.0) as usize;
    let shown = items.len().min(room);
    let h = shown as f32 * row_h + 8.0;
    let card = Rect::new(x, button.y - 4.0 - h, w, h);
    draw_card_frame(frame, p, card, 8.0);
    frame.rounded(card, 8.0, p.popup_bg);
    let mut spots = Vec::new();
    for (i, (name, detail, current)) in items.iter().enumerate().take(shown) {
        let row = Rect::new(
            card.x + 4.0,
            card.y + 4.0 + i as f32 * row_h,
            card.w - 8.0,
            row_h,
        );
        if app.pointer.hover == Hover::Agent(AgentHit::Choose(i)) {
            frame.rect_clipped(row, RADIUS_ROW, p.hover, card);
        }
        if *current {
            icons::check(frame, (row.x + 12.0, center(row).1), 9.0, p.accent, card);
        }
        let end = ui_text_small(frame, app, row.x + 26.0, row, name, p.text, card);
        if !detail.is_empty() {
            // The detail is drawn monospaced, wider than the interface font it is cut with.
            let room = ((row.right() - 10.0 - end - 16.0) * 0.8).max(0.0);
            let detail = ellipsize(frame, detail, small, room);
            let cw = frame.measure(Font::mono(small), &detail);
            let baseline = ui_baseline(app, row, small);
            frame.text(
                Font::mono(small),
                (row.right() - 10.0 - cw, baseline),
                &detail,
                p.text_dim,
                card,
            );
        }
        spots.push((row, AgentHit::Choose(i)));
    }
    spots.push((card, AgentHit::Open(picker)));
    hits.splice(0..0, spots);
}

/// The completion list of the message box, just above it, as wide as it.
fn draw_mentions(
    app: &App,
    frame: &mut Frame<'_>,
    compose: Rect,
    clip: Rect,
    hits: &mut Vec<(Rect, AgentHit)>,
) {
    let p = &*app.palette;
    let small = app.fonts.ui_small;
    let row_h = 26.0;
    let items = &app.agent.mentions;
    let room = ((compose.y - clip.y - 12.0) / row_h).floor().max(1.0) as usize;
    let shown = items.len().min(room);
    let h = shown as f32 * row_h + 8.0;
    let card = Rect::new(compose.x, compose.y - 4.0 - h, compose.w, h);
    draw_card_frame(frame, p, card, 8.0);
    frame.rounded(card, 8.0, p.popup_bg);
    let mut spots = Vec::new();
    for (i, item) in items.iter().enumerate().take(shown) {
        let row = Rect::new(
            card.x + 4.0,
            card.y + 4.0 + i as f32 * row_h,
            card.w - 8.0,
            row_h,
        );
        if i == app.agent.mention {
            frame.rect_clipped(row, RADIUS_ROW, p.selected_inactive, card);
        } else if app.pointer.hover == Hover::Agent(AgentHit::Mention(i)) {
            frame.rect_clipped(row, RADIUS_ROW, p.hover, card);
        }
        let end = ui_text_small(frame, app, row.x + 8.0, row, &item.label, p.text, card);
        if !item.detail.is_empty() {
            let room = (row.right() - 8.0 - end - 12.0).max(0.0);
            let detail = ellipsize(frame, &item.detail, small, room);
            ui_text_small(frame, app, end + 12.0, row, &detail, p.text_dim, card);
        }
        spots.push((row, AgentHit::Mention(i)));
    }
    spots.push((card, AgentHit::Mention(usize::MAX)));
    hits.splice(0..0, spots);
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
    let (anchors, overflow) = draw_toolbar(app, frame, compose, hits);
    app.agent.overflow = overflow;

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
    let signing = (app.agent.agent.as_ref()).and_then(|a| match &a.state {
        State::SignIn(message) => Some(message.clone()),
        _ => None,
    });
    if app.agent.agent.is_none() {
        draw_empty(app, frame, feed, hits);
    } else if let Some(message) = signing {
        draw_sign_in(app, frame, feed, &message, hits);
    } else {
        draw_feed(app, frame, feed, hits);
    }
    if let Some(open) = app.agent.picker
        && let Some((_, button)) = anchors.iter().find(|(kind, _)| *kind == open)
    {
        let above = Rect::new(button.x, compose.y, button.w, button.h);
        draw_picker(app, frame, open, above, rect, hits);
    }
    if app.agent_mentions_shown() {
        draw_mentions(app, frame, compose, rect, hits);
    }
    caret
}

/// The conversation, scrolled so its end shows unless the user scrolled up.
fn draw_feed(app: &mut App, frame: &mut Frame<'_>, feed: Rect, hits: &mut Vec<(Rect, AgentHit)>) {
    let inner = Rect::new(feed.x + PAD, feed.y, feed.w - 2.0 * PAD, feed.h);
    let height = feed::layout(app, frame, inner, 0.0, None, &mut Vec::new()) + PAD;
    app.agent.content = height;
    let max = (height - feed.h).max(0.0);
    app.agent.scroll = app.agent.scroll.min(max);
    let top = if height <= feed.h {
        feed.y + PAD
    } else {
        feed.bottom() - height + app.agent.scroll + PAD
    };
    frame.within(feed, |frame| {
        let mut list = Vec::new();
        feed::layout(app, frame, inner, top, Some(hits), &mut list);
        app.agent.targets = list;
    });
}

/// The button row of the message box: agent and mode on the left; follow, new thread and
/// send or stop on the right. Returns the dropdown buttons.
fn draw_toolbar(
    app: &App,
    frame: &mut Frame<'_>,
    compose: Rect,
    hits: &mut Vec<(Rect, AgentHit)>,
) -> (Vec<(Picker, Rect)>, Vec<Overflow>) {
    let p = &*app.palette;
    let row = Rect::new(compose.x, compose.bottom() - TOOLBAR, compose.w, TOOLBAR);
    let mut overflow = Vec::new();
    let agent = app.agent.agent.as_ref();
    let cy = center(row).1;
    let small = app.fonts.ui_small;
    let mut x = row.x + 6.0;
    // The agent dropdown: the chosen agent's name and an arrow; a spinner while it starts.
    let choices = agent_choices();
    let chosen = choices
        .get(app.agent.choice)
        .map_or("", |(name, _)| name.as_str());
    let starting = agent.is_some_and(|a| a.state == State::Starting);
    let failed = agent.is_some_and(|a| matches!(a.state, State::Failed(_)));
    let label = if starting {
        t!("agent-starting", name = chosen)
    } else if failed {
        t!("agent-stopped").to_owned()
    } else {
        chosen.to_owned()
    };
    let lead = if starting { 16.0 } else { 0.0 };
    let w = lead + frame.measure(Font::ui(small), &label) + 30.0;
    let picker = Rect::new(x, row.y + 5.0, w, 22.0);
    let hovered = app.pointer.hover == Hover::Agent(AgentHit::Open(Picker::Agent));
    draw_button(
        frame,
        p,
        picker,
        row,
        hovered,
        app.agent.picker == Some(Picker::Agent),
    );
    if starting {
        icons::spinner(
            frame,
            (picker.x + 13.0, cy),
            4.5,
            icons::spin_turn(),
            p.text_muted,
            row,
        );
    }
    ui_text_small(
        frame,
        app,
        picker.x + 8.0 + lead,
        picker,
        &label,
        p.text,
        picker,
    );
    icons::chevron(
        frame,
        (picker.right() - 11.0, cy),
        6.0,
        icons::Direction::Down,
        p.text_dim,
        picker,
    );
    hits.push((picker, AgentHit::Open(Picker::Agent)));
    let mut anchors = vec![(Picker::Agent, picker)];
    x = picker.right() + 4.0;
    if let Some(agent) = agent {
        let name_of = |items: &[winc_acp::Mode], id: Option<&String>| {
            id.and_then(|id| items.iter().find(|m| &m.id == id))
                .map(|m| m.name.clone())
                .or_else(|| id.cloned())
        };
        // Dropdowns (with an arrow), then switches (chips that light up when on).
        let mut buttons: Vec<(AgentHit, String, bool)> = [
            (
                Picker::Mode,
                name_of(agent.modes(), agent.thread.mode.as_ref()),
            ),
            (
                Picker::Model,
                name_of(&agent.thread.models, agent.thread.model.as_ref()),
            ),
        ]
        .into_iter()
        .filter_map(|(kind, name)| Some((AgentHit::Open(kind), name?, false)))
        .collect();
        for (i, option) in agent.thread.extra_options() {
            buttons.push(match option.boolean {
                true => (
                    AgentHit::Toggle(i),
                    option.name.clone(),
                    option.current == "true",
                ),
                false => {
                    let name = name_of(&option.choices, Some(&option.current));
                    (
                        AgentHit::Open(Picker::Config(i)),
                        name.unwrap_or_default(),
                        false,
                    )
                }
            });
        }
        // The send button and the icon buttons (follow, new, usage, more) stay on the right.
        let icons_n = 2.0 + f32::from(agent.thread.usage.is_some());
        let end = row.right() - 6.0 - 24.0 - 4.0 - icons_n * (BUTTON + 2.0) - 4.0;
        let count = buttons.len();
        for (n, (hit, name, on)) in buttons.into_iter().enumerate() {
            let arrow = matches!(hit, AgentHit::Open(_));
            let pad = if arrow { 28.0 } else { 16.0 };
            // Leave room for the "more" button while items are left over.
            let more = if n + 1 < count { BUTTON + 2.0 } else { 0.0 };
            let room = (end - more - x).max(0.0);
            if room < 48.0 || !overflow.is_empty() {
                overflow.push((hit, name, on));
                continue;
            }
            let name = ellipsize(frame, &name, small, (room - pad).min(140.0));
            let w = frame.measure(Font::ui(small), &name) + pad;
            let button = Rect::new(x, row.y + 5.0, w, 22.0);
            let hovered = app.pointer.hover == Hover::Agent(hit);
            let open = matches!(hit, AgentHit::Open(kind) if app.agent.picker == Some(kind));
            draw_button(frame, p, button, row, hovered, open || on);
            let ink = if on { p.text } else { p.text_muted };
            ui_text_small(frame, app, button.x + 8.0, button, &name, ink, button);
            if arrow {
                icons::chevron(
                    frame,
                    (button.right() - 11.0, cy),
                    6.0,
                    icons::Direction::Down,
                    p.text_dim,
                    button,
                );
            }
            hits.push((button, hit));
            if let AgentHit::Open(kind) = hit {
                anchors.push((kind, button));
            }
            x = button.right() + 4.0;
        }
    }

    let busy = agent.is_some_and(|a| a.busy()) || app.agent.permission.is_some();
    let send = Rect::new(row.right() - 6.0 - 24.0, row.y + 4.0, 24.0, 24.0);
    let ready = agent.is_none_or(|a| a.state == State::Ready);
    let can_send = ready && !app.agent.input.text().trim().is_empty();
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
            AgentHit::Usage => {
                let (used, size) = agent.and_then(|a| a.thread.usage).unwrap_or((0, 1));
                let fraction = (used as f32 / size.max(1) as f32).clamp(0.0, 1.0);
                let ink = if fraction >= 0.9 {
                    p.error
                } else {
                    p.text_muted
                };
                icons::progress_ring(frame, center(rect), fraction, ink, p.border, row);
            }
            AgentHit::Open(_) => icons::more(frame, center(rect), color, row),
            _ => icons::plus(frame, center(rect), 9.0, color, row),
        }
        hits.push((rect, hit));
        rect
    };
    button(AgentHit::Follow, frame);
    if agent.is_some() {
        button(AgentHit::New, frame);
    }
    if agent.is_some_and(|a| a.thread.usage.is_some()) {
        button(AgentHit::Usage, frame);
    }
    if !overflow.is_empty() {
        let rect = button(AgentHit::Open(Picker::More), frame);
        anchors.push((Picker::More, rect));
        // A setting opened from "more" drops down from the same button.
        for (hit, _, _) in &overflow {
            if let AgentHit::Open(kind) = hit {
                anchors.push((*kind, rect));
            }
        }
    }
    // How full the context is, left of the buttons, when there is room.
    (anchors, overflow)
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
