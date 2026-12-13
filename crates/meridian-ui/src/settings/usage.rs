use crate::client::{ClientCommand, ClientUpdate};
use crate::theme;
use crate::widgets::{self, ButtonKind, Icon};
use chrono::{DateTime, Local, Utc};
use egui::{Align, CornerRadius, Frame, Layout, Margin, RichText, Stroke, Ui};
use meridian_core::ids::RuntimeRequestId;
use meridian_provider::ProviderDescriptor;
use meridian_provider::usage::{AccountUsage, UsageMeter, UsagePool, UsageReset};

pub(super) const WIDTH: f32 = 520.0;

#[derive(Default)]
pub(super) struct Page {
    selected: Option<String>,
    state: State,
}

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Reading(RuntimeRequestId),
    Ready {
        reading: AccountUsage,
        checked: DateTime<Utc>,
    },
}

impl Page {
    pub(super) fn clear(&mut self) {
        self.state = State::Idle;
    }

    pub(super) fn apply(&mut self, update: &ClientUpdate) {
        match update {
            ClientUpdate::Disconnected => self.clear(),
            ClientUpdate::AccountUsage { request, reading } if matches!(&self.state, State::Reading(pending) if pending == request) =>
            {
                self.state = State::Ready {
                    reading: reading.clone(),
                    checked: Utc::now(),
                };
            }
            _ => {}
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        providers: &[ProviderDescriptor],
        connected: bool,
    ) -> Option<ClientCommand> {
        if !connected {
            self.clear();
            heading(ui, false);
            notice(ui, "Server disconnected", "Reconnect to check agent usage.");
            return None;
        }
        let Some(first) = providers.first() else {
            self.selected = None;
            self.clear();
            heading(ui, false);
            notice(
                ui,
                "No agents connected",
                "Enable an agent in Settings → Agents to check its account limits.",
            );
            return None;
        };

        let current = providers
            .iter()
            .find(|provider| Some(&provider.instance_id) == self.selected.as_ref())
            .unwrap_or(first);
        let refresh = heading(ui, !matches!(self.state, State::Reading(_)));
        let selected = agent_picker(ui, providers, current);
        if self.selected.as_ref() != Some(&selected.instance_id) {
            self.selected = Some(selected.instance_id.clone());
            self.clear();
        }
        ui.add_space(row_gap(ui));

        let command = (refresh || matches!(self.state, State::Idle)).then(|| {
            let request = RuntimeRequestId::new();
            self.state = State::Reading(request.clone());
            ClientCommand::ReadAccountUsage {
                request,
                provider_instance_id: selected.instance_id.clone(),
            }
        });
        match &self.state {
            State::Reading(_) => notice(
                ui,
                "Checking usage…",
                "Waiting for the agent to report its account limits.",
            ),
            State::Ready { reading, checked } => show_reading(ui, reading, *checked),
            State::Idle => {}
        }
        command
    }
}

fn heading(ui: &mut Ui, refresh: bool) -> bool {
    let mut clicked = false;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        ui.label(
            RichText::new("Account usage")
                .font(theme::semibold(20.0))
                .color(theme::text_strong()),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            clicked = ui
                .add_enabled_ui(refresh, |ui| {
                    widgets::button(ui, ButtonKind::Secondary, Some(Icon::Refresh), "Refresh")
                })
                .inner
                .clicked();
        });
    });
    ui.add_space(12.0);
    clicked
}

