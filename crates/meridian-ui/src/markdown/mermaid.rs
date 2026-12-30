mod sketch;

use crate::theme;
use crate::widgets::{self, Icon};
use egui::cache::{ComputerMut, FrameCache};
use egui::{Sense, Ui, vec2};
use egui_mermaid::layout::{Diagram, Flow};
use std::sync::{Arc, OnceLock};

const FONT: f32 = 14.0;
const LABEL_WIDTH: f32 = 108.0;
const MAX_BYTES: usize = 8192;
const MAX_STEPS: usize = 128;
const CHARTS: &[&str] = &[
    "sequenceDiagram",
    "pie",
    "journey",
    "timeline",
    "kanban",
    "gitGraph",
    "quadrantChart",
    "xychart",
    "xychart-beta",
];

pub(super) fn fenced(language: Option<&str>, span: &str) -> bool {
    if !language.is_some_and(|lang| lang.eq_ignore_ascii_case("mermaid")) {
        return false;
    }
    let Some(mark @ ('`' | '~')) = span.chars().next() else {
        return false;
    };
    let width = span.chars().take_while(|&c| c == mark).count();
    let Some((_, last)) = span.trim_end().rsplit_once('\n') else {
        return false;
    };
    let closing = last.trim_start_matches([' ', '\t', '>']);
    closing.len() >= width && closing.chars().all(|c| c == mark)
}

pub(super) fn source_toggle(ui: &mut Ui, id: egui::Id) -> bool {
    let mut source = ui.data(|d| d.get_temp(id)).unwrap_or(false);
    let (icon, label) = if source {
        (Icon::Agents, "Show diagram")
    } else {
        (Icon::Code, "Show Mermaid source")
    };
    if widgets::icon_button(ui, icon, 24.0, label).clicked() {
        source = !source;
        ui.data_mut(|d| d.insert_temp(id, source));
    }
    source
}

#[derive(Default)]
struct Layout;

type Entry = Arc<OnceLock<Option<Preview>>>;
type Cache = FrameCache<Entry, Layout>;

impl ComputerMut<(&str, u32), Entry> for Layout {
    fn compute(&mut self, _: (&str, u32)) -> Entry {
        Entry::default()
    }
}

#[derive(Clone)]
pub(super) enum Preview {
    Flow(Arc<Flow>),
    Chart,
}

pub(super) fn preview(ui: &Ui, text: &str) -> Option<Preview> {
    if text.len() > MAX_BYTES {
        return None;
    }
    let key = (text, ui.ctx().pixels_per_point().to_bits());
    let entry = ui.memory_mut(|m| m.caches.cache::<Cache>().get(key).clone());
    entry.get_or_init(|| parse(ui, text)).clone()
}

fn within_budget(text: &str) -> bool {
    let steps = text.lines().count()
        + text.matches([';', '>', '~', '=']).count()
        + text.matches("--").count()
        + text.matches("-.").count();
    let joins = text.matches('&').count();
    steps + joins * joins <= MAX_STEPS && text.matches("subgraph").count() <= 12
}

fn parse(ui: &Ui, mut text: &str) -> Option<Preview> {
    if !within_budget(text) {
        return None;
    }
    text = text.trim();
    while text.starts_with("%%") {
        text = text.split_once('\n')?.1.trim_start();
    }
    let kind = text.split_whitespace().next()?;
    let source = match kind {
        "graph" | "flowchart" => flowchart(text)?,
        "stateDiagram" | "stateDiagram-v2" | "classDiagram" | "classDiagram-v2" | "mindmap" => {
            text.into()
        }
        "erDiagram" if text.is_ascii() => text.into(),
        _ if CHARTS.contains(&kind) && text.contains('\n') => return Some(Preview::Chart),
        _ => return None,
    };
    let flow = layout(ui, &source)?;
    if flow.nodes.is_empty()
        || (matches!(kind, "flowchart" | "graph")
            && flow.edges.is_empty()
            && !source.contains(['[', '(', '{']))
    {
        return None;
    }
    Some(Preview::Flow(Arc::new(flow)))
}

