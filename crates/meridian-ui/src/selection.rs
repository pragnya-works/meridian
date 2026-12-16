//! Text the reader can select and copy, across every block of a conversation.
//!
//! egui's labels already select by character, word and line, span several
//! labels and answer the copy shortcut. They lose the selection when an end
//! scrolls out of view, though, and a drag stalls in the space between
//! blocks. An `area` fixes both: its text stays part of the selection while
//! hidden, and a drag follows the text nearest the pointer.

use crate::emoji::cluster;
use egui::text::CCursor;
use egui::text_selection::LabelSelectionState;
use egui::{Event, Galley, Id, Key, Rect, Response, Sense, TextWrapMode, Ui, WidgetText, vec2};
use std::sync::Arc;

/// Points per second an area scrolls for each point a drag is past its edge.
const SCROLL_RATE: f32 = 12.0;
const SCROLL_MAX: f32 = 2400.0;

#[derive(Clone, Default)]
struct State {
    /// The area being laid out.
    area: Option<Id>,
    /// The area last pressed, where the current selection started.
    origin: Option<Id>,
    /// During a drag, the text that takes the moving end of the selection.
    drag: Option<Id>,
    /// Where the last press landed.
    press: Option<(Id, CCursor)>,
    /// Whether the selection is only that point, with nothing in it.
    caret: bool,
    /// The visible text of this area, in reading order.
    texts: Vec<(Id, Rect)>,
}

/// Reads or changes the state. egui is locked meanwhile, so `edit` must not
/// ask a `Ui` or `Response` anything that does.
fn state<R>(ui: &Ui, edit: impl FnOnce(&mut State) -> R) -> R {
    ui.data_mut(|data| edit(data.get_temp_mut_or_default(Id::unique("text-selection"))))
}

fn has_selection(ui: &Ui) -> bool {
    let labels = ui.ctx().plugin::<LabelSelectionState>();
    labels.lock().has_selection()
}

/// Whether the pointer is extending a selection, from after the press that
/// began it through the release, where egui still moves the selection's end.
fn dragging(ui: &Ui) -> bool {
    ui.input(|input| {
        let pointer = &input.pointer;
        !pointer.any_pressed() && (pointer.primary_down() || pointer.primary_released())
    }) && has_selection(ui)
}

/// Lays out text that is selected as one piece, inside a scroll area.
pub(crate) fn area<R>(ui: &mut Ui, id: Id, add: impl FnOnce(&mut Ui) -> R) -> R {
    let pointer = ui.ctx().pointer_interact_pos();
    let dragging = dragging(ui);
    if !dragging && has_selection(ui) && !ui.input(|input| input.pointer.any_down()) {
        if ui.memory(|memory| memory.focused().is_some()) || navigates(ui) {
            // The keyboard now belongs to another control, such as the
            // composer or a terminal, or moves on from the selection.
            let labels = ui.ctx().plugin::<LabelSelectionState>();
            labels.lock().clear_selection();
        } else if state(ui, |state| state.caret) {
            drop_caret_copy(ui);
        }
    }
    let pressed = ui.input(|input| input.pointer.any_pressed())
        && pointer.is_some_and(|pointer| ui.clip_rect().contains(pointer));
    let last = ui.data(|data| data.get_temp::<Arc<Vec<(Id, Rect)>>>(id));
    let drags_here = state(ui, |state| {
        if pressed {
            state.origin = Some(id);
            state.press = None;
            state.caret = false;
        }
        let here = dragging && state.origin == Some(id);
        state.area = Some(id);
        state.texts.clear();
        state.drag = pointer
            .filter(|_| here)
            .and_then(|pointer| nearest(last.as_deref()?, pointer));
        here
    });
    if drags_here {
        // A text field gives up the keyboard only on a click, not a drag.
        ui.memory_mut(|memory| {
            if let Some(focused) = memory.focused() {
                memory.surrender_focus(focused);
            }
        });
    }
    let result = add(ui);
    let texts = state(ui, |state| {
        state.area = None;
        state.drag = None;
        std::mem::take(&mut state.texts)
    });
    ui.data_mut(|data| data.insert_temp(id, Arc::new(texts)));
    if drags_here && let Some(pointer) = pointer {
        scroll_past_edge(ui, pointer.y);
    }
    result
}

/// Whether a key would collapse the selection to a point. egui moves that
/// point through the paragraph unseen, and can scroll the area to it.
fn navigates(ui: &Ui) -> bool {
    ui.input(|input| {
        input.events.iter().any(|event| {
            matches!(event, Event::Key { key, pressed: true, modifiers, .. }
                if !modifiers.shift && (matches!(key,
                    Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight
                        | Key::Home | Key::End)
                    // macOS moves by Control and a letter, as in Emacs.
                    || (modifiers.ctrl && !modifiers.command)))
        })
    })
}

