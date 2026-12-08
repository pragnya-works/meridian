use crate::theme;
use crate::widgets::{self, Icon};
use egui::{Align, Frame, Label, Layout, Margin, RichText, Sense, Stroke, Ui, vec2};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use std::fmt::Write;
use std::sync::Arc;

#[derive(Default)]
struct CodeBlocks;

enum Block {
    Code {
        language: Option<String>,
        text: String,
    },
    Table(Table),
}

#[derive(Default)]
struct Table {
    alignments: Vec<Alignment>,
    header: Vec<Cell>,
    rows: Vec<Vec<Cell>>,
}

type Cell = Vec<Span>;

#[derive(Clone, Default)]
struct Span {
    text: String,
    code: bool,
    strong: bool,
    emphasis: bool,
    strike: bool,
    link: Option<String>,
}

/// A table while its events stream in: the row and cell being filled, and
/// the inline style the next text takes.
#[derive(Default)]
struct TableBuilder {
    table: Table,
    row: Vec<Cell>,
    cell: Cell,
    style: Span,
}

impl TableBuilder {
    fn push(&mut self, text: &str, code: bool) {
        self.cell.push(Span {
            text: text.to_owned(),
            code,
            ..self.style.clone()
        });
    }
}

struct Document {
    markdown: String,
    marker: String,
    blocks: Vec<Block>,
    /// Whether each block is directly followed by another block.
    adjacent: Vec<bool>,
    /// Whether each block is the final content in the document.
    terminal: Vec<bool>,
}

type DocumentCache = egui::cache::FrameCache<Option<Arc<Document>>, CodeBlocks>;

