//! Meridian's mark.

use crate::theme;
use egui::emath::GuiRounding;
use egui::{Color32, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, Vec2, pos2, vec2};

/// Meridian mark: a disc split along a meridian, its accent half raised ahead.
/// Proportions match `design/brand/generate.py`.
pub fn logomark(ui: &mut Ui, size: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    paint_logomark(ui, rect);
    response
}

pub(crate) fn paint_logomark(ui: &Ui, rect: Rect) {
    let [primary, accent] = logomark_halves(rect, ui.pixels_per_point());
    let painter = ui.painter();
    painter.add(primary.shape(theme::text_strong()));
    painter.add(accent.shape(theme::accent()));
}

#[derive(Clone, Copy, Debug)]
struct HalfDisc {
    /// Middle of the flat edge.
    center: Pos2,
    radius: f32,
    /// -1 bulges left, 1 bulges right.
    side: f32,
}

impl HalfDisc {
    fn shape(self, color: Color32) -> Shape {
        const SEGMENTS: usize = 32;
        let points = (0..=SEGMENTS)
            .map(|i| {
                let angle = std::f32::consts::PI * (i as f32 / SEGMENTS as f32 - 0.5);
                self.center + vec2(self.side * angle.cos(), angle.sin()) * self.radius
            })
            .collect();
        Shape::convex_polygon(points, color, Stroke::NONE)
    }
}

/// The two halves of the mark in `rect`. Marks 32 points and smaller use the
/// wider small seam, and the flat edges land on physical pixels.
fn logomark_halves(rect: Rect, pixels_per_point: f32) -> [HalfDisc; 2] {
    let (step, gap) = if rect.height() <= 32.0 {
        (0.26, 0.17)
    } else {
        (0.22, 0.095)
    };
    let radius = rect.height() / (2.0 + step);
    let center = rect.center();
    let half_gap = (radius * gap / 2.0).max(0.5 / pixels_per_point);
    let edge = |x: f32| x.round_to_pixels(pixels_per_point);
    [
        HalfDisc {
            center: pos2(edge(center.x - half_gap), center.y + radius * step / 2.0),
            radius,
            side: -1.0,
        },
        HalfDisc {
            center: pos2(edge(center.x + half_gap), center.y - radius * step / 2.0),
            radius,
            side: 1.0,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    use egui::{Rect, Vec2, pos2};

    #[test]
    fn logomark_keeps_a_visible_seam_inside_its_rect() {
        for size in [16.0, 18.0, 24.0, 32.0, 40.0, 64.0] {
            for pixels_per_point in [1.0, 1.5, 2.0] {
                let rect = Rect::from_min_size(pos2(10.3, 20.7), Vec2::splat(size));
                let [left, right] = logomark_halves(rect, pixels_per_point);
                let seam = (right.center.x - left.center.x) * pixels_per_point;
                assert!(
                    seam > 0.999,
                    "{size}pt at {pixels_per_point}x: seam {seam}px"
                );
                assert!(
                    right.center.y < left.center.y,
                    "the accent half sits higher"
                );
                for half in [left, right] {
                    let bounds = Rect::from_min_max(
                        pos2(
                            half.center.x.min(half.center.x + half.side * half.radius),
                            half.center.y - half.radius,
                        ),
                        pos2(
                            half.center.x.max(half.center.x + half.side * half.radius),
                            half.center.y + half.radius,
                        ),
                    );
                    assert!(
                        rect.expand(0.5 / pixels_per_point).contains_rect(bounds),
                        "{size}pt at {pixels_per_point}x: {bounds:?} leaves {rect:?}"
                    );
                }
            }
        }
    }
}
