use super::*;
use crate::theme;

#[test]
fn pixel_delays_match_the_loading_state_formulas() {
    for index in 0..9_usize {
        let (row, column) = (index / 3, index % 3);
        let chevron = (column + row.abs_diff(1)) * 90;
        assert_eq!(CHEVRON_DELAYS[index], Some(chevron as u16), "cell {index}");
        let orbit = [0, 1, 2, 5, 8, 7, 6, 3]
            .iter()
            .position(|&cell| cell == index);
        assert_eq!(
            ORBIT_DELAYS[index],
            orbit.map(|step| step as u16 * 110),
            "cell {index}"
        );
    }
    assert_eq!(PIXEL_GRID, 15.0);
}

#[test]
fn ease_in_out_solves_the_css_bezier() {
    // Bisection on x(s), independent of the Newton steps under test.
    let reference = |x: f32| {
        let (mut low, mut high) = (0.0_f64, 1.0_f64);
        for _ in 0..60 {
            let s = (low + high) / 2.0;
            let t = 1.0 - s;
            if 3.0 * t * t * s * 0.42 + 3.0 * t * s * s * 0.58 + s * s * s < f64::from(x) {
                low = s;
            } else {
                high = s;
            }
        }
        let s = (low + high) / 2.0;
        (3.0 * (1.0 - s) * s * s + s * s * s) as f32
    };
    for step in 0..=1000 {
        let x = step as f32 / 1000.0;
        assert!((ease_in_out(x) - reference(x)).abs() < 1e-5, "at {x}");
    }
}

#[test]
fn pixel_cells_follow_the_pixel_on_keyframes() {
    let close = |actual: f32, expected: f32| {
        assert!((actual - expected).abs() < 1e-4, "{actual} != {expected}");
    };
    let at = |millis: f64| pixel_opacity(Some(90), 650.0, millis, false);
    close(at(0.0), 0.15);
    close(at(90.0), 0.15);
    close(at(90.0 + 0.09 * 650.0), 0.575);
    close(at(90.0 + 0.18 * 650.0), 1.0);
    close(at(90.0 + 0.30 * 650.0), 1.0);
    close(at(90.0 + 0.52 * 650.0), 0.575);
    close(at(90.0 + 0.62 * 650.0), 0.15);
    close(at(90.0 + 0.90 * 650.0), 0.15);
    close(at(90.0 + 1.30 * 650.0), 1.0);
    close(pixel_opacity(Some(90), 650.0, 300.0, true), 0.15);
    close(pixel_opacity(None, 950.0, 300.0, false), 0.07);
}

#[test]
fn shimmer_sweeps_left_to_right_and_rests_where_css_leaves_it() {
    let (base, highlight) = (theme::text_muted(), theme::text_strong());
    let width = 80.0;
    let color =
        |x: f32, progress: f32| shimmer_color(shimmer_stop(x, width, progress), base, highlight);
    // The band enters off the left edge, crosses the middle, and leaves right.
    assert_eq!(shimmer_stop(-0.5 * width, width, 0.0), 0.5);
    assert!((0..=80).all(|x| color(x as f32, 0.0) == base));
    assert_eq!(color(0.5 * width, 0.5), highlight);
    assert_eq!(color(0.5 * width - 0.15 * 2.0 * width, 0.5), base);
    assert_eq!(
        color(0.5 * width - 0.075 * 2.0 * width, 0.5),
        base.lerp_to_gamma(highlight, 0.5)
    );
    let moving = LiveClock {
        seconds: 2.1,
        still: false,
    };
    assert!((shimmer_progress(moving) - 0.5).abs() < 1e-6);
    // Reduced motion stops at `background-position: 0%`, lit at the right edge.
    let still = LiveClock {
        seconds: 2.1,
        still: true,
    };
    assert_eq!(color(width, shimmer_progress(still)), highlight);
    assert_eq!(color(0.0, shimmer_progress(still)), base);
}

#[test]
fn shimmer_cuts_glyphs_at_gradient_bends_and_colors_every_vertex_exactly() {
    let ctx = egui::Context::default();
    let mut laid_out = None;
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        laid_out = Some(ui.painter().layout_no_wrap(
            "Working".to_owned(),
            egui::FontId::proportional(13.0),
            theme::text_muted(),
        ));
    });
    output.textures_delta.clear();
    let galley = laid_out.expect("label laid out");
    let width = galley.size().x;
    let mut cut_any = false;
    for progress in [0.0, 0.3, 0.5, 0.62, 0.75, 0.9] {
        let swept = shimmer_galley(&galley, progress, theme::text_muted(), theme::text_strong());
        for (placed, original) in swept.rows.iter().zip(&galley.rows) {
            let origin = placed.pos.x - galley.rect.left();
            let mesh = &placed.visuals.mesh;
            let before = &original.visuals.mesh;
            assert_eq!(placed.visuals.glyph_vertex_range, 0..mesh.vertices.len());
            assert_eq!(mesh.indices.len(), mesh.vertices.len() / 4 * 6);
            cut_any |= mesh.vertices.len() > before.vertices.len();
            let span = |vertices: &[egui::epaint::Vertex]| -> f32 {
                vertices
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|quad| quad[1].pos.x - quad[0].pos.x)
                    .sum()
            };
            assert!((span(&mesh.vertices) - span(&before.vertices)).abs() < 1e-3);
            for vertex in &mesh.vertices {
                let stop = shimmer_stop(origin + vertex.pos.x, width, progress);
                assert_eq!(
                    vertex.color,
                    shimmer_color(stop, theme::text_muted(), theme::text_strong())
                );
            }
            for piece in mesh.vertices.as_chunks::<4>().0 {
                let (left, right) = (piece[0].pos.x, piece[1].pos.x);
                for stop in SHIMMER_STOPS {
                    let bend = (stop - 0.75 + progress).rem_euclid(1.0) * 2.0 * width - origin;
                    assert!(
                        bend <= left + 1e-3 || bend >= right - 1e-3,
                        "bend {bend} inside piece {left}..{right}"
                    );
                }
            }
            for (glyph, unswept) in placed.glyphs.iter().zip(&original.glyphs) {
                if !unswept.uv_rect.is_nothing() {
                    let start = before.vertices[unswept.first_vertex as usize];
                    let moved = mesh.vertices[glyph.first_vertex as usize];
                    assert_eq!((moved.pos, moved.uv), (start.pos, start.uv));
                }
            }
        }
    }
    assert!(cut_any, "a band crossing the label cuts some glyph");
}
