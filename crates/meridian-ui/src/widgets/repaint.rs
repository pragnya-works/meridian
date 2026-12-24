use crate::theme;
use egui::{Ui, Vec2};
use std::time::Duration;

pub(crate) const ANIMATION_FRAME: Duration = Duration::from_millis(33);

const BUSY_DELAY: f64 = 0.25;

pub(crate) fn busy(ui: &Ui, id: egui::Id, active: bool) -> bool {
    let context = ui.ctx();
    if !active {
        context.data_mut(|data| data.remove::<(f64, u64)>(id));
        return false;
    }
    let now = context.input(|input| input.time);
    let pass = context.cumulative_pass_nr();
    let since = context.data_mut(|data| {
        let (since, seen) = data.get_temp_mut_or(id, (now, pass));
        if *seen + 1 < pass {
            *since = now;
        }
        *seen = pass;
        *since
    });
    let left = BUSY_DELAY - (now - since);
    if left > 0.0 {
        context.request_repaint_after(Duration::from_secs_f64(left));
        false
    } else {
        true
    }
}

pub(crate) struct AreaSizes(Vec<(egui::Id, Vec2)>);

impl AreaSizes {
    pub(crate) fn capture(context: &egui::Context) -> Self {
        Self(context.memory(|memory| {
            memory
                .layer_ids()
                .filter_map(|layer| Some((layer.id, memory.area_rect(layer.id)?.size())))
                .collect()
        }))
    }

    pub(crate) fn settle(self, context: &egui::Context) {
        let resized = self.0.iter().any(|(id, before)| {
            let placed = context
                .data_mut(|data| data.remove_temp::<Vec2>(id.with(PRESIZED)))
                .unwrap_or(*before);
            context
                .memory(|memory| memory.area_rect(*id))
                .is_some_and(|after| (after.size() - placed).abs().max_elem() > 0.5)
        });
        if resized {
            context.request_discard("an area changed size");
        }
    }
}

pub(crate) fn redo_pass(context: &egui::Context, reason: &'static str) {
    context.request_discard(reason);
    if !context.will_discard() {
        context.request_repaint();
    }
}

const PRESIZED: &str = "presized";

pub(crate) fn presize_area(context: &egui::Context, layer: egui::LayerId, size: Vec2) {
    if let Some(mut state) = egui::AreaState::load(context, layer.id) {
        state.size = Some(size);
        context.memory_mut(|memory| memory.areas_mut().set_state(layer, state));
    }
    context.data_mut(|data| data.insert_temp(layer.id.with(PRESIZED), size));
}

pub(crate) fn ease(ui: &Ui, id: egui::Id, on: bool) -> f32 {
    ui.ctx().animate_bool_with_time(id, on, theme::QUICK)
}
