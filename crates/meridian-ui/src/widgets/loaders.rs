use super::ANIMATION_FRAME;
use crate::theme;
use egui::emath::GuiRounding;
use egui::{
    Color32, CornerRadius, Pos2, Rect, Response, Role, Sense, Shape, Stroke, Ui, Vec2, WidgetInfo,
    pos2, vec2,
};

pub(crate) fn paint_status_dot(ui: &Ui, center: egui::Pos2, color: Color32, pulse: bool) {
    if pulse {
        let time = ui.input(|input| input.time) as f32;
        let wave = 0.5 + 0.5 * (time * 2.4).sin();
        ui.painter().circle_filled(
            center,
            3.0 + 2.0 * wave,
            color.gamma_multiply(0.22 * (1.0 - wave)),
        );
    }
    ui.painter().circle_filled(center, 3.0, color);
}

pub fn spinner(ui: &mut Ui, size: f32, color: Color32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    paint_spinner(ui, rect, color);
    response
}

pub(crate) fn paint_spinner(ui: &Ui, rect: Rect, color: Color32) {
    let time = ui.input(|input| input.time) as f32;
    let radius = rect.width() / 2.0 - 1.0;
    let stroke = (rect.width() / 9.0).clamp(1.25, 2.0);
    ui.painter().circle_stroke(
        rect.center(),
        radius,
        Stroke::new(stroke, color.gamma_multiply(0.2)),
    );
    let start = time * 5.0;
    let points = (0..=20)
        .map(|step| {
            let angle = start + step as f32 / 20.0 * std::f32::consts::FRAC_PI_2 * 1.2;
            rect.center() + radius * vec2(angle.cos(), angle.sin())
        })
        .collect();
    ui.painter()
        .add(Shape::line(points, Stroke::new(stroke, color)));
    ui.ctx().request_repaint_after(ANIMATION_FRAME);
}

#[derive(Clone, Copy, Debug)]
pub struct LiveClock {
    seconds: f64,
    still: bool,
}

