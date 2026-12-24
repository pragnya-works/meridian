//! Draws the palette over the window.

use super::entries::{Entry, Section, Typed};
use super::{Outcome, Palette, Press};
use crate::emoji::cluster::{Editable, Field};
use crate::model::{AppModel, ConnectionState};
use crate::theme;
use crate::widgets::{self, Icon};
use egui::{
    Align2, Color32, Context, FontId, Id, Margin, RichText, Ui, pos2, style::ScrollAnimation, vec2,
};
use meridian_core::search::MAX_QUERY_BYTES;

const WIDTH: f32 = 600.0;
/// From the top of the window, so the list grows downward as matches arrive.
const TOP: f32 = 72.0;
const LIST_HEIGHT: f32 = 416.0;
const ROW: f32 = 32.0;
/// A row with an excerpt under its title.
const EXCERPT_ROW: f32 = 48.0;
/// From a row's leading edge to its text, past the icon.
const LABEL_X: f32 = 24.0;
const DETAIL_WIDTH: f32 = 180.0;

impl Palette {
    /// Draws the palette and applies `presses`. Returns what was picked.
    pub(crate) fn show(
        &mut self,
        ctx: &Context,
        model: &AppModel,
        presses: &[Press],
    ) -> Option<Outcome> {
        let screen = ctx.content_rect().size();
        let width = WIDTH.min(screen.x - 48.0);
        let id = Id::unique("command-palette");
        let modal = egui::Modal::new(id)
            .area(egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, [0.0, TOP]))
            .frame(
                widgets::menu_frame()
                    .corner_radius(theme::RADIUS_XL)
                    .inner_margin(Margin::same(8)),
            )
            .show(ctx, |ui| {
                ui.set_width(width);
                if self.field(ui) {
                    self.selected = None;
                    self.reveal = true;
                }
                let typed = Typed::parse(&self.query);
                let sections = self.sections(model, &typed);
                let rows = sections
                    .iter()
                    .flat_map(|section| &section.entries)
                    .collect::<Vec<_>>();
                let picked = self.steer(presses, &rows);
                let connected = model.connection == ConnectionState::Connected;
                let note = self.note(&typed, connected, rows.len());
                let height = LIST_HEIGHT.min(screen.y - TOP - 120.0);
                let clicked = self.list(ui, &sections, note, height);
                picked.or(clicked)
            });
        let outside = modal.backdrop_response.clicked().then_some(Outcome::Close);
        modal.inner.or(outside)
    }

    /// The query field, which keeps the keyboard while the palette is open.
    /// Returns whether the query changed.
    fn field(&mut self, ui: &mut Ui) -> bool {
        let response = ui
            .horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                ui.add_space(8.0);
                widgets::icon(ui, Icon::Search, widgets::ICON_LABEL, theme::text_muted());
                let mut text = Editable(&mut self.query);
                let field = widgets::bar_text(&mut text, "Search threads, messages and actions")
                    .id_salt("palette-query")
                    .font(theme::body(14.0))
                    .desired_width(ui.available_width() - 8.0);
                ui.add(Field(field))
            })
            .inner;
        if !response.has_focus() {
            response.request_focus();
        }
        if response.changed() {
            self.query
                .truncate(self.query.floor_char_boundary(MAX_QUERY_BYTES));
        }
        ui.add_space(4.0);
        ui.separator();
        response.changed()
    }

    fn list(
        &mut self,
        ui: &mut Ui,
        sections: &[Section],
        note: Option<String>,
        height: f32,
    ) -> Option<Outcome> {
        let mut picked = None;
        let reveal = std::mem::take(&mut self.reveal);
        let moved = ui.input(|input| input.pointer.is_moving());
        egui::ScrollArea::vertical()
            .id_salt("palette-list")
            .max_height(height)
            // Or the list could only ever be as tall as it was last frame.
            .min_scrolled_height(height)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for section in sections {
                    let heading = heading(ui, section.heading);
                    for (index, entry) in section.entries.iter().enumerate() {
                        let selected = self.selected.as_ref() == Some(&entry.target);
                        let response = row(ui, entry, selected);
                        if selected && reveal {
                            // The first row of a section brings its heading.
                            let shown = if index == 0 {
                                heading.union(response.rect)
                            } else {
                                response.rect
                            };
                            ui.scroll_to_rect_animation(shown, None, ScrollAnimation::none());
                        }
                        // A pointer at rest must not take the highlight as
                        // rows move under it.
                        if moved && response.hovered() {
                            self.selected = Some(entry.target.clone());
                        }
                        if response.clicked() {
                            picked = Some(Outcome::Run(entry.target.clone()));
                        }
                    }
                }
                if let Some(note) = note {
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(note)
                                .font(theme::body(12.0))
                                .color(theme::text_muted()),
                        );
                    });
                    ui.add_space(8.0);
                }
            });
        picked
    }
}

