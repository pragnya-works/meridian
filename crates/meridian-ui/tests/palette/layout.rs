use super::driver::{answer, harness_of, hit, open, painted, press, type_text, window};
use super::support::{shell_with_thread, thread};
use egui::accesskit::Role;
use egui::epaint::{Shape, TextShape};
use egui::{Key, Rect, Vec2, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::MessageRole;
use meridian_ui::client::ClientUpdate;
use meridian_ui::shell::Shell;
use meridian_ui::theme::Motion;

const WIDE: Vec2 = vec2(1280.0, 820.0);
const INSET: f32 = 8.0;
const ELLIPSIS: f32 = 16.0;

struct Text {
    rect: Rect,
    clip: Rect,
}

fn palette(size: Vec2, project: &str, thread_title: &str) -> Harness<'static, Shell> {
    let (shell, mut owner, current) = shell_with_thread("Current work");
    let mut shell = shell.with_motion(Motion::Reduced);
    owner.title = project.to_owned();
    let other = thread(&owner.id, thread_title, "replay");
    let message = hit(&current, MessageRole::Assistant, &"needle ".repeat(60));
    shell.apply(ClientUpdate::Projects(vec![owner]));
    shell.apply(ClientUpdate::Threads(vec![current, other]));
    let mut harness = harness_of(shell, size);
    open(&mut harness);
    type_text(&mut harness, "needle");
    answer(&mut harness, "needle", vec![message]);
    harness
}

fn actions(size: Vec2) -> Harness<'static, Shell> {
    let (shell, _, _) = shell_with_thread("Current work");
    let mut harness = harness_of(shell.with_motion(Motion::Reduced), size);
    open(&mut harness);
    harness
}

fn row(harness: &Harness<'_, Shell>, label: &str) -> Rect {
    let named = harness.get_all_by_role(Role::Button);
    let mut named = named.filter(|node| {
        let node = node.accesskit_node();
        node.label().is_some_and(|text| text.starts_with(label))
    });
    named.next_back().unwrap().rect()
}

fn text_in(harness: &Harness<'_, Shell>, row: Rect, text: &str) -> Text {
    let mut found = harness.output().shapes.iter().filter_map(|clipped| {
        let Shape::Text(TextShape { pos, galley, .. }) = &clipped.shape else {
            return None;
        };
        let rect = Rect::from_min_size(*pos, galley.size());
        let clip = clipped.clip_rect;
        (galley.job.text.starts_with(text) && row.contains(rect.left_center()))
            .then_some(Text { rect, clip })
    });
    found.next_back().unwrap()
}

fn boxes_in(harness: &Harness<'_, Shell>, row: Rect, textured: bool) -> Vec<Rect> {
    let boxes = harness.output().shapes.iter();
    let boxes = boxes.filter_map(|clipped| match &clipped.shape {
        Shape::Rect(shape) if row.contains_rect(shape.rect) => Some(shape),
        _ => None,
    });
    boxes
        .filter(|shape| shape.brush.is_some() == textured && shape.rect.width() < 100.0)
        .map(|shape| shape.rect)
        .collect()
}

fn keycap(harness: &Harness<'_, Shell>, row: Rect) -> Rect {
    let keys = boxes_in(harness, row, false);
    let [keys] = keys[..] else {
        panic!("{keys:?}");
    };
    keys
}

fn spelled(harness: &Harness<'_, Shell>, keycap: Rect) -> String {
    let shapes = harness.output().shapes.iter();
    let letters = shapes.filter_map(|clipped| match &clipped.shape {
        Shape::Text(TextShape { pos, galley, .. }) => {
            let center = Rect::from_min_size(*pos, galley.size()).center();
            keycap.contains(center).then_some(galley.job.text.as_str())
        }
        _ => None,
    });
    let glyphs = boxes_in(harness, keycap, true);
    let command = if glyphs.is_empty() { "" } else { "Ctrl " };
    format!("{command}{}", letters.collect::<String>())
}

fn tasks() -> Harness<'static, Shell> {
    let titles = (0..30).map(|index| format!("Task number {index:02}"));
    let titles = titles.collect::<Vec<_>>();
    let titles = titles.iter().map(String::as_str).collect::<Vec<_>>();
    let (mut harness, _) = window(&titles);
    harness.set_size(vec2(860.0, 560.0));
    harness.run();
    open(&mut harness);
    type_text(&mut harness, "task");
    harness
}

fn task(harness: &Harness<'_, Shell>, index: usize) -> Rect {
    row(harness, &format!("Task number {index:02}, Meridian"))
}

fn in_view(harness: &Harness<'_, Shell>, index: usize) -> bool {
    let row = task(harness, index);
    let title = format!("Task number {index:02}");
    text_in(harness, row, &title)
        .clip
        .expand(1.0)
        .contains_rect(row)
}

fn close(left: f32, right: f32) -> bool {
    (left - right).abs() <= 0.5
}

