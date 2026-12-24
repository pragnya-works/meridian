use crate::emoji::cluster;
use egui::text::CCursor;
use egui::text_selection::LabelSelectionState;
use egui::{Event, Galley, Id, Key, Rect, Response, Sense, TextWrapMode, Ui, WidgetText, vec2};
use std::sync::Arc;

const SCROLL_RATE: f32 = 12.0;
const SCROLL_MAX: f32 = 2400.0;

#[derive(Clone, Default)]
struct State {
    area: Option<Id>,
    origin: Option<Id>,
    drag: Option<Id>,
    press: Option<(Id, CCursor)>,
    caret: bool,
    texts: Vec<(Id, Rect)>,
}

fn state<R>(ui: &Ui, edit: impl FnOnce(&mut State) -> R) -> R {
    ui.data_mut(|data| edit(data.get_temp_mut_or_default(Id::unique("text-selection"))))
}

fn has_selection(ui: &Ui) -> bool {
    let labels = ui.ctx().plugin::<LabelSelectionState>();
    labels.lock().has_selection()
}

fn dragging(ui: &Ui) -> bool {
    ui.input(|input| {
        let pointer = &input.pointer;
        !pointer.any_pressed() && (pointer.primary_down() || pointer.primary_released())
    }) && has_selection(ui)
}

pub(crate) fn area<R>(ui: &mut Ui, id: Id, add: impl FnOnce(&mut Ui) -> R) -> R {
    let pointer = ui.ctx().pointer_interact_pos();
    let dragging = dragging(ui);
    if !dragging && has_selection(ui) && !ui.input(|input| input.pointer.any_down()) {
        if ui.memory(|memory| memory.focused().is_some()) || navigates(ui) {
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

fn navigates(ui: &Ui) -> bool {
    ui.input(|input| {
        input.events.iter().any(|event| {
            matches!(event, Event::Key { key, pressed: true, modifiers, .. }
                if !modifiers.shift && (matches!(key,
                    Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight
                        | Key::Home | Key::End)
                    || (modifiers.ctrl && !modifiers.command)))
        })
    })
}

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

pub(crate) fn foreign(ui: &Ui, rect: Rect) {
    if ui.is_rect_visible(rect) {
        let entry = (ui.scope_id(), rect.intersect(ui.clip_rect()));
        state(ui, |state| state.texts.push(entry));
    }
}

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

pub(crate) fn paint(ui: &mut Ui, id: Id, rect: Rect, galley: &Arc<Galley>) -> Response {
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
    if !shown && !has_selection(ui) {
        return response;
    }
    let visible = rect.intersect(ui.clip_rect());
    let dragging = dragging(ui);
    let pressed = response.hovered()
        && ui.input(|input| input.pointer.any_pressed() && !input.modifiers.shift);
    let word_or_line = response.double_clicked() || response.triple_clicked();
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
        response
            .flags
            .set(egui::response::Flags::CONTAINS_POINTER, target);
        ui.style_mut().interaction.multi_widget_text_select = target;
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
