//! The inspector's "Open with" control: a split button that opens the file
//! in its default app and a menu of every app that can open it, with Finder
//! pinned last to reveal it.

use super::view::{INSET, ROW};
use super::{AppScan, Selected, launch, scan_apps, settle_open};
use crate::local_open::{AppKind, LocalApp, LocalApps};
use crate::pickers;
use crate::theme;
use crate::widgets::{self, Icon};
use egui::{
    Align2, Color32, CornerRadius, Frame, Label, Margin, Rect, Response, RichText, Role,
    ScrollArea, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo, pos2, vec2,
};
use std::path::Path;

const OPEN_MAIN_WIDTH: f32 = 36.0;
const OPEN_WIDTH: f32 = 60.0;
const OPEN_HEIGHT: f32 = 32.0;

pub(super) fn open_button(ui: &mut Ui, file: &mut Selected, root: Option<&Path>) {
    settle_open(file);
    settle_app_scan(file);
    settle_apps_refresh(file);
    ensure_app_icons(ui, file);
    if let Some(root) = root {
        if matches!(file.apps, AppScan::Idle) {
            file.apps = AppScan::Loading(scan_apps(ui.ctx(), root.to_owned(), file.path.clone()));
        } else if matches!(file.apps, AppScan::Ready(_))
            && file.apps_revalidate
            && file.apps_refresh.is_none()
        {
            file.apps_revalidate = false;
            file.apps_refresh = Some(scan_apps(ui.ctx(), root.to_owned(), file.path.clone()));
        }
    }

    let Some(root) = root else {
        let response = ui
            .add_enabled_ui(false, |ui| {
                widgets::icon_button(ui, Icon::File, 32.0, "Open in a local app")
            })
            .inner;
        response.on_disabled_hover_text(
            "Opening files in local apps is available for locally hosted workspaces.",
        );
        return;
    };

    let picked = match &file.apps {
        AppScan::Ready(apps) => open_split(
            ui,
            &file.app_icons,
            apps,
            file.opening.is_none(),
            &file.path,
        ),
        AppScan::Loading(_) | AppScan::Idle => {
            open_split_placeholder(ui, &file.path, "Loading apps for this file");
            None
        }
        AppScan::Failed => {
            open_split_placeholder(ui, &file.path, "No app can open this file")
                .on_hover_text("No app on this Mac can open this file.");
            None
        }
    };

    if let Some(index) = picked
        && let AppScan::Ready(apps) = &file.apps
        && let Some(app) = apps.apps.get(index).cloned()
    {
        file.open_error = None;
        file.opening = Some(launch(
            ui.ctx(),
            root.to_owned(),
            file.path.clone(),
            file.line,
            app,
        ));
    }
}

fn ensure_app_icons(ui: &Ui, file: &mut Selected) {
    if file.apps_dirty {
        file.app_icons.clear();
    }
    let missing = match &file.apps {
        AppScan::Ready(apps) => apps
            .apps
            .iter()
            .filter(|app| app.icon.is_some() && !file.app_icons.contains_key(&app.id))
            .map(|app| (app.id.clone(), app.icon.clone()))
            .collect::<Vec<_>>(),
        _ => Vec::new(),
    };
    for (id, icon) in missing {
        if let Some(icon) = icon {
            file.app_icons.insert(
                id.clone(),
                ui.ctx()
                    .load_texture(format!("app icon:{id}"), icon, egui::TextureOptions::LINEAR),
            );
        }
    }
}

fn settle_app_scan(file: &mut Selected) {
    let result = match &file.apps {
        AppScan::Loading(receiver) => match receiver.try_recv() {
            Ok(result) => Some(result),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                file.apps = AppScan::Failed;
                None
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
        },
        _ => None,
    };
    let Some(result) = result else { return };
    match result {
        Ok(apps) => {
            file.apps = AppScan::Ready(apps);
            file.apps_dirty = true;
        }
        Err(_) => file.apps = AppScan::Failed,
    }
}

fn settle_apps_refresh(file: &mut Selected) {
    let result = file
        .apps_refresh
        .as_ref()
        .and_then(|receiver| match receiver.try_recv() {
            Ok(result) => Some(Some(result)),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(None),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
        });
    let Some(result) = result else { return };
    file.apps_refresh = None;
    if let Some(Ok(apps)) = result {
        file.apps = AppScan::Ready(apps);
        file.apps_dirty = true;
    }
}

