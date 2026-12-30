mod run;
#[cfg(test)]
mod tests;

use super::{Block, TableBuilder, code_panel, table_panel};
use crate::widgets::{self, Icon};
use crate::{selection, theme};
use egui::text::{LayoutJob, TextFormat};
use egui::{Rect, Sense, Stroke, TextStyle, Ui, pos2, vec2};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use run::text;
pub(super) use run::{Look, Run};

const MEASURE_EM: f32 = 44.0;
const LEADING: f32 = 1.55;
const HEADING_LEADING: f32 = 1.3;
const MAX_DEPTH: usize = 16;
const CHIP_PAD: f32 = 4.0;
const GUTTER: f32 = 20.0;

#[derive(Clone, Default)]
pub(super) struct Span {
    pub text: String,
    pub code: bool,
    pub strong: bool,
    pub emphasis: bool,
    pub strike: bool,
    pub link: Option<String>,
}

#[derive(Default)]
pub(super) struct Inline {
    pub spans: Vec<Span>,
    style: Span,
}

impl Inline {
    fn push(&mut self, text: &str, code: bool) {
        self.spans.push(Span {
            text: text.to_owned(),
            code,
            ..self.style.clone()
        });
    }

    pub fn event(&mut self, event: &Event<'_>, hard_break: &str) -> bool {
        match event {
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => {
                self.push(text, false);
            }
            Event::Code(text) => self.push(text, true),
            Event::SoftBreak => self.push(" ", false),
            Event::HardBreak => self.push(hard_break, false),
            Event::Start(Tag::Strong) => self.style.strong = true,
            Event::End(TagEnd::Strong) => self.style.strong = false,
            Event::Start(Tag::Emphasis) => self.style.emphasis = true,
            Event::End(TagEnd::Emphasis) => self.style.emphasis = false,
            Event::Start(Tag::Strikethrough) => self.style.strike = true,
            Event::End(TagEnd::Strikethrough) => self.style.strike = false,
            Event::Start(Tag::Link { dest_url, .. }) => {
                self.style.link = Some(dest_url.to_string());
            }
            Event::End(TagEnd::Link) => self.style.link = None,
            _ => return false,
        }
        true
    }
}

pub(super) struct Item {
    task: Option<bool>,
    nodes: Vec<Node>,
}

pub(super) enum Node {
    Text(Vec<Span>),
    Heading(u8, Vec<Span>),
    List(Option<u64>, Vec<Item>),
    Quote(Vec<Node>),
    Rule,
    Block(Block),
}

pub(super) fn parse(source: &str, options: Options) -> Option<Vec<Node>> {
    let mut events = Events {
        parser: Parser::new_ext(source, options).into_offset_iter(),
        source,
        span: "",
    };
    nodes(&mut events, 0).map(|(nodes, _)| nodes)
}

struct Events<'a> {
    parser: pulldown_cmark::OffsetIter<'a>,
    source: &'a str,
    span: &'a str,
}

impl<'a> Iterator for Events<'a> {
    type Item = Event<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let (event, span) = self.parser.next()?;
        self.span = &self.source[span];
        Some(event)
    }
}

fn nodes(events: &mut Events<'_>, depth: usize) -> Option<(Vec<Node>, Option<bool>)> {
    if depth > MAX_DEPTH {
        return None;
    }
    let mut out = Vec::new();
    let mut task = None;
    let mut loose = Inline::default();
    let flush = |loose: &mut Inline, out: &mut Vec<Node>| {
        if !loose.spans.is_empty() {
            out.push(Node::Text(std::mem::take(&mut loose.spans)));
        }
    };
    while let Some(event) = events.next() {
        if loose.event(&event, "\n") {
            continue;
        }
        if let Event::TaskListMarker(done) = event {
            task = Some(done);
            continue;
        }
        flush(&mut loose, &mut out);
        match event {
            Event::Start(Tag::Paragraph | Tag::HtmlBlock) => {
                let (spans, marker) = inline(events)?;
                task = task.or(marker);
                out.push(Node::Text(spans));
            }
            Event::End(_) => return Some((out, task)),
            event => out.push(node(events, event, depth)?),
        }
    }
    flush(&mut loose, &mut out);
    Some((out, task))
}