fn agent_picker<'a>(
    ui: &mut Ui,
    providers: &'a [ProviderDescriptor],
    current: &'a ProviderDescriptor,
) -> &'a ProviderDescriptor {
    let mut selected = current;
    let response = widgets::row(ui, false, 36.0, &current.display_name, |ui, _| {
        let color = theme::text_strong();
        let (mark, _) = ui.allocate_exact_size(egui::Vec2::splat(16.0), egui::Sense::hover());
        crate::pickers::provider_mark(&current.instance_id)
            .tinted()
            .paint(ui, mark, color);
        ui.add_space(8.0);
        let chevron = widgets::ICON_INLINE;
        ui.allocate_ui_with_layout(
            egui::vec2((ui.available_width() - chevron - 8.0).max(0.0), 20.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(&current.display_name)
                            .font(theme::medium(13.0))
                            .color(color),
                    )
                    .truncate(),
                );
            },
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            widgets::icon(ui, Icon::ChevronDown, chevron, theme::text_muted());
        });
    })
    .0;
    ui.painter().rect_stroke(
        response.rect,
        theme::RADIUS,
        Stroke::new(1.0, theme::border_strong()),
        egui::StrokeKind::Inside,
    );

    crate::pickers::popover(&response).show(|ui| {
        ui.set_width(response.rect.width() - 12.0);
        egui::ScrollArea::vertical()
            .max_height(224.0)
            .show(ui, |ui| {
                for provider in providers {
                    let mut choice = crate::pickers::Choice::new(
                        provider.instance_id == current.instance_id,
                        &provider.display_name,
                    );
                    choice.mark = Some((
                        crate::pickers::provider_mark(&provider.instance_id).tinted(),
                        theme::text(),
                    ));
                    if crate::pickers::choice(ui, choice) {
                        selected = provider;
                    }
                }
            });
    });
    selected
}

fn show_reading(ui: &mut Ui, reading: &AccountUsage, checked: DateTime<Utc>) {
    match reading {
        AccountUsage::Reported(pools) => {
            let now = Utc::now();
            for pool in pools {
                pool_card(ui, pool, now);
                ui.add_space(row_gap(ui));
            }
            detail(
                ui,
                &format!(
                    "Checked {}",
                    checked.with_timezone(&Local).format("%a · %-I:%M:%S %p")
                ),
            )
            .on_hover_text(checked.to_rfc3339());
        }
        AccountUsage::Unsupported => notice(
            ui,
            "Usage reporting unavailable",
            "This agent does not expose account limits to Meridian.",
        ),
        AccountUsage::NoData => notice(
            ui,
            "No limits reported",
            "Check again after using the agent. Some accounts do not report quota.",
        ),
        AccountUsage::SignInRequired => notice(
            ui,
            "Sign in to see usage",
            "Sign in with the agent, then refresh.",
        ),
        AccountUsage::Unavailable => notice(
            ui,
            "Couldn’t check usage",
            "Refresh to request a new reading from the agent.",
        ),
        AccountUsage::Busy => notice(
            ui,
            "Usage checks are busy",
            "Give the in-progress check a moment, then refresh.",
        ),
    }
}

fn row_gap(ui: &Ui) -> f32 {
    if ui.ctx().content_rect().height() <= 620.0 {
        8.0
    } else {
        12.0
    }
}

fn card(ui: &Ui) -> Frame {
    Frame::new()
        .inner_margin(Margin::same(row_gap(ui) as i8 + 4))
        .corner_radius(CornerRadius::same(theme::RADIUS_LG))
        .fill(theme::surface())
        .stroke(Stroke::new(1.0, theme::border()))
}

fn notice(ui: &mut Ui, title: &str, message: &str) {
    card(ui).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.label(
            RichText::new(title)
                .font(theme::semibold(14.0))
                .color(theme::text_strong()),
        );
        ui.add_space(4.0);
        detail(ui, message);
    });
}

fn pool_card(ui: &mut Ui, pool: &UsagePool, now: DateTime<Utc>) {
    card(ui).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.label(
            RichText::new(&pool.label)
                .font(theme::semibold(15.0))
                .color(theme::text_strong()),
        );
        if let Some(description) = &pool.description {
            ui.add_space(4.0);
            detail(ui, description);
        }
        if pool.meters.is_empty() {
            ui.add_space(4.0);
            detail(
                ui,
                match pool.state.as_deref() {
                    Some("exhausted") => "Allowance exhausted",
                    Some(state) if state != "available" => "Allowance unavailable",
                    _ => "No measurements reported",
                },
            );
        }
        let gap = row_gap(ui);
        for (index, meter) in pool.meters.iter().enumerate() {
            ui.add_space(gap);
            if index > 0 {
                let (line, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), 1.0),
                    egui::Sense::hover(),
                );
                ui.painter().hline(
                    line.x_range(),
                    line.center().y,
                    Stroke::new(1.0, theme::border()),
                );
                ui.add_space(gap);
            }
            usage_meter(ui, meter, now);
        }
    });
}

