use super::{RING_ROOM, UPDATE_WIDTH};
use crate::theme;
use crate::update::{self, Updates};
use crate::widgets::{self, ButtonKind};
use egui::{
    Align, Color32, CornerRadius, Frame, Label, Margin, Rect, RichText, Sense, Stroke, Ui, Vec2,
    vec2,
};

pub(super) fn updates_page(ui: &mut Ui, updates: &mut Updates) -> f32 {
    let version = updates.version_label();
    let status = updates.status();
    let width = ui.available_width().min(UPDATE_WIDTH);
    let frame = Frame::new()
        .fill(theme::surface())
        .stroke(Stroke::new(1.0, theme::border_strong()))
        .corner_radius(CornerRadius::same(theme::RADIUS_LG))
        .inner_margin(Margin::same(24));
    let card = frame
        .show(ui, |ui| {
            ui.set_width(width - frame.total_margin().sum().x);
            ui.vertical_centered(|ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                widgets::logomark(ui, 40.0);
                ui.add_space(14.0);
                let (title, detail) = update_copy(&status, version.is_some());
                centered_update_line(ui, title, theme::semibold(17.0), theme::text_strong());
                ui.add_space(6.0);
                centered_update_line(ui, &detail, theme::body(13.0), theme::text_muted());
                if let Some(version) = &version {
                    ui.add_space(8.0);
                    centered_update_line(
                        ui,
                        &format!("Version {version}"),
                        theme::body(12.0),
                        theme::text_faint(),
                    );
                    ui.add_space(20.0);
                    update_action(ui, updates, &status);
                }
            });
        })
        .response
        .rect;
    let inset = f32::from(theme::RADIUS_LG) + 1.0;
    ui.painter().hline(
        card.x_range().shrink(inset),
        card.top() + 1.5,
        Stroke::new(1.0, Color32::from_white_alpha(8)),
    );
    card.height()
}

fn update_copy(status: &update::Status, released: bool) -> (&'static str, String) {
    if !released {
        return (
            "Development build",
            "Updates ship with released builds of Meridian.".into(),
        );
    }
    match status {
        update::Status::Unknown => (
            "Checking for updates",
            "Meridian is looking for the latest release.".into(),
        ),
        update::Status::Current => (
            "You're up to date",
            "This is the latest release of Meridian.".into(),
        ),
        update::Status::Downloading { received, total } => (
            "Downloading update",
            format!(
                "{} of {} downloaded.",
                update::format_bytes(*received),
                update::format_bytes(*total)
            ),
        ),
        update::Status::Ready { version } => (
            "Ready to install",
            format!("Meridian {version} is downloaded, verified and ready."),
        ),
        update::Status::Manual { version } => (
            "Update available",
            format!("Meridian {version} is available."),
        ),
        update::Status::Restarting => (
            "Restarting",
            "Meridian will reopen to finish the update.".into(),
        ),
        update::Status::Failed { stage, message } => (
            "Update failed",
            format!("Something went wrong {stage}: {message}"),
        ),
    }
}

fn centered_update_line(ui: &mut Ui, text: &str, font: egui::FontId, color: Color32) {
    ui.add(
        Label::new(RichText::new(text).font(font).color(color))
            .halign(Align::Center)
            .wrap(),
    );
}

fn update_action(ui: &mut Ui, updates: &mut Updates, status: &update::Status) {
    match status {
        update::Status::Ready { .. } => {
            if widgets::button(ui, ButtonKind::Primary, None, "Restart to update").clicked()
                && !updates.installing()
            {
                updates.restart_to_update();
            }
        }
        update::Status::Manual { .. } => {
            let total = widgets::button_width(ui, None, "Download")
                + 8.0
                + widgets::button_width(ui, None, "Check for updates");
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.add_space((ui.available_width() - total).max(0.0) / 2.0);
                if widgets::button(ui, ButtonKind::Primary, None, "Download").clicked() {
                    ui.ctx()
                        .open_url(egui::OpenUrl::new_tab("https://getmeridian-app.com"));
                }
                if widgets::button(ui, ButtonKind::Secondary, None, "Check for updates").clicked() {
                    updates.check_now();
                }
            });
        }
        update::Status::Failed { .. } => {
            if widgets::button(ui, ButtonKind::Secondary, None, "Try again").clicked() {
                updates.check_now();
            }
        }
        update::Status::Current | update::Status::Unknown => {
            if widgets::button(ui, ButtonKind::Secondary, None, "Check for updates").clicked() {
                updates.check_now();
            }
        }
        update::Status::Downloading { received, total } => {
            update_progress(ui, *received, *total);
        }
        update::Status::Restarting => {
            widgets::spinner(ui, 20.0, theme::accent());
        }
    }
}

fn update_progress(ui: &mut Ui, received: u64, total: u64) {
    let width = ui.available_width().min(220.0);
    let (rect, _) = ui.allocate_exact_size(vec2(width, 6.0), Sense::hover());
    let radius = CornerRadius::same(3);
    ui.painter()
        .rect_filled(rect, radius, theme::surface_hover());
    let fraction = if total == 0 {
        0.0
    } else {
        (received as f32 / total as f32).clamp(0.0, 1.0)
    };
    if fraction > 0.0 {
        let filled = Rect::from_min_size(
            rect.min,
            vec2((rect.width() * fraction).max(6.0), rect.height()),
        );
        ui.painter().rect_filled(filled, radius, theme::accent());
    }
}

pub(super) fn scrolled(ui: &mut Ui, height: f32, contents: impl FnOnce(&mut Ui)) -> f32 {
    egui::ScrollArea::vertical()
        .max_height(height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            Frame::new()
                .inner_margin(Margin::same(RING_ROOM as i8))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    contents(ui);
                });
        })
        .content_size
        .y
}
