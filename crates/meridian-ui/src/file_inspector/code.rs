//! Fixed-pitch code canvas shared by the file and diff views: a pinned line
//! number gutter, per-row tints, and horizontal scrolling for long lines.

use crate::theme;
use crate::timeline::DiffLineKind;
use egui::{
    Align2, AsIdSalt, Color32, Rect, ScrollArea, Sense, Ui, pos2,
    text::{LayoutJob, TextFormat},
    vec2,
};
use egui_extras::syntax_highlighting::{CodeTheme, highlight};
use std::{borrow::Cow, ops::Range, path::Path};

use super::changes::Revision;

const ROW: f32 = 20.0;
const INSET: f32 = 12.0;
const CODE_SIZE: f32 = 12.5;
const MAX_LINE_BYTES: usize = 16 * 1024;

/// Columns a line occupies on the canvas, counting tabs as four columns so
/// indented lines get the width they need. Wide Unicode counts as one here;
/// it only affects how far the horizontal scroll reaches.
pub(super) fn columns(text: &str) -> usize {
    text.chars().map(|ch| if ch == '\t' { 4 } else { 1 }).sum()
}

#[derive(Clone, Copy)]
enum Gutter {
    Source(usize),
    Patch(Option<usize>, Option<usize>, &'static str),
}

#[derive(Clone, Copy)]
enum Tint {
    Plain,
    Focus,
    Add,
    Remove,
    Hunk,
    Note,
}

impl Tint {
    fn colors(self) -> (Color32, Color32, Color32) {
        // Text, canvas fill, gutter fill.
        match self {
            Self::Plain => (theme::TEXT, theme::CODE, theme::SIDEBAR),
            Self::Focus => (theme::TEXT_STRONG, theme::ACCENT_WASH, theme::ACCENT_WASH),
            Self::Add => (theme::DIFF_ADD, theme::DIFF_ADD_BG, theme::DIFF_ADD_BG),
            Self::Remove => (theme::DIFF_DEL, theme::DIFF_DEL_BG, theme::DIFF_DEL_BG),
            Self::Hunk => (theme::ACCENT_STRONG, theme::SURFACE, theme::SURFACE),
            Self::Note => (theme::TEXT_MUTED, theme::CODE, theme::SIDEBAR),
        }
    }
}

struct Row<'a> {
    text: &'a str,
    gutter: Gutter,
    tint: Tint,
}

pub(super) fn source(
    ui: &mut Ui,
    path: &str,
    text: &str,
    lines: &[Range<usize>],
    columns: usize,
    target: Option<usize>,
    reveal: bool,
) {
    let language = Path::new(path).extension().and_then(|ext| ext.to_str());
    let digits = lines.len().to_string().len().max(3);
    let scroll = canvas_scroll((path, "source"));
    let scroll = if let Some(line) = target.filter(|_| reveal) {
        scroll.vertical_scroll_offset(line.min(lines.len()).saturating_sub(4) as f32 * ROW)
    } else {
        scroll
    };
    canvas(ui, scroll, lines.len(), columns, digits, language, |i| {
        let number = i + 1;
        Row {
            text: &text[lines[i].clone()],
            gutter: Gutter::Source(number),
            tint: if target == Some(number) {
                Tint::Focus
            } else {
                Tint::Plain
            },
        }
    });
}

pub(super) fn patch(ui: &mut Ui, path: &str, revision: &Revision) {
    let digits = revision.max_line.to_string().len().max(3);
    let gutter_columns = digits * 2 + 3;
    canvas(
        ui,
        canvas_scroll((path, &revision.source)),
        revision.rows.len(),
        revision.columns,
        gutter_columns,
        None,
        |i| {
            let row = &revision.rows[i];
            let (sign, tint) = match row.line.kind {
                DiffLineKind::Context => ("", Tint::Plain),
                DiffLineKind::Add => ("+", Tint::Add),
                DiffLineKind::Remove => ("−", Tint::Remove),
                DiffLineKind::Hunk => ("", Tint::Hunk),
                DiffLineKind::Note => ("", Tint::Note),
            };
            Row {
                text: &row.line.text,
                gutter: Gutter::Patch(row.old, row.new, sign),
                tint,
            }
        },
    );
}

fn canvas_scroll(id: impl AsIdSalt) -> ScrollArea {
    ScrollArea::both().id_salt(id).auto_shrink([false, false])
}