fn paint_open_shell(ui: &Ui, rect: Rect, split: f32, main_hover: f32, menu_hover: f32) {
    let radius = CornerRadius::same(theme::RADIUS);
    let main_rect = Rect::from_min_size(rect.min, vec2(OPEN_MAIN_WIDTH, rect.height()));
    let menu_rect = Rect::from_min_max(pos2(split, rect.top()), rect.max);
    ui.painter().rect_filled(rect, radius, theme::raised());
    ui.painter().with_clip_rect(main_rect).rect_filled(
        rect,
        radius,
        Color32::TRANSPARENT.lerp_to_gamma(theme::surface_hover(), main_hover),
    );
    ui.painter().with_clip_rect(menu_rect).rect_filled(
        rect,
        radius,
        Color32::TRANSPARENT.lerp_to_gamma(theme::surface_hover(), menu_hover),
    );
    ui.painter().line_segment(
        [
            pos2(split, rect.top() + 7.0),
            pos2(split, rect.bottom() - 7.0),
        ],
        Stroke::new(1.0, theme::border_strong()),
    );
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, theme::border_strong()),
        StrokeKind::Inside,
    );
    ui.painter().line_segment(
        [
            pos2(rect.left() + radius.nw as f32 + 1.0, rect.top() + 1.0),
            pos2(rect.right() - radius.ne as f32 - 1.0, rect.top() + 1.0),
        ],
        Stroke::new(1.0, Color32::from_white_alpha(10)),
    );
}

/// The loading and empty states keep the exact dimensions of the finished
/// split control. Showing a wider temporary button here makes the header jump
/// for one frame before discovery answers.
fn open_split_placeholder(ui: &mut Ui, path: &str, label: &str) -> Response {
    let size = vec2(OPEN_WIDTH, OPEN_HEIGHT);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let response = ui.interact(
        rect,
        ui.scope_id().with((path, "open-loading")),
        Sense::hover(),
    );
    response.widget_info(|| WidgetInfo::labeled(Role::Button, false, label));
    let split = rect.left() + OPEN_MAIN_WIDTH;
    paint_open_shell(ui, rect, split, 0.0, 0.0);
    widgets::paint_icon(
        ui,
        Rect::from_center_size(pos2(rect.left() + 18.0, rect.center().y), Vec2::splat(18.0)),
        Icon::File,
        theme::text_faint(),
    );
    widgets::paint_icon(
        ui,
        Rect::from_center_size(pos2(split + 12.0, rect.center().y), Vec2::splat(13.0)),
        Icon::ChevronDown,
        theme::text_faint(),
    );
    response
}

fn open_split(
    ui: &mut Ui,
    textures: &std::collections::HashMap<String, egui::TextureHandle>,
    apps: &LocalApps,
    enabled: bool,
    path: &str,
) -> Option<usize> {
    let size = vec2(OPEN_WIDTH, OPEN_HEIGHT);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let split = rect.left() + OPEN_MAIN_WIDTH;
    let main_rect = Rect::from_min_size(rect.min, vec2(OPEN_MAIN_WIDTH, rect.height()));
    let menu_rect = Rect::from_min_max(pos2(split, rect.top()), rect.max);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let main = ui.interact(main_rect, ui.scope_id().with((path, "open-main")), sense);
    let menu = ui.interact(menu_rect, ui.scope_id().with((path, "open-menu")), sense);
    let default = apps.default_app()?;
    let open_label = action_label(default);
    main.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, &open_label));
    menu.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, "Choose an app"));

    let open = egui::Popup::is_id_open(ui.ctx(), pickers::popover_id(&menu));
    let main_hover = widgets::ease(ui, main.id.with("hover"), enabled && main.hovered());
    let menu_hover = widgets::ease(
        ui,
        menu.id.with("hover"),
        enabled && (menu.hovered() || open),
    );
    paint_open_shell(ui, rect, split, main_hover, menu_hover);

    let icon_rect = Rect::from_center_size(main_rect.center(), Vec2::splat(18.0));
    paint_app_icon(ui, textures, default, icon_rect, theme::text());
    let turned = widgets::ease(ui, menu.id.with("open"), open);
    widgets::icon_image(Icon::ChevronDown)
        .tint(if enabled {
            theme::text_muted()
        } else {
            theme::text_faint()
        })
        .rotate(std::f32::consts::PI * turned, Vec2::splat(0.5))
        .paint_at(
            ui,
            Rect::from_center_size(menu_rect.center(), Vec2::splat(13.0)),
        );
    if enabled && (main.hovered() || menu.hovered()) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let main = main.on_hover_text(&open_label);
    let menu = if open {
        menu
    } else {
        menu.on_hover_text("Open with…")
    };

    let mut picked = main
        .clicked()
        .then(|| apps.default.min(apps.apps.len() - 1));
    pickers::popover(&menu)
        .width(264.0)
        .align(egui::RectAlign::BOTTOM_END)
        .show(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            open_menu_heading(ui, path);
            // A plain-text file can have dozens of registered apps; past ten
            // rows the list scrolls instead of running off the window. Finder
            // stays pinned below it so revealing the file is never scrolled
            // out of view.
            let (scrolled, pinned): (Vec<_>, Vec<_>) =
                (0..apps.apps.len()).partition(|&index| apps.apps[index].kind != AppKind::Reveal);
            let mut row = |ui: &mut Ui, index: usize| {
                let app = &apps.apps[index];
                let primary = index == apps.default;
                let meta = app_meta(app, primary && apps.system_default);
                if open_menu_item(ui, textures, app, primary, meta).clicked() {
                    picked = Some(index);
                    ui.close();
                }
            };
            ScrollArea::vertical()
                .max_height(ROW * 10.0)
                .auto_shrink([false, true])
                .show_rows(ui, ROW, scrolled.len(), |ui, rows| {
                    for position in rows {
                        row(ui, scrolled[position]);
                    }
                });
            for index in pinned {
                row(ui, index);
            }
        });
    picked.filter(|_| enabled)
}

