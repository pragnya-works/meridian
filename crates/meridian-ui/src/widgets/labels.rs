//! Captions, paths, centred text and how times and durations read.

use crate::theme;
use egui::{Align2, Color32, Rect, Response, RichText, Role, Ui, WidgetInfo, WidgetText};

/// Section label in sentence case, as used in the sidebar.
pub fn caption(ui: &mut Ui, text: &str) {
    ui.label(
        egui::RichText::new(text)
            .font(theme::medium(12.0))
            .color(theme::text_faint()),
    );
}

/// `path` with the home directory written as `~`.
pub(crate) fn shorten_home(path: &str) -> String {
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() && path.starts_with(&home) => {
            format!("~{}", &path[home.len()..])
        }
        _ => path.to_owned(),
    }
}

/// A workspace path in monospace chrome. It is shown whole when it fits;
/// otherwise its middle collapses so the leaf folders, which tell workspaces
/// apart, stay visible. The full path stays the accessible label and tooltip.
pub(crate) fn path_label(ui: &mut Ui, path: &str, font: egui::FontId, color: Color32) -> Response {
    let full = shorten_home(path);
    let glyph = ui.fonts_mut(|fonts| fonts.glyph_width(&font, '0'));
    let fits = (ui.available_width() / glyph).floor().max(0.0) as usize;
    let shown = compact_path(path, fits);
    let response = truncated(ui, RichText::new(shown).font(font).color(color));
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, &full));
    response.on_hover_text(path)
}

/// `path` in at most `max_chars`, keeping its last two components. A path
/// with nothing to collapse comes back unchanged for the label to truncate.
pub(crate) fn compact_path(path: &str, max_chars: usize) -> String {
    let path = shorten_home(path);
    if path.chars().count() <= max_chars {
        return path;
    }
    let (prefix, rest) = if let Some(rest) = path.strip_prefix("~/") {
        ("~/…/", rest)
    } else if let Some(rest) = path.strip_prefix('/') {
        ("/…/", rest)
    } else {
        ("…/", path.as_str())
    };
    let parts = rest
        .split('/')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    let [.., parent, leaf] = parts[..] else {
        return path;
    };
    if parts.len() == 2 {
        return path;
    }
    let mut suffix = format!("{parent}/{leaf}");
    let available = max_chars.saturating_sub(prefix.chars().count());
    let count = suffix.chars().count();
    if count > available {
        let keep = available.saturating_sub(1).max(1);
        suffix = format!("…{}", meridian_core::text::suffix(&suffix, keep));
    }
    format!("{prefix}{suffix}")
}

/// Single-line label that truncates with an ellipsis instead of wrapping.
pub fn truncated(ui: &mut Ui, text: impl Into<WidgetText>) -> Response {
    ui.add(egui::Label::new(text).truncate())
}

pub fn centered_text(ui: &Ui, rect: Rect, text: &str, font: egui::FontId, color: Color32) {
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, text, font, color);
}

/// Formats an age as a compact relative label: "now", "5m", "3h", "2d".
pub fn relative_time(
    then: chrono::DateTime<chrono::Utc>,
    now: chrono::DateTime<chrono::Utc>,
) -> String {
    let seconds = (now - then).num_seconds().max(0);
    match seconds {
        0..60 => "now".to_owned(),
        60..3_600 => format!("{}m", seconds / 60),
        3_600..86_400 => format!("{}h", seconds / 3_600),
        86_400..604_800 => format!("{}d", seconds / 86_400),
        _ => then.format("%b %-d").to_string(),
    }
}

/// Formats a duration as "850ms", "12s", or "3m 05s".
pub fn duration_label(millis: i64) -> String {
    let millis = millis.max(0);
    if millis < 1_000 {
        format!("{millis}ms")
    } else if millis < 60_000 {
        format!("{:.1}s", millis as f64 / 1_000.0)
    } else {
        format!("{}m {:02}s", millis / 60_000, (millis / 1_000) % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use chrono::{Duration, TimeZone, Utc};

    #[test]
    fn relative_time_buckets() {
        let now = Utc.with_ymd_and_hms(2026, 3, 10, 12, 0, 0).unwrap();
        assert_eq!(relative_time(now - Duration::seconds(5), now), "now");
        assert_eq!(relative_time(now - Duration::minutes(5), now), "5m");
        assert_eq!(relative_time(now - Duration::hours(3), now), "3h");
        assert_eq!(relative_time(now - Duration::days(2), now), "2d");
        assert_eq!(relative_time(now - Duration::days(30), now), "Feb 8");
    }

    #[test]
    fn durations_read_naturally() {
        assert_eq!(duration_label(850), "850ms");
        assert_eq!(duration_label(12_340), "12.3s");
        assert_eq!(duration_label(185_000), "3m 05s");
    }

    #[test]
    fn compact_paths_keep_leaf_context_without_long_middle_segments() {
        let path = "/Users/me/Desktop/workspace/meridian/.artifacts/worktrees/integrated-pty-terminal-1209/.artifacts/manual-workspace";
        let compact = super::compact_path(path, 42);
        assert!(compact.chars().count() <= 42);
        assert!(compact.ends_with("manual-workspace"));
        assert!(compact.contains('…'));
    }

    #[test]
    fn short_paths_stay_exact() {
        assert_eq!(super::compact_path("/tmp/meridian", 42), "/tmp/meridian");
    }

    #[test]
    fn paths_with_no_middle_are_never_lengthened() {
        assert_eq!(
            super::compact_path("/a-very-long-single-folder", 10),
            "/a-very-long-single-folder"
        );
        assert_eq!(super::compact_path("/parent/leaf", 8), "/parent/leaf");
    }
}
