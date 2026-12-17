//! Drawing the popover: placement against its button, the field with its
//! ghosted completion, the list, and the keys taken before the field.

use super::{Popover, Row};
use crate::add_project::paint::{
    FIELD, FOOTER, GLYPH, GLYPH_GAP, LIST_PAD, ROW, browse_row, folder_row, footer,
    paint_field_ring, problem_bar, quiet_line, section,
};
use crate::add_project::{Origin, Pick, abbreviate};
use crate::client::ClientCommand;
use crate::emoji::cluster::{self, Editable};
use crate::model::{AppModel, ConnectionState};
use crate::theme;
use crate::widgets::{self, Icon};
use egui::text::CCursor;
use egui::{
    Context, CornerRadius, EventFilter, Frame, Id, Key, Margin, Modifiers, Order, Rect, RichText,
    Sense, Stroke, Ui, UiBuilder, Vec2, pos2, vec2,
};
use meridian_server::workspace_files::folders::{FolderListing, MAX_MATCHES, MAX_RECENT};

const WIDTH: f32 = 340.0;
/// The most rows any listing shows: completions, or the folder panel's row,
/// the recent section's caption and the recent repositories.
const MAX_ROWS: usize = if MAX_MATCHES > MAX_RECENT + 2 {
    MAX_MATCHES
} else {
    MAX_RECENT + 2
};
/// Where the popover sits against the sidebar's add button.
const HANG_LEFT: f32 = 16.0;
const HANG_GAP: f32 = 6.0;
const RISE: f32 = 6.0;
const OPEN_TIME: f32 = 0.16;
const PLACEHOLDER: &str = "Paste a path or type ~/ to find a folder";
/// The field's accessible name; the placeholder goes once text is typed.
const FIELD_LABEL: &str = "Folder path";

impl Popover {
    /// Draws one frame. Returns what was picked, and whether to close.
    pub(in crate::add_project) fn show(
        &mut self,
        context: &Context,
        anchor: Option<Rect>,
        model: &AppModel,
        outbox: &mut Vec<ClientCommand>,
    ) -> (Option<Pick>, bool) {
        let id = Id::unique("add-project-popover");
        let shown = if self.still {
            1.0
        } else {
            let t = context.animate_bool_with_time(id.with("open"), !self.fresh, OPEN_TIME);
            1.0 - (1.0 - t).powi(3)
        };
        if self.fresh {
            self.fresh = false;
            context.request_repaint();
        }
        let screen = context.content_rect();
        let (trigger, origin) = match (self.origin, anchor) {
            (Origin::Sidebar, Some(anchor)) => (
                Some(anchor),
                pos2(anchor.left() - HANG_LEFT, anchor.bottom() + HANG_GAP),
            ),
            (Origin::Below(button), _) => (
                Some(button),
                pos2(
                    button.center().x - WIDTH / 2.0,
                    button.bottom() + HANG_GAP + 2.0,
                ),
            ),
            (Origin::Sidebar, None) => (
                None,
                pos2(screen.center().x - WIDTH / 2.0, screen.top() + 72.0),
            ),
        };
        let x = origin.x.clamp(
            screen.left() + 8.0,
            (screen.right() - WIDTH - 8.0).max(screen.left() + 8.0),
        );
        // Below its button when it fits, above it when it would run off the
        // window. The height is last frame's; a frame drawn with a stale one
        // is discarded, so the popover never shows in the wrong place.
        let height = self.rect.map_or(0.0, |rect| rect.height());
        let tallest = FIELD + 2.0 * LIST_PAD + (MAX_ROWS as f32) * ROW + FOOTER + 2.0;
        let above = *self
            .above
            .get_or_insert(trigger.is_some() && origin.y + tallest > screen.bottom() - 8.0);
        let y = match trigger {
            Some(trigger) if above => (trigger.top() - HANG_GAP - height).max(screen.top() + 8.0),
            _ => origin.y,
        };
        let pos = pos2(x, y + RISE * (1.0 - shown)).round();

        let pressed_outside = context.input(|input| {
            input.pointer.any_pressed()
                && input.pointer.interact_pos().is_some_and(|pointer| {
                    !self.rect.is_some_and(|rect| rect.contains(pointer))
                        && !trigger.is_some_and(|rect| rect.contains(pointer))
                })
        });
        if pressed_outside {
            return (None, true);
        }

        let mut pick = None;
        let mut close = false;
        let area = egui::Area::new(id)
            .order(Order::Foreground)
            .fixed_pos(pos)
            .constrain(false)
            .show(context, |ui| {
                ui.multiply_opacity(shown);
                Frame::new()
                    .fill(theme::raised())
                    .stroke(Stroke::new(1.0, theme::border_strong()))
                    .corner_radius(CornerRadius::same(theme::RADIUS_LG))
                    .shadow(theme::popup_shadow())
                    .show(ui, |ui| {
                        ui.set_width(WIDTH - 2.0);
                        ui.spacing_mut().item_spacing = Vec2::ZERO;
                        let (picked, closed) = self.contents(ui, model, outbox);
                        pick = picked;
                        close = closed;
                    });
            });
        let measured = area.response.rect;
        let stale = self
            .rect
            .is_none_or(|rect| above && (rect.height() - measured.height()).abs() > 0.5);
        if stale {
            context.request_discard("the add-project popover measured itself");
        }
        self.rect = Some(measured);
        (pick, close)
    }