fn usage_meter(ui: &mut Ui, meter: &UsageMeter, now: DateTime<Utc>) {
    let window = meter.window.as_deref().map(window_label);
    let title = meter
        .label
        .as_deref()
        .or(window.as_deref())
        .unwrap_or("Usage");
    let reset = meter.reset.as_ref().and_then(reset_time);
    if reset.is_some_and(|date| date <= now) {
        meter_title(ui, title);
        ui.add_space(4.0);
        detail(ui, "Window reset · Refresh for the current reading");
        return;
    }

    if let Some(percent) = &meter.used_percent {
        percentage_meter(ui, title, percent, meter.status.as_deref());
    } else {
        meter_title(ui, title);
    }
    amount_details(ui, meter);
    if let Some(date) = reset
        && let Ok(until) = (date - now).to_std()
    {
        ui.ctx().request_repaint_after(until);
    }
    meter_footer(ui, reset, meter);
}

fn meter_footer(ui: &mut Ui, reset: Option<DateTime<Utc>>, meter: &UsageMeter) {
    let status = meter
        .used_percent
        .as_ref()
        .and_then(|_| status_label(meter));
    if reset.is_none() && status.is_none() {
        return;
    }
    ui.add_space(8.0);
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = 0.0;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(12.0, 4.0);
            if let Some(date) = reset {
                detail(
                    ui,
                    &format!(
                        "Resets {}",
                        date.with_timezone(&Local)
                            .format("%a, %b %-d · %-I:%M:%S%.f %p %:z")
                    ),
                )
                .on_hover_text(date.to_rfc3339());
            }
            if let Some(status) = status {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    detail(ui, status)
                });
            }
        });
    });
}

fn status_label(meter: &UsageMeter) -> Option<&'static str> {
    match meter.status.as_deref() {
        Some("warning") => Some("Near limit"),
        Some("exceeded") => Some("Limit reached"),
        _ => None,
    }
}

fn meter_title(ui: &mut Ui, title: &str) {
    ui.label(
        RichText::new(title)
            .font(theme::medium(14.0))
            .color(theme::text_strong()),
    );
}

fn percentage_meter(ui: &mut Ui, title: &str, percent: &str, status: Option<&str>) {
    let color = match status {
        Some("warning") => theme::warning(),
        Some("exceeded") => theme::danger(),
        _ => theme::text_strong(),
    };
    let value = format!("{percent}% used");
    let font = theme::mono(14.0);
    let value_width = ui.fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(value.clone(), font.clone(), color)
            .size()
            .x
    });
    let label = |ui: &mut Ui| ui.label(RichText::new(value).font(font).color(theme::text_strong()));
    if ui.available_width() >= value_width + 132.0 {
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width() - value_width - 12.0, 0.0),
                Layout::top_down(Align::Min),
                |ui| meter_title(ui, title),
            );
            ui.with_layout(Layout::right_to_left(Align::Min), label);
        });
    } else {
        meter_title(ui, title);
        ui.add_space(4.0);
        label(ui);
    }
    if let Ok(percent) = percent.parse::<f64>() {
        ui.add_space(8.0);
        let (track, _) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 6.0), egui::Sense::hover());
        ui.painter().rect_filled(track, 3.0, theme::border_strong());
        let width = track.width() * (percent / 100.0).clamp(0.0, 1.0) as f32;
        if width > 0.0 {
            let fill = egui::Rect::from_min_size(track.min, egui::vec2(width, track.height()));
            ui.painter().rect_filled(fill, 3.0, color);
        }
    }
}

