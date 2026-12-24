//! When to repaint: animation pacing, delayed busy marks and area sizes.

use crate::theme;
use egui::{Ui, Vec2};
use std::time::Duration;

/// Looping status animations redraw at about 30fps, not at the display rate.
pub(crate) const ANIMATION_FRAME: Duration = Duration::from_millis(33);

/// Work that answers sooner than this changes nothing on screen.
const BUSY_DELAY: f64 = 0.25;

/// Whether work that has been `active` since it started has run long enough
/// to show as progress. A quick round trip answers first, so the content and
/// controls it would cover never blink. Schedules the one repaint that
/// reveals the progress, rather than repainting until then.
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
        // Not drawn on the last pass: it was closed and opened again.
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

/// Area sizes as a pass begins.
///
/// egui places an area from the size it had at the end of the last pass. An
/// area pinned by any point but its top-left corner, such as a centered
/// dialog, a menu that opens upward or the toast stack, is therefore painted
/// off by part of any change in its size, then jumps into place a frame later.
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

    /// Redoes the pass before anything is painted when an area changed size
    /// during it, so every area is placed from the size it is drawn at.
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

/// Throws this pass away and lays the frame out again before anything is
/// painted. egui runs a bounded number of passes per frame; when this pass is
/// already the last one, the next frame is requested instead, so a layout that
/// was placed from a stale size never stays on screen.
pub(crate) fn redo_pass(context: &egui::Context, reason: &'static str) {
    context.request_discard(reason);
    if !context.will_discard() {
        context.request_repaint();
    }
}

const PRESIZED: &str = "presized";

/// Places an anchored area from the size it is about to be drawn at.
///
/// An area that animates its own size knows that size before egui lays it
/// out. Handing it over ahead puts the area in place on the very pass the
/// size changes, and tells [`AreaSizes`] the change needs no second pass.
pub(crate) fn presize_area(context: &egui::Context, layer: egui::LayerId, size: Vec2) {
    if let Some(mut state) = egui::AreaState::load(context, layer.id) {
        state.size = Some(size);
        context.memory_mut(|memory| memory.areas_mut().set_state(layer, state));
    }
    context.data_mut(|data| data.insert_temp(layer.id.with(PRESIZED), size));
}

/// Eases a hover or toggle state from 0 to 1 so fills fade instead of snapping.
pub(crate) fn ease(ui: &Ui, id: egui::Id, on: bool) -> f32 {
    ui.ctx().animate_bool_with_time(id, on, theme::QUICK)
}
