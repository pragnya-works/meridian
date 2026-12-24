use crate::client::ClientCommand;
use crate::theme;
use egui::{Color32, CornerRadius, Rect, Role, Sense, Stroke, StrokeKind, Ui, WidgetInfo, vec2};
use meridian_core::domain::RuntimeRequest;
use meridian_server::transport::{UserInputResolveInput, UserInputResponse};

fn prompt_job(source: &str, font: egui::FontId, color: Color32) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    let mut plain = egui::TextFormat::simple(font.clone(), color);
    plain.line_height = Some(21.0);
    let mut code = egui::TextFormat::simple(
        theme::mono((font.size * 0.86).round()),
        theme::text_strong(),
    );
    code.line_height = Some(21.0);
    let mut rest = source;
    while let Some(open) = rest.find('`') {
        if open > 0 {
            job.append(&rest[..open], 0.0, plain.clone());
        }
        let after = &rest[open + 1..];
        if let Some(close) = after.find('`') {
            job.append(&after[..close], 0.0, code.clone());
            rest = &after[close + 1..];
        } else {
            job.append(&rest[open..], 0.0, plain.clone());
            rest = "";
            break;
        }
    }
    if !rest.is_empty() {
        job.append(rest, 0.0, plain);
    }
    job
}

pub(super) fn prompt_text(ui: &mut Ui, source: &str, font: egui::FontId, color: Color32) {
    let mut job = prompt_job(source, font.clone(), color);
    job.wrap.max_width = ui.available_width();
    let galley = ui.painter().layout_job(job);
    let (rect, response) = ui.allocate_exact_size(galley.size(), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, ui.is_enabled(), source));
    paint_inline_code_backgrounds(ui, &galley, rect.min, font.size);
    ui.painter().galley(rect.min, galley, color);
}

fn paint_inline_code_backgrounds(
    ui: &Ui,
    galley: &egui::Galley,
    origin: egui::Pos2,
    plain_size: f32,
) {
    let code_height = plain_size * 1.2;
    for row in &galley.rows {
        let mut fragment: Option<Rect> = None;
        for glyph in &row.glyphs {
            if glyph.font_height <= code_height {
                let local = glyph.logical_rect().translate(row.pos.to_vec2());
                fragment = Some(fragment.map_or(local, |rect| rect.union(local)));
            } else if let Some(local) = fragment.take() {
                paint_code_fragment(ui, local, origin);
            }
        }
        if let Some(local) = fragment {
            paint_code_fragment(ui, local, origin);
        }
    }
}

fn paint_code_fragment(ui: &Ui, local: Rect, origin: egui::Pos2) {
    let rect = local.translate(origin.to_vec2()).expand2(vec2(4.0, 2.0));
    ui.painter().rect(
        rect,
        CornerRadius::same(5),
        theme::code().gamma_multiply(0.48),
        Stroke::new(1.0, theme::border()),
        StrokeKind::Inside,
    );
}

pub(super) fn command(
    request: &RuntimeRequest,
    response: UserInputResponse,
    secret: bool,
) -> ClientCommand {
    ClientCommand::ResolveUserInput {
        input: UserInputResolveInput {
            thread_id: request.thread_id.clone(),
            request_id: request.id.clone(),
            response,
        },
        secret,
    }
}
