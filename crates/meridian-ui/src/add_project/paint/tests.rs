use super::name_job;
use crate::theme;
#[test]
fn the_matched_prefix_is_bold_and_the_rest_is_not() {
    let job = name_job("atlas", Some("AT"), theme::text(), 200.0);
    assert_eq!(job.sections.len(), 2);
    let text = |index: usize| {
        let range = &job.sections[index].byte_range;
        &job.text[range.start.0..range.end.0]
    };
    assert_eq!(text(0), "at");
    assert_eq!(text(1), "las");
    let job = name_job("atlas", Some("zz"), theme::text(), 200.0);
    assert_eq!(job.sections.len(), 1);
    let job = name_job("ätlas", Some("a"), theme::text(), 200.0);
    assert_eq!(job.sections.len(), 1, "no match splits a character");
}