fn node(events: &mut Events<'_>, start: Event<'_>, depth: usize) -> Option<Node> {
    Some(match start {
        Event::Start(Tag::Heading { level, .. }) => Node::Heading(level as u8, inline(events)?.0),
        Event::Start(Tag::List(start)) => Node::List(start, items(events, depth)?),
        Event::Start(Tag::BlockQuote(_)) => quoted(events, depth)?,
        Event::Start(Tag::CodeBlock(kind)) => Node::Block(code(events, &kind)),
        Event::Start(Tag::Table(alignments)) => Node::Block(table(events, alignments)?),
        Event::Rule => Node::Rule,
        _ => return None,
    })
}

fn items(events: &mut Events<'_>, depth: usize) -> Option<Vec<Item>> {
    let mut items = Vec::new();
    while let Some(Event::Start(Tag::Item)) = events.next() {
        let (nodes, task) = nodes(events, depth + 1)?;
        items.push(Item { task, nodes });
    }
    Some(items)
}

fn quoted(events: &mut Events<'_>, depth: usize) -> Option<Node> {
    let (nodes, _) = nodes(events, depth + 1)?;
    let alert = matches!(nodes.first(), Some(Node::Text(spans))
        if spans.first().is_some_and(|span| span.text.starts_with('[')));
    (!alert).then_some(Node::Quote(nodes))
}

fn code(events: &mut Events<'_>, kind: &CodeBlockKind<'_>) -> Block {
    let mut code = super::Code::new(kind, events.span);
    while let Some(Event::Text(line)) = events.next() {
        code.text.push_str(&line);
    }
    Block::Code(code)
}

fn table(events: &mut Events<'_>, alignments: Vec<Alignment>) -> Option<Block> {
    let mut table = TableBuilder::new(alignments);
    for event in events {
        match event {
            Event::End(TagEnd::Table) => break,
            Event::Start(Tag::Image { .. }) => return None,
            event => table.event(&event),
        }
    }
    Some(Block::Table(table.table))
}

fn inline(events: &mut Events<'_>) -> Option<(Vec<Span>, Option<bool>)> {
    let mut content = Inline::default();
    let mut task = None;
    for event in events {
        if content.event(&event, "\n") {
            continue;
        }
        match event {
            Event::TaskListMarker(done) => task = Some(done),
            Event::End(_) => break,
            _ => return None,
        }
    }
    if let Some(last) = content.spans.last_mut() {
        last.text.truncate(last.text.trim_end_matches('\n').len());
    }
    Some((content.spans, task))
}

#[derive(Clone, Copy)]
struct Type {
    body: f32,
    heading: f32,
    code: f32,
}

impl Type {
    fn new(ui: &Ui) -> Self {
        let size = |style: TextStyle| style.resolve(ui.style()).size;
        let body = size(TextStyle::Body);
        Self {
            body,
            heading: size(TextStyle::Heading).max(body),
            code: size(TextStyle::Monospace).min(body * 0.9),
        }
    }

    fn line(self) -> f32 {
        (self.body * LEADING).round()
    }

    fn heading(self, level: u8) -> f32 {
        let step = match level {
            1 => 1.0,
            2 => 0.6,
            3 => 0.25,
            _ => 0.0,
        };
        self.body + (self.heading - self.body) * step
    }

    fn gap(self, previous: &Node, next: &Node, in_item: bool) -> f32 {
        match (previous, next) {
            (Node::Heading(..), _) => 8.0,
            (_, Node::Heading(1 | 2, _)) => 28.0,
            (_, Node::Heading(..)) => 22.0,
            (Node::Rule, _) | (_, Node::Rule) => 20.0,
            (Node::Text(_), Node::List(..)) if in_item => 6.0,
            (Node::Text(_), Node::List(..)) => 8.0,
            (Node::Block(_), _) | (_, Node::Block(_)) => 14.0,
            _ => 12.0,
        }
    }
}

