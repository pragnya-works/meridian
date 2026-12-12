//! The pixel field behind the thumb at a model's highest reasoning levels.
//! Cells light one by one outward from the thumb, then twinkle in place.

use crate::theme;
use egui::{Color32, CornerRadius, Painter, Rect, pos2, vec2};

const PITCH: f32 = 4.5;
const CELL: f32 = 3.0;
const ROWS: u32 = 6;
/// Seconds the light takes to run from the thumb to the far end.
const SWEEP: f32 = 0.7;
/// How far one cell's ignition can trail its column.
const SCATTER: f32 = 0.25;
/// Seconds a cell takes to come up once it ignites.
const RISE: f32 = 0.18;

/// A stable value in `0..1` for one cell, so each keeps its own rhythm.
fn noise(column: u32, row: u32, salt: u32) -> f32 {
    let mut x = column
        .wrapping_mul(0x9E37_79B9)
        .wrapping_add(row.wrapping_mul(0x85EB_CA6B))
        .wrapping_add(salt.wrapping_mul(0xC2B2_AE35));
    x ^= x >> 15;
    x = x.wrapping_mul(0x2C1B_3C6D);
    x ^= x >> 13;
    (x >> 8) as f32 / (1u32 << 24) as f32
}

pub(crate) struct Field {
    /// Where the light comes from: the thumb's centre.
    pub head: f32,
    /// How much of the track left of the head the light covers, `0..=1`.
    pub reach: f32,
    /// Overall brightness, `0..=1`.
    pub strength: f32,
    /// Seconds since the field caught.
    pub age: f32,
    /// Holds every cell lit and motionless.
    pub still: bool,
}

/// Paints the field inside `track`, clear of its rounded corners.
pub(crate) fn paint(painter: &Painter, track: Rect, radius: f32, field: &Field) {
    let span = (field.head - track.left()) * field.reach;
    if span <= 0.0 || field.strength <= 0.0 {
        return;
    }
    let inner = track.shrink(1.0);
    let top = inner.center().y - (ROWS as f32 * PITCH - (PITCH - CELL)) / 2.0;
    let columns = (span / PITCH).ceil() as u32;
    for column in 0..columns {
        let x = field.head - (column + 1) as f32 * PITCH;
        let distance = (column as f32 * PITCH / span).min(1.0);
        for row in 0..ROWS {
            let cell = Rect::from_min_size(pos2(x, top + row as f32 * PITCH), vec2(CELL, CELL));
            if !inside_rounded(inner, radius - 1.0, cell) {
                continue;
            }
            let lit = if field.still {
                1.0
            } else {
                let ignites = distance * SWEEP + noise(column, row, 1) * SCATTER;
                ((field.age - ignites) / RISE).clamp(0.0, 1.0)
            };
            // Far from the thumb fewer cells catch at all.
            if lit == 0.0 || noise(column, row, 2) > 1.15 - distance {
                continue;
            }
            let twinkle = if field.still {
                0.6
            } else {
                let speed = 1.5 + noise(column, row, 3) * 3.5;
                let phase = noise(column, row, 4) * std::f32::consts::TAU;
                0.5 + 0.5 * (field.age * speed + phase).sin()
            };
            let heat = (1.0 - distance).powf(0.7);
            // A cell flares as it catches, then settles into its twinkle.
            let since = field.age - distance * SWEEP - noise(column, row, 1) * SCATTER;
            let flare = if field.still {
                0.0
            } else {
                (1.0 - (since - RISE).abs() / RISE).max(0.0) * 0.5
            };
            let alpha = (field.strength * lit * heat * (0.55 + 0.45 * twinkle + flare)).min(1.0);
            if alpha < 0.03 {
                continue;
            }
            painter.rect_filled(
                cell,
                CornerRadius::ZERO,
                cell_color(distance, noise(column, row, 5)).gamma_multiply(alpha),
            );
        }
    }
}

/// Accent cells, running to ink right at the thumb where the light is born.
fn cell_color(distance: f32, variety: f32) -> Color32 {
    // Mostly the accent, with a few cells running hot.
    let base = theme::accent().lerp_to_gamma(theme::accent_strong(), variety.powi(3));
    base.lerp_to_gamma(theme::text_strong(), (1.0 - distance * 6.0).max(0.0) * 0.7)
}

fn inside_rounded(track: Rect, radius: f32, cell: Rect) -> bool {
    if !track.contains_rect(cell) {
        return false;
    }
    let centre = cell.center();
    let core = track.shrink(radius);
    let nearest = pos2(
        centre.x.clamp(core.left(), core.right()),
        centre.y.clamp(core.top(), core.bottom()),
    );
    centre.distance(nearest) <= radius
}

#[cfg(test)]
mod tests {
    use super::{inside_rounded, noise};
    use egui::{Rect, pos2, vec2};

    #[test]
    fn noise_is_stable_and_stays_in_range() {
        for column in 0..80 {
            for row in 0..6 {
                let value = noise(column, row, 3);
                assert!((0.0..1.0).contains(&value), "{value}");
                assert_eq!(value, noise(column, row, 3));
            }
        }
    }

    #[test]
    fn cells_stay_off_the_rounded_corners() {
        let track = Rect::from_min_size(pos2(0.0, 0.0), vec2(100.0, 28.0));
        let cell = |x, y| Rect::from_min_size(pos2(x, y), vec2(3.0, 3.0));
        assert!(!inside_rounded(track, 8.0, cell(0.0, 0.0)));
        assert!(!inside_rounded(track, 8.0, cell(97.0, 25.0)));
        assert!(inside_rounded(track, 8.0, cell(0.0, 12.0)));
        assert!(inside_rounded(track, 8.0, cell(50.0, 0.0)));
        assert!(!inside_rounded(track, 8.0, cell(99.0, 12.0)));
    }
}