fn canvas<'a>(
    ui: &mut Ui,
    scroll: ScrollArea,
    total: usize,
    columns: usize,
    gutter_columns: usize,
    language: Option<&str>,
    row_at: impl Fn(usize) -> Row<'a>,
) {
    let viewport = ui.available_rect_before_wrap();
    let cell = ui.fonts_mut(|fonts| fonts.glyph_width(&theme::mono(CODE_SIZE), '0'));
    let number_cell = ui.fonts_mut(|fonts| fonts.glyph_width(&theme::mono(11.0), '0'));
    let gutter = (gutter_columns as f32 * number_cell + 2.0 * INSET).ceil();
    let width = viewport
        .width()
        .max(gutter + 2.0 * INSET + columns as f32 * cell);
    // Fix the gutter at the viewport's left edge by re-laying the digits at
    // the scrolled offset every frame; the code scrolls underneath.
    let height = total as f32 * ROW;
    scroll.show_viewport(ui, |ui, _viewport| {
        // The viewport argument is in content coordinates; everything here is
        // laid out in screen coordinates, so the visible region comes from the
        // clip rect egui already narrowed to the scroll area's visible part.
        let visible = ui.clip_rect();
        let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
        let offset = (visible.left() - rect.left()).max(0.0);
        let gutter_rect =
            Rect::from_min_size(pos2(rect.left() + offset, rect.top()), vec2(gutter, height));
        let painter = ui.painter().with_clip_rect(visible);
        painter.rect_filled(rect, 0.0, theme::CODE);
        let first = ((visible.top() - rect.top()) / ROW).floor().max(0.0) as usize;
        let last = (((visible.bottom() - rect.top()) / ROW).ceil().max(0.0) as usize).min(total);
        for i in first..last {
            let row = row_at(i);
            let top = rect.top() + i as f32 * ROW;
            let row_rect = Rect::from_min_size(pos2(rect.left(), top), vec2(width, ROW));
            // Rows are painted, so each visible one also gets a node in the
            // accessibility tree; tests and screen readers otherwise see an
            // empty canvas.
            if !row.text.trim().is_empty() {
                ui.allocate_rect(row_rect, Sense::hover()).widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::Role::Label,
                        true,
                        row.text.trim_start().to_owned(),
                    )
                });
            }
            let (text_color, fill, _) = row.tint.colors();
            if fill != theme::CODE {
                painter.rect_filled(row_rect, 0.0, fill);
            }
            let center_y = top + ROW / 2.0;
            let code_x = rect.left() + gutter + INSET;
            paint_code(
                ui,
                &painter,
                pos2(code_x, center_y),
                row.text,
                text_color,
                language,
            );
        }
        // The gutter cap paints above the scrolled rows so the numbers never
        // slide out from under long lines.
        painter.rect_filled(gutter_rect, 0.0, theme::SIDEBAR);
        for i in first..last {
            let row = row_at(i);
            let top = rect.top() + i as f32 * ROW;
            let (_, fill, _) = row.tint.colors();
            let gutter_tint = match row.tint {
                Tint::Plain | Tint::Note => theme::SIDEBAR,
                _ => fill,
            };
            if gutter_tint != theme::SIDEBAR {
                painter.rect_filled(
                    Rect::from_min_size(pos2(gutter_rect.left(), top), vec2(gutter, ROW)),
                    0.0,
                    gutter_tint,
                );
            }
            let number_rect = Rect::from_min_max(
                pos2(gutter_rect.left(), top),
                pos2(gutter_rect.right() - INSET, top + ROW),
            );
            paint_gutter(
                &painter,
                number_rect,
                top + ROW / 2.0,
                row.gutter,
                row.tint.colors().0,
            );
        }
        painter.vline(
            gutter_rect.right() - 0.5,
            rect.top()..=rect.bottom(),
            egui::Stroke::new(1.0, theme::BORDER),
        );
    });
}

fn paint_gutter(
    painter: &egui::Painter,
    rect: Rect,
    center_y: f32,
    gutter: Gutter,
    color: Color32,
) {
    let number = |number: Option<usize>| number.map_or(String::new(), |number| number.to_string());
    let (left, right, sign) = match gutter {
        Gutter::Source(number) => (String::new(), number.to_string(), ""),
        Gutter::Patch(old, new, sign) => (number(old), number(new), sign),
    };
    let font = theme::mono(11.0);
    let faint = Color32::from_white_alpha(70);
    match (left.is_empty(), right.is_empty()) {
        (true, true) => {}
        (true, false) => {
            painter.text(
                pos2(rect.right(), center_y),
                Align2::RIGHT_CENTER,
                right,
                font.clone(),
                faint,
            );
        }
        (false, true) | (false, false) => {
            // Patch rows carry both columns; lay them right-aligned as a pair.
            let text = if left.is_empty() {
                right
            } else if right.is_empty() {
                left
            } else {
                format!("{left} {right}")
            };
            painter.text(
                pos2(rect.right(), center_y),
                Align2::RIGHT_CENTER,
                text,
                font.clone(),
                faint,
            );
        }
    }
    if !sign.is_empty() {
        painter.text(
            pos2(rect.left() + 2.0, center_y),
            Align2::LEFT_CENTER,
            sign,
            font,
            color,
        );
    }
}

fn paint_code(
    ui: &Ui,
    painter: &egui::Painter,
    pos: egui::Pos2,
    text: &str,
    color: Color32,
    language: Option<&str>,
) {
    let text: Cow<'_, str> = if text.len() > MAX_LINE_BYTES {
        Cow::Owned(format!("{}…", &text[..MAX_LINE_BYTES]))
    } else {
        Cow::Borrowed(text)
    };
    let font = theme::mono(CODE_SIZE);
    let job = match language {
        Some(language) if !text.trim().is_empty() => {
            let mut job = highlight(
                ui.ctx(),
                ui.style(),
                &CodeTheme::from_style(ui.style()),
                &text,
                language,
            );
            // The canvas controls its own size and font pitch; highlighting
            // only contributes color.
            for section in &mut job.sections {
                section.format.font_id = font.clone();
            }
            job
        }
        _ => {
            let mut job = LayoutJob::default();
            job.append(
                &text,
                0.0,
                TextFormat {
                    font_id: font,
                    color,
                    ..Default::default()
                },
            );
            job
        }
    };
    let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
    painter.galley(pos2(pos.x, pos.y - galley.size().y / 2.0), galley, color);
}
