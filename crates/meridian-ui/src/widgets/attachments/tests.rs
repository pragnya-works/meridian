use super::*;
use crate::theme;
use egui::{Rect, Shape, Ui, Vec2, pos2, vec2};

fn styled_harness<State>(
    size: Vec2,
    state: State,
    mut app: impl FnMut(&mut Ui, &mut State) + 'static,
) -> egui_kittest::Harness<'static, State> {
    let mut styled = false;
    egui_kittest::Harness::builder()
        .with_size(size)
        .build_ui_state(
            move |ui, state| {
                if !styled {
                    theme::install(ui.ctx());
                    egui_extras::install_image_loaders(ui.ctx());
                    styled = true;
                    ui.ctx().request_discard("installing fonts");
                    return;
                }
                app(ui, state);
            },
            state,
        )
}

#[test]
fn cover_crop_fills_the_tile_from_the_image_center() {
    let close = |uv: Rect, min: [f32; 2], max: [f32; 2]| {
        let expected = Rect::from_min_max(min.into(), max.into());
        assert!(
            (uv.min - expected.min).length() < 1e-5 && (uv.max - expected.max).length() < 1e-5,
            "{uv:?} != {expected:?}"
        );
    };
    let square = Vec2::splat(54.0);
    close(
        cover_uv(vec2(200.0, 100.0), square),
        [0.25, 0.0],
        [0.75, 1.0],
    );
    close(
        cover_uv(vec2(30.0, 120.0), square),
        [0.0, 0.375],
        [1.0, 0.625],
    );
    close(
        cover_uv(vec2(300.0, 100.0), vec2(60.0, 40.0)),
        [0.25, 0.0],
        [0.75, 1.0],
    );
    close(cover_uv(vec2(64.0, 64.0), square), [0.0, 0.0], [1.0, 1.0]);
    close(cover_uv(Vec2::ZERO, square), [0.0, 0.0], [1.0, 1.0]);
    close(
        cover_uv(vec2(10.0, 10.0), Vec2::ZERO),
        [0.0, 0.0],
        [1.0, 1.0],
    );
}

#[test]
fn wrapped_width_is_the_widest_line_egui_will_lay_out() {
    assert_eq!(wrapped_width([], 400.0), 0.0);
    assert_eq!(wrapped_width([56.0], 400.0), 56.5);
    // 56 + 8 + 180 fits; 150 more does not, and starts the second line.
    assert_eq!(wrapped_width([56.0, 180.0, 150.0], 300.0), 244.5);
    // A line that exactly fills the row is kept whole.
    assert_eq!(wrapped_width([146.0, 146.0], 300.0), 300.0);
    assert_eq!(wrapped_width([240.0], 100.0), 100.0);
}

#[test]
fn attachment_tiles_wrap_whole_and_report_the_width_they_take() {
    const ROW: f32 = 380.0;
    let files = [
        ("diagram.png", "PNG · 4.2 KiB"),
        ("Spec – résumé.pdf", "PDF · 39 bytes"),
        ("notes.txt", "TXT"),
        ("quarterly-revenue-forecast-v3-final.xlsx", "XLSX · 48 KiB"),
        ("Pasted image.png", "PNG"),
    ];
    let mut harness = styled_harness(
        vec2(ROW + 40.0, 320.0),
        (Vec::new(), 0.0),
        move |ui, (tiles, wrapped): &mut (Vec<(Rect, f32)>, f32)| {
            tiles.clear();
            ui.allocate_ui(vec2(ROW, 320.0), |ui| {
                attachment_row(ui, |ui| {
                    let mut widths = Vec::new();
                    for (name, detail) in files {
                        let art = if name.ends_with(".png") {
                            TileArt::PendingImage
                        } else {
                            TileArt::Icon(Icon::File)
                        };
                        let width = attachment_tile_width(ui, name, detail, &art, ROW);
                        let id = ui.make_persistent_id(name);
                        let tile = attachment_tile(ui, id, name, detail, art);
                        tiles.push((tile.rect, width));
                        widths.push(width);
                    }
                    *wrapped = wrapped_width(widths, ROW);
                });
            });
        },
    );
    harness.run();
    let (tiles, wrapped) = harness.state();
    let left = tiles[0].0.left();
    let mut lines = Vec::<f32>::new();
    for (index, (rect, width)) in tiles.iter().enumerate() {
        assert_eq!(
            rect.height(),
            ATTACHMENT_TILE,
            "tile {index} keeps the row height"
        );
        assert_eq!(rect.width(), *width, "tile {index} is as wide as reported");
        assert!(
            rect.left() >= left && rect.right() <= left + ROW,
            "{rect:?}"
        );
        if !lines.contains(&rect.top()) {
            lines.push(rect.top());
            assert_eq!(rect.left(), left, "each line starts at the row edge");
        }
        for (other, _) in &tiles[..index] {
            assert!(!rect.intersects(*other), "{rect:?} overlaps {other:?}");
        }
    }
    assert!(lines.len() >= 2, "five tiles wrap in a {ROW}pt row");
    assert_eq!(tiles[0].0.size(), Vec2::splat(ATTACHMENT_TILE));
    assert!(
        tiles[3].1 <= CARD_MAX_WIDTH,
        "long names elide instead of growing"
    );
    let widest = tiles
        .iter()
        .map(|(rect, _)| rect.right() - left)
        .fold(0.0, f32::max);
    assert!(
        (*wrapped - widest - 0.5).abs() < 1e-3,
        "wrapped width {wrapped} should match the laid-out {widest}"
    );
}

#[test]
fn remove_badge_shows_on_hover_and_removes_its_own_file() {
    use egui_kittest::kittest::Queryable;

    let mut harness = styled_harness(
        vec2(420.0, 160.0),
        vec!["first.txt", "second.txt"],
        |ui, files: &mut Vec<&'static str>| {
            ui.add_space(REMOVE_BADGE_OVERHANG);
            let mut remove = None;
            attachment_row(ui, |ui| {
                for (index, name) in files.iter().enumerate() {
                    let id = ui.make_persistent_id(*name);
                    let tile = attachment_tile(ui, id, name, "TXT", TileArt::Icon(Icon::File));
                    if remove_badge(ui, &tile, &format!("Remove {name}")).clicked() {
                        remove = Some(index);
                    }
                }
            });
            if let Some(index) = remove {
                files.remove(index);
            }
        },
    );
    harness.hover_at(pos2(1.0, 150.0));
    harness.run();
    let badges = |harness: &egui_kittest::Harness<'_, Vec<&'static str>>| {
        harness
            .output()
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Circle(circle) if circle.fill.a() > 0 => Some(circle.center),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert!(badges(&harness).is_empty(), "badges stay hidden at rest");
    harness.get_by_label("Remove first.txt");

    let second = harness.get_by_label("Preview second.txt").rect();
    harness.get_by_label("Preview second.txt").hover();
    harness.run();
    let shown = badges(&harness);
    assert!(!shown.is_empty(), "hovering a tile reveals its badge");
    let corner = pos2(second.right() - 4.0, second.top() + 4.0);
    assert!(shown.iter().all(|center| center.distance(corner) <= 1.0));

    harness.get_by_label("Remove second.txt").click();
    harness.run();
    assert_eq!(harness.state(), &vec!["first.txt"]);
    assert!(harness.query_by_label("Preview second.txt").is_none());
}