/// What choosing the app does, as its button and menu row read.
fn action_label(app: &LocalApp) -> String {
    match app.kind {
        AppKind::Reveal => format!("Reveal in {}", app.name),
        AppKind::Ide { .. } | AppKind::App => format!("Open in {}", app.name),
    }
}

fn app_meta(app: &LocalApp, system_default: bool) -> &'static str {
    match app.kind {
        _ if system_default => "Default",
        AppKind::Ide { agent: true } => "IDE · Agent",
        AppKind::Ide { agent: false } => "IDE",
        AppKind::App => "",
        AppKind::Reveal => "Reveal",
    }
}

fn paint_app_icon(
    ui: &Ui,
    textures: &std::collections::HashMap<String, egui::TextureHandle>,
    app: &LocalApp,
    rect: Rect,
    tint: Color32,
) {
    if let Some(texture) = textures.get(&app.id) {
        egui::Image::new(texture)
            .fit_to_exact_size(rect.size())
            .paint_at(ui, rect);
    } else {
        let icon = match app.kind {
            AppKind::Ide { .. } => Icon::Code,
            AppKind::App => Icon::File,
            AppKind::Reveal => Icon::Folder,
        };
        widgets::paint_icon(ui, rect, icon, tint);
    }
}

fn open_menu_heading(ui: &mut Ui, path: &str) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
    ui.painter().text(
        pos2(rect.left() + 10.0, rect.center().y),
        Align2::LEFT_CENTER,
        "OPEN WITH",
        theme::medium(10.0),
        theme::text_faint(),
    );
    if let Some(extension) = Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
    {
        let text = format!(".{extension}");
        let galley = ui
            .painter()
            .layout_no_wrap(text, theme::medium(10.0), theme::text_muted());
        let size = galley.size() + vec2(12.0, 6.0);
        let chip = Rect::from_center_size(
            pos2(rect.right() - 10.0 - size.x / 2.0, rect.center().y),
            size,
        );
        ui.painter()
            .rect_filled(chip, CornerRadius::same(6), theme::surface_hover());
        ui.painter().rect_stroke(
            chip,
            CornerRadius::same(6),
            Stroke::new(1.0, theme::border()),
            StrokeKind::Inside,
        );
        ui.painter().galley(
            chip.center() - galley.size() / 2.0,
            galley,
            theme::text_muted(),
        );
    }
}

fn open_menu_item(
    ui: &mut Ui,
    textures: &std::collections::HashMap<String, egui::TextureHandle>,
    app: &LocalApp,
    primary: bool,
    meta: &str,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
    let label = action_label(app);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), &label));
    let hover = widgets::ease(
        ui,
        response.id.with("hover"),
        response.hovered() || response.has_focus(),
    );
    let fill = if primary {
        theme::accent_wash().lerp_to_gamma(theme::surface_hover(), hover * 0.45)
    } else {
        Color32::TRANSPARENT.lerp_to_gamma(theme::surface_hover(), hover)
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme::RADIUS), fill);
    let icon_rect = Rect::from_center_size(
        pos2(rect.left() + 10.0 + 9.0, rect.center().y),
        Vec2::splat(18.0),
    );
    paint_app_icon(ui, textures, app, icon_rect, theme::text_muted());
    let meta_width = if meta.is_empty() {
        0.0
    } else {
        ui.painter()
            .text(
                pos2(rect.right() - 10.0, rect.center().y),
                Align2::RIGHT_CENTER,
                meta,
                theme::body(11.0),
                if meta == "Default" {
                    theme::accent()
                } else {
                    theme::text_faint()
                },
            )
            .width()
            + 8.0
    };
    // Long app names end in an ellipsis before the meta label.
    let name_left = rect.left() + 40.0;
    let mut job = egui::text::LayoutJob::simple_singleline(
        app.name.clone(),
        theme::body(13.0),
        theme::text(),
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(
        (rect.right() - 10.0 - meta_width - name_left).max(0.0),
    );
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(
        pos2(name_left, rect.center().y - galley.size().y / 2.0),
        galley,
        theme::text(),
    );
    if response.hovered() && ui.is_enabled() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

/// The open error banner sits between the header and the tabs.
pub(super) fn open_error(ui: &mut Ui, file: &Selected) {
    if let Some(error) = &file.open_error {
        Frame::new()
            .fill(theme::danger_wash())
            .inner_margin(Margin::symmetric(INSET as i8, 8))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.add(
                    Label::new(
                        RichText::new(error.as_str())
                            .font(theme::body(12.0))
                            .color(theme::danger()),
                    )
                    .wrap(),
                );
            });
    }
}

#[cfg(test)]
mod tests;