impl egui::cache::ComputerMut<&str, Option<Arc<Document>>> for CodeBlocks {
    fn compute(&mut self, source: &str) -> Option<Arc<Document>> {
        // Keep the rest of the document intact for lists and references.
        // CommonMark has no widget hook for code or tables, but it exposes
        // block HTML, so each one becomes a marker comment.
        let mut marker = "<!--meridian-code:".to_owned();
        while source.contains(&marker) {
            marker.push(':');
        }
        let options = Options::ENABLE_TABLES
            | Options::ENABLE_TASKLISTS
            | Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_FOOTNOTES
            | Options::ENABLE_DEFINITION_LIST;
        let mut markdown = String::new();
        let mut blocks = Vec::new();
        let mut code = None;
        let mut table: Option<TableBuilder> = None;
        let mut cursor = 0;
        let mut adjacent = Vec::new();
        let mut replace = |start: usize, end: usize, block: Block, blocks: &mut Vec<Block>| {
            let between = &source[cursor..start];
            if let Some(previous) = adjacent.last_mut() {
                *previous = between.trim().is_empty();
            }
            adjacent.push(false);
            markdown.push_str(between);
            write!(markdown, "{marker}{}-->", blocks.len()).unwrap();
            if source[..end].ends_with('\n') {
                markdown.push('\n');
            }
            cursor = end;
            blocks.push(block);
        };
        for (event, span) in Parser::new_ext(source, options).into_offset_iter() {
            if let Some(builder) = &mut table {
                match event {
                    Event::End(TagEnd::Table) => {
                        let builder = table.take().expect("a table is open");
                        replace(
                            span.start,
                            span.end,
                            Block::Table(builder.table),
                            &mut blocks,
                        );
                    }
                    Event::End(TagEnd::TableHead) => {
                        builder.table.header = std::mem::take(&mut builder.row);
                    }
                    Event::End(TagEnd::TableRow) => {
                        let row = std::mem::take(&mut builder.row);
                        builder.table.rows.push(row);
                    }
                    Event::End(TagEnd::TableCell) => {
                        let cell = std::mem::take(&mut builder.cell);
                        builder.row.push(cell);
                    }
                    Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => {
                        builder.push(&text, false);
                    }
                    Event::Code(text) => builder.push(&text, true),
                    Event::SoftBreak | Event::HardBreak => builder.push(" ", false),
                    Event::Start(Tag::Strong) => builder.style.strong = true,
                    Event::End(TagEnd::Strong) => builder.style.strong = false,
                    Event::Start(Tag::Emphasis) => builder.style.emphasis = true,
                    Event::End(TagEnd::Emphasis) => builder.style.emphasis = false,
                    Event::Start(Tag::Strikethrough) => builder.style.strike = true,
                    Event::End(TagEnd::Strikethrough) => builder.style.strike = false,
                    Event::Start(Tag::Link { dest_url, .. }) => {
                        builder.style.link = Some(dest_url.to_string());
                    }
                    Event::End(TagEnd::Link) => builder.style.link = None,
                    _ => {}
                }
                continue;
            }
            match event {
                Event::Start(Tag::Table(alignments)) => {
                    table = Some(TableBuilder {
                        table: Table {
                            alignments,
                            ..Table::default()
                        },
                        ..TableBuilder::default()
                    });
                }
                Event::Start(Tag::CodeBlock(kind)) => {
                    let indented = matches!(kind, CodeBlockKind::Indented);
                    let language = match kind {
                        CodeBlockKind::Fenced(info) => {
                            info.split_whitespace().next().map(str::to_owned)
                        }
                        CodeBlockKind::Indented => None,
                    };
                    code = Some((span, indented, language, String::new()));
                }
                Event::Text(text) if let Some((_, _, _, block)) = &mut code => {
                    block.push_str(&text);
                }
                Event::End(TagEnd::CodeBlock)
                    if let Some((span, indented, language, text)) = code.take() =>
                {
                    let mut start = span.start;
                    if indented {
                        // Indented code offsets begin at the first content byte.
                        // Remove its indentation so the marker parses as HTML.
                        let line = source[..start].rfind('\n').map_or(0, |line| line + 1);
                        if source[line..start].trim().is_empty() {
                            start = line;
                        }
                    }
                    replace(start, span.end, Block::Code { language, text }, &mut blocks);
                }
                _ => {}
            }
        }
        if blocks.is_empty() {
            return None;
        }
        markdown.push_str(&source[cursor..]);
        let mut terminal = vec![false; blocks.len()];
        if let Some(last) = terminal.last_mut() {
            *last = !has_visible_markdown(&source[cursor..], options);
        }
        Some(Arc::new(Document {
            markdown,
            marker,
            blocks,
            adjacent,
            terminal,
        }))
    }
}

fn has_visible_markdown(source: &str, options: Options) -> bool {
    Parser::new_ext(source, options).any(|event| match event {
        Event::Text(text) | Event::Code(text) | Event::Html(text) | Event::InlineHtml(text) => {
            !text.trim().is_empty()
        }
        Event::Rule | Event::FootnoteReference(_) | Event::TaskListMarker(_) => true,
        Event::Start(_) => true,
        _ => false,
    })
}

pub(crate) fn show(
    ui: &mut Ui,
    cache: &mut CommonMarkCache,
    id: impl std::hash::Hash + std::fmt::Debug,
    source: &str,
) {
    // Blocks are numbered from zero in each document.
    ui.push_id(("markdown", id), |ui| {
        ui.spacing_mut().interact_size.y = ui.text_style_height(&egui::TextStyle::Body);
        // Inline code reads as a raised chip.
        ui.style_mut().visuals.code_bg_color = theme::surface_hover();
        let document = ui.memory_mut(|m| m.caches.cache::<DocumentCache>().get(source).clone());
        let viewer = CommonMarkViewer::new();
        if let Some(document) = document {
            let rewritten = Arc::clone(&document);
            let render_html = move |ui: &mut Ui, html: &str| {
                let index = html
                    .trim_end()
                    .strip_prefix(&document.marker)
                    .and_then(|marker| marker.strip_suffix("-->"))
                    .and_then(|index| index.parse::<usize>().ok());
                if let Some((index, block)) = index.and_then(|i| Some((i, document.blocks.get(i)?)))
                {
                    let adjacent = document.adjacent[index];
                    let terminal = document.terminal[index];
                    ui.push_id(("code-block", index), |ui| match block {
                        Block::Code { language, text } => {
                            code_panel(
                                ui,
                                language.as_deref().unwrap_or(""),
                                text,
                                adjacent,
                                terminal,
                            );
                        }
                        Block::Table(table) => table_panel(ui, table, adjacent, terminal),
                    });
                } else {
                    ui.label(html);
                }
            };
            viewer
                .render_html_fn(Some(&render_html))
                .show(ui, cache, &rewritten.markdown);
        } else {
            viewer.show(ui, cache, source);
        }
    });
}

