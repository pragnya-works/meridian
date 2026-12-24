//! Segmented controls and menus.

use super::icons::{ICON_INLINE, Icon};
use super::{ease, focus_ring, hand_on_hover, paint_icon};
use crate::theme;
use egui::{
    Align2, Color32, CornerRadius, Frame, Margin, Rect, Response, Role, Sense, Stroke, StrokeKind,
    Ui, Vec2, WidgetInfo, pos2, vec2,
};

/// A row of mutually exclusive options. The highlight slides to the chosen
/// one instead of jumping. Returns the index the user picked, if any.
pub fn segmented(ui: &mut Ui, id: egui::Id, options: &[&str], selected: usize) -> Option<usize> {
    segmented_sized(ui, id, options, selected, 32.0)
}

/// A segmented control `height` tall, for bars shorter than a row.
pub(crate) fn segmented_sized(
    ui: &mut Ui,
    id: egui::Id,
    options: &[&str],
    selected: usize,
    height: f32,
) -> Option<usize> {
    const INSET: f32 = 3.0;
    let galleys = options
        .iter()
        .map(|label| {
            ui.painter()
                .layout_no_wrap((*label).to_owned(), theme::medium(12.5), theme::text())
        })
        .collect::<Vec<_>>();
    let segment = galleys
        .iter()
        .map(|galley| galley.size().x + 28.0)
        .fold(0.0, f32::max);
    let (rect, _) = ui.allocate_exact_size(
        vec2(segment * options.len() as f32 + INSET * 2.0, height),
        Sense::hover(),
    );
    ui.painter().rect(
        rect,
        CornerRadius::same(theme::RADIUS),
        theme::code(),
        Stroke::new(1.0, theme::border()),
        StrokeKind::Inside,
    );
    let slot = |index: usize| {
        Rect::from_min_size(
            pos2(
                rect.left() + INSET + segment * index as f32,
                rect.top() + INSET,
            ),
            vec2(segment, height - INSET * 2.0),
        )
    };
    let x = ui
        .ctx()
        .animate_value_with_time(id.with("indicator"), slot(selected).left(), 0.22);
    let indicator = Rect::from_min_size(pos2(x, slot(selected).top()), slot(selected).size());
    ui.painter().rect(
        indicator,
        CornerRadius::same(theme::RADIUS - INSET as u8 + 1),
        theme::surface_hover(),
        Stroke::new(1.0, theme::border_strong()),
        StrokeKind::Inside,
    );
    ui.painter().hline(
        indicator.x_range().shrink(6.0),
        indicator.top() + 1.5,
        Stroke::new(1.0, Color32::from_white_alpha(10)),
    );
    let mut picked = None;
    for (index, galley) in galleys.into_iter().enumerate() {
        let response = ui.interact(slot(index), id.with(index), Sense::click());
        response.widget_info(|| {
            WidgetInfo::selected(
                Role::Button,
                ui.is_enabled(),
                index == selected,
                options[index],
            )
        });
        let hover = ease(ui, response.id.with("hover"), response.hovered());
        let active = ease(ui, response.id.with("active"), index == selected);
        let color = theme::text_muted()
            .lerp_to_gamma(theme::text(), hover)
            .lerp_to_gamma(theme::text_strong(), active);
        ui.painter()
            .galley(slot(index).center() - galley.size() / 2.0, galley, color);
        focus_ring(ui, &response, theme::RADIUS - INSET as u8);
        hand_on_hover(ui, &response);
        if response.clicked() && index != selected {
            picked = Some(index);
        }
    }
    picked
}

/// Floating surface for menus and popovers.
pub fn menu_frame() -> Frame {
    Frame::new()
        .fill(theme::raised())
        .stroke(Stroke::new(1.0_f32, theme::border_strong()))
        .corner_radius(CornerRadius::same(theme::RADIUS_LG))
        .inner_margin(Margin::same(4))
        .shadow(theme::popup_shadow())
}

/// One action row in a menu: optional icon and a label.
pub fn menu_item(ui: &mut Ui, icon: Option<Icon>, label: &str, color: Color32) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), label));
    let hover = ease(
        ui,
        response.id.with("hover"),
        response.hovered() || response.has_focus(),
    );
    ui.painter().rect_filled(
        rect,
        CornerRadius::same(theme::RADIUS),
        Color32::TRANSPARENT.lerp_to_gamma(theme::surface_hover(), hover),
    );
    let mut x = rect.left() + 10.0;
    if let Some(icon) = icon {
        paint_icon(
            ui,
            Rect::from_center_size(
                pos2(x + ICON_INLINE / 2.0, rect.center().y),
                Vec2::splat(ICON_INLINE),
            ),
            icon,
            theme::text_muted().lerp_to_gamma(color, hover),
        );
        x += ICON_INLINE + 10.0;
    }
    ui.painter().text(
        pos2(x, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        theme::body(13.0),
        color,
    );
    hand_on_hover(ui, &response);
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme;

    use egui::vec2;

    #[test]
    fn segmented_controls_pick_with_the_pointer_and_slide_their_indicator() {
        use egui_kittest::kittest::Queryable;

        let mut styled = false;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(vec2(400.0, 80.0))
            .build_ui_state(
                move |ui, selected: &mut usize| {
                    if !styled {
                        theme::install(ui.ctx());
                        styled = true;
                        ui.ctx().request_discard("installing fonts");
                        return;
                    }
                    let id = ui.make_persistent_id("segments");
                    if let Some(index) = segmented(ui, id, &["One", "Two"], *selected) {
                        *selected = index;
                    }
                },
                0,
            );
        harness.get_by_label("Two").click();
        harness.run();
        assert_eq!(*harness.state(), 1);
        harness.get_by_label("Two").click();
        harness.run();
        assert_eq!(
            *harness.state(),
            1,
            "the current option is not picked again"
        );
    }
}
