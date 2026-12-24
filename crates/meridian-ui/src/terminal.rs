//! Interactive terminal view.
//!
//! The server owns the process; this view owns a byte-for-byte terminal
//! parser, keyboard encoding, selection, and painting. Keeping those pieces
//! here lets the websocket carry raw PTY bytes without serializing screen
//! state through the durable event log.

mod cells;

use crate::theme;
use crate::widgets::{self, Icon};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use egui::{
    Align, Color32, CornerRadius, Frame, Key, Layout, Rect, RichText, Sense, Stroke, Ui, vec2,
};
use meridian_server::terminal::{TerminalEvent, TerminalSnapshot};
use std::collections::VecDeque;
use std::num::NonZeroU16;
use vt100::{Color, CursorStyle, MouseProtocolEncoding, MouseProtocolMode};

const FONT_SIZE: f32 = 12.5;
const SCROLLBACK: usize = 10_000;
const MIN_ROWS: u16 = 4;
const MIN_COLS: u16 = 20;
const MAX_ROWS: u16 = 240;
const MAX_COLS: u16 = 640;
/// Live output held while a snapshot is on its way, in encoded bytes.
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
    /// The shell this view shows, and the last output chunk applied from it.
    /// `None` until a snapshot arrives, and again while a new one is fetched.
    attached: Option<(u64, u64)>,
    /// Live events that arrived while no snapshot was applied. Some of them
    /// are newer than the snapshot on its way and must not be lost.
    pending_events: VecDeque<TerminalEvent>,
    pending_bytes: usize,
    /// The newest pending output dropped to keep `pending_events` bounded.
    dropped_through: Option<(u64, u64)>,
    /// Output was lost while a snapshot was already on its way, possibly after
    /// the server took it, so another snapshot must follow.
    stale: bool,
    /// Scroll distance not yet worth a whole line.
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

    /// Keeps the current screen but holds live output until the next
    /// snapshot, which replaces it.
    pub fn reattach(&mut self) {
        self.attached = None;
    }

    /// Handles lost live output. Returns `true` when the caller should request
    /// a snapshot; one already on its way is followed by another on arrival
    /// instead, so a flood keeps at most one request in flight.
    pub fn output_lost(&mut self) -> bool {
        if self.attached.is_none() {
            self.stale = true;
            return false;
        }
        self.reattach();
        true
    }

    /// Shows a snapshot and then the live output that raced it. Returns
    /// `false` when output newer than the snapshot was dropped while waiting,
    /// so the caller must fetch another snapshot.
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
                // Output from an earlier shell of this thread, or already in
                // the snapshot's replay.
                if *from != session || *sequence <= applied {
                    return;
                }
                self.attached = Some((session, *sequence));
                if let Ok(bytes) = BASE64.decode(data) {
                    // A shell expects output to reveal the live edge again.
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

    /// Paints the terminal and returns process actions caused by input or a
    /// cell-size change. `open` is the visible content rect after chrome.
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

    fn canvas(
        &mut self,
        ui: &mut Ui,
        surface: Rect,
        rect: Rect,
        connected: bool,
        actions: &mut Vec<TerminalAction>,
    ) {
        let font = theme::mono(FONT_SIZE);
        let cell =
            ui.fonts_mut(|fonts| vec2(fonts.glyph_width(&font, '0'), fonts.row_height(&font)));
        let cols = ((rect.width() / cell.x).floor() as u16).clamp(MIN_COLS, MAX_COLS);
        let rows = ((rect.height() / cell.y).floor() as u16).clamp(MIN_ROWS, MAX_ROWS);
        if rows != self.rows || cols != self.cols {
            self.resize_local(rows, cols);
            // An exited shell has no process left to tell.
            if self.running {
                actions.push(TerminalAction::Resize { rows, cols });
            }
        }
        let grid = Rect::from_min_size(
            rect.min,
            vec2(f32::from(cols) * cell.x, f32::from(rows) * cell.y),
        );
        let response = ui.allocate_rect(surface, Sense::click_and_drag());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Terminal, true, "Terminal output")
        });
        if self.focus_next {
            response.request_focus();
            self.focus_next = false;
        }
        if response.clicked() || response.drag_started() {
            response.request_focus();
        }
        let focused = response.has_focus();
        ui.data_mut(|data| data.insert_temp(focus_slot(), focused.then_some(response.id)));
        if focused {
            // Tab, arrows and Escape belong to the shell, not to egui's focus
            // navigation; without this they move focus out of the terminal.
            ui.memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    response.id,
                    egui::EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    },
                );
            });
        }
        ui.painter()
            .rect_filled(surface, CornerRadius::ZERO, theme::code());

        // Input to an exited shell has nowhere to go; the view stays
        // selectable and scrollable.
        let mut input = Vec::new();
        self.pointer(ui, &response, grid, cell, &mut input);
        if focused {
            self.keyboard(ui, &mut input);
        }
        if self.running {
            actions.append(&mut input);
        }
        if !connected {
            ui.painter().text(
                grid.center(),
                egui::Align2::CENTER_CENTER,
                "Disconnected",
                font.clone(),
                theme::text_muted(),
            );
        }
        self.paint(ui, grid, cell, &font, focused);
        ui.advance_cursor_after_rect(surface);
    }

    fn pointer(
        &mut self,
        ui: &Ui,
        response: &egui::Response,
        grid: Rect,
        cell: egui::Vec2,
        actions: &mut Vec<TerminalAction>,
    ) {
        let mouse_mode = self.parser.screen().mouse_protocol_mode();
        let mouse_capture =
            mouse_mode != MouseProtocolMode::None && !ui.input(|input| input.modifiers.shift);
        let modifiers = ui.input(|input| input.modifiers);
        // A drag keeps reporting where it is; plain motion and the wheel use
        // the hover position, which `interact_pointer_pos` leaves empty.
        let point = response
            .interact_pointer_pos()
            .or_else(|| response.hover_pos())
            .and_then(|pos| {
                grid.contains(pos).then(|| CellPoint {
                    row: ((pos.y - grid.top()) / cell.y).floor().max(0.0) as u16,
                    col: ((pos.x - grid.left()) / cell.x).floor().max(0.0) as u16,
                })
            });

        if mouse_capture {
            let pressed =
                ui.input(|input| input.pointer.button_pressed(egui::PointerButton::Primary));
            let released =
                ui.input(|input| input.pointer.button_released(egui::PointerButton::Primary));
            if pressed
                && response.hovered()
                && let Some(point) = point
            {
                self.mouse_down = true;
                self.last_mouse_cell = Some(point);
                self.send_mouse(0, point, true, modifiers, actions);
            }
            if self.mouse_down
                && matches!(
                    mouse_mode,
                    MouseProtocolMode::ButtonMotion | MouseProtocolMode::AnyMotion
                )
                && let Some(point) = point
                && self.last_mouse_cell != Some(point)
            {
                self.last_mouse_cell = Some(point);
                self.send_mouse(32, point, true, modifiers, actions);
            }
            if !self.mouse_down
                && mouse_mode == MouseProtocolMode::AnyMotion
                && let Some(point) = point
                && self.last_mouse_cell != Some(point)
            {
                self.last_mouse_cell = Some(point);
                self.send_mouse(35, point, true, modifiers, actions);
            }
            if self.mouse_down && released {
                self.mouse_down = false;
                self.last_mouse_cell = None;
                if mouse_mode != MouseProtocolMode::Press
                    && let Some(point) = point
                {
                    self.send_mouse(0, point, false, modifiers, actions);
                }
            }
            self.selection = None;
        } else {
            self.mouse_down = false;
            self.last_mouse_cell = None;
            if response.drag_started()
                && let Some(point) = point
            {
                self.selection = Some(Selection {
                    start: point,
                    end: point,
                });
                self.dragging = true;
            }
            if self.dragging
                && let Some(point) = point
                && let Some(selection) = &mut self.selection
            {
                selection.end = point;
            }
            if response.drag_stopped() {
                self.dragging = false;
                if self
                    .selection
                    .is_some_and(|selection| selection.start == selection.end)
                {
                    self.selection = None;
                }
            }
        }

        // Trackpads and smoothed wheels deliver a line as several small
        // deltas, so whole lines are taken from an accumulated distance.
        let scroll = ui.input(|input| input.smooth_scroll_delta.y);
        if !response.hovered() {
            self.scroll_remainder = 0.0;
        } else if scroll != 0.0 {
            self.scroll_remainder += scroll;
            let lines = (self.scroll_remainder / cell.y).trunc();
            self.scroll_remainder -= lines * cell.y;
            let lines = lines as i32;
            if lines != 0 {
                if mouse_capture {
                    let button = if lines > 0 { 64 } else { 65 };
                    if let Some(point) = point {
                        for _ in 0..lines.unsigned_abs() {
                            self.send_mouse(button, point, true, modifiers, actions);
                        }
                    }
                } else {
                    let screen = self.parser.screen();
                    let current = screen.scrollback() as i32;
                    let max = screen.scrollback_len() as i32;
                    let next = (current + lines).clamp(0, max) as usize;
                    self.parser.screen_mut().set_scrollback(next);
                }
            }
        }
    }

    fn send_mouse(
        &self,
        button: u8,
        point: CellPoint,
        press: bool,
        modifiers: egui::Modifiers,
        actions: &mut Vec<TerminalAction>,
    ) {
        let encoding = self.parser.screen().mouse_protocol_encoding();
        let x = point.col + 1;
        let y = point.row + 1;
        let mut modifier_bits = 0;
        if modifiers.shift {
            modifier_bits += 4;
        }
        if modifiers.alt {
            modifier_bits += 8;
        }
        if modifiers.ctrl {
            modifier_bits += 16;
        }
        let button = button + modifier_bits;
        let bytes = match encoding {
            MouseProtocolEncoding::Sgr => {
                format!("\x1b[<{button};{x};{y}{}", if press { 'M' } else { 'm' }).into_bytes()
            }
            MouseProtocolEncoding::Default | MouseProtocolEncoding::Utf8 => {
                let button = if press { button } else { 3 + modifier_bits };
                let encode_coord =
                    |coord: u16| -> u8 { u8::try_from(coord.saturating_add(32)).unwrap_or(255) };
                let mut bytes = vec![
                    0x1b,
                    b'[',
                    b'M',
                    button + 32,
                    encode_coord(x),
                    encode_coord(y),
                ];
                if bytes[3] == b'\x7f' {
                    bytes[3] = 0;
                }
                bytes
            }
        };
        actions.push(TerminalAction::Input(bytes));
    }

    fn keyboard(&mut self, ui: &Ui, actions: &mut Vec<TerminalAction>) {
        let screen = self.parser.screen();
        let application_cursor = screen.application_cursor();
        let bracketed = screen.bracketed_paste();
        let events = ui.input(|input| input.events.clone());
        for event in events {
            match event {
                egui::Event::Copy if cfg!(target_os = "macos") => {
                    if let Some(text) = self.selected_text() {
                        ui.ctx().copy_text(text);
                    }
                }
                egui::Event::Text(text) => {
                    actions.push(TerminalAction::Input(text.into_bytes()));
                }
                egui::Event::Paste(text) => {
                    let mut bytes = Vec::with_capacity(text.len() + 12);
                    if bracketed {
                        bytes.extend_from_slice(b"\x1b[200~");
                    }
                    bytes.extend_from_slice(text.as_bytes());
                    if bracketed {
                        bytes.extend_from_slice(b"\x1b[201~");
                    }
                    actions.push(TerminalAction::Input(bytes));
                }
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    let copy = if cfg!(target_os = "macos") {
                        modifiers.mac_cmd && matches!(key, Key::C)
                    } else {
                        modifiers.ctrl && modifiers.shift && matches!(key, Key::C)
                    };
                    if copy {
                        if let Some(text) = self.selected_text() {
                            ui.ctx().copy_text(text);
                        }
                        continue;
                    }
                    let paste = if cfg!(target_os = "macos") {
                        modifiers.mac_cmd && matches!(key, Key::V)
                    } else {
                        modifiers.ctrl && modifiers.shift && matches!(key, Key::V)
                    };
                    if paste {
                        continue;
                    }
                    if let Some(bytes) = key_bytes(key, modifiers, application_cursor) {
                        actions.push(TerminalAction::Input(bytes));
                    }
                }
                _ => {}
            }
        }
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
                // A selection that reaches part of an emoji takes all of it.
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

    fn paint(
        &mut self,
        ui: &Ui,
        grid: Rect,
        cell: egui::Vec2,
        font: &egui::FontId,
        _focused: bool,
    ) {
        let screen = self.parser.screen();
        // The cursor sits on the live screen, not on scrolled-back history.
        let cursor_position = (self.running && !screen.hide_cursor() && screen.scrollback() == 0)
            .then(|| screen.cursor_position());
        let cursor_style = screen.cursor_style();
        let block_cursor = matches!(
            cursor_style,
            CursorStyle::Default | CursorStyle::BlinkBlock | CursorStyle::SteadyBlock
        );
        let cursor_visible = cursor_position.is_some();

        for row in 0..self.rows {
            // Columns before this one were drawn as part of an emoji.
            let mut drawn = 0;
            for col in 0..self.cols {
                let Some(terminal_cell) = screen.cell(row, col) else {
                    continue;
                };
                if terminal_cell.is_wide_continuation() {
                    continue;
                }
                let origin = grid.min + vec2(f32::from(col) * cell.x, f32::from(row) * cell.y);
                let width = if terminal_cell.is_wide() {
                    cell.x * 2.0
                } else {
                    cell.x
                };
                let rect = Rect::from_min_size(origin, vec2(width, cell.y));
                let selected = self
                    .selection
                    .is_some_and(|selection| selection.contains(row, col));
                let mut fg = color(terminal_cell.fgcolor(), true);
                let mut bg = color(terminal_cell.bgcolor(), false);
                if terminal_cell.inverse() {
                    std::mem::swap(&mut fg, &mut bg);
                }
                let cursor_cell =
                    cursor_visible && block_cursor && cursor_position == Some((row, col));
                if cursor_cell && !selected {
                    let cursor_color = if fg != bg { fg } else { theme::text() };
                    fg = theme::code();
                    bg = cursor_color;
                }
                if selected {
                    fg = theme::on_primary();
                    bg = theme::accent();
                }
                if bg != theme::code() || selected {
                    ui.painter().rect_filled(rect, CornerRadius::ZERO, bg);
                }
                if terminal_cell.has_contents() && col >= drawn {
                    let mut paint = fg;
                    if terminal_cell.dim() {
                        paint = paint.gamma_multiply(0.56);
                    }
                    let (contents, next) = cells::cluster_at(screen, row, col, self.cols);
                    drawn = next;
                    let shown = cells::shown(ui, contents, font, f32::from(next - col) * cell.x);
                    ui.painter().text(
                        rect.left_center(),
                        egui::Align2::LEFT_CENTER,
                        &shown.text,
                        shown.font.clone(),
                        paint,
                    );
                    // A second pass would only blur a color picture.
                    if terminal_cell.bold() && !shown.picture {
                        // A cheap synthetic weight keeps bitmap fallback fonts legible.
                        ui.painter().text(
                            rect.left_center() + vec2(0.35, 0.0),
                            egui::Align2::LEFT_CENTER,
                            &shown.text,
                            shown.font,
                            paint.gamma_multiply(0.38),
                        );
                    }
                    if terminal_cell.underline() {
                        ui.painter().hline(
                            rect.left()..=(rect.left() + width),
                            rect.bottom() - 2.0,
                            Stroke::new(1.0, paint),
                        );
                    }
                }
            }
        }

        if cursor_visible
            && !block_cursor
            && let Some((row, col)) = cursor_position
            && row < self.rows
            && col < self.cols
        {
            let origin = grid.min + vec2(f32::from(col) * cell.x, f32::from(row) * cell.y);
            match cursor_style {
                CursorStyle::BlinkUnderline | CursorStyle::SteadyUnderline => {
                    ui.painter().hline(
                        origin.x..=(origin.x + cell.x),
                        origin.y + cell.y - 2.0,
                        Stroke::new(2.0, theme::text()),
                    );
                }
                CursorStyle::BlinkVerticalBar | CursorStyle::SteadyVerticalBar => {
                    ui.painter().vline(
                        origin.x + 1.0,
                        (origin.y + 1.0)..=(origin.y + cell.y - 1.0),
                        Stroke::new(2.0, theme::text()),
                    );
                }
                _ => {}
            }
        }
    }
}

