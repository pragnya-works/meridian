use crate::theme;
use crate::widgets::{self, Icon};
use egui::{Align, Frame, Label, Layout, Margin, RichText, Sense, Stroke, Ui, vec2};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};
use meridian_core::ids::TurnItemId;
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use std::fmt::Write;
use std::sync::Arc;

#[derive(Default)]
struct CodeBlocks;

struct Block {
    language: Option<String>,
    text: String,
}

struct Document {
    markdown: String,
    marker: String,
    blocks: Vec<Block>,
}

type DocumentCache = egui::cache::FrameCache<Option<Arc<Document>>, CodeBlocks>;

impl egui::cache::ComputerMut<&str, Option<Arc<Document>>> for CodeBlocks {
    fn compute(&mut self, source: &str) -> Option<Arc<Document>> {
        // Keep the rest of the document intact for lists, references and tables.
        // CommonMark has no code widget hook, but it exposes block HTML.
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
        let mut current = None;
        let mut cursor = 0;
        for (event, span) in Parser::new_ext(source, options).into_offset_iter() {
            match event {
                Event::Start(Tag::CodeBlock(kind)) => {
                    let indented = matches!(kind, CodeBlockKind::Indented);
                    let language = match kind {
                        CodeBlockKind::Fenced(info) => {
                            info.split_whitespace().next().map(str::to_owned)
                        }
                        CodeBlockKind::Indented => None,
                    };
                    current = Some((
                        span,
                        indented,
                        Block {
                            language,
                            text: String::new(),
                        },
                    ));
                }
                Event::Text(text) if let Some((_, _, block)) = &mut current => {
                    block.text.push_str(&text);
                }
                Event::End(TagEnd::CodeBlock)
                    if let Some((span, indented, block)) = current.take() =>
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
                    markdown.push_str(&source[cursor..start]);
                    write!(markdown, "{marker}{}-->", blocks.len()).unwrap();
                    if source[..span.end].ends_with('\n') {
                        markdown.push('\n');
                    }
                    cursor = span.end;
                    blocks.push(block);
                }
                _ => {}
            }
        }
        if blocks.is_empty() {
            return None;
        }
        markdown.push_str(&source[cursor..]);
        Some(Arc::new(Document {
            markdown,
            marker,
            blocks,
        }))
    }
}

pub(crate) fn show(ui: &mut Ui, cache: &mut CommonMarkCache, item_id: &TurnItemId, source: &str) {
    // CommonMark numbers tables from zero in each document.
    ui.push_id(("markdown", item_id), |ui| {
        ui.spacing_mut().interact_size.y = ui.text_style_height(&egui::TextStyle::Body);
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
                    ui.push_id(("code-block", index), |ui| {
                        code_panel(ui, block);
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
const PARAGRAPH_BREAK: f32 = 28.0;

fn code_panel(ui: &mut Ui, block: &Block) {
    let text = block.text.strip_suffix('\n').unwrap_or(&block.text);
    let language = block.language.as_deref().unwrap_or("");
    // Markdown lays blocks out in a wrapping row; the panel stacks its parts.
    let width = ui.available_width();
    ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::top_down(Align::Min), |ui| {
        Frame::new()
            .fill(theme::CODE)
            .stroke(Stroke::new(1.0, theme::BORDER))
            .corner_radius(theme::RADIUS_LG)
            .show(ui, |ui| {
                ui.set_width(width - 2.0);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                code_header(ui, language, text);
                let rule = ui.available_rect_before_wrap();
                ui.painter().hline(
                    rule.x_range(),
                    rule.top() + 0.5,
                    Stroke::new(1.0, theme::BORDER),
                );
                Frame::new()
                    .inner_margin(Margin::symmetric(14, 12))
                    .show(ui, |ui| {
                        use egui_extras::syntax_highlighting::{CodeTheme, highlight};
                        let mut job = highlight(
                            ui.ctx(),
                            ui.style(),
                            &CodeTheme::from_style(ui.style()),
                            text,
                            language,
                        );
                        job.wrap.max_width = ui.available_width();
                        ui.add(Label::new(job).wrap().selectable(true));
                    });
            });
        // Matches the paragraph break commonmark inserts before the block.
        ui.add_space(PARAGRAPH_BREAK);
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
                widgets::icon(ui, Icon::Code, widgets::ICON_INLINE, theme::TEXT_FAINT);
                widgets::truncated(
                    ui,
                    RichText::new(language_label(language))
                        .font(theme::medium(12.0))
                        .color(theme::TEXT_MUTED),
                );
            });
        },
    );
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
            .map(|block| block.text.as_str())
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
}
