mod canvas;
mod cells;
mod input;
#[cfg(test)]
mod tests;

use crate::theme;
use crate::widgets::{self, Icon};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use egui::{Align, Frame, Layout, Rect, RichText, Sense, Stroke, Ui, vec2};
pub(crate) use input::has_keyboard;
use meridian_server::terminal::{TerminalEvent, TerminalSnapshot};
use std::collections::VecDeque;
use std::num::NonZeroU16;

const FONT_SIZE: f32 = 12.5;
const SCROLLBACK: usize = 10_000;
const MIN_ROWS: u16 = 4;
const MIN_COLS: u16 = 20;
const MAX_ROWS: u16 = 240;
const MAX_COLS: u16 = 640;
const PENDING_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalAction {
    Input(Vec<u8>),
    Resize { rows: u16, cols: u16 },
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CellPoint {
    row: u16,
    col: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Selection {
    start: CellPoint,
    end: CellPoint,
}

impl Selection {
    fn ordered(self) -> (CellPoint, CellPoint) {
        if (self.end.row, self.end.col) >= (self.start.row, self.start.col) {
            (self.start, self.end)
        } else {
            (self.end, self.start)
        }
    }

    fn contains(self, row: u16, col: u16) -> bool {
        let (start, end) = self.ordered();
        if row < start.row || row > end.row {
            return false;
        }
        if start.row == end.row {
            return col >= start.col && col <= end.col;
        }
        (row == start.row && col >= start.col)
            || (row == end.row && col <= end.col)
            || (row > start.row && row < end.row)
    }
}

pub struct Terminal {
    parser: vt100::Parser,
    rows: u16,
    cols: u16,
    pub running: bool,
    pub status: String,
    attached: Option<(u64, u64)>,
    pending_events: VecDeque<TerminalEvent>,
    pending_bytes: usize,
    dropped_through: Option<(u64, u64)>,
    stale: bool,
    scroll_remainder: f32,
    selection: Option<Selection>,
    dragging: bool,
    mouse_down: bool,
    last_mouse_cell: Option<CellPoint>,
    focus_next: bool,
}

impl Terminal {
    pub fn new() -> Self {
        Self::with_size(24, 80)
    }

    fn with_size(rows: u16, cols: u16) -> Self {
        let rows = NonZeroU16::new(rows.max(MIN_ROWS)).expect("nonzero terminal rows");
        let cols = NonZeroU16::new(cols.max(MIN_COLS)).expect("nonzero terminal cols");
        Self {
            parser: vt100::Parser::new(rows, cols, SCROLLBACK),
            rows: rows.get(),
            cols: cols.get(),
            running: true,
            attached: None,
            pending_events: VecDeque::new(),
            pending_bytes: 0,
            dropped_through: None,
            stale: false,
            scroll_remainder: 0.0,
            status: "Starting shell".to_owned(),
            selection: None,
            dragging: false,
            mouse_down: false,
            last_mouse_cell: None,
            focus_next: true,
        }
    }

    pub fn dimensions(&self) -> (u16, u16) {
        (self.rows, self.cols)
    }

    pub fn reattach(&mut self) {
        self.attached = None;
        self.stale = false;
    }

    pub fn output_lost(&mut self) -> bool {
        if self.attached.is_none() {
            self.stale = true;
            return false;
        }
        self.reattach();
        true
    }

    pub fn attach(&mut self, snapshot: &TerminalSnapshot) -> bool {
        let pending = std::mem::take(&mut self.pending_events);
        let dropped = self.dropped_through.take();
        let stale = self.stale;
        let focus_next = self.focus_next;
        *self = Self::with_size(snapshot.rows, snapshot.cols);
        self.focus_next = focus_next;
        self.running = snapshot.running;
        self.status = if snapshot.running {
            "Running".to_owned()
        } else {
            "Exited".to_owned()
        };
        if let Ok(bytes) = BASE64.decode(&snapshot.replay)
            && !bytes.is_empty()
        {
            self.parser.process(&bytes);
        }
        self.attached = Some((snapshot.session, snapshot.sequence));
        for event in pending {
            self.observe(&event);
        }
        !stale
            && !dropped.is_some_and(|(session, sequence)| {
                session == snapshot.session && sequence > snapshot.sequence
            })
    }

    pub fn observe(&mut self, event: &TerminalEvent) {
        let Some((session, applied)) = self.attached else {
            self.hold(event);
            return;
        };
        match event {
            TerminalEvent::Output {
                session: from,
                sequence,
                data,
                ..
            } => {
                if *from != session || *sequence <= applied {
                    return;
                }
                self.attached = Some((session, *sequence));
                if let Ok(bytes) = BASE64.decode(data) {
                    self.parser.screen_mut().set_scrollback(0);
                    self.parser.process(&bytes);
                    self.selection = None;
                }
            }
            TerminalEvent::Exit {
                session: from,
                exit_code,
                signal,
                ..
            } => {
                if *from != session {
                    return;
                }
                self.running = false;
                self.status = match (exit_code, signal) {
                    (_, Some(signal)) => format!("Stopped by {signal}"),
                    (Some(0), _) => "Exited".to_owned(),
                    (Some(code), _) => format!("Exited with code {code}"),
                    (None, None) => "Exited".to_owned(),
                };
            }
        }
    }

    fn hold(&mut self, event: &TerminalEvent) {
        let size = |event: &TerminalEvent| match event {
            TerminalEvent::Output { data, .. } => data.len(),
            TerminalEvent::Exit { .. } => 0,
        };
        self.pending_bytes += size(event);
        self.pending_events.push_back(event.clone());
        while self.pending_bytes > PENDING_BYTES
            && let Some(oldest) = self.pending_events.pop_front()
        {
            self.pending_bytes -= size(&oldest);
            if let TerminalEvent::Output {
                session, sequence, ..
            } = oldest
            {
                self.dropped_through = Some((session, sequence));
            }
        }
    }

    fn resize_local(&mut self, rows: u16, cols: u16) {
        if self.rows == rows && self.cols == cols {
            return;
        }
        if let (Some(rows), Some(cols)) = (NonZeroU16::new(rows), NonZeroU16::new(cols)) {
            self.parser.set_size(rows, cols);
            self.rows = rows.get();
            self.cols = cols.get();
            self.selection = None;
        }
    }

    pub fn show(&mut self, ui: &mut Ui, connected: bool) -> Vec<TerminalAction> {
        let mut actions = Vec::new();
        let frame = Frame::new().fill(theme::bg());
        frame.show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            self.chrome(ui, &mut actions);
            let surface = Rect::from_min_size(ui.cursor().min, ui.available_size());
            let content = surface.shrink2(vec2(12.0, 8.0));
            self.canvas(ui, surface, content, connected, &mut actions);
        });
        actions
    }

    fn chrome(&mut self, ui: &mut Ui, actions: &mut Vec<TerminalAction>) {
        let height = 52.0;
        let rect = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), height));
        ui.allocate_rect(rect, Sense::hover());
        ui.painter().hline(
            rect.x_range(),
            rect.bottom() - 0.5,
            Stroke::new(1.0, theme::border()),
        );
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(rect.shrink2(vec2(12.0, 0.0)))
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = 9.0;
                widgets::icon(ui, Icon::Terminal, 16.0, theme::text_muted());
                ui.label(
                    RichText::new("Terminal")
                        .font(theme::medium(13.0))
                        .color(theme::text_strong()),
                );
                let (dot, label) = if self.running {
                    (theme::success(), "Live")
                } else {
                    (theme::text_faint(), self.status.as_str())
                };
                ui.add_space(2.0);
                let (dot_rect, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                ui.painter()
                    .circle(dot_rect.center(), 3.0, dot, Stroke::NONE);
                ui.add_space(2.0);
                ui.label(
                    RichText::new(label)
                        .font(theme::body(11.0))
                        .color(theme::text_muted()),
                );
                if self.parser.screen().scrollback() > 0 {
                    ui.label(
                        RichText::new("Scrollback")
                            .font(theme::body(10.5))
                            .color(theme::accent()),
                    );
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let control = 32.0;
                    let close = widgets::icon_button(ui, Icon::Cross, control, "Close terminal");
                    if close.clicked() {
                        actions.push(TerminalAction::Close);
                    }
                });
            },
        );
        ui.advance_cursor_after_rect(rect);
    }

    fn selected_text(&self) -> Option<String> {
        let selection = self.selection?;
        let (start, end) = selection.ordered();
        let screen = self.parser.screen();
        let mut out = String::new();
        for row in start.row..=end.row {
            let first = if row == start.row { start.col } else { 0 };
            let last = if row == end.row {
                end.col
            } else {
                self.cols - 1
            };
            let mut line = String::new();
            let mut col = 0;
            while col <= last {
                let (contents, next) = cells::cluster_at(screen, row, col, self.cols);
                if next > first {
                    line.push_str(&contents);
                }
                col = next;
            }
            out.push_str(line.trim_end());
            if row != end.row {
                out.push('\n');
            }
        }
        (!out.is_empty()).then_some(out)
    }
}
