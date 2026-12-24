//! The bundled icons: Phosphor, Lucide and our own, all white so they tint.

use super::paint_icon;
use egui::{Color32, Response, Sense, Ui, Vec2};

/// Declares every icon with its file, so none can lack one or escape the test
/// that draws them all.
macro_rules! icons {
    ($($(#[$about:meta])* $name:ident => $file:literal,)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Icon {
            $($(#[$about])* $name,)*
        }

        impl Icon {
            #[cfg(test)]
            pub(super) const ALL: &[Self] = &[$(Self::$name,)*];

            fn source(self) -> egui::ImageSource<'static> {
                match self {
                    $(Self::$name => egui::include_image!($file),)*
                }
            }
        }
    };
}

icons! {
    ChevronRight => "../../assets/phosphor/caret-right.svg",
    ChevronDown => "../../assets/phosphor/caret-down.svg",
    ChevronUp => "../../assets/phosphor/caret-up.svg",
    ChevronLeft => "../../assets/phosphor/caret-left.svg",
    Check => "../../assets/phosphor/check.svg",
    Copy => "../../assets/phosphor/copy.svg",
    Cross => "../../assets/phosphor/x.svg",
    Plus => "../../assets/phosphor/plus.svg",
    ArrowUp => "../../assets/phosphor/arrow-up.svg",
    Stop => "../../assets/phosphor/stop.svg",
    /// Stops what the row is about, at the size of a row's icon.
    StopSolid => "../../assets/meridian/stop-solid.svg",
    Terminal => "../../assets/phosphor/terminal.svg",
    Pencil => "../../assets/meridian/pencil.svg",
    File => "../../assets/phosphor/file-text.svg",
    Paperclip => "../../assets/phosphor/paperclip.svg",
    Search => "../../assets/phosphor/magnifying-glass.svg",
    Globe => "../../assets/phosphor/globe-simple.svg",
    Sliders => "../../assets/phosphor/sliders-horizontal.svg",
    Wrench => "../../assets/phosphor/wrench.svg",
    List => "../../assets/meridian/checklist.svg",
    Alert => "../../assets/phosphor/warning.svg",
    Folder => "../../assets/phosphor/folder-simple.svg",
    Dots => "../../assets/phosphor/dots-three.svg",
    Shield => "../../assets/meridian/shield-check.svg",
    Hand => "../../assets/meridian/hand.svg",
    LockKeyhole => "../../assets/phosphor/lock-keyhole.svg",
    Question => "../../assets/phosphor/question.svg",
    Image => "../../assets/phosphor/image.svg",
    Download => "../../assets/phosphor/download-simple.svg",
    Branch => "../../assets/meridian/branch.svg",
    Code => "../../assets/phosphor/code.svg",
    Brain => "../../assets/phosphor/brain.svg",
    LockOpen => "../../assets/meridian/lock-open.svg",
    Steer => "../../assets/phosphor/arrow-bend-up-right.svg",
    Archive => "../../assets/phosphor/archive.svg",
    Queue => "../../assets/phosphor/stack-plus.svg",
    Undo => "../../assets/phosphor/arrow-counter-clockwise.svg",
    Command => "../../assets/phosphor/command.svg",
    Chat => "../../assets/phosphor/chat-circle.svg",
    Trash => "../../assets/phosphor/trash.svg",
    Gear => "../../assets/phosphor/gear-six.svg",
    Palette => "../../assets/phosphor/palette.svg",
    Sun => "../../assets/phosphor/sun.svg",
    Moon => "../../assets/phosphor/moon.svg",
    Sidebar => "../../assets/phosphor/sidebar-rounded.svg",
    Monitor => "../../assets/phosphor/monitor.svg",
    /// One agent.
    Bot => "../../assets/lucide/bot.svg",
    /// Agents that work for another.
    Agents => "../../assets/lucide/network.svg",
    PullRequest => "../../assets/phosphor/git-pull-request.svg",
    Refresh => "../../assets/phosphor/arrow-clockwise.svg",
}

pub(crate) const ICON_INDICATOR: f32 = 12.0;
pub(crate) const ICON_INLINE: f32 = 14.0;
pub(crate) const ICON_LABEL: f32 = 16.0;
pub(crate) const ICON_TOOLBAR: f32 = 18.0;

pub fn icon(ui: &mut Ui, icon: Icon, size: f32, color: Color32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    paint_icon(ui, rect, icon, color);
    response
}

pub(crate) fn icon_image(icon: Icon) -> egui::Image<'static> {
    egui::Image::new(icon.source())
}

#[cfg(test)]
mod tests {
    use super::*;

    use egui::{Color32, Rect, Shape, Vec2, pos2, vec2};

    #[test]
    fn icons_rasterize_at_the_painted_size_without_clipping() {
        let icons = Icon::ALL;
        for scale in [1.0, 2.0] {
            let ctx = egui::Context::default();
            egui_extras::install_image_loaders(&ctx);
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1600.0, 200.0))),
                ..Default::default()
            };
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(scale);
            let sizes = [12.0, 14.0, 16.0, 18.0];
            let mut output = ctx.run_ui(input, |ui| {
                for size in sizes {
                    ui.horizontal(|ui| {
                        for &glyph in icons {
                            icon(ui, glyph, size, Color32::WHITE);
                        }
                    });
                }
            });
            let textures = std::mem::take(&mut output.textures_delta.set);
            output.textures_delta.clear();
            let painted: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|shape| {
                    let Shape::Rect(rect) = &shape.shape else {
                        return None;
                    };
                    let brush = rect.brush.as_ref()?;
                    assert!(shape.clip_rect.contains_rect(rect.rect));
                    Some((rect.rect, brush.fill_texture_id))
                })
                .collect();
            assert_eq!(painted.len(), icons.len() * sizes.len());
            for ((rect, id), (size, glyph)) in painted.into_iter().zip(
                sizes
                    .into_iter()
                    .flat_map(|size| icons.iter().map(move |glyph| (size, *glyph))),
            ) {
                let px = (size * scale) as usize;
                let info = format!("{glyph:?}, {size} pt at {scale}×");
                assert_eq!(rect.size() * scale, Vec2::splat(px as f32), "{info}");
                assert_eq!(
                    rect.min.to_vec2() * scale,
                    (rect.min.to_vec2() * scale).round(),
                    "{info}"
                );
                let texture = &textures[&id][0];
                let egui::ImageData::Color(image) = &texture.image;
                assert_eq!(image.size, [px, px], "{info}");
                let mut ink = Rect::NOTHING;
                for (i, pixel) in image.pixels.iter().enumerate() {
                    let (x, y) = (i % px, i / px);
                    if pixel.a() >= 192 {
                        assert!(
                            x > 0 && y > 0 && x + 1 < px && y + 1 < px,
                            "{info} clips at raster edge"
                        );
                    }
                    if pixel.a() >= 128 {
                        ink.extend_with(pos2(x as f32 + 0.5, y as f32 + 0.5));
                    }
                }
                assert!(
                    ink.is_finite() && ink.size().max_elem() + 1.0 >= px as f32 * 0.45,
                    "{info} has too little ink: {ink:?}"
                );
                assert!(
                    (ink.center().to_vec2() - Vec2::splat(px as f32 / 2.0))
                        .abs()
                        .max_elem()
                        <= px as f32 * 0.12,
                    "{info} is off-center: {ink:?}"
                );
            }
        }
    }
}
