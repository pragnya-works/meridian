use crate::theme;
use crate::widgets::{self, ButtonKind, Icon};
use egui::{
    Align, Color32, Context, CornerRadius, Frame, Layout, Margin, Rect, RichText, Sense, Stroke,
    StrokeKind, Ui, pos2, vec2,
};
use meridian_server::custom_models::{CustomReasoning, ModelProtocol, SavedCustomModel};

pub(crate) type SavedModels = Result<Vec<SavedCustomModel>, String>;

pub(crate) enum ListAction {
    Close,
    Add,
    Edit(SavedCustomModel),
}

pub(crate) fn show_list(
    context: &Context,
    models: Option<&SavedModels>,
    connected: bool,
) -> Option<ListAction> {
    let modal = widgets::dialog("custom-model-list").show(context, |ui| {
        ui.set_width(ui.ctx().content_rect().width().min(480.0) - 40.0);
        if widgets::dialog_header(
            ui,
            Icon::Sliders,
            "Custom models",
            "Close custom model",
            true,
        ) {
            return Some(ListAction::Close);
        }
        ui.add(
            egui::Label::new(
                RichText::new("Your own endpoints, run through OpenCode on the Meridian host.")
                    .font(theme::body(13.0))
                    .color(theme::text_muted()),
            )
            .wrap(),
        );
        ui.add_space(16.0);
        let mut action = None;
        let loading = widgets::busy(
            ui,
            egui::Id::unique("custom-models-loading"),
            models.is_none(),
        );
        match models {
            None => {
                card(Margin::symmetric(16, 20)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add_visible(
                        loading,
                        egui::Label::new(
                            RichText::new("Loading saved models…")
                                .font(theme::body(13.0))
                                .color(theme::text_muted()),
                        ),
                    );
                });
            }
            Some(Err(error)) => {
                ui.horizontal(|ui| {
                    widgets::icon(ui, Icon::Alert, widgets::ICON_INLINE, theme::danger());
                    ui.add(egui::Label::new(RichText::new(error).color(theme::danger())).wrap());
                });
            }
            Some(Ok(models)) if models.is_empty() => empty_state(ui),
            Some(Ok(models)) => {
                card(Margin::same(4)).show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, true])
                        .max_height((context.content_rect().height() - 240.0).max(MODEL_ROW))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                            for (index, model) in models.iter().enumerate() {
                                if index > 0 {
                                    divider(ui);
                                }
                                let clicked = ui
                                    .push_id(&model.id, |ui| {
                                        ui.add_enabled_ui(connected, |ui| model_row(ui, model))
                                            .inner
                                    })
                                    .inner
                                    .clicked();
                                if clicked {
                                    action = Some(ListAction::Edit(model.clone()));
                                }
                            }
                        });
                });
            }
        }
        ui.add_space(16.0);
        ui.horizontal(|ui| {
            if !connected {
                let (dot, _) = ui.allocate_exact_size(vec2(6.0, BUTTON_ROW), Sense::hover());
                widgets::paint_status_dot(ui, dot.center(), theme::warning(), false);
                ui.label(
                    RichText::new("Connect to Meridian to add or edit models.")
                        .font(theme::body(12.5))
                        .color(theme::text_muted()),
                );
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add_enabled_ui(connected, |ui| {
                        widgets::button(
                            ui,
                            ButtonKind::Primary,
                            Some(Icon::Plus),
                            "Add custom model",
                        )
                    })
                    .inner
                    .clicked()
                {
                    action = Some(ListAction::Add);
                }
            });
        });
        action
    });
    let close = modal.should_close();
    modal.inner.or(close.then_some(ListAction::Close))
}

const MODEL_ROW: f32 = 56.0;
const BUTTON_ROW: f32 = 32.0;
const MONOGRAM: f32 = 32.0;

fn card(margin: Margin) -> Frame {
    Frame::new()
        .fill(theme::surface())
        .stroke(Stroke::new(1.0, theme::border()))
        .corner_radius(CornerRadius::same(theme::RADIUS_LG))
        .inner_margin(margin)
}

fn divider(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(
        rect.x_range().shrink(12.0),
        rect.center().y,
        Stroke::new(1.0, theme::border()),
    );
}

fn reasoning_summary(reasoning: &CustomReasoning) -> String {
    let plural = |count: usize, one: &str, many: &str| {
        format!("{count} {}", if count == 1 { one } else { many })
    };
    match (reasoning.effort.len(), reasoning.budgets.len()) {
        (0, 0) => "Default reasoning".into(),
        (efforts, 0) => plural(efforts, "effort level", "effort levels"),
        (0, budgets) => plural(budgets, "thinking budget", "thinking budgets"),
        (efforts, budgets) => format!(
            "{} · {}",
            plural(efforts, "effort", "efforts"),
            plural(budgets, "budget", "budgets")
        ),
    }
}

