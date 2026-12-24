use crate::theme;
use crate::widgets::{self, Icon};
use egui::{
    Align, Context, Frame, Id, Layout, Margin, Order, Rect, RichText, Sense, Stroke, Ui, UiBuilder,
    ViewportCommand, pos2, vec2,
};

pub(crate) const SIDEBAR_WIDTH: f32 = 268.0;
const TOGGLE: f32 = 28.0;
const SLIDE_SECONDS: f32 = 0.22;
const TOGGLE_GAP: f32 = 12.0;
const BRAND_ROW_TOP: f32 = 12.0;
const CLEARANCE: f32 = 8.0;
const SHORTCUT: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::B);

#[derive(Default)]
pub(crate) struct SidebarSlide {
    animate: bool,
    controls: Option<WindowControls>,
    full_screen: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct WindowControls {
    right: f32,
    center_y: f32,
}

impl WindowControls {
    const STANDARD: Self = Self {
        right: 60.0,
        center_y: 14.0,
    };
}

impl SidebarSlide {
    pub(crate) fn openness(&mut self, ctx: &Context, top_inset: f32, open: bool) -> f32 {
        self.measure(ctx, top_inset);
        let seconds = if self.animate { SLIDE_SECONDS } else { 0.0 };
        ctx.animate_bool_with_time_and_easing(
            Id::unique("sidebar-slide"),
            open,
            seconds,
            egui::emath::easing::cubic_out,
        )
    }

    pub(crate) fn toggle(
        &mut self,
        ctx: &Context,
        top_inset: f32,
        open: bool,
        motion: theme::Motion,
    ) -> bool {
        let label = if open {
            "Collapse sidebar"
        } else {
            "Expand sidebar"
        };
        let keys = if cfg!(target_os = "macos") {
            "⌘B"
        } else {
            "Ctrl B"
        };
        let clicked = egui::Area::new(Id::unique("sidebar-toggle"))
            .order(Order::Middle)
            .fixed_pos(self.rect(top_inset).min)
            .show(ctx, |ui| {
                widgets::icon_button_with(ui, Icon::Sidebar, TOGGLE, false, label, None)
                    .on_hover_ui(|ui| widgets::shortcut_tooltip(ui, label, &[keys]))
                    .clicked()
            })
            .inner;
        let toggled = clicked || ctx.input_mut(|input| input.consume_shortcut(&SHORTCUT));
        if toggled {
            self.animate = !motion.is_reduced();
            egui::Popup::close_all(ctx);
        }
        toggled
    }
}

impl SidebarSlide {
    fn measure(&mut self, ctx: &Context, top_inset: f32) {
        if top_inset <= 0.0 {
            return;
        }
        let full_screen = ctx.input(|input| input.viewport().fullscreen.unwrap_or(false));
        if self.full_screen == Some(full_screen) && (full_screen || self.controls.is_some()) {
            return;
        }
        self.full_screen = Some(full_screen);
        self.controls = if full_screen { None } else { window_controls() };
    }

    pub(crate) fn rect(&self, top_inset: f32) -> Rect {
        toggle_rect(top_inset, self.full_screen == Some(true), self.controls)
    }
}

pub(crate) fn toggle_rect(
    top_inset: f32,
    full_screen: bool,
    controls: Option<WindowControls>,
) -> Rect {
    let size = egui::Vec2::splat(TOGGLE);
    if top_inset <= 0.0 {
        return Rect::from_min_size(pos2(8.0, BRAND_ROW_TOP), size);
    }
    let controls = controls.unwrap_or(WindowControls::STANDARD);
    if full_screen {
        return Rect::from_center_size(pos2(12.0 + TOGGLE / 2.0, top_inset / 2.0), size);
    }
    Rect::from_min_size(
        pos2(
            controls.right + TOGGLE_GAP,
            controls.center_y - TOGGLE / 2.0,
        ),
        size,
    )
}

#[cfg(target_os = "macos")]
fn window_controls() -> Option<WindowControls> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSWindowButton};

    let main = MainThreadMarker::new()?;
    let app = NSApplication::sharedApplication(main);
    let window = app.mainWindow().or_else(|| app.windows().firstObject())?;
    let zoom = window.standardWindowButton(NSWindowButton::ZoomButton)?;
    if zoom.isHidden() {
        return None;
    }
    let frame = zoom.convertRect_toView(zoom.bounds(), None);
    let height = window.frame().size.height;
    let controls = WindowControls {
        right: (frame.origin.x + frame.size.width) as f32,
        center_y: (height - frame.origin.y - frame.size.height / 2.0) as f32,
    };
    (controls.right > 0.0 && controls.center_y > 0.0).then_some(controls)
}