pub fn live_clock(ui: &Ui, id: egui::Id, motion: theme::Motion) -> LiveClock {
    let now = ui.input(|input| input.time);
    let start = ui.data_mut(|data| *data.get_temp_mut_or_insert_with(id, || now));
    LiveClock {
        seconds: now - start,
        still: motion.is_reduced(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelLoader {
    Drive,
    Dots,
    Orbit,
}

const CHEVRON_DELAYS: [Option<u16>; 9] = [
    Some(90),
    Some(180),
    Some(270),
    Some(0),
    Some(90),
    Some(180),
    Some(90),
    Some(180),
    Some(270),
];

const ORBIT_DELAYS: [Option<u16>; 9] = [
    Some(0),
    Some(110),
    Some(220),
    Some(770),
    None,
    Some(330),
    Some(660),
    Some(550),
    Some(440),
];

const PIXEL_CELL: f32 = 4.0;

const PIXEL_GAP: f32 = 1.5;

pub const PIXEL_GRID: f32 = 3.0 * PIXEL_CELL + 2.0 * PIXEL_GAP;

impl PixelLoader {
    fn delays(self) -> &'static [Option<u16>; 9] {
        match self {
            Self::Drive | Self::Dots => &CHEVRON_DELAYS,
            Self::Orbit => &ORBIT_DELAYS,
        }
    }

    fn cycle(self) -> f64 {
        match self {
            Self::Drive | Self::Dots => 650.0,
            Self::Orbit => 950.0,
        }
    }
}

fn pixel_opacity(delay: Option<u16>, cycle: f64, millis: f64, still: bool) -> f32 {
    const REST: f32 = 0.15;
    let Some(delay) = delay else {
        return 0.07;
    };
    let local = millis - f64::from(delay);
    if still || local < 0.0 {
        return REST;
    }
    let progress = (local % cycle / cycle) as f32;
    if progress < 0.18 {
        REST + (1.0 - REST) * ease_in_out(progress / 0.18)
    } else if progress < 0.42 {
        1.0
    } else if progress < 0.62 {
        1.0 - (1.0 - REST) * ease_in_out((progress - 0.42) / 0.2)
    } else {
        REST
    }
}

fn ease_in_out(x: f32) -> f32 {
    let mut s = x;
    for _ in 0..3 {
        s -= (((0.52 * s - 0.78) * s + 1.26) * s - x) / ((1.56 * s - 1.56) * s + 1.26);
    }
    s * s * (3.0 - 2.0 * s)
}

pub fn paint_pixel_loader(
    ui: &Ui,
    center: Pos2,
    loader: PixelLoader,
    color: Color32,
    clock: LiveClock,
) {
    let grid = Rect::from_center_size(center, Vec2::splat(PIXEL_GRID));
    if !ui.is_rect_visible(grid) {
        return;
    }
    let pixels_per_point = ui.pixels_per_point();
    let millis = clock.seconds * 1_000.0;
    for (index, delay) in loader.delays().iter().enumerate() {
        let offset = vec2((index % 3) as f32, (index / 3) as f32) * (PIXEL_CELL + PIXEL_GAP);
        let cell = Rect::from_min_size(
            (grid.min + offset).round_to_pixels(pixels_per_point),
            Vec2::splat(PIXEL_CELL),
        );
        let fill = color.gamma_multiply(pixel_opacity(*delay, loader.cycle(), millis, clock.still));
        if loader == PixelLoader::Dots {
            ui.painter()
                .circle_filled(cell.center(), PIXEL_CELL / 2.0, fill);
        } else {
            ui.painter().rect_filled(cell, CornerRadius::same(1), fill);
        }
    }
    if !clock.still {
        ui.ctx().request_repaint_after(ANIMATION_FRAME);
    }
}

const SHIMMER_CYCLE: f64 = 1.4;

const SHIMMER_STOPS: [f32; 3] = [0.35, 0.5, 0.65];

fn shimmer_progress(clock: LiveClock) -> f32 {
    if clock.still {
        0.75
    } else {
        (clock.seconds.rem_euclid(SHIMMER_CYCLE) / SHIMMER_CYCLE) as f32
    }
}

fn shimmer_stop(x: f32, width: f32, progress: f32) -> f32 {
    (x / (2.0 * width) + 0.75 - progress).rem_euclid(1.0)
}

fn shimmer_color(stop: f32, base: Color32, highlight: Color32) -> Color32 {
    base.lerp_to_gamma(highlight, (1.0 - (stop - 0.5).abs() / 0.15).max(0.0))
}

pub fn shimmer_text(
    ui: &mut Ui,
    text: &str,
    font: egui::FontId,
    base: Color32,
    clock: LiveClock,
) -> Response {
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, base);
    let (rect, response) = ui.allocate_exact_size(galley.size(), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
    if ui.is_rect_visible(rect) {
        let swept = shimmer_galley(&galley, shimmer_progress(clock), base, theme::text_strong());
        ui.painter()
            .galley(rect.min, std::sync::Arc::new(swept), base);
        if !clock.still {
            ui.ctx().request_repaint_after(ANIMATION_FRAME);
        }
    }
    response
}

fn shimmer_galley(
    galley: &egui::Galley,
    progress: f32,
    base: Color32,
    highlight: Color32,
) -> egui::Galley {
    let mut swept = galley.clone();
    let width = galley.size().x;
    if width <= 0.0 {
        return swept;
    }
    let color_at = |x: f32| shimmer_color(shimmer_stop(x, width, progress), base, highlight);
    let bends = SHIMMER_STOPS.map(|stop| (stop - 0.75 + progress).rem_euclid(1.0) * 2.0 * width);
    for placed in &mut swept.rows {
        let origin = placed.pos.x - galley.rect.left();
        let row = std::sync::Arc::make_mut(&mut placed.row);
        sweep_row(row, origin, &bends, &color_at);
    }
    swept.num_vertices = swept
        .rows
        .iter()
        .map(|row| row.visuals.mesh.vertices.len())
        .sum();
    swept.num_indices = swept
        .rows
        .iter()
        .map(|row| row.visuals.mesh.indices.len())
        .sum();
    swept
}

fn sweep_row(
    row: &mut egui::epaint::text::Row,
    origin: f32,
    bends: &[f32; 3],
    color_at: &impl Fn(f32) -> Color32,
) {
    use egui::epaint::Vertex;

    let mesh = &row.visuals.mesh;
    let quads = mesh.vertices.len() / 4;
    let plain = row.visuals.glyph_vertex_range == (0..mesh.vertices.len())
        && row.visuals.glyph_index_start == 0
        && mesh.vertices.len() == quads * 4
        && mesh.indices.len() == quads * 6;
    if !plain {
        let glyphs = row.visuals.glyph_vertex_range.clone();
        for vertex in &mut row.visuals.mesh.vertices[glyphs] {
            vertex.color = color_at(origin + vertex.pos.x);
        }
        return;
    }
    let mut keep = vec![false; quads];
    for glyph in &row.glyphs {
        if glyph.is_color
            && !glyph.uv_rect.is_nothing()
            && let Some(quad) = keep.get_mut(glyph.first_vertex as usize / 4)
        {
            *quad = true;
        }
    }
    let mut vertices = Vec::with_capacity(mesh.vertices.len() + 4 * bends.len());
    let mut indices = Vec::with_capacity(mesh.indices.len() + 6 * bends.len());
    let mut first = Vec::with_capacity(quads + 1);
    for (quad, corners) in mesh.vertices.as_chunks::<4>().0.iter().enumerate() {
        first.push(vertices.len() as u32);
        let [top_left, top_right, bottom_left, _] = *corners;
        let (left, right) = (top_left.pos.x, top_right.pos.x);
        if keep[quad] || right <= left {
            let start = vertices.len() as u32;
            vertices.extend_from_slice(corners);
            indices.extend([0, 1, 2, 2, 1, 3].map(|index| start + index));
            continue;
        }
        let mut cuts = [left; 5];
        let mut count = 1;
        for bend in bends.iter().map(|bend| bend - origin) {
            if bend > left && bend < right {
                cuts[count] = bend;
                count += 1;
            }
        }
        cuts[count] = right;
        cuts[..=count].sort_by(f32::total_cmp);
        let edge = |x: f32| {
            let u = top_left.uv.x + (top_right.uv.x - top_left.uv.x) * (x - left) / (right - left);
            let color = color_at(origin + x);
            [
                Vertex {
                    pos: pos2(x, top_left.pos.y),
                    uv: pos2(u, top_left.uv.y),
                    color,
                },
                Vertex {
                    pos: pos2(x, bottom_left.pos.y),
                    uv: pos2(u, bottom_left.uv.y),
                    color,
                },
            ]
        };
        for piece in cuts[..=count].windows(2) {
            let ([top_a, bottom_a], [top_b, bottom_b]) = (edge(piece[0]), edge(piece[1]));
            let start = vertices.len() as u32;
            vertices.extend_from_slice(&[top_a, top_b, bottom_a, bottom_b]);
            indices.extend([0, 1, 2, 2, 1, 3].map(|index| start + index));
        }
    }
    first.push(vertices.len() as u32);
    for glyph in &mut row.glyphs {
        glyph.first_vertex = first[(glyph.first_vertex as usize / 4).min(quads)];
    }
    row.visuals.glyph_vertex_range = 0..vertices.len();
    row.visuals.mesh.vertices = vertices;
    row.visuals.mesh.indices = indices;
}

#[cfg(test)]
mod tests;
