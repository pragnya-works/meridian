use super::draft::Draft;
use super::{ComposerInput, ComposerOutput};
use crate::model::AppModel;
use crate::preview::PreviewJobs;
use crate::widgets::{self, Icon};
use crate::{pickers, theme};
use egui::{Align, Color32, Frame, Key, Layout, Margin, Modifiers, Rect, RichText, Ui, pos2, vec2};

pub(super) const TRAY_INSET: i8 = 4;

pub(super) fn context_row(
    ui: &mut Ui,
    model: &AppModel,
    input: &ComposerInput<'_>,
    output: &mut ComposerOutput,
) {
    ui.add_space(f32::from(TRAY_INSET) - ui.spacing().item_spacing.y);
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.spacing_mut().item_spacing.x = 2.0;
        pickers::access(ui, input.settings, output);
        let plan_capable = model
            .provider(&input.settings.provider)
            .is_some_and(|provider| provider.capabilities.plan_mode);
        if plan_capable {
            pickers::plan_toggle(ui, input.settings, output);
        }
        pickers::worktree_toggle(ui, input.settings, input.worktree_prepared, output);
        const MIN_PATH: f32 = 96.0;
        let Some(cwd) = input
            .cwd
            .as_deref()
            .filter(|_| ui.available_width() > MIN_PATH)
        else {
            return;
        };
        ui.add_space(12.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(8.0);
            ui.spacing_mut().item_spacing.x = 5.0;
            let icon_room = widgets::ICON_INDICATOR + ui.spacing().item_spacing.x;
            if let Some(branch) = input.branch {
                ui.scope(|ui| {
                    ui.set_max_width(ui.available_width() * 0.4);
                    widgets::truncated(
                        ui,
                        RichText::new(branch)
                            .font(theme::mono(11.5))
                            .color(theme::text_faint()),
                    )
                    .on_hover_text(branch);
                });
                widgets::icon(
                    ui,
                    Icon::Branch,
                    widgets::ICON_INDICATOR,
                    theme::text_faint(),
                );
                ui.add_space(8.0);
            }
            if ui.available_width() < MIN_PATH {
                return;
            }
            ui.scope(|ui| {
                ui.set_max_width(ui.available_width() - icon_room);
                widgets::path_label(ui, cwd, theme::mono(11.5), theme::text_faint());
            });
            widgets::icon(
                ui,
                Icon::Folder,
                widgets::ICON_INDICATOR,
                theme::text_faint(),
            );
        });
    });
}

pub(super) fn show_draft_tray(
    ui: &mut Ui,
    draft: &mut Draft,
    jobs: &PreviewJobs,
    composer: egui::Id,
) -> Option<usize> {
    let overhang = widgets::REMOVE_BADGE_OVERHANG;
    let rows = overhang + (widgets::ATTACHMENT_TILE + widgets::ATTACHMENT_GAP) * 2.5;
    let mut preview = None;
    let mut remove = None;
    let scroll = egui::ScrollArea::vertical()
        .id_salt("draft-attachments")
        .max_height(rows)
        .min_scrolled_height(rows)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            Frame::new()
                .inner_margin(Margin {
                    top: overhang as i8,
                    right: overhang as i8,
                    ..Margin::ZERO
                })
                .show(ui, |ui| {
                    widgets::attachment_row(ui, |ui| {
                        for (index, file) in draft.files.iter().enumerate() {
                            let tile = jobs.draft_tile(ui, file);
                            if tile.clicked() {
                                preview = Some(index);
                            }
                            let keyed = tile.has_focus()
                                && ui.input_mut(|input| {
                                    input.consume_key(Modifiers::NONE, Key::Backspace)
                                        || input.consume_key(Modifiers::NONE, Key::Delete)
                                });
                            let label = format!("Remove {}", file.name());
                            if widgets::remove_badge(ui, &tile, &label).clicked() || keyed {
                                remove = Some((index, keyed));
                            }
                        }
                        if draft.preparing_image.is_some() {
                            widgets::preparing_tile(ui, "Preparing pasted image…");
                        }
                    });
                });
        });
    let offset = scroll.state.clamped_offset().y;
    let hidden_above = offset > 0.5;
    let hidden_below = offset + scroll.inner_rect.height() < scroll.content_size.y - 0.5;
    for (hidden, top) in [(hidden_above, true), (hidden_below, false)] {
        if hidden {
            edge_fade(ui, scroll.inner_rect, top, theme::surface());
        }
    }
    if let Some((index, keyed)) = remove {
        draft.files.remove(index);
        draft.error = None;
        if keyed {
            ui.memory_mut(|memory| memory.request_focus(composer));
        }
    }
    preview
}

pub(crate) fn edge_fade(ui: &Ui, rect: Rect, top: bool, surface: Color32) {
    const HEIGHT: f32 = 24.0;
    let (band, inner, outer) = if top {
        (
            Rect::from_min_size(rect.min, vec2(rect.width(), HEIGHT)),
            surface,
            Color32::TRANSPARENT,
        )
    } else {
        (
            Rect::from_min_max(pos2(rect.left(), rect.bottom() - HEIGHT), rect.max),
            Color32::TRANSPARENT,
            surface,
        )
    };
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(band.left_top(), inner);
    mesh.colored_vertex(band.right_top(), inner);
    mesh.colored_vertex(band.right_bottom(), outer);
    mesh.colored_vertex(band.left_bottom(), outer);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    ui.painter().add(mesh);
}

pub(crate) fn show_draft_error(ui: &mut Ui, error: Option<&str>) {
    let Some(error) = error else {
        return;
    };
    ui.with_layout(Layout::left_to_right(Align::Min), |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.add_space(1.0);
        widgets::icon(ui, Icon::Alert, widgets::ICON_INLINE, theme::danger());
        ui.add(
            egui::Label::new(
                RichText::new(error)
                    .font(theme::body(12.0))
                    .color(theme::danger()),
            )
            .wrap(),
        );
    });
}
