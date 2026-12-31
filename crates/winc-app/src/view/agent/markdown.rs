//! Agent messages are Markdown: bold, italics, inline code, lists, headings, code blocks and
//! links. Links to files show their text only and open the file; a list of `[1] …` choices at
//! the end of the agent's last message becomes buttons that send the choice.

use cpui_render::FontWeight;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

use super::*;

/// A run of text in one style.
#[derive(Clone, Default)]
struct Span {
    text: String,
    bold: bool,
    italic: bool,
    code: bool,
    link: Option<String>,
}

/// A block of a message.
enum Block {
    /// A paragraph, heading or list item: its runs, nesting depth and list marker.
    Text {
        spans: Vec<Span>,
        depth: usize,
        marker: Option<String>,
        heading: bool,
    },
    /// A fenced or indented code block.
    Code(String),
    /// A horizontal rule.
    Rule,
}

/// Breaks Markdown `text` into blocks.
fn parse(text: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut current: Option<Block> = None;
    let mut style = Span::default();
    let mut lists: Vec<Option<u64>> = Vec::new();
    let mut marker: Option<String> = None;
    let mut quote = 0;
    let mut code: Option<String> = None;
    let close = |current: &mut Option<Block>, blocks: &mut Vec<Block>| {
        if let Some(block) = current.take() {
            blocks.push(block);
        }
    };
    for event in Parser::new_ext(text, Options::ENABLE_STRIKETHROUGH) {
        let inline = matches!(event, Event::Code(_));
        match event {
            Event::Start(Tag::Paragraph | Tag::Heading { .. }) => {
                close(&mut current, &mut blocks);
                let heading = matches!(event, Event::Start(Tag::Heading { .. }));
                current = Some(Block::Text {
                    spans: Vec::new(),
                    depth: lists.len().saturating_sub(1) + quote,
                    marker: marker.take(),
                    heading,
                });
            }
            Event::End(TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::Item) => {
                close(&mut current, &mut blocks);
            }
            Event::Start(Tag::List(start)) => {
                close(&mut current, &mut blocks);
                lists.push(start);
            }
            Event::End(TagEnd::List(_)) => {
                lists.pop();
            }
            Event::Start(Tag::Item) => {
                close(&mut current, &mut blocks);
                marker = Some(match lists.last_mut() {
                    Some(Some(n)) => {
                        *n += 1;
                        format!("{}.", *n - 1)
                    }
                    _ => "\u{2022}".to_owned(),
                });
            }
            Event::Start(Tag::BlockQuote(_)) => quote += 1,
            Event::End(TagEnd::BlockQuote(_)) => quote = quote.saturating_sub(1),
            Event::Start(Tag::CodeBlock(_)) => {
                close(&mut current, &mut blocks);
                code = Some(String::new());
            }
            Event::End(TagEnd::CodeBlock) => {
                if let Some(text) = code.take() {
                    blocks.push(Block::Code(text.trim_end_matches('\n').to_owned()));
                }
            }
            Event::Start(Tag::Strong) => style.bold = true,
            Event::End(TagEnd::Strong) => style.bold = false,
            Event::Start(Tag::Emphasis) => style.italic = true,
            Event::End(TagEnd::Emphasis) => style.italic = false,
            Event::Start(Tag::Link { dest_url, .. }) => style.link = Some(dest_url.into_string()),
            Event::End(TagEnd::Link) => style.link = None,
            Event::Rule => {
                close(&mut current, &mut blocks);
                blocks.push(Block::Rule);
            }
            Event::Text(text) | Event::Code(text) => {
                if let Some(code) = &mut code {
                    code.push_str(&text);
                    continue;
                }
                let block = current.get_or_insert_with(|| Block::Text {
                    spans: Vec::new(),
                    depth: lists.len().saturating_sub(1) + quote,
                    marker: marker.take(),
                    heading: false,
                });
                if let Block::Text { spans, .. } = block {
                    spans.push(Span {
                        text: text.into_string(),
                        code: inline,
                        ..style.clone()
                    });
                }
            }
            Event::SoftBreak | Event::HardBreak => {
                if let Some(Block::Text { spans, .. }) = &mut current {
                    let text = if matches!(event, Event::HardBreak) {
                        "\n"
                    } else {
                        " "
                    };
                    spans.push(Span {
                        text: text.to_owned(),
                        ..style.clone()
                    });
                }
            }
            _ => {}
        }
    }
    close(&mut current, &mut blocks);
    blocks
}