/// Where the terminal notes the id it last had the keyboard with.
fn focus_slot() -> egui::Id {
    egui::Id::unique("terminal-keyboard")
}

/// Whether the keyboard is the terminal's.
pub(crate) fn has_keyboard(context: &egui::Context) -> bool {
    let noted = context.data(|data| data.get_temp::<Option<egui::Id>>(focus_slot()));
    let focused = context.memory(|memory| memory.focused());
    focused.is_some() && noted.flatten() == focused
}

fn key_bytes(key: Key, modifiers: egui::Modifiers, application_cursor: bool) -> Option<Vec<u8>> {
    let ctrl = modifiers.ctrl;
    let alt = modifiers.alt;
    let shift = modifiers.shift;
    let mut bytes = match key {
        Key::Enter => vec![b'\r'],
        Key::Backspace => vec![0x7f],
        Key::Tab => {
            if shift {
                b"\x1b[Z".to_vec()
            } else {
                vec![b'\t']
            }
        }
        Key::Escape => vec![0x1b],
        Key::ArrowUp => cursor_key(b'A', application_cursor, modifiers),
        Key::ArrowDown => cursor_key(b'B', application_cursor, modifiers),
        Key::ArrowRight => cursor_key(b'C', application_cursor, modifiers),
        Key::ArrowLeft => cursor_key(b'D', application_cursor, modifiers),
        Key::Home => modified_key(b'H', modifiers),
        Key::End => modified_key(b'F', modifiers),
        Key::PageUp => modified_key(b'5', modifiers),
        Key::PageDown => modified_key(b'6', modifiers),
        Key::Delete => modified_key(b'3', modifiers),
        Key::Insert => modified_key(b'2', modifiers),
        Key::A if ctrl => vec![1],
        Key::B if ctrl => vec![2],
        Key::C if ctrl => vec![3],
        Key::D if ctrl => vec![4],
        Key::E if ctrl => vec![5],
        Key::F if ctrl => vec![6],
        Key::G if ctrl => vec![7],
        Key::H if ctrl => vec![8],
        Key::I if ctrl => vec![9],
        Key::J if ctrl => vec![10],
        Key::K if ctrl => vec![11],
        Key::L if ctrl => vec![12],
        Key::M if ctrl => vec![13],
        Key::N if ctrl => vec![14],
        Key::O if ctrl => vec![15],
        Key::P if ctrl => vec![16],
        Key::Q if ctrl => vec![17],
        Key::R if ctrl => vec![18],
        Key::S if ctrl => vec![19],
        Key::T if ctrl => vec![20],
        Key::U if ctrl => vec![21],
        Key::V if ctrl => vec![22],
        Key::W if ctrl => vec![23],
        Key::X if ctrl => vec![24],
        Key::Y if ctrl => vec![25],
        Key::Z if ctrl => vec![26],
        _ => return None,
    };
    if alt {
        bytes.insert(0, 0x1b);
    }
    Some(bytes)
}

