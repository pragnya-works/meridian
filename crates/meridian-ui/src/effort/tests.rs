use super::heat;
use super::slider::{nearest_step, step_x};

#[test]
fn steps_span_the_track_inside_the_thumb_radius_and_snap_to_the_nearest() {
    let (left, right) = (0.0, 228.0);
    assert_eq!(step_x(left, right, 0, 4), 14.0);
    assert_eq!(step_x(left, right, 3, 4), 214.0);
    assert_eq!(step_x(left, right, 0, 1), 114.0);
    assert_eq!(nearest_step(left, right, 4, 0.0), 0);
    assert_eq!(nearest_step(left, right, 4, 90.0), 1);
    assert_eq!(nearest_step(left, right, 4, 130.0), 2);
    assert_eq!(nearest_step(left, right, 4, 999.0), 3);
}

#[test]
fn only_the_top_of_a_scale_lights_the_track() {
    assert_eq!([0, 1, 2].map(|index| heat(index, 3)), [0.0, 0.0, 1.0]);
    assert_eq!([1, 2, 3].map(|index| heat(index, 4)), [0.0, 0.55, 1.0]);
    assert_eq!(heat(0, 1), 0.0);
}