#[cfg(not(target_os = "macos"))]
fn window_controls() -> Option<WindowControls> {
    None
}

pub(crate) fn brand_lead(top_inset: f32) -> f32 {
    if top_inset > 0.0 { 0.0 } else { TOGGLE + 4.0 }
}

pub(crate) fn toggle_lead(toggle: Rect, row: Rect, pad: f32) -> f32 {
    if row.top() >= toggle.bottom() {
        return 0.0;
    }
    (toggle.right() + CLEARANCE - row.left() - pad).max(0.0)
}

pub(crate) fn sidebar_panel<R>(
    ui: &mut Ui,
    openness: f32,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> Option<R> {
    if openness <= 0.0 {
        return None;
    }
    let visible = SIDEBAR_WIDTH * openness;
    egui::Panel::left("sidebar")
        .exact_size(visible)
        .resizable(false)
        .frame(Frame::new().fill(theme::sidebar()))
        .show(ui, |ui| {
            let panel = ui.max_rect();
            let contents = Rect::from_min_size(
                pos2(panel.right() - SIDEBAR_WIDTH, panel.top()),
                vec2(SIDEBAR_WIDTH, panel.height()),
            );
            let mut slid = ui.new_child(
                UiBuilder::new()
                    .max_rect(contents)
                    .layout(Layout::top_down(Align::Min)),
            );
            slid.shrink_clip_rect(panel);
            Frame::new()
                .inner_margin(Margin {
                    left: 8,
                    right: 8,
                    top: 0,
                    bottom: 8,
                })
                .show(&mut slid, |ui| {
                    ui.set_min_height(ui.available_height());
                    add_contents(ui)
                })
                .inner
        })
        .inner
        .into()
}

pub(crate) fn banner(ui: &mut Ui, lead: f32) {
    Frame::new()
        .fill(theme::danger_wash())
        .stroke(Stroke::new(1.0, theme::danger().gamma_multiply(0.25)))
        .inner_margin(banner_margin(lead))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                widgets::icon(ui, Icon::Alert, widgets::ICON_INLINE, theme::danger());
                ui.label(
                    RichText::new(
                        "Lost connection to the Meridian server. Restart the app to reconnect.",
                    )
                    .font(theme::body(13.0))
                    .color(theme::text()),
                );
            });
        });
}

pub(crate) fn banner_margin(lead: f32) -> Margin {
    Margin {
        left: (BANNER_PAD + lead).round() as i8,
        right: BANNER_PAD as i8,
        top: 10,
        bottom: 10,
    }
}

pub(crate) const BANNER_PAD: f32 = 20.0;

pub(crate) fn drag_region(ui: &mut Ui, height: f32) -> Rect {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    drag_area(ui, rect, "sidebar-drag");
    rect
}

pub(crate) fn drag_area(ui: &mut Ui, rect: Rect, id: &str) {
    let response = ui.interact(rect, ui.make_persistent_id(id), Sense::click_and_drag());
    if response.drag_started() {
        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
    }
    if response.double_clicked() {
        let maximized = ui.input(|input| input.viewport().maximized.unwrap_or(false));
        ui.ctx()
            .send_viewport_cmd(ViewportCommand::Maximized(!maximized));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_toggle_centers_on_the_measured_window_controls() {
        let tahoe = WindowControls {
            right: 68.0,
            center_y: 16.0,
        };
        let rect = toggle_rect(28.0, false, Some(tahoe));
        assert_eq!(rect.center().y, 16.0);
        assert_eq!(rect.left(), 68.0 + TOGGLE_GAP);
        assert_eq!(
            toggle_rect(28.0, false, None).center().y,
            WindowControls::STANDARD.center_y
        );
        let full = toggle_rect(28.0, true, Some(tahoe));
        assert_eq!(full.left(), 12.0);
        assert_eq!(full.center().y, 14.0);
        assert_eq!(
            toggle_rect(0.0, false, Some(tahoe)).min,
            pos2(8.0, BRAND_ROW_TOP)
        );
    }

    #[test]
    fn content_moves_only_as_far_as_it_would_overlap() {
        let toggle = Rect::from_min_size(pos2(72.0, 0.0), egui::Vec2::splat(TOGGLE));
        let header = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(800.0, 52.0));
        assert_eq!(toggle_lead(toggle, header, 20.0), 72.0 + 28.0 + 8.0 - 20.0);
        let beside = Rect::from_min_size(pos2(268.0, 0.0), egui::vec2(800.0, 52.0));
        assert_eq!(toggle_lead(toggle, beside, 20.0), 0.0);
        let below = Rect::from_min_size(pos2(0.0, 40.0), egui::vec2(800.0, 52.0));
        assert_eq!(toggle_lead(toggle, below, 20.0), 0.0);
    }
}