fn model_row(ui: &mut Ui, model: &SavedCustomModel) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), MODEL_ROW), Sense::click());
    let label = format!("Edit {}", model.settings.name);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::accesskit::Role::Button, ui.is_enabled(), &label)
    });
    let enabled = ui.is_enabled();
    let hovered = enabled && ui.rect_contains_pointer(rect);
    let hover = widgets::ease(ui, response.id.with("hover"), hovered);
    let radius = CornerRadius::same(theme::RADIUS);
    ui.painter().rect_filled(
        rect,
        radius,
        Color32::TRANSPARENT.lerp_to_gamma(theme::surface_hover(), hover),
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, theme::accent()),
            StrokeKind::Inside,
        );
    }
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let inner = rect.shrink2(vec2(12.0, 0.0));
    let tile = Rect::from_min_size(
        pos2(inner.left(), rect.center().y - MONOGRAM / 2.0),
        egui::Vec2::splat(MONOGRAM),
    );
    ui.painter().rect(
        tile,
        CornerRadius::same(theme::RADIUS),
        theme::raised(),
        Stroke::new(1.0, theme::border_strong()),
        StrokeKind::Inside,
    );
    let initial = model
        .settings
        .name
        .chars()
        .find(|c| c.is_alphanumeric())
        .map_or_else(|| "?".to_owned(), |c| c.to_uppercase().collect());
    widgets::centered_text(ui, tile, &initial, theme::semibold(13.0), theme::text());

    let chevron = Rect::from_center_size(
        pos2(inner.right() - widgets::ICON_INLINE / 2.0, rect.center().y),
        egui::Vec2::splat(widgets::ICON_INLINE),
    );
    widgets::paint_icon(
        ui,
        chevron,
        Icon::ChevronRight,
        theme::text_faint().lerp_to_gamma(theme::text_strong(), hover),
    );
    let protocol = match model.settings.protocol {
        ModelProtocol::OpenAi => "OpenAI",
        ModelProtocol::Anthropic => "Anthropic",
    };
    let text_left = tile.right() + 12.0;
    let pill_right = chevron.left() - 10.0;
    let pill = ui
        .scope_builder(
            egui::UiBuilder::new()
                .max_rect(Rect::from_x_y_ranges(
                    text_left..=pill_right,
                    rect.y_range(),
                ))
                .layout(Layout::right_to_left(Align::Center)),
            |ui| {
                widgets::pill(
                    ui,
                    protocol,
                    theme::text_muted(),
                    theme::surface_hover().lerp_to_gamma(theme::raised(), hover),
                )
            },
        )
        .inner;
    let text_rect = Rect::from_x_y_ranges(text_left..=pill.rect.left() - 12.0, rect.y_range())
        .shrink2(vec2(0.0, (MODEL_ROW - 38.0) / 2.0));
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(text_rect)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.spacing_mut().interact_size.y = 0.0;
            widgets::truncated(
                ui,
                RichText::new(&model.settings.name)
                    .font(theme::medium(14.0))
                    .color(theme::text_strong()),
            );
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                widgets::truncated(
                    ui,
                    RichText::new(&model.id)
                        .font(theme::mono(11.5))
                        .color(theme::text_muted()),
                );
                ui.label(
                    RichText::new("·")
                        .font(theme::body(12.0))
                        .color(theme::text_faint()),
                );
                widgets::truncated(
                    ui,
                    RichText::new(reasoning_summary(&model.settings.reasoning))
                        .font(theme::body(12.0))
                        .color(theme::text_faint()),
                );
            });
        },
    );
    response.on_hover_text(label)
}

fn empty_state(ui: &mut Ui) {
    card(Margin::symmetric(24, 28)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.vertical_centered(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let (tile, _) = ui.allocate_exact_size(egui::Vec2::splat(40.0), Sense::hover());
            ui.painter().rect(
                tile,
                CornerRadius::same(theme::RADIUS_MD),
                theme::raised(),
                Stroke::new(1.0, theme::border_strong()),
                StrokeKind::Inside,
            );
            widgets::paint_icon(
                ui,
                Rect::from_center_size(tile.center(), egui::Vec2::splat(widgets::ICON_TOOLBAR)),
                Icon::Bot,
                theme::text_muted(),
            );
            ui.add_space(14.0);
            ui.label(
                RichText::new("No custom models yet")
                    .font(theme::medium(14.0))
                    .color(theme::text_strong()),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new("Add an endpoint and it shows up in the model picker.")
                    .font(theme::body(12.5))
                    .color(theme::text_muted()),
            );
        });
    });
}