const CODE_HEADER: f32 = 36.0;

fn code_panel(ui: &mut Ui, language: &str, text: &str, adjacent: bool, terminal: bool) {
    let text = text.strip_suffix('\n').unwrap_or(text);
    // Markdown lays blocks out in a wrapping row; the panel stacks its parts.
    let width = ui.available_width();
    ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::top_down(Align::Min), |ui| {
        Frame::new()
            .fill(theme::code())
            .stroke(Stroke::new(1.0, theme::border()))
            .corner_radius(theme::RADIUS_LG)
            .show(ui, |ui| {
                ui.set_width(width - 2.0);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                code_header(ui, language, text);
                let rule = ui.available_rect_before_wrap();
                ui.painter().hline(
                    rule.x_range(),
                    rule.top() + 0.5,
                    Stroke::new(1.0, theme::border()),
                );
                Frame::new()
                    .inner_margin(Margin::symmetric(14, 12))
                    .show(ui, |ui| {
                        let mut job = widgets::code_job(
                            ui,
                            text,
                            Some(language),
                            egui::TextStyle::Monospace.resolve(ui.style()),
                            theme::text(),
                        );
                        job.wrap.max_width = ui.available_width();
                        ui.add(Label::new(job).wrap().selectable(true));
                    });
            });
        block_break(ui, adjacent, terminal);
    });
}

fn code_header(ui: &mut Ui, language: &str, text: &str) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), CODE_HEADER), Sense::hover());
    let inset = (CODE_HEADER - 24.0) / 2.0;
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(egui::Rect::from_min_max(
                rect.min + vec2(12.0, 0.0),
                rect.max - vec2(inset, 0.0),
            ))
            .layout(Layout::right_to_left(Align::Center)),
        |ui| {
            let id = ui.make_persistent_id("copy");
            widgets::copy_label_button(ui, id, text, "Copy code", "Code copied");
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                widgets::icon(ui, Icon::Code, widgets::ICON_INLINE, theme::text_faint());
                widgets::truncated(
                    ui,
                    RichText::new(language_label(language))
                        .font(theme::medium(12.0))
                        .color(theme::text_muted()),
                );
            });
        },
    );
}

/// Space after a code block or table, matching the gap commonmark leaves
/// between a paragraph and the block that follows it. Commonmark already
/// adds most of a line before a following block, and only a few points
/// before a following paragraph.
fn block_break(ui: &mut Ui, adjacent: bool, terminal: bool) {
    if terminal {
        return;
    }
    ui.add_space(if adjacent { 12.0 } else { 30.0 });
}

const CELL_X: f32 = 12.0;
const CELL_Y: f32 = 8.0;