    fn contents(
        &mut self,
        ui: &mut Ui,
        model: &AppModel,
        outbox: &mut Vec<ClientCommand>,
    ) -> (Option<Pick>, bool) {
        // Escape closes it wherever focus went inside it, such as a link.
        if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
            return (None, true);
        }
        let connected = model.connection == ConnectionState::Connected;
        let field_id = Id::unique("add-project-field");
        let keys = Keys::take(ui, field_id, self.focus);
        let before = self.query.clone();
        let (field_rect, field) = self.field(ui, field_id);
        if self.query != before {
            self.problem = None;
            self.submit_on_answer = false;
            self.request(model, outbox);
        }
        self.navigate(ui, field_id, &keys, model, outbox);
        self.paint_ghost(ui, &field);
        ui.painter().hline(
            field_rect.x_range(),
            field_rect.bottom() - 0.5,
            Stroke::new(1.0, theme::border()),
        );
        if self.problem.is_some() {
            paint_field_ring(ui, field_rect);
        }

        let mut pick = self.body(ui, field_id, connected, model, outbox);
        footer(ui, connected);
        if keys.enter && connected && pick.is_none() {
            pick = self.enter();
        }
        if self.submit_on_answer && self.current() {
            self.submit_on_answer = false;
            pick = self.enter();
        }
        (pick, false)
    }

    /// Moves the highlight with the arrows, and completes it with Tab.
    fn navigate(
        &mut self,
        ui: &Ui,
        field_id: Id,
        keys: &Keys,
        model: &AppModel,
        outbox: &mut Vec<ClientCommand>,
    ) {
        let count = self.rows().len();
        if count > 0 {
            if keys.down {
                self.highlight = (self.highlight + 1) % count;
            }
            if keys.up {
                self.highlight = (self.highlight + count - 1) % count;
            }
        }
        self.highlight = self.highlight.min(count.saturating_sub(1));
        if !keys.tab {
            return;
        }
        let folder = match self.rows().get(self.highlight) {
            Some(Row::Folder(folder)) => Some((*folder).clone()),
            _ => None,
        };
        if let Some(folder) = folder
            && self.complete(&folder)
        {
            self.set_cursor_to_end(ui, field_id);
            self.request(model, outbox);
        }
    }

    /// The problem bar while one is shown, else the list.
    fn body(
        &mut self,
        ui: &mut Ui,
        field_id: Id,
        connected: bool,
        model: &AppModel,
        outbox: &mut Vec<ClientCommand>,
    ) -> Option<Pick> {
        let Some(problem) = &self.problem else {
            return self.list(ui, connected);
        };
        let folder = problem_bar(ui, problem)?;
        self.query = abbreviate(&folder.path, self.home.as_deref());
        self.problem = None;
        // The link took focus with the click; typing goes on in the field.
        self.focus = true;
        self.set_cursor_to_end(ui, field_id);
        self.request(model, outbox);
        None
    }

    fn field(&mut self, ui: &mut Ui, id: Id) -> (Rect, egui::text_edit::TextEditOutput) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), FIELD), Sense::hover());
        let glyph = Rect::from_min_size(
            pos2(rect.left() + 12.0, rect.center().y - GLYPH / 2.0),
            Vec2::splat(GLYPH),
        );
        let (icon, color) = if self.query.is_empty() {
            (Icon::Search, theme::text_faint())
        } else {
            (Icon::Folder, theme::text_muted())
        };
        widgets::paint_icon(ui, glyph, icon, color);
        // The editor is exactly one line tall and centred on the glyph, so
        // the caret, the text and the placeholder share its middle.
        let font = theme::mono(12.5);
        let line = ui.fonts_mut(|fonts| fonts.row_height(&font));
        let left = glyph.right() + GLYPH_GAP;
        let text = Rect::from_min_max(
            pos2(left, rect.center().y - line / 2.0),
            pos2(rect.right() - 12.0, rect.center().y + line / 2.0),
        );
        let mut child = ui.new_child(UiBuilder::new().max_rect(text));
        child.spacing_mut().interact_size.y = line;
        let mut buffer = Editable(&mut self.query);
        let edit = egui::TextEdit::singleline(&mut buffer)
            .id(id)
            .frame(Frame::NONE)
            .margin(Margin::ZERO)
            .font(font)
            .text_color(theme::text_strong())
            .min_size(vec2(text.width(), line))
            .hint_text(
                RichText::new(PLACEHOLDER)
                    .font(theme::body(13.0))
                    .color(theme::text_faint()),
            )
            .desired_width(text.width())
            .return_key(None)
            .event_filter(EventFilter {
                tab: true,
                horizontal_arrows: true,
                vertical_arrows: true,
                escape: true,
            });
        let output = cluster::show(&mut child, edit);
        ui.ctx()
            .accesskit_node_builder(output.response.response.id, |node| {
                node.set_label(FIELD_LABEL);
            });
        if std::mem::take(&mut self.focus) {
            output.response.response.request_focus();
        }
        (rect, output)
    }

    fn set_cursor_to_end(&self, ui: &Ui, id: Id) {
        let end = CCursor::new(self.query.chars().count());
        let mut state = egui::text_edit::TextEditState::load(ui.ctx(), id).unwrap_or_default();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::one(end)));
        state.store(ui.ctx(), id);
    }

    /// The rest of the highlighted folder's name, faint after the caret.
    fn paint_ghost(&self, ui: &Ui, field: &egui::text_edit::TextEditOutput) {
        let typed = self.typed_name();
        if typed.is_empty() || !self.current() || !field.response.response.has_focus() {
            return;
        }
        let end_index = self.query.chars().count();
        let at_end = field.cursor_range.is_some_and(|range| {
            range.is_empty() && range.primary.index == egui::text::CharIndex(end_index)
        });
        let Some(Row::Folder(folder)) = self.rows().into_iter().nth(self.highlight) else {
            return;
        };
        if !at_end
            || !folder
                .name
                .to_lowercase()
                .starts_with(&typed.to_lowercase())
        {
            return;
        }
        let Some(rest) = folder
            .name
            .get(typed.len()..)
            .filter(|rest| !rest.is_empty())
        else {
            return;
        };
        let end = field.galley_pos + vec2(field.galley.rect.right(), 0.0);
        let room = field.response.response.rect.right() - end.x;
        if room <= 0.0 {
            return;
        }
        let ink = theme::text_faint().gamma_multiply(0.7);
        let galley = widgets::single_line(ui, rest, theme::mono(12.5), ink, room);
        ui.painter().galley(end, galley, ink);
    }

    /// The rows under the field. Returns a clicked pick.
    fn list(&mut self, ui: &mut Ui, connected: bool) -> Option<Pick> {
        let rows = self.rows();
        if !connected || rows.is_empty() {
            quiet_line(ui, self.empty_message(connected));
            return None;
        }
        let recent = self.query.trim().is_empty();
        let typed = (!recent).then(|| self.typed_name());
        let mut hovered = None;
        let mut clicked = None;
        ui.add_space(LIST_PAD);
        for (index, row) in rows.iter().enumerate() {
            if recent && index == 1 {
                section(ui, "Recent repositories");
            }
            let on = index == self.highlight;
            let (response, pick) = match row {
                Row::Browse => (browse_row(ui, on), Pick::Browse),
                Row::Folder(folder) => (
                    folder_row(ui, folder, on, typed, self.home.as_deref()),
                    Pick::Folder(folder.path.clone()),
                ),
            };
            if response.hovered() && ui.input(|input| input.pointer.delta() != Vec2::ZERO) {
                hovered = Some(index);
            }
            if response.clicked() {
                clicked = Some(pick);
            }
        }
        ui.add_space(LIST_PAD);
        if let Some(index) = hovered {
            self.highlight = index;
        }
        clicked
    }

    /// What the list says when it has no rows.
    fn empty_message(&self, connected: bool) -> &'static str {
        // An answer for earlier text stands in while typing, unless it is
        // the recent list, which says nothing about a typed path.
        match &self.listing {
            _ if !connected => "Connect to Meridian to add a project.",
            Some(Ok(FolderListing::Recent { .. })) | None => "Looking for folders…",
            Some(_) => "No matching folders",
        }
    }
}

/// The keys the popover acts on, taken before the field can see them.
struct Keys {
    down: bool,
    up: bool,
    tab: bool,
    enter: bool,
}

impl Keys {
    fn take(ui: &Ui, field_id: Id, focusing: bool) -> Self {
        let focused = focusing || ui.memory(|memory| memory.has_focus(field_id));
        let take = |key| focused && ui.input_mut(|input| input.consume_key(Modifiers::NONE, key));
        Self {
            down: take(Key::ArrowDown),
            up: take(Key::ArrowUp),
            tab: take(Key::Tab),
            enter: take(Key::Enter),
        }
    }
}