fn amount_details(ui: &mut Ui, meter: &UsageMeter) {
    let unit = meter
        .unit
        .as_deref()
        .map_or(String::new(), |unit| format!(" {unit}"));
    if let (Some(used), Some(limit)) = (&meter.used, &meter.limit) {
        ui.add_space(4.0);
        detail(ui, &format!("{used} of {limit}{unit} used"));
    } else {
        for (amount, suffix) in [(&meter.used, " used"), (&meter.limit, " limit")] {
            if let Some(amount) = amount {
                ui.add_space(4.0);
                detail(ui, &format!("{amount}{unit}{suffix}"));
            }
        }
    }
    if let Some(remaining) = &meter.remaining {
        ui.add_space(4.0);
        detail(ui, &format!("{remaining}{unit} remaining"));
    }
    if meter.used_percent.is_none() && meter.used.is_none() && meter.remaining.is_none() {
        ui.add_space(4.0);
        detail(ui, status_label(meter).unwrap_or("Usage amount unreported"));
    }
}

fn detail(ui: &mut Ui, text: &str) -> egui::Response {
    ui.label(
        RichText::new(text)
            .font(theme::body(12.0))
            .color(theme::text_muted()),
    )
}

fn reset_time(reset: &UsageReset) -> Option<DateTime<Utc>> {
    match reset {
        UsageReset::UnixSeconds(seconds) => DateTime::from_timestamp(*seconds, 0),
        UsageReset::Rfc3339(value) => DateTime::parse_from_rfc3339(value)
            .ok()
            .map(|date| date.to_utc()),
    }
}

fn window_label(window: &str) -> String {
    match window {
        "P1D" => "Daily limit".into(),
        "P1W" | "P7D" | "PT168H" | "PT10080M" => "Weekly limit".into(),
        "P1M" => "Monthly limit".into(),
        _ => window
            .strip_prefix("PT")
            .and_then(|duration| {
                let (value, unit) = duration.split_at_checked(duration.len().checked_sub(1)?)?;
                value.parse::<u64>().ok()?;
                match unit {
                    "H" => Some(format!("{value}-hour limit")),
                    "M" => Some(format!("{value}-minute limit")),
                    _ => None,
                }
            })
            .unwrap_or_else(|| window.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;

    #[test]
    fn a_reset_invalidates_only_its_clock_window() {
        let now = DateTime::from_timestamp(2_000_000_000, 0).unwrap();
        let bucket = |window: &str, seconds, percent: &str| UsageMeter {
            window: Some(window.into()),
            reset: Some(UsageReset::UnixSeconds(seconds)),
            used_percent: Some(percent.into()),
            ..UsageMeter::default()
        };
        let pool = UsagePool {
            label: "Plan usage".into(),
            description: None,
            state: None,
            meters: vec![
                bucket("PT5H", now.timestamp() - 1, "50"),
                bucket("P7D", now.timestamp(), "80"),
                bucket("P7D", now.timestamp() + 1, "0"),
            ],
        };
        let mut harness = egui_kittest::Harness::builder()
            .with_context_setup(theme::install)
            .with_size(egui::vec2(520.0, 420.0))
            .build_ui(move |ui| pool_card(ui, &pool, now));
        harness.run();
        harness.get_by_label("5-hour limit");
        assert_eq!(harness.query_all_by_label("Weekly limit").count(), 2);
        harness.get_by_label("0% used");
        assert!(harness.query_by_label("Daily limit").is_none());
        assert!(harness.query_by_label("50% used").is_none());
        assert!(harness.query_by_label("80% used").is_none());
    }

    #[test]
    fn replies_from_a_previous_visit_cannot_replace_the_active_read() {
        let stale = RuntimeRequestId::new();
        let current = RuntimeRequestId::new();
        let mut page = Page {
            selected: Some("codex".into()),
            state: State::Reading(current.clone()),
        };
        page.apply(&ClientUpdate::AccountUsage {
            request: stale,
            reading: AccountUsage::NoData,
        });
        assert!(matches!(&page.state, State::Reading(id) if id == &current));
        page.apply(&ClientUpdate::Disconnected);
        page.apply(&ClientUpdate::AccountUsage {
            request: current,
            reading: AccountUsage::NoData,
        });
        assert!(matches!(page.state, State::Idle));
    }
}