/// Tables keep their columns unwrapped and scroll sideways when wide, with
/// a quiet header row and hairlines between rows.
fn table_panel(ui: &mut Ui, table: &Table, adjacent: bool, terminal: bool) {
    let width = ui.available_width();
    let columns = table
        .header
        .len()
        .max(table.rows.iter().map(Vec::len).max().unwrap_or(0));
    let body = theme::body(13.5);
    let head = theme::medium(12.5);
    let mut widths = vec![0.0_f32; columns];
    for (cells, font) in
        std::iter::once((&table.header, &head)).chain(table.rows.iter().map(|row| (row, &body)))
    {
        for (index, cell) in cells.iter().enumerate() {
            widths[index] = widths[index].max(cell_width(ui, cell, font));
        }
    }
    let widths = widths
        .into_iter()
        .map(|width| width + CELL_X * 2.0)
        .collect::<Vec<_>>();
    let total = widths.iter().sum::<f32>();
    ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::top_down(Align::Min), |ui| {
        Frame::new()
            .stroke(Stroke::new(1.0, theme::border()))
            .corner_radius(theme::RADIUS_LG)
            .show(ui, |ui| {
                ui.set_max_width(width - 2.0);
                egui::ScrollArea::horizontal()
                    .id_salt("table")
                    .auto_shrink([true, true])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        let row_width = total.max(ui.available_width());
                        table_row(
                            ui,
                            &table.header,
                            &widths,
                            &table.alignments,
                            &head,
                            theme::text_muted(),
                            row_width,
                            true,
                        );
                        for (index, row) in table.rows.iter().enumerate() {
                            let top = ui.cursor().top();
                            table_row(
                                ui,
                                row,
                                &widths,
                                &table.alignments,
                                &body,
                                theme::text(),
                                row_width,
                                false,
                            );
                            if index > 0 || !table.header.is_empty() {
                                ui.painter().hline(
                                    ui.min_rect().left()..=ui.min_rect().left() + row_width,
                                    top,
                                    Stroke::new(1.0, theme::border()),
                                );
                            }
                        }
                        if total > ui.available_width() + 1.0 {
                            // Room for the sideways scroll bar below the last row.
                            ui.add_space(10.0);
                        }
                    });
            });
        block_break(ui, adjacent, terminal);
    });
}

fn cell_width(ui: &Ui, cell: &Cell, font: &egui::FontId) -> f32 {
    cell.iter()
        .map(|span| {
            let font = if span.code {
                theme::mono(12.5)
            } else {
                font.clone()
            };
            let padding = if span.code { 8.0 } else { 0.0 };
            ui.painter()
                .layout_no_wrap(span.text.clone(), font, theme::text())
                .size()
                .x
                + padding
        })
        .sum()
}

#[expect(clippy::too_many_arguments, reason = "one row of a hand-laid table")]
fn table_row(
    ui: &mut Ui,
    cells: &[Cell],
    widths: &[f32],
    alignments: &[Alignment],
    font: &egui::FontId,
    color: egui::Color32,
    row_width: f32,
    header: bool,
) {
    if cells.is_empty() {
        return;
    }
    let height = ui.text_style_height(&egui::TextStyle::Body) + CELL_Y * 2.0;
    let (rect, _) = ui.allocate_exact_size(vec2(row_width, height), Sense::hover());
    if header {
        ui.painter().rect_filled(rect, 0.0, theme::surface());
    }
    let mut x = rect.left();
    for (index, cell) in cells.iter().enumerate() {
        let column = widths.get(index).copied().unwrap_or(0.0);
        let content = cell_width(ui, cell, font);
        let offset = match alignments.get(index) {
            Some(Alignment::Right) => column - CELL_X - content,
            Some(Alignment::Center) => (column - content) / 2.0,
            _ => CELL_X,
        };
        let cell_rect = egui::Rect::from_min_size(
            egui::pos2(x + offset, rect.top()),
            vec2(content + 1.0, height),
        );
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(cell_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                for span in cell {
                    inline_span(ui, span, font, color);
                }
            },
        );
        x += column;
    }
}

fn inline_span(ui: &mut Ui, span: &Span, font: &egui::FontId, color: egui::Color32) {
    let mut text = RichText::new(&span.text).color(color);
    text = if span.code {
        text.font(theme::mono(12.5))
            .background_color(theme::surface_hover())
    } else {
        text.font(font.clone())
    };
    if span.strong {
        text = text.color(theme::text_strong());
    }
    if span.emphasis {
        text = text.italics();
    }
    if span.strike {
        text = text.strikethrough();
    }
    match &span.link {
        Some(url) => {
            ui.hyperlink_to(text.color(theme::accent_strong()), url);
        }
        None => {
            ui.add(Label::new(text).extend());
        }
    }
}

