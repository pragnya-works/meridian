use super::{CHIP_PAD, MEASURE_EM, Span};
use crate::{selection, theme};
use egui::text::{ByteIndex, LayoutJob, LayoutSection, TextFormat};
use egui::{Color32, FontId, Galley, Id, Rect, Sense, Stroke, Ui, pos2};
use std::ops::Range;
use std::sync::Arc;

pub(crate) struct Look {
    pub font: FontId,
    pub strong: FontId,
    pub code: f32,
    pub line: f32,
    pub width: f32,
    pub color: Color32,
    pub strong_color: Color32,
}

pub(crate) struct Run {
    pub galley: Arc<Galley>,
    ranges: Vec<Range<usize>>,
    pub(super) code: f32,
}

pub(super) fn text(ui: &mut Ui, spans: &[Span], size: f32, leading: f32, heading: bool, code: f32) {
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
    pub(crate) fn new(ui: &Ui, spans: &[Span], look: &Look) -> Self {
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

    pub(crate) fn paint(&self, ui: &mut Ui, spans: &[Span], rect: Rect, id: Id) {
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

fn lines(galley: &Galley, range: &Range<usize>) -> Vec<(Rect, f32)> {
    let mut first = 0;
    let mut out = Vec::new();
    for row in &galley.rows {
        let glyphs = &row.row.glyphs;
        let from = range.start.max(first) - first;
        let to = range.end.min(first + glyphs.len()).saturating_sub(first);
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