fn cursor_key(final_byte: u8, application_cursor: bool, modifiers: egui::Modifiers) -> Vec<u8> {
    if modifiers.shift || modifiers.ctrl || modifiers.alt {
        return modified_key(final_byte, modifiers);
    }
    if application_cursor {
        vec![0x1b, b'O', final_byte]
    } else {
        vec![0x1b, b'[', final_byte]
    }
}

fn modified_key(number_or_final: u8, modifiers: egui::Modifiers) -> Vec<u8> {
    let mut modifier = 1;
    if modifiers.shift {
        modifier += 1;
    }
    if modifiers.alt {
        modifier += 2;
    }
    if modifiers.ctrl {
        modifier += 4;
    }
    let final_byte = match number_or_final {
        b'2' | b'3' | b'5' | b'6' => b'~',
        final_byte => final_byte,
    };
    if final_byte == b'~' {
        format!("\x1b[{number_or_final};{modifier}~").into_bytes()
    } else if modifier == 1 {
        vec![0x1b, b'[', final_byte]
    } else {
        format!("\x1b[1;{modifier}{}", final_byte as char).into_bytes()
    }
}

fn color(color: Color, foreground: bool) -> Color32 {
    match color {
        Color::Default => {
            if foreground {
                theme::text()
            } else {
                theme::code()
            }
        }
        Color::Rgb(red, green, blue) => Color32::from_rgb(red, green, blue),
        Color::Idx(index) => indexed(index, foreground),
    }
}

