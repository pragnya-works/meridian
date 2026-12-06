//! How full the thread's context window is, as a ring beside the composer's
//! actions. Providers report usage as the conversation grows; the ring eases
//! to each new report and otherwise costs nothing to draw.

use crate::{theme, widgets};
use egui::accesskit::Role;
use egui::{CornerRadius, Response, Sense, Shape, Stroke, Ui, Vec2, WidgetInfo, vec2};
use meridian_core::domain::ContextUsage;
use std::f32::consts::{FRAC_PI_2, TAU};

const SIZE: f32 = 32.0;
const RING: f32 = 16.0;
const STROKE: f32 = 2.0;
/// Long enough to read as movement, short enough that a burst of reports
/// never trails behind.
const EASE_SECONDS: f32 = 0.3;
const WARN_AT: f64 = 0.8;
const DANGER_AT: f64 = 0.95;

/// The ring with its summary as tooltip and accessible label.
pub(crate) fn meter(ui: &mut Ui, usage: &ContextUsage) -> Response {
    let label = summary(usage);
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(SIZE), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::ProgressIndicator, true, &label));
    // Keyed by the composer, not the layout slot, so buttons appearing
    // beside the ring do not restart its animation.
    let id = ui.make_persistent_id("context-usage");
    let fraction = usage.fraction();
    let shown = ui
        .ctx()
        .animate_value_with_time(id, fraction.unwrap_or(0.0) as f32, EASE_SECONDS);
    if ui.is_rect_visible(rect) {
        let hover = widgets::ease(ui, id.with("hover"), response.hovered());
        let painter = ui.painter();
        painter.rect_filled(
            rect,
            CornerRadius::same(theme::RADIUS),
            egui::Color32::TRANSPARENT.lerp_to_gamma(theme::surface_hover(), hover),
        );
        let center = rect.center();
        let radius = (RING - STROKE) / 2.0;
        painter.circle_stroke(center, radius, Stroke::new(STROKE, theme::border_strong()));
        let color = fraction.map_or(theme::text_faint(), level_color);
        let sweep = visible_sweep(shown, usage.used_tokens > 0 && fraction.is_some());
        if sweep >= 1.0 {
            painter.circle_stroke(center, radius, Stroke::new(STROKE, color));
        } else if sweep > 0.0 {
            let steps = ((sweep * 48.0).ceil() as usize).max(2);
            let points = (0..=steps)
                .map(|step| {
                    let angle = -FRAC_PI_2 + TAU * sweep * step as f32 / steps as f32;
                    center + radius * vec2(angle.cos(), angle.sin())
                })
                .collect();
            painter.add(Shape::line(points, Stroke::new(STROKE, color)));
        }
    }
    response.on_hover_text(label)
}

/// A sliver of context still shows as a sliver, not an empty ring.
fn visible_sweep(fraction: f32, nonzero: bool) -> f32 {
    let fraction = fraction.clamp(0.0, 1.0);
    if nonzero {
        fraction.max(0.02)
    } else {
        fraction
    }
}

fn level_color(fraction: f64) -> egui::Color32 {
    if fraction >= DANGER_AT {
        theme::danger()
    } else if fraction >= WARN_AT {
        theme::warning()
    } else {
        theme::text_muted()
    }
}

/// "42% (106K / 250K) context used", or the token count alone when the
/// provider did not say how large the window is.
pub(crate) fn summary(usage: &ContextUsage) -> String {
    let used = tokens(usage.used_tokens);
    match (usage.fraction(), usage.window_tokens) {
        (Some(fraction), Some(window)) => {
            format!(
                "{} ({used} / {}) context used",
                percent(fraction, usage.used_tokens),
                tokens(window)
            )
        }
        _ => format!("{used} tokens of context used"),
    }
}

/// Whole percent, rounded down so 100% only appears once the window is full.
fn percent(fraction: f64, used: u64) -> String {
    let whole = (fraction * 100.0).floor() as u32;
    if whole == 0 && used > 0 {
        "<1%".to_owned()
    } else {
        format!("{whole}%")
    }
}

/// Compact token count: 950, 1.5K, 106K, 1M, 1.2M. Rounds down, like the
/// percentage, so a count never reads as more than it is.
pub(crate) fn tokens(count: u64) -> String {
    fn scaled(count: u64, unit: u64, suffix: &str) -> String {
        let whole = count / unit;
        let tenth = count % unit / (unit / 10);
        if whole < 10 && tenth > 0 {
            format!("{whole}.{tenth}{suffix}")
        } else {
            format!("{whole}{suffix}")
        }
    }
    match count {
        0..1_000 => count.to_string(),
        1_000..1_000_000 => scaled(count, 1_000, "K"),
        _ => scaled(count, 1_000_000, "M"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_counts_stay_short_across_unit_boundaries() {
        for (count, expected) in [
            (0, "0"),
            (999, "999"),
            (1_000, "1K"),
            (1_049, "1K"),
            (1_500, "1.5K"),
            (9_999, "9.9K"),
            (10_000, "10K"),
            (106_900, "106K"),
            (999_999, "999K"),
            (1_000_000, "1M"),
            (1_250_001, "1.2M"),
            (10_000_000, "10M"),
            (u64::MAX, "18446744073709M"),
        ] {
            assert_eq!(tokens(count), expected, "{count}");
        }
    }

    #[test]
    fn summary_matches_the_reference_wording() {
        let usage = ContextUsage::new(106_000, Some(250_000));
        assert_eq!(summary(&usage), "42% (106K / 250K) context used");
    }

    #[test]
    fn summary_handles_empty_tiny_full_overfull_and_unknown_windows() {
        let cases = [
            (
                ContextUsage::new(0, Some(200_000)),
                "0% (0 / 200K) context used",
            ),
            (
                ContextUsage::new(900, Some(1_000_000)),
                "<1% (900 / 1M) context used",
            ),
            (
                ContextUsage::new(199_999, Some(200_000)),
                "99% (199K / 200K) context used",
            ),
            (
                ContextUsage::new(200_000, Some(200_000)),
                "100% (200K / 200K) context used",
            ),
            (
                ContextUsage::new(300_603, Some(200_000)),
                "100% (300K / 200K) context used",
            ),
            (
                ContextUsage::new(42_000, None),
                "42K tokens of context used",
            ),
            (
                ContextUsage::new(42_000, Some(0)),
                "42K tokens of context used",
            ),
        ];
        for (usage, expected) in cases {
            assert_eq!(summary(&usage), expected);
        }
    }

    #[test]
    fn color_warns_before_the_window_fills() {
        assert_eq!(level_color(0.5), theme::text_muted());
        assert_eq!(level_color(0.8), theme::warning());
        assert_eq!(level_color(0.95), theme::danger());
    }

    #[test]
    fn some_context_always_draws_an_arc() {
        assert_eq!(visible_sweep(0.0, false), 0.0);
        assert!(visible_sweep(0.0001, true) > 0.0);
        assert_eq!(visible_sweep(1.4, true), 1.0);
    }
}
