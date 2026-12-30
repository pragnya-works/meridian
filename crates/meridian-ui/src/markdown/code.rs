use super::{Code, block_break, language_label, mermaid};
use crate::{
    selection, theme,
    widgets::{self, Icon},
};
use egui::{Align, Frame, Layout, Margin, RichText, Sense, Ui, vec2};
const CODE_HEADER: f32 = 36.0;

pub(super) fn code_panel(ui: &mut Ui, code: &Code, adjacent: bool, terminal: bool) {
    let language = code.language.as_deref().unwrap_or("");
    let text = code.text.strip_suffix('\n').unwrap_or(&code.text);
    let width = ui.available_width();
    ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::top_down(Align::Min), |ui| {
        Frame::new()
            .fill(ui.visuals().faint_bg_color)
            .corner_radius(theme::RADIUS_LG)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                let preview = code.diagram.then(|| mermaid::preview(ui, text)).flatten();
                let top = ui.cursor().min;
                ui.add_space(CODE_HEADER);
                let preview_available = preview.is_some();
                let id = ui.make_persistent_id("mermaid-source");
                let source = preview_available && ui.data(|d| d.get_temp(id)).unwrap_or(false);
                let minimum = if preview_available { 216.0 } else { 184.0 };
                ui.set_min_width(width.min(minimum));
                Frame::new()
                    .inner_margin(Margin {
                        left: 14,
                        right: 14,
                        top: 0,
                        bottom: 12,
                    })
                    .show(ui, |ui| {
                        if !source && preview.is_some_and(|diagram| diagram.show(ui, text)) {
                            return;
                        }
                        let mut job = widgets::code_job(
                            ui,
                            text,
                            Some(language),
                            egui::TextStyle::Monospace.resolve(ui.style()),
                            theme::text(),
                        );
                        job.wrap.max_width = ui.available_width();
                        for section in &mut job.sections {
                            section.format.line_height =
                                Some((section.format.font_id.size * 1.5).round());
                        }
                        selection::text(ui, ui.make_persistent_id("code"), job);
                    });
                let header =
                    egui::Rect::from_min_size(top, vec2(ui.min_rect().width(), CODE_HEADER));
                ui.scope_builder(egui::UiBuilder::new().max_rect(header), |ui| {
                    code_header(ui, language, text, preview_available, id);
                });
            });
        block_break(ui, adjacent, terminal);
    });
}

fn code_header(ui: &mut Ui, language: &str, text: &str, diagram: bool, toggle: egui::Id) -> bool {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), CODE_HEADER), Sense::hover());
    let inset = (CODE_HEADER - 24.0) / 2.0;
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(egui::Rect::from_min_max(
                rect.min + vec2(14.0, 0.0),
                rect.max - vec2(inset, 0.0),
            ))
            .layout(Layout::right_to_left(Align::Center)),
        |ui| {
            let id = ui.make_persistent_id("copy");
            widgets::copy_label_button(ui, id, text, "Copy code", "Code copied");
            let source = diagram && mermaid::source_toggle(ui, toggle);
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let icon = if diagram && !source {
                    Icon::Agents
                } else {
                    Icon::Code
                };
                widgets::icon(ui, icon, widgets::ICON_INLINE, theme::text_faint());
                widgets::truncated(
                    ui,
                    RichText::new(language_label(language))
                        .font(theme::medium(12.0))
                        .color(theme::text_muted()),
                );
            });
            source
        },
    )
    .inner
}