/// The choice number of a list item that starts with `[n]`, and the text after it.
fn choice(spans: &[Span]) -> Option<String> {
    let text: String = spans.iter().map(|s| s.text.as_str()).collect();
    let rest = text.trim_start().strip_prefix('[')?;
    let (number, rest) = rest.split_once(']')?;
    number.parse::<u32>().ok()?;
    Some(rest.trim().to_owned())
}

/// Where a laid-out message sends its clicks.
pub(super) struct Targets<'a> {
    /// Link addresses and choice texts; hits index into it.
    pub(super) list: &'a mut Vec<String>,
    /// Clickable spots, when drawing.
    pub(super) hits: Option<&'a mut Vec<(Rect, AgentHit)>>,
}

/// Lays out (and with `targets.hits`, draws) Markdown `text` in `area` from `top`; `choices`
/// turns `[n]` list items into buttons. Returns the height.
pub(super) fn layout(
    app: &App,
    frame: &mut Frame<'_>,
    area: Rect,
    top: f32,
    text: &str,
    choices: bool,
    targets: &mut Targets<'_>,
) -> f32 {
    let p = &*app.palette;
    let clip = app.agent.feed;
    let mut y = top;
    for (i, block) in parse(text).iter().enumerate() {
        if i > 0 {
            y += 6.0;
        }
        match block {
            Block::Rule => {
                if targets.hits.is_some() {
                    frame.rect_clipped(
                        Rect::new(area.x, y + 6.0, area.w, 1.0),
                        0.0,
                        p.border,
                        clip,
                    );
                }
                y += 13.0;
            }
            Block::Code(code) => {
                let small = app.fonts.ui_small;
                let lines: Vec<&str> = code.lines().collect();
                let h = lines.len() as f32 * 17.0 + 12.0;
                if targets.hits.is_some() {
                    let well = Rect::new(area.x, y, area.w, h);
                    frame.rect_clipped(well, 6.0, p.selected_inactive.alpha(0.6), clip);
                    for (n, line) in lines.iter().enumerate() {
                        let row = Rect::new(
                            well.x + 10.0,
                            y + 6.0 + n as f32 * 17.0,
                            well.w - 20.0,
                            17.0,
                        );
                        let baseline = ui_baseline(app, row, small);
                        frame.text(
                            Font::mono(small),
                            (row.x, baseline),
                            line,
                            p.text,
                            clip.intersect(well),
                        );
                    }
                }
                y += h;
            }
            Block::Text {
                spans,
                depth,
                marker,
                heading,
            } => {
                let indent = *depth as f32 * 16.0;
                if choices
                    && marker.is_some()
                    && let Some(answer) = choice(spans)
                {
                    y += choice_button(
                        app,
                        frame,
                        Rect::new(area.x + indent, y, area.w - indent, 0.0),
                        spans,
                        answer,
                        targets,
                    );
                    continue;
                }
                let mut x0 = area.x + indent;
                if let Some(marker) = marker {
                    if targets.hits.is_some() {
                        let row = Rect::new(x0, y, 20.0, LINE);
                        ui_text(frame, app, x0, row, marker, p.text_muted, clip);
                    }
                    x0 += frame.measure(Font::ui(app.fonts.ui), marker) + 6.0;
                }
                let line = Rect::new(x0, y, area.right() - x0, 0.0);
                y += flow(app, frame, line, spans, *heading, p.text, targets);
            }
        }
    }
    y - top
}