pub(super) fn show(ui: &mut Ui, nodes: &[Node]) {
    let kind = Type::new(ui);
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.spacing_mut().interact_size.y = 0.0;
        show_nodes(ui, nodes, kind, false);
    });
}

fn show_nodes(ui: &mut Ui, nodes: &[Node], kind: Type, in_item: bool) {
    for (index, node) in nodes.iter().enumerate() {
        if let Some(previous) = index.checked_sub(1).map(|index| &nodes[index]) {
            ui.add_space(kind.gap(previous, node, in_item));
        }
        ui.push_id(index, |ui| match node {
            Node::Text(spans) => text(ui, spans, kind.body, LEADING, false, kind.code),
            Node::Heading(level, spans) => {
                let size = kind.heading(*level);
                text(ui, spans, size, HEADING_LEADING, true, size * 0.9);
            }
            Node::List(start, items) => list(ui, *start, items, kind),
            Node::Quote(nodes) => quote(ui, nodes, kind),
            Node::Rule => {
                let (rect, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
                ui.painter().hline(
                    rect.x_range(),
                    rect.center().y,
                    Stroke::new(1.0, theme::border()),
                );
            }
            Node::Block(Block::Code(code)) => code_panel(ui, code, false, true),
            Node::Block(Block::Table(table)) => table_panel(ui, table, false, true),
        });
    }
}

fn quote(ui: &mut Ui, nodes: &[Node], kind: Type) {
    let inner = ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(16.0);
        ui.vertical(|ui| {
            ui.visuals_mut().widgets.noninteractive.fg_stroke.color = theme::text_muted();
            show_nodes(ui, nodes, kind, false);
        });
    });
    let rect = inner.response.rect;
    ui.painter().rect_filled(
        Rect::from_min_max(rect.min, pos2(rect.left() + 2.0, rect.bottom())),
        1.0,
        theme::border_strong(),
    );
}

fn list(ui: &mut Ui, start: Option<u64>, items: &[Item], kind: Type) {
    let format = TextFormat {
        line_height: Some(kind.line()),
        ..TextFormat::simple(theme::body(kind.body), theme::text_muted())
    };
    let marker = |ui: &Ui, text: String| {
        let mut job = LayoutJob::default();
        job.append(&text, 0.0, format.clone());
        ui.painter().layout_job(job)
    };
    let last = start.map(|start| start.saturating_add(items.len().saturating_sub(1) as u64));
    let gutter = last.map_or(GUTTER, |last| {
        (marker(ui, format!("{last}.")).size().x + 8.0).max(GUTTER)
    });
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            ui.add_space(6.0);
        }
        let number = start.map(|start| format!("{}.", start.saturating_add(index as u64)));
        ui.push_id(index, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let (rect, _) = ui.allocate_exact_size(vec2(gutter, kind.line()), Sense::hover());
                let center = rect.center().y;
                if let Some(done) = item.task {
                    task(ui, rect, done);
                } else if let Some(number) = number {
                    let galley = marker(ui, number);
                    let x = rect.right() - 8.0 - galley.size().x;
                    let rect = Rect::from_min_size(pos2(x, rect.top()), galley.size());
                    selection::paint(ui, ui.make_persistent_id("marker"), rect, &galley);
                } else {
                    ui.painter().circle_filled(
                        pos2(rect.left() + 6.0, center),
                        2.0,
                        theme::text_muted(),
                    );
                }
                ui.vertical(|ui| {
                    ui.set_width(ui.available_width());
                    show_nodes(ui, &item.nodes, kind, true);
                });
            });
        });
    }
}

fn task(ui: &Ui, rect: Rect, done: bool) {
    let square = Rect::from_center_size(
        pos2(rect.left() + 7.0, rect.center().y),
        egui::Vec2::splat(13.0),
    );
    if done {
        ui.painter().rect_filled(square, 4.0, theme::text_muted());
        widgets::paint_icon(ui, square.shrink(2.0), Icon::Check, theme::bg());
    } else {
        ui.painter().rect_stroke(
            square,
            4.0,
            Stroke::new(1.25, theme::border_strong()),
            egui::StrokeKind::Inside,
        );
    }
}