fn layout(ui: &Ui, source: &str) -> Option<Flow> {
    let measure = |text: &str| {
        let size = ui
            .painter()
            .layout(
                text.to_owned(),
                theme::body(FONT),
                theme::text_strong(),
                LABEL_WIDTH,
            )
            .size();
        (size.x, size.y)
    };
    match egui_mermaid::layout::parse(source, &measure) {
        Diagram::Flow(flow) => Some(flow),
        _ => None,
    }
}

fn flowchart(text: &str) -> Option<std::borrow::Cow<'_, str>> {
    let (header, body) = text.split_once(['\n', ';'])?;
    let direction = header.split_whitespace().nth(1)?;
    if !matches!(direction, "TD" | "TB" | "BT" | "LR" | "RL")
        || body.trim().is_empty()
        || body.lines().any(|line| line.trim_end().ends_with("-->"))
    {
        return None;
    }
    if text.as_bytes()[header.len()] == b';' {
        Some(format!("{header}\n{body}").into())
    } else {
        Some(text.into())
    }
}

impl Preview {
    pub(super) fn show(self, ui: &mut Ui, text: &str) -> bool {
        match self {
            Self::Flow(flow) => {
                let width = ui.available_width();
                let scale = (width / flow.size.0).clamp(0.8, 1.0);
                let size = vec2(flow.size.0, flow.size.1) * scale;
                egui::ScrollArea::horizontal()
                    .id_salt("mermaid")
                    .show(ui, |ui| {
                        let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
                        response.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::Role::Image, true, "Mermaid diagram")
                        });
                        if ui.is_rect_visible(rect) {
                            sketch::paint(ui, &flow, rect.center() - size / 2.0, scale);
                        }
                    });
                true
            }
            Self::Chart => egui_mermaid::diagram(ui, text).is_ok(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_BYTES, MAX_STEPS, Preview, preview, within_budget};
    use std::sync::Arc;

    #[test]
    fn diagram_limits_account_for_size_chains_and_fanout() {
        let ui = egui_kittest::Harness::new_ui(|ui| {
            for size in [MAX_BYTES - 1, MAX_BYTES, MAX_BYTES + 1] {
                let source = format!("{:width$}", "graph TD\nA --> B", width = size);
                assert_eq!(preview(ui, &source).is_some(), size <= MAX_BYTES);
            }
            assert!(preview(ui, "").is_none());
            assert!(preview(ui, "flowchart TD").is_none());
        });
        drop(ui);
        for steps in [MAX_STEPS - 1, MAX_STEPS, MAX_STEPS + 1] {
            assert_eq!(within_budget(&"A\n".repeat(steps)), steps <= MAX_STEPS);
        }
        assert!(!within_budget(&format!(
            "graph TD\nA{}",
            "-->A".repeat(100)
        )));
        assert!(!within_budget("graph TD\nA&B&C&D&E&F&G --> H&I&J&K&L&M&N"));
    }

    #[test]
    fn flow_layout_is_reused_and_released_when_unused() {
        let mut view = egui_kittest::Harness::new_ui_state(
            |ui, cached: &mut Option<std::sync::Weak<egui_mermaid::layout::Flow>>| {
                if cached.is_some() {
                    return;
                }
                let get = || match preview(ui, "flowchart TD\nA --> B") {
                    Some(Preview::Flow(flow)) => flow,
                    _ => panic!("expected flowchart"),
                };
                let flow = get();
                assert!(Arc::ptr_eq(&flow, &get()));
                *cached = Some(Arc::downgrade(&flow));
            },
            None,
        );
        view.step();
        view.step();
        assert!(view.state().as_ref().unwrap().upgrade().is_none());
    }
}
