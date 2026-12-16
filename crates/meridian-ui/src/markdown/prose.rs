//! Meridian's own layout for paragraphs, headings, lists and quotes.
//!
//! CommonMark's viewer offers no line height, no bold face and only square
//! code backgrounds, so ordinary documents are laid out here instead.

use super::{Block, TableBuilder, code_panel, table_panel};
use crate::selection;
use crate::theme;
use crate::widgets::{self, Icon};
use egui::text::{ByteIndex, LayoutJob, LayoutSection, TextFormat};
use egui::{Color32, FontId, Galley, Id, Rect, Sense, Stroke, TextStyle, Ui, pos2, vec2};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use std::ops::Range;
use std::sync::Arc;

/// Lines hold about 85 characters, however wide the column is.
const MEASURE_EM: f32 = 44.0;
const LEADING: f32 = 1.55;
const HEADING_LEADING: f32 = 1.3;
/// Deeper nesting than anyone writes goes to the viewer instead of the stack.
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

/// Inline content while its events stream in, and the style the next text
/// takes.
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

    /// Takes an inline event, or reports that it is not one.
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

/// Reads a whole document, or `None` when it holds something only the
/// CommonMark viewer draws: images, footnotes, definitions or alerts.
pub(super) fn parse(source: &str, options: Options) -> Option<Vec<Node>> {
    nodes(&mut Parser::new_ext(source, options), 0).map(|(nodes, _)| nodes)
}