fn heading(ui: &mut Ui, text: &str) -> egui::Rect {
    let top = ui.cursor().top();
    ui.add_space(8.0);
    let label = ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.label(
            RichText::new(text)
                .font(theme::medium(11.0))
                .color(theme::text_faint()),
        );
    });
    ui.add_space(4.0);
    label.response.rect.with_min_y(top)
}

fn row(ui: &mut Ui, entry: &Entry, selected: bool) -> egui::Response {
    let height = if entry.excerpt.is_some() {
        EXCERPT_ROW
    } else {
        ROW
    };
    let label = match (&entry.excerpt, entry.detail.is_empty()) {
        (Some(excerpt), _) => format!("{}: {excerpt}", entry.title),
        (None, true) => entry.title.clone(),
        (None, false) => format!("{}, {}", entry.title, entry.detail),
    };
    let (response, ()) = widgets::row(ui, selected, height, &label, |ui, _| {
        let rect = ui.max_rect();
        let line = if entry.excerpt.is_some() {
            rect.with_max_y(rect.top() + 28.0)
        } else {
            rect
        };
        widgets::paint_icon(
            ui,
            egui::Rect::from_center_size(
                pos2(rect.left() + widgets::ICON_INLINE / 2.0, line.center().y),
                egui::Vec2::splat(widgets::ICON_INLINE),
            ),
            entry.icon,
            theme::text_muted(),
        );
        let mut right = rect.right();
        if let Some(shortcut) = entry.target.shortcut() {
            let size = widgets::keycap_size(ui, shortcut.label());
            let keys = egui::Rect::from_min_size(
                pos2(right - size.x, line.center().y - size.y / 2.0),
                size,
            );
            widgets::paint_keycap(ui, keys, shortcut.label());
            right = keys.left() - 8.0;
        }
        if !entry.detail.is_empty() {
            let detail = widgets::single_line(
                ui,
                &entry.detail,
                theme::body(12.0),
                theme::text_faint(),
                DETAIL_WIDTH.min(rect.width() / 3.0),
            );
            right -= detail.size().x;
            paint(ui, pos2(right, line.center().y), detail);
            right -= 12.0;
        }
        let text =
            |ui: &mut Ui, text: &str, font: FontId, color: Color32, center: f32, end: f32| {
                let left = rect.left() + LABEL_X;
                let galley = widgets::single_line(ui, text, font, color, end - left);
                paint(ui, pos2(left, center), galley);
            };
        let color = if selected {
            theme::text_strong()
        } else {
            theme::text()
        };
        text(
            ui,
            &entry.title,
            theme::body(13.0),
            color,
            line.center().y,
            right,
        );
        if let Some(excerpt) = &entry.excerpt {
            text(
                ui,
                excerpt,
                theme::body(12.0),
                theme::text_muted(),
                rect.bottom() - 14.0,
                rect.right(),
            );
        }
    });
    response
}

/// Paints `galley` with its left edge and middle at `at`.
fn paint(ui: &Ui, at: egui::Pos2, galley: std::sync::Arc<egui::Galley>) {
    let top = at - vec2(0.0, galley.size().y / 2.0);
    ui.painter().galley(top, galley, theme::text());
}