/// A `[n]` choice: a button holding the item's text; clicking sends `answer`.
fn choice_button(
    app: &App,
    frame: &mut Frame<'_>,
    area: Rect,
    spans: &[Span],
    answer: String,
    targets: &mut Targets<'_>,
) -> f32 {
    let p = &*app.palette;
    let index = targets.list.len();
    targets.list.push(answer);
    let hit = AgentHit::Answer(index);
    let inner = Rect::new(area.x + 10.0, area.y + 6.0, area.w - 20.0, 0.0);
    // Measure first, then draw the button under the text.
    let mut measure = Targets {
        list: &mut Vec::new(),
        hits: None,
    };
    let h = flow(app, frame, inner, spans, false, p.text, &mut measure) + 12.0;
    if let Some(hits) = targets.hits.as_deref_mut() {
        let button = Rect::new(area.x, area.y, area.w, h);
        let hovered = app.pointer.hover == Hover::Agent(hit);
        let fill = if hovered {
            p.hover
        } else {
            p.selected_inactive.alpha(0.6)
        };
        frame.rect_clipped(button, 6.0, fill, app.agent.feed);
        if hovered {
            frame.rect_clipped(
                Rect::new(button.x, button.y, 2.0, button.h),
                1.0,
                p.accent,
                app.agent.feed,
            );
        }
        hits.push((button, hit));
    }
    flow(app, frame, inner, spans, false, p.text, targets);
    h + 4.0
}

/// Lays out (and draws) `spans` as wrapped lines from the top left of `area`. Returns the
/// height.
fn flow(
    app: &App,
    frame: &mut Frame<'_>,
    area: Rect,
    spans: &[Span],
    heading: bool,
    color: Color,
    targets: &mut Targets<'_>,
) -> f32 {
    let p = &*app.palette;
    let clip = app.agent.feed;
    let size = app.fonts.ui;
    let (mut x, mut y) = (area.x, area.y);
    for span in spans {
        let mut font = if span.code {
            Font::mono(app.fonts.ui_small)
        } else {
            Font::ui(size)
        };
        if span.bold || heading {
            font = font.weight(FontWeight::SEMIBOLD);
        }
        if span.italic {
            font = font.italic();
        }
        // A link's address goes in the list once; every word of it points there.
        let link = span.link.as_ref().map(|url| {
            targets.list.push(url.clone());
            targets.list.len() - 1
        });
        for (n, piece) in span.text.split('\n').enumerate() {
            if n > 0 {
                (x, y) = (area.x, y + LINE);
            }
            for word in piece.split_inclusive(' ') {
                let w = frame.measure(font, word);
                let bare = frame.measure(font, word.trim_end());
                if x + bare > area.right() && x > area.x {
                    (x, y) = (area.x, y + LINE);
                    if word.trim().is_empty() {
                        continue;
                    }
                }
                if let Some(hits) = targets.hits.as_deref_mut() {
                    let row = Rect::new(x, y, w, LINE);
                    let ink = if link.is_some() {
                        p.accent
                    } else if span.code {
                        p.text
                    } else {
                        color
                    };
                    if span.code {
                        let chip = Rect::new(x - 2.0, y + 2.0, bare + 4.0, LINE - 4.0);
                        frame.rect_clipped(chip, 4.0, p.selected_inactive, clip);
                    }
                    let baseline = ui_baseline(app, row, size);
                    frame.text(font, (x, baseline), word, ink, clip);
                    if let Some(index) = link {
                        let hit = AgentHit::Link(index);
                        if app.pointer.hover == Hover::Agent(hit) {
                            let line = Rect::new(x, baseline + 2.0, bare, 1.0);
                            frame.rect_clipped(line, 0.0, p.accent, clip);
                        }
                        hits.push((Rect::new(x, y, bare, LINE), hit));
                    }
                }
                x += w;
            }
        }
    }
    y + LINE - area.y
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_lists_links_and_choices() {
        let blocks = parse(
            "Pick **one**:\n\n- [1] (Recommended) Edit [main.go](file:///p/main.go)\n- [2] Other\n\n```\ncode\n```",
        );
        assert_eq!(blocks.len(), 4);
        let Block::Text { spans, marker, .. } = &blocks[1] else {
            panic!()
        };
        assert_eq!(marker.as_deref(), Some("\u{2022}"));
        assert_eq!(choice(spans).as_deref(), Some("(Recommended) Edit main.go"));
        assert!(
            spans
                .iter()
                .any(|s| s.link.as_deref() == Some("file:///p/main.go"))
        );
        assert!(matches!(&blocks[3], Block::Code(c) if c == "code"));
    }
}