/// Collects nodes up to the end of the enclosing container, with the state
/// of the task marker that leads it, if any.
fn nodes(events: &mut Parser<'_>, depth: usize) -> Option<(Vec<Node>, Option<bool>)> {
    if depth > MAX_DEPTH {
        return None;
    }
    let mut out = Vec::new();
    let mut task = None;
    // Tight list items hold their text directly, without a paragraph.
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

/// Reads the block that `start` opens, or `None` for one this cannot draw.
fn node(events: &mut Parser<'_>, start: Event<'_>, depth: usize) -> Option<Node> {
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

fn items(events: &mut Parser<'_>, depth: usize) -> Option<Vec<Item>> {
    let mut items = Vec::new();
    while let Some(Event::Start(Tag::Item)) = events.next() {
        let (nodes, task) = nodes(events, depth + 1)?;
        items.push(Item { task, nodes });
    }
    Some(items)
}

fn quoted(events: &mut Parser<'_>, depth: usize) -> Option<Node> {
    let (nodes, _) = nodes(events, depth + 1)?;
    // An alert, such as `[!NOTE]`, opens its quote with a bracket.
    let alert = matches!(nodes.first(), Some(Node::Text(spans))
        if spans.first().is_some_and(|span| span.text.starts_with('[')));
    (!alert).then_some(Node::Quote(nodes))
}

fn code(events: &mut Parser<'_>, kind: &CodeBlockKind<'_>) -> Block {
    let language = match kind {
        CodeBlockKind::Fenced(info) => info.split_whitespace().next().map(str::to_owned),
        CodeBlockKind::Indented => None,
    };
    let mut text = String::new();
    while let Some(Event::Text(line)) = events.next() {
        text.push_str(&line);
    }
    Block::Code { language, text }
}

fn table(events: &mut Parser<'_>, alignments: Vec<Alignment>) -> Option<Block> {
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

/// Reads a paragraph or heading up to its end.
fn inline(events: &mut Parser<'_>) -> Option<(Vec<Span>, Option<bool>)> {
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
    // An HTML block ends with the newline of its last line.
    if let Some(last) = content.spans.last_mut() {
        last.text.truncate(last.text.trim_end_matches('\n').len());
    }
    Some((content.spans, task))
}

/// The type a document is set in, taken from the caller's text styles.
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
            // Mono runs wide, so it sits a step below the text around it.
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

    /// Space between two blocks. A heading belongs to what follows it.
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
            Node::Block(Block::Code { language, text }) => {
                code_panel(ui, language.as_deref().unwrap_or(""), text, false, true);
            }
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

/// How a run of spans is set.
pub(super) struct Look {
    pub font: FontId,
    pub strong: FontId,
    pub code: f32,
    pub line: f32,
    pub width: f32,
    pub color: Color32,
    pub strong_color: Color32,
}

/// One laid-out run of styled text, with its code chips and links.
pub(super) struct Run {
    pub galley: Arc<Galley>,
    /// The characters each span covers.
    ranges: Vec<Range<usize>>,
    code: f32,
}

fn text(ui: &mut Ui, spans: &[Span], size: f32, leading: f32, heading: bool, code: f32) {
    let strong = ui.visuals().strong_text_color();
    let semibold = theme::semibold(size);
    let look = Look {
        font: if heading {
            semibold.clone()
        } else {
            theme::body(size)
        },
        strong: semibold,
        code,
        line: (size * leading).round(),
        width: ui.available_width().min(size.max(13.0) * MEASURE_EM),
        color: if heading {
            strong
        } else {
            ui.visuals().text_color()
        },
        strong_color: strong,
    };
    let run = Run::new(ui, spans, &look);
    let (rect, _) = ui.allocate_exact_size(run.galley.size(), Sense::hover());
    run.paint(ui, spans, rect, ui.make_persistent_id("text"));
}

impl Run {
    pub(super) fn new(ui: &Ui, spans: &[Span], look: &Look) -> Self {
        let mut job = LayoutJob::default();
        job.wrap.max_width = look.width;
        let mut ranges = Vec::with_capacity(spans.len());
        let mut after_code = false;
        for span in spans {
            let start = job.text.len();
            let first = job.text.chars().count();
            job.text.push_str(&span.text);
            ranges.push(first..job.text.chars().count());
            let font = if span.code {
                theme::mono(look.code)
            } else if span.strong {
                look.strong.clone()
            } else {
                look.font.clone()
            };
            let color = if span.link.is_some() {
                theme::accent_strong()
            } else if span.strong {
                look.strong_color
            } else {
                look.color
            };
            // The chip's padding is real space, so it never touches its neighbors.
            let edges = u8::from(span.code) + u8::from(after_code);
            after_code = span.code;
            job.sections.push(LayoutSection {
                leading_space: f32::from(edges) * CHIP_PAD,
                byte_range: ByteIndex(start)..ByteIndex(job.text.len()),
                format: TextFormat {
                    font_id: font,
                    color,
                    line_height: Some(look.line),
                    italics: span.emphasis,
                    strikethrough: if span.strike {
                        Stroke::new(1.0, color)
                    } else {
                        Stroke::NONE
                    },
                    ..TextFormat::default()
                },
            });
        }
        Self {
            galley: ui.painter().layout_job(job),
            ranges,
            code: look.code,
        }
    }

    /// Paints the run as selectable text. `id` must be stable and unique.
    pub(super) fn paint(&self, ui: &mut Ui, spans: &[Span], rect: Rect, id: Id) {
        if ui.is_rect_visible(rect) {
            let code = self.code;
            for (_, range) in spans.iter().zip(&self.ranges).filter(|(span, _)| span.code) {
                for (line, baseline) in lines(&self.galley, range) {
                    let chip = Rect::from_min_max(
                        pos2(line.left() - CHIP_PAD, baseline - code * 1.08),
                        pos2(line.right() + CHIP_PAD, baseline + code * 0.42),
                    );
                    ui.painter().rect_filled(
                        chip.translate(rect.min.to_vec2()),
                        5.0,
                        theme::surface_hover(),
                    );
                }
            }
        }
        selection::paint(ui, id, rect, &self.galley);
        links(ui, spans, &self.ranges, &self.galley, rect, id);
    }
}

/// Makes each linked run clickable and focusable, underlined when active.
fn links(
    ui: &mut Ui,
    spans: &[Span],
    ranges: &[Range<usize>],
    galley: &Galley,
    rect: Rect,
    id: Id,
) {
    let mut index = 0;
    while let Some(span) = spans.get(index) {
        let first = index;
        index += 1;
        let Some(url) = &span.link else {
            continue;
        };
        while spans.get(index).is_some_and(|next| next.link == span.link) {
            index += 1;
        }
        let label = spans[first..index]
            .iter()
            .map(|span| span.text.as_str())
            .collect::<String>();
        let rows = lines(galley, &(ranges[first].start..ranges[index - 1].end));
        let response = rows
            .iter()
            .enumerate()
            .map(|(row, (line, _))| {
                ui.interact(
                    line.translate(rect.min.to_vec2()),
                    id.with(("link", first, row)),
                    // Tab stops once at a link, however many lines it wraps to.
                    if row == 0 {
                        Sense::click()
                    } else {
                        Sense::click() - Sense::FOCUSABLE
                    },
                )
            })
            .reduce(|all, row| all | row);
        let Some(response) = response else {
            continue;
        };
        response
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, ui.is_enabled(), &label));
        if response.hovered() || response.has_focus() {
            for (line, baseline) in &rows {
                let line = line.translate(rect.min.to_vec2());
                ui.painter().hline(
                    line.x_range(),
                    rect.top() + baseline + 2.5,
                    Stroke::new(1.0, theme::accent_strong()),
                );
            }
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let background = response.clicked_with_open_in_background();
        if background || response.clicked() {
            ui.ctx().open_url(egui::OpenUrl {
                url: url.clone(),
                new_tab: background,
            });
        }
    }
}

/// Where a run of characters sits on each row it wraps to, with the row's
/// baseline, relative to the galley.
fn lines(galley: &Galley, range: &Range<usize>) -> Vec<(Rect, f32)> {
    let mut first = 0;
    let mut out = Vec::new();
    for row in &galley.rows {
        let glyphs = &row.row.glyphs;
        let from = range.start.max(first) - first;
        let to = range.end.min(first + glyphs.len()).saturating_sub(first);
        // The space a line breaks at is not part of what the reader sees.
        let run = glyphs.get(from..to).unwrap_or_default();
        let end = run.iter().rfind(|glyph| !glyph.chr.is_whitespace());
        if let (Some(start), Some(end)) = (run.first(), end) {
            out.push((
                Rect::from_min_max(
                    pos2(row.pos.x + start.pos.x, row.pos.y),
                    pos2(
                        row.pos.x + end.pos.x + end.advance_width,
                        row.pos.y + row.row.size.y,
                    ),
                ),
                row.pos.y + start.pos.y,
            ));
        }
        first += glyphs.len() + usize::from(row.ends_with_newline);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(source: &str) -> Option<Vec<Node>> {
        parse(source, super::super::OPTIONS)
    }

    #[test]
    fn only_documents_it_can_draw_whole_are_taken() {
        assert!(parsed("# Title\n\n- one\n  > two\n\n| a |\n|-|\n| b |").is_some());
        for source in [
            "![Chart](chart.png)",
            "| a |\n|-|\n| ![x](y) |",
            "Claim[^1]\n\n[^1]: Source",
            "Term\n: Definition",
            "> [!WARNING]\n> Careful",
        ] {
            assert!(parsed(source).is_none(), "{source:?}");
        }
    }

    #[test]
    fn hostile_nesting_is_refused_before_it_recurses() {
        assert!(parsed(&"> ".repeat(MAX_DEPTH)).is_some());
        assert!(parsed(&format!("{}x", "> ".repeat(100_000))).is_none());
    }

    #[test]
    fn items_keep_their_task_code_and_nested_lists() {
        let nodes = parsed("3. [x] Run:\n\n   ```sh\n   ls\n   ```\n\n   - inner").unwrap();
        let [Node::List(Some(3), items)] = nodes.as_slice() else {
            panic!("expected one numbered list");
        };
        assert_eq!(items[0].task, Some(true));
        assert!(matches!(
            items[0].nodes.as_slice(),
            [Node::Text(_), Node::Block(Block::Code { text, .. }), Node::List(None, _)]
                if text == "ls\n"
        ));
    }
}