fn indexed(index: u8, _foreground: bool) -> Color32 {
    const NORMAL: [Color32; 8] = [
        Color32::from_rgb(28, 30, 34),
        Color32::from_rgb(210, 88, 88),
        Color32::from_rgb(105, 174, 105),
        Color32::from_rgb(210, 166, 80),
        Color32::from_rgb(115, 145, 220),
        Color32::from_rgb(184, 118, 205),
        Color32::from_rgb(82, 176, 190),
        Color32::from_rgb(205, 208, 214),
    ];
    const BRIGHT: [Color32; 8] = [
        Color32::from_rgb(88, 92, 100),
        Color32::from_rgb(238, 112, 112),
        Color32::from_rgb(128, 205, 128),
        Color32::from_rgb(238, 194, 96),
        Color32::from_rgb(139, 168, 244),
        Color32::from_rgb(211, 141, 232),
        Color32::from_rgb(98, 208, 224),
        Color32::from_rgb(245, 246, 248),
    ];
    match index {
        0..=7 => NORMAL[index as usize],
        8..=15 => BRIGHT[index as usize - 8],
        16..=231 => {
            let index = index - 16;
            let red = index / 36;
            let green = (index % 36) / 6;
            let blue = index % 6;
            let scale = |value| if value == 0 { 0 } else { 55 + value * 40 };
            Color32::from_rgb(scale(red), scale(green), scale(blue))
        }
        232..=255 => {
            let value = 8 + (index - 232) * 10;
            Color32::from_rgb(value, value, value)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_keys_use_terminal_byte_values() {
        assert_eq!(
            key_bytes(Key::C, egui::Modifiers::CTRL, false),
            Some(vec![3])
        );
        assert_eq!(
            key_bytes(Key::Enter, egui::Modifiers::NONE, false),
            Some(vec![b'\r'])
        );
        assert_eq!(
            key_bytes(Key::Backspace, egui::Modifiers::NONE, false),
            Some(vec![0x7f])
        );
    }

    #[test]
    fn cursor_keys_follow_application_mode() {
        assert_eq!(
            key_bytes(Key::ArrowUp, egui::Modifiers::NONE, false),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(
            key_bytes(Key::ArrowUp, egui::Modifiers::NONE, true),
            Some(b"\x1bOA".to_vec())
        );
    }

    #[test]
    fn ansi_indexes_cover_truecolor_fallbacks() {
        assert_ne!(indexed(1, true), indexed(9, true));
        assert_ne!(indexed(196, true), indexed(15, true));
    }
}
