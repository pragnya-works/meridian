use super::Shell;
use super::view_state::CustomModelDialog;
use crate::appearance::Mode;
use crate::client::ClientCommand;
use crate::custom_models::{self, CustomModelForm, ListAction};
use crate::model::ConnectionState;
use crate::settings::Settings;
use crate::widgets::{self, Icon};
use crate::{deletion, theme};
use egui::{
    Align, Context, CornerRadius, Frame, Id, Layout, Margin, RichText, Stroke, SystemTheme, Ui,
    ViewportCommand, vec2,
};

impl Shell {
    pub(super) fn custom_model_dialog(&mut self, context: &Context, connected: bool) {
        match self.view.custom_model.as_mut() {
            Some(CustomModelDialog::Form(form)) => {
                let result = form.show(context, connected);
                if result.close {
                    self.view.custom_model = None;
                }
                self.outbox.extend(result.submit);
            }
            Some(CustomModelDialog::List(list)) => {
                if let Some(action) = custom_models::show_list(context, list.as_ref(), connected) {
                    self.view.custom_model = match action {
                        ListAction::Close => None,
                        ListAction::Add => Some(CustomModelDialog::Form(Box::default())),
                        ListAction::Edit(model) => Some(CustomModelDialog::Form(Box::new(
                            CustomModelForm::edit(model),
                        ))),
                    };
                    context.request_repaint();
                }
            }
            None => {}
        }
    }

    pub(super) fn apply_theme(&mut self, ui: &mut Ui) {
        let context = ui.ctx().clone();
        let palette = self
            .view
            .settings
            .as_ref()
            .and_then(Settings::preview)
            .unwrap_or_else(|| {
                let mode = self.appearance.effective_mode(context.system_theme());
                self.appearance.theme_for(mode).palette(mode)
            });
        if palette != theme::palette() || context.theme() != palette.mode() {
            theme::apply(&context, &palette);
            ui.set_style(context.global_style());
        }
        if self.window_mode != Some(self.appearance.mode) {
            self.window_mode = Some(self.appearance.mode);
            context.send_viewport_cmd(ViewportCommand::SetTheme(match self.appearance.mode {
                Mode::System => SystemTheme::SystemDefault,
                Mode::Light => SystemTheme::Light,
                Mode::Dark => SystemTheme::Dark,
            }));
        }
    }

    pub(super) fn open_settings(&mut self) {
        self.open_settings_dialog(Settings::default());
    }

    pub(super) fn open_agent_settings(&mut self) {
        self.open_settings_dialog(Settings::agents());
    }

    fn open_settings_dialog(&mut self, settings: Settings) {
        if self.view.settings.is_none() && self.view.preview.is_none() {
            self.view.settings = Some(settings);
            self.view.custom_model = None;
            self.view.adds.close();
        }
    }

    pub(super) fn delete_dialog(&mut self, context: &Context) {
        let Some(thread) = self
            .view
            .delete
            .as_ref()
            .and_then(|id| self.thread_summary(id))
            .filter(|thread| thread.archived_at.is_some())
        else {
            self.view.delete = None;
            return;
        };
        let connected = self.model.connection == ConnectionState::Connected;
        let Some(delete) = deletion::confirm_thread(context, &thread, connected) else {
            return;
        };
        if delete {
            self.outbox.push(ClientCommand::DeleteThread {
                thread_id: thread.id,
            });
        }
        self.view.delete = None;
    }

    pub(super) fn toasts(&mut self, context: &Context) {
        if self.model.errors.is_empty() {
            return;
        }
        let mut dismiss = None;
        egui::Area::new(Id::unique("toasts"))
            .anchor(egui::Align2::RIGHT_BOTTOM, vec2(-20.0, -20.0))
            .order(egui::Order::Foreground)
            .show(context, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                for (index, error) in self.model.errors.iter().enumerate() {
                    Frame::new()
                        .fill(theme::raised())
                        .stroke(Stroke::new(1.0_f32, theme::border_strong()))
                        .corner_radius(CornerRadius::same(theme::RADIUS_LG))
                        .inner_margin(Margin::symmetric(14, 12))
                        .shadow(theme::popup_shadow())
                        .show(ui, |ui| {
                            ui.set_width(340.0);
                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing.x = 10.0;
                                widgets::icon(
                                    ui,
                                    Icon::Alert,
                                    widgets::ICON_LABEL,
                                    theme::danger(),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                                    if widgets::icon_button(ui, Icon::Cross, 20.0, "Dismiss")
                                        .clicked()
                                    {
                                        dismiss = Some(index);
                                    }
                                    ui.with_layout(Layout::left_to_right(Align::Min), |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(error)
                                                    .font(theme::body(13.0))
                                                    .color(theme::text()),
                                            )
                                            .wrap(),
                                        );
                                    });
                                });
                            });
                        });
                }
            });
        if let Some(index) = dismiss {
            self.model.dismiss_error(index);
        }
    }
}
