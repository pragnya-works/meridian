use super::input::focus_slot;
use super::{
    CellPoint, FONT_SIZE, MAX_COLS, MAX_ROWS, MIN_COLS, MIN_ROWS, Selection, Terminal,
    TerminalAction, cells,
};
use crate::theme;
use egui::{Color32, CornerRadius, Rect, Sense, Stroke, Ui, vec2};
use vt100::{Color, CursorStyle, MouseProtocolMode};

impl Terminal {
    pub(super) fn canvas(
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
            if self.running {
                actions.push(TerminalAction::Resize { rows, cols });
            }
        }
        let grid = Rect::from_min_size(
            rect.min,
            vec2(f32::from(cols) * cell.x, f32::from(rows) * cell.y),
        );
        let response = ui.interact(
            surface,
            ui.make_persistent_id("terminal-output"),
            Sense::click_and_drag(),
        );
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

        let mut input = Vec::new();
        self.pointer(ui, &response, grid, cell, &mut input);
        if focused {
            self.keyboard(ui, &mut input);
        }
        if self.running && connected {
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

    fn paint(
        &mut self,
        ui: &Ui,
        grid: Rect,
        cell: egui::Vec2,
        font: &egui::FontId,
        _focused: bool,
    ) {
        let screen = self.parser.screen();
        let cursor_position = (self.running && !screen.hide_cursor() && screen.scrollback() == 0)
            .then(|| screen.cursor_position());
        let cursor_style = screen.cursor_style();
        let block_cursor = matches!(
            cursor_style,
            CursorStyle::Default | CursorStyle::BlinkBlock | CursorStyle::SteadyBlock
        );
        let cursor_visible = cursor_position.is_some();

        for row in 0..self.rows {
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
                    if terminal_cell.bold() && !shown.picture {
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

pub(super) fn color(color: Color, foreground: bool) -> Color32 {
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

pub(super) fn indexed(index: u8, _foreground: bool) -> Color32 {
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
