use super::driver::{answer, harness_of, hit, open, type_text};
use super::support::{shell_with_thread, thread};
use egui::accesskit::Role;
use egui::epaint::{Shape, TextShape};
use egui::{Rect, Vec2, pos2, vec2};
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

    let keys = boxes_in(&harness, row, false);
    let [keys] = keys[..] else {
        panic!("{keys:?}");
    };
    assert!(close(keys.right(), row.right() - INSET));
    assert!(close(keys.center().y, row.center().y));
    assert_eq!(keys.height(), 18.0);
}

#[test]
fn a_title_stops_before_the_keys() {
    let harness = actions(vec2(180.0, 820.0));
    let row = row(&harness, "Open folder");
    let keys = boxes_in(&harness, row, false);
    let [keys] = keys[..] else {
        panic!("{keys:?}");
    };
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
