//! Pills, keycaps and shortcut tooltips.

use super::icons::Icon;
use super::{paint_icon, single_line};
use crate::theme;
use egui::emath::GuiRounding;
use egui::{
    Color32, CornerRadius, Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2,
};

pub fn pill(ui: &mut Ui, text: &str, fg: Color32, bg: Color32) -> Response {
    let galley = single_line(
        ui,
        text,
        theme::medium(11.5),
        fg,
        ui.available_width().min(160.0) - 12.0,
    );
    let elided = galley.elided;
    let size = vec2(galley.size().x + 12.0, 20.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme::RADIUS_SM), bg);
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, fg);
    if elided {
        response.on_hover_text(text)
    } else {
        response
    }
}

/// Keyboard shortcut drawn as a small keycap, such as "⌘N" or "⇧ ↵".
pub fn keycap(ui: &mut Ui, keys: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(keycap_size(ui, keys), Sense::hover());
    paint_keycap(ui, rect, keys);
    response
}

pub(crate) fn keycap_size(ui: &Ui, keys: &str) -> Vec2 {
    vec2((key_parts(ui, keys).1 + 10.0).max(18.0).ceil(), 18.0)
}

pub(crate) fn paint_keycap(ui: &Ui, rect: Rect, keys: &str) {
    ui.painter().rect(
        rect,
        CornerRadius::same(4),
        theme::surface(),
        Stroke::new(1.0, theme::border_strong()),
        StrokeKind::Inside,
    );
    ui.painter().hline(
        rect.x_range().shrink(3.0),
        rect.bottom() - 1.5,
        Stroke::new(1.0, theme::border()),
    );
    let (parts, width) = key_parts(ui, keys);
    let ppp = ui.pixels_per_point();
    let y = rect.center().y - 0.5;
    let mut x = rect.center().x - width / 2.0;
    for part in parts {
        match part {
            KeyPart::Command => {
                // Centered on the caps, which sit half a point below the line box.
                let min = pos2(x, y + 0.5 - COMMAND_GLYPH / 2.0).round_to_pixels(ppp);
                paint_icon(
                    ui,
                    Rect::from_min_size(min, Vec2::splat(COMMAND_GLYPH)),
                    Icon::Command,
                    theme::text_muted(),
                );
                x += COMMAND_GLYPH + COMMAND_GAP;
            }
            KeyPart::Text(galley) => {
                let advance = galley.size().x;
                ui.painter().galley(
                    pos2(x, y - galley.size().y / 2.0),
                    galley,
                    theme::text_muted(),
                );
                x += advance;
            }
        }
    }
}

/// Geist has no ⌘, and the fallback font's glyph fills its whole em box so
/// it touches the next key. The command key is drawn as the Phosphor glyph
/// instead; at this size its ink matches the cap height of the keycap text.
const COMMAND_GLYPH: f32 = 11.0;

/// The glyph's own margin plus the next letter's side bearing already leave
/// about 2pt of ink gap, so the boxes overlap slightly.
const COMMAND_GAP: f32 = -0.5;

enum KeyPart {
    Command,
    Text(std::sync::Arc<egui::Galley>),
}

fn key_parts(ui: &Ui, keys: &str) -> (Vec<KeyPart>, f32) {
    let mut parts = vec![];
    let mut width = 0.0;
    for (index, text) in keys.split('⌘').enumerate() {
        if index > 0 {
            parts.push(KeyPart::Command);
            width += COMMAND_GLYPH;
        }
        if !text.is_empty() {
            if index > 0 {
                width += COMMAND_GAP;
            }
            let galley = ui.painter().layout_no_wrap(
                text.to_owned(),
                theme::medium(11.0),
                theme::text_muted(),
            );
            width += galley.size().x;
            parts.push(KeyPart::Text(galley));
        }
    }
    (parts, width)
}

/// Hover text that ends in keycaps, for controls with a shortcut.
pub(crate) fn shortcut_tooltip(ui: &mut Ui, text: &str, shortcuts: &[&str]) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(text);
        for (index, keys) in shortcuts.iter().enumerate() {
            if index > 0 {
                ui.label("or");
            }
            keycap(ui, keys);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    use egui::{Rect, Shape, Vec2};

    #[test]
    fn keycaps_draw_the_command_key_as_a_glyph_beside_its_letter() {
        let ctx = egui::Context::default();
        egui_extras::install_image_loaders(&ctx);
        let mut cap = Rect::NOTHING;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            crate::theme::install(ui.ctx());
            cap = keycap(ui, "⌘N").rect;
        });
        output.textures_delta.clear();
        let glyph = output
            .shapes
            .iter()
            .find_map(|entry| match &entry.shape {
                Shape::Rect(rect) if rect.brush.is_some() => Some(rect.rect),
                _ => None,
            })
            .expect("the command key is painted as an icon");
        let letter = output
            .shapes
            .iter()
            .find_map(|entry| match &entry.shape {
                Shape::Text(text) => Some(text),
                _ => None,
            })
            .expect("the letter is painted as text");
        assert_eq!(
            letter.galley.job.text, "N",
            "⌘ must not fall back to a font"
        );
        assert_eq!(glyph.size(), Vec2::splat(COMMAND_GLYPH));
        assert!(cap.contains_rect(glyph) && cap.contains(letter.pos));
        assert!(letter.pos.x >= glyph.right() + COMMAND_GAP - 0.01);
        let content = letter.pos.x + letter.galley.size().x - glyph.left();
        assert!((cap.center().x - (glyph.left() + content / 2.0)).abs() <= 0.5);
    }
}