/// egui copies a whole paragraph when the selection is empty, so a plain
/// click would silently arm the copy shortcut. Keep the click only as the
/// point a shift-click or shift-arrow extends from.
fn drop_caret_copy(ui: &Ui) {
    let extends = ui.input(|input| {
        input.events.iter().any(|event| {
            matches!(event, Event::Key { key, pressed: true, modifiers, .. }
                if modifiers.shift || (*key == Key::A && modifiers.command))
        })
    });
    if extends {
        state(ui, |state| state.caret = false);
    } else {
        ui.input_mut(|input| {
            input
                .events
                .retain(|event| !matches!(event, Event::Copy | Event::Cut));
        });
    }
}

/// The text a pointer belongs to: the closest line first, then the closest
/// column, so margins and gaps select what is beside them.
fn nearest(texts: &[(Id, Rect)], pointer: egui::Pos2) -> Option<Id> {
    let distance = |rect: &Rect| {
        let outside = |range: egui::Rangef, at: f32| (range.min - at).max(at - range.max).max(0.0);
        (
            outside(rect.y_range(), pointer.y),
            outside(rect.x_range(), pointer.x),
        )
    };
    texts
        .iter()
        .map(|(id, rect)| (*id, distance(rect)))
        .min_by(|(_, a), (_, b)| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)))
        .map(|(id, _)| id)
}

fn scroll_past_edge(ui: &Ui, pointer: f32) {
    let view = ui.clip_rect().y_range();
    let past = (pointer - view.max).max(0.0) + (pointer - view.min).min(0.0);
    if past == 0.0 {
        return;
    }
    let seconds = ui.input(|input| input.stable_dt).min(0.1);
    let step = (past * SCROLL_RATE).clamp(-SCROLL_MAX, SCROLL_MAX) * seconds;
    ui.scroll_with_delta_animation(vec2(0.0, -step), egui::style::ScrollAnimation::none());
    ui.ctx().request_repaint();
}

/// Counts a block whose labels egui selects by itself, so a drag over it is
/// not pulled to the text around it.
pub(crate) fn foreign(ui: &Ui, rect: Rect) {
    if ui.is_rect_visible(rect) {
        let entry = (ui.scope_id(), rect.intersect(ui.clip_rect()));
        state(ui, |state| state.texts.push(entry));
    }
}

/// Wrapped, selectable text. `id` must be stable and unique in the window.
pub(crate) fn text(ui: &mut Ui, id: Id, text: impl Into<WidgetText>) -> Response {
    let galley = text.into().into_galley(
        ui,
        Some(TextWrapMode::Wrap),
        ui.available_width(),
        egui::TextStyle::Body,
    );
    let (rect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
    paint(ui, id, rect, &galley)
}

/// Paints a galley laid out by the caller as selectable text.
pub(crate) fn paint(ui: &mut Ui, id: Id, rect: Rect, galley: &Arc<Galley>) -> Response {
    // Touch drags scroll instead, and Tab passes text by.
    let sense = if ui.input(egui::InputState::has_touch_screen) {
        Sense::click()
    } else {
        Sense::click_and_drag()
    } - Sense::FOCUSABLE;
    let mut response = ui.interact(rect, id, sense);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), galley.text())
    });
    let shown = ui.is_rect_visible(rect);
    // Hidden text still counts while it may hold or join a selection.
    if !shown && !has_selection(ui) {
        return response;
    }
    let visible = rect.intersect(ui.clip_rect());
    let dragging = dragging(ui);
    // As egui places its caret: a quick tap is released in the same frame,
    // so the button need not still be down.
    let pressed = response.hovered()
        && ui.input(|input| input.pointer.any_pressed() && !input.modifiers.shift);
    let word_or_line = response.double_clicked() || response.triple_clicked();
    // Only a pointer or a selection can put a cursor in this text.
    let galley = if response.hovered() || has_selection(ui) {
        cluster::unsplittable(galley)
    } else {
        Arc::clone(galley)
    };
    let cursor = ui
        .ctx()
        .pointer_interact_pos()
        .map(|pointer| galley.cursor_from_pos(pointer - rect.min));
    let (in_area, target) = state(ui, |state| {
        if shown {
            state.texts.push((id, visible));
        }
        let target = state.drag == Some(id);
        if pressed {
            state.press = cursor.map(|cursor| (id, cursor));
            state.caret = true;
        } else if dragging && target && state.press.is_some() {
            state.caret = state.press == cursor.map(|cursor| (id, cursor));
        }
        if word_or_line {
            state.caret = false;
        }
        (state.area.is_some(), target)
    });
    let style = Arc::clone(ui.style());
    if in_area && dragging {
        // Only the text nearest the pointer may move the selection's end.
        response
            .flags
            .set(egui::response::Flags::CONTAINS_POINTER, target);
        ui.style_mut().interaction.multi_widget_text_select = target;
        // The area scrolls by itself; a jump to the cursor would fight it.
        response.rect = visible;
    }
    let color = ui.visuals().text_color();
    LabelSelectionState::label_text_selection(
        ui,
        &response,
        rect.min,
        galley,
        color,
        egui::Stroke::NONE,
    );
    ui.set_style(style);
    response.rect = rect;
    response
}
