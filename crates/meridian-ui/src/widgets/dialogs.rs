//! The modal dialog frame and its header.

use super::icon_button;
use super::icons::{ICON_LABEL, Icon, icon};
use crate::theme;
use egui::{Frame, Margin, RichText, Stroke, Ui};

/// Quiet tag for states and kinds. Not a full pill: it shares the keycap radius.
/// A centered modal dialog on the raised surface.
pub(crate) fn dialog(id: &str) -> egui::Modal {
    egui::Modal::new(egui::Id::unique(id)).frame(
        Frame::new()
            .fill(theme::raised())
            .stroke(Stroke::new(1.0, theme::border_strong()))
            .corner_radius(theme::RADIUS_XL)
            .inner_margin(Margin::same(24))
            .shadow(egui::epaint::Shadow {
                offset: [0, 16],
                blur: 48,
                spread: 0,
                color: theme::shadow(120),
            }),
    )
}

/// Icon, title and close button across the top of a [`dialog`]. Returns
/// whether the close button was clicked.
pub(crate) fn dialog_header(
    ui: &mut Ui,
    icon: Icon,
    title: &str,
    close_label: &str,
    can_close: bool,
) -> bool {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        self::icon(ui, icon, ICON_LABEL, theme::text_muted());
        ui.label(
            RichText::new(title)
                .font(theme::medium(17.0))
                .color(theme::text_strong()),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_enabled_ui(can_close, |ui| {
                icon_button(ui, Icon::Cross, 28.0, close_label)
            })
            .inner
            .clicked()
        })
        .inner
    })
    .inner
}