fn is_cut_at(text: Rect, end: f32) -> bool {
    text.right() <= end + 0.5 && text.right() > end - ELLIPSIS
}

#[test]
fn an_action_shows_its_icon_title_and_keys_on_one_line() {
    let harness = actions(WIDE);
    let row = row(&harness, "Open folder");
    let title = text_in(&harness, row, "Open folder").rect;
    assert!(close(title.left(), row.left() + INSET + 24.0));
    assert!(close(title.center().y, row.center().y));
    assert!(title.width() > 60.0, "{title:?}");

    let icon = pos2(row.left() + INSET + 7.0, row.center().y);
    let icon = Rect::from_center_size(icon, Vec2::splat(14.0));
    let before_title = row.with_max_x(title.left());
    assert_eq!(boxes_in(&harness, before_title, true), [icon]);

    let keys = keycap(&harness, row);
    assert!(close(keys.right(), row.right() - INSET));
    assert!(close(keys.center().y, row.center().y));
    assert_eq!(keys.height(), 18.0);
}

#[test]
fn each_action_names_its_own_keys() {
    let harness = actions(WIDE);
    for (action, keys) in [
        ("New thread", "Ctrl N"),
        ("Open folder", "Ctrl O"),
        ("Settings", "Ctrl ,"),
        ("Toggle sidebar", "Ctrl B"),
    ] {
        let keycap = keycap(&harness, row(&harness, action));
        assert_eq!(spelled(&harness, keycap), keys, "{action}");
    }
}

#[test]
fn a_title_stops_before_the_keys() {
    let harness = actions(vec2(180.0, 820.0));
    let row = row(&harness, "Open folder");
    let keys = keycap(&harness, row);
    let title = text_in(&harness, row, "Open folder").rect;
    assert!(is_cut_at(title, keys.left() - 8.0), "{title:?} {keys:?}");
}

#[test]
fn a_long_title_and_project_share_the_line_and_a_message_has_its_own() {
    let title = "needle work ".repeat(20);
    let project = "Quite a long project name ".repeat(4);
    for (size, width, detail_width) in [(WIDE, 600.0, 180.0), (vec2(448.0, 820.0), 400.0, 128.0)] {
        let harness = palette(size, &project, &title);
        let thread = row(&harness, "needle work");
        assert!(close(thread.width(), width), "{thread:?}");
        assert_eq!(thread.height(), 32.0);
        let detail = text_in(&harness, thread, "Quite a long").rect;
        assert!(close(detail.right(), thread.right() - INSET));
        assert!(detail.width() <= detail_width && detail.width() > detail_width - ELLIPSIS);
        assert!(close(detail.center().y, thread.center().y));
        let shown = text_in(&harness, thread, "needle work").rect;
        assert!(is_cut_at(shown, detail.left() - 12.0), "{shown:?}");

        let message = row(&harness, "Current work: ");
        assert_eq!(message.height(), 48.0);
        let title = text_in(&harness, message, "Current work").rect;
        let excerpt = text_in(&harness, message, "needle").rect;
        assert!(close(title.center().y, message.top() + 14.0));
        assert!(close(excerpt.center().y, message.bottom() - 14.0));
        assert_eq!(title.left(), excerpt.left());
        assert!(is_cut_at(excerpt, message.right() - INSET), "{excerpt:?}");
        let project = text_in(&harness, message, "Quite a long").rect;
        assert!(close(project.center().y, title.center().y));
    }
}

#[test]
fn the_list_and_the_field_fill_the_palette_and_fit_a_short_window() {
    for (height, list) in [(820.0, 416.0), (560.0, 368.0)] {
        let harness = actions(vec2(1280.0, height));
        let row = row(&harness, "Open folder");
        let shown = text_in(&harness, row, "Open folder").clip;
        assert!(close(shown.height(), list), "{shown:?}");
        let field = harness.get_by_role(Role::TextInput).rect();
        assert!(close(field.right(), row.right() - INSET), "{field:?}");
    }
}

#[test]
fn the_list_follows_the_highlight_down_and_back_up() {
    let mut harness = tasks();
    for index in 0..20 {
        assert!(in_view(&harness, index), "row {index}, going down");
        press(&mut harness, Key::ArrowDown);
    }
    press(&mut harness, Key::ArrowUp);
    for index in (1..20).rev() {
        assert!(in_view(&harness, index), "row {index}, going up");
        press(&mut harness, Key::ArrowUp);
    }
    assert!(in_view(&harness, 0), "the first row, going up");
    assert!(
        painted(&harness, "Threads"),
        "the first row lost its heading"
    );
}

#[test]
fn the_wheel_scrolls_the_list_away_from_the_highlight() {
    let mut harness = tasks();
    harness.hover_at(task(&harness, 0).center());
    harness.run();
    harness.run_steps(10);
    harness.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -2000.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: egui::Modifiers::NONE,
    });
    harness.run();
    assert!(!in_view(&harness, 0), "the highlight pulled the list back");
    assert!(in_view(&harness, 19));
}