fn language_label(language: &str) -> &str {
    match language {
        "" | "text" | "txt" | "plaintext" => "Text",
        "sh" | "bash" | "zsh" | "shell" => "Shell",
        "rs" | "rust" => "Rust",
        "js" | "javascript" => "JavaScript",
        "ts" | "typescript" => "TypeScript",
        "py" | "python" => "Python",
        "json" => "JSON",
        "yaml" | "yml" => "YAML",
        "toml" => "TOML",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::cache::ComputerMut as _;

    #[test]
    fn code_markers_preserve_markdown_around_open_and_nested_blocks() {
        let source = concat!(
            "[See the guide][guide]\n\n",
            "    printf '  indented  '\n\n",
            "- Run the command:\n\n  ~~~sh\n  cargo fmt --all\n  ~~~\n\n",
            "> ```text\n> keep this\n> ```\n\n",
            "[guide]: https://example.org\n\n",
            "<!--meridian-code:0-->\n\n",
            "```\nunclosed"
        );
        let document = CodeBlocks.compute(source).unwrap();
        let parsed = Parser::new(&document.markdown).collect::<Vec<_>>();
        let markers = parsed.iter().filter(
            |event| matches!(event, Event::Html(text) if text.starts_with(&document.marker)),
        );
        assert_eq!(markers.count(), 4, "{}", document.markdown);
        assert!(parsed.iter().any(|event| matches!(event,
            Event::Start(Tag::Link { dest_url, .. }) if dest_url.as_ref() == "https://example.org"
        )));
        let text = document
            .blocks
            .iter()
            .filter_map(|block| match block {
                Block::Code { text, .. } => Some(text.as_str()),
                Block::Table(_) => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            text,
            [
                "printf '  indented  '\n",
                "cargo fmt --all\n",
                "keep this\n",
                "unclosed"
            ]
        );
    }

    #[test]
    fn only_a_block_at_the_end_of_the_document_is_terminal() {
        let terminal = CodeBlocks
            .compute("Run:\n\n```sh\ncargo test\n```")
            .unwrap();
        assert_eq!(terminal.terminal, [true]);

        let followed = CodeBlocks
            .compute("Run:\n\n```sh\ncargo test\n```\n\nThen check the result.")
            .unwrap();
        assert_eq!(followed.terminal, [false]);

        let adjacent = CodeBlocks
            .compute("```sh\none\n```\n\n```sh\ntwo\n```")
            .unwrap();
        assert_eq!(adjacent.terminal, [false, true]);

        let reference_only = CodeBlocks
            .compute("```sh\none\n```\n\n[guide]: https://example.org")
            .unwrap();
        assert_eq!(reference_only.terminal, [true]);
    }

    #[test]
    fn tables_become_blocks_with_inline_styles_per_cell() {
        let source = "Intro\n\n| Crate | Role |\n|:--|--:|\n| `core` | **pure** [docs](https://example.org) |\n\nAfter";
        let document = CodeBlocks.compute(source).unwrap();
        assert!(
            document
                .markdown
                .starts_with("Intro\n\n<!--meridian-code:0-->")
        );
        assert!(document.markdown.ends_with("\nAfter"));
        let [Block::Table(table)] = document.blocks.as_slice() else {
            panic!("expected one table block");
        };
        assert_eq!(table.alignments, [Alignment::Left, Alignment::Right]);
        let text = |cell: &Cell| {
            cell.iter()
                .map(|span| span.text.as_str())
                .collect::<String>()
        };
        assert_eq!(
            table.header.iter().map(text).collect::<Vec<_>>(),
            ["Crate", "Role"]
        );
        let row = &table.rows[0];
        assert!(row[0][0].code);
        assert!(row[1][0].strong && row[1][0].text == "pure");
        assert_eq!(
            row[1].last().unwrap().link.as_deref(),
            Some("https://example.org")
        );
    }
}
