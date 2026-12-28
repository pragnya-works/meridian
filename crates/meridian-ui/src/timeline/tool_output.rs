use super::TimelineContext;
use super::sheet::{Fold, Keep};
use crate::theme;
use egui::text::LayoutJob;
use egui::{Color32, Id, TextFormat, TextStyle, Ui, WidgetText};

const LINE: f32 = 18.0;
const SHOWN_LINES: f32 = 10.0;
pub(super) const COMMAND_LINES: f32 = 6.0;
const PAGE_HEIGHT: f32 = 200.0;
const MAX_FORMATTED_BYTES: usize = 24 * 1024;

pub(super) struct Output<'a> {
    pub id: &'a str,
    pub text: &'a str,
    pub kind: &'a str,
    pub query: Option<&'a str>,
    pub keep: Keep,
}

impl Output<'_> {
    pub(super) fn show(&self, ui: &mut Ui, behind: Color32, cx: &mut TimelineContext<'_>) {
        let key = format!("{}:output", self.id);
        let fold = Fold {
            key: &key,
            keep: self.keep,
            limit: SHOWN_LINES * LINE,
            behind,
        };
        let text = trimmed(self.text);
        if self.kind == "fetch" && reads_as_page(text) {
            let fold = Fold {
                keep: Keep::Start,
                limit: PAGE_HEIGHT,
                ..fold
            };
            if page(ui, fold, text, cx) {
                return;
            }
        }
        let job = (self.kind == "search" && text.len() <= MAX_FORMATTED_BYTES)
            .then(|| grouped_hits(text, self.query))
            .flatten()
            .unwrap_or_else(|| plain(text, theme::text_muted()));
        lines(ui, fold, Id::unique((self.id, "code")), job, text, cx);
    }
}

pub(super) fn command(
    ui: &mut Ui,
    id: &str,
    text: &str,
    shown_lines: f32,
    behind: Color32,
    cx: &mut TimelineContext<'_>,
) {
    let key = format!("{id}:command");
    let fold = Fold {
        key: &key,
        keep: Keep::Start,
        limit: shown_lines * LINE,
        behind,
    };
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.spacing_mut().interact_size.y = 0.0;
        ui.label(plain("$ ", theme::text_faint()));
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let job = plain(text, theme::text());
            lines(ui, fold, Id::unique((&key, "code")), job, text, cx);
        });
    });
}

fn lines(
    ui: &mut Ui,
    fold: Fold<'_>,
    id: Id,
    job: LayoutJob,
    text: &str,
    cx: &mut TimelineContext<'_>,
) {
    let galley = WidgetText::from(job).into_galley(
        ui,
        Some(egui::TextWrapMode::Wrap),
        ui.available_width(),
        TextStyle::Monospace,
    );
    let count = text.lines().count();
    let all = if count as f32 * LINE > fold.limit {
        format!("Show all {count} lines")
    } else {
        "Show all".to_owned()
    };
    fold.text(ui, id, &galley, &all, cx);
}

fn page(ui: &mut Ui, fold: Fold<'_>, text: &str, cx: &mut TimelineContext<'_>) -> bool {
    let Some(page) = crate::markdown::page(ui, text) else {
        return false;
    };
    fold.block(ui, "Show full page", cx, |ui| {
        let style = ui.style_mut();
        for (role, font) in [
            (TextStyle::Body, theme::body(13.0)),
            (TextStyle::Heading, theme::semibold(14.0)),
            (TextStyle::Monospace, theme::mono(12.0)),
        ] {
            style.text_styles.insert(role, font);
        }
        style.visuals.widgets.noninteractive.fg_stroke.color = theme::text_muted();
        style.visuals.widgets.active.fg_stroke.color = theme::text();
        page.show(ui, fold.key);
    });
    true
}

fn format(color: Color32) -> TextFormat {
    TextFormat {
        line_height: Some(LINE),
        ..TextFormat::simple(theme::mono(12.0), color)
    }
}

fn plain(text: &str, color: Color32) -> LayoutJob {
    LayoutJob::simple_format(text.to_owned(), format(color))
}

fn trimmed(text: &str) -> &str {
    let text = text.trim_end();
    let blank = text.len() - text.trim_start().len();
    text[..blank]
        .rfind('\n')
        .map_or(text, |line| &text[line + 1..])
}

fn reads_as_page(text: &str) -> bool {
    text.len() <= MAX_FORMATTED_BYTES
        && !text.starts_with(['<', '{'])
        && (text.contains("](http")
            || text.lines().any(|line| {
                let rest = line.trim_start_matches('#');
                (1..=6).contains(&(line.len() - rest.len())) && rest.starts_with(' ')
            }))
}

fn hit(line: &str) -> Option<(&str, &str, &str)> {
    let mut parts = line.splitn(3, ':');
    let (path, number, code) = (parts.next()?, parts.next()?, parts.next()?);
    let pathlike = path.contains(['/', '.']) && !path.contains(char::is_whitespace);
    (pathlike && number.parse::<u32>().is_ok()).then_some((path, number, code))
}

fn grouped_hits(text: &str, query: Option<&str>) -> Option<LayoutJob> {
    let hits = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(hit)
        .collect::<Option<Vec<_>>>()?;
    let gutter = hits.iter().map(|(_, number, _)| number.len()).max()? + 2;
    let query = query.filter(|query| !query.is_empty());
    let mut job = LayoutJob::default();
    let mut add = |text: &str, color| job.append(text, 0.0, format(color));
    let mut group = None;
    for (path, number, code) in hits {
        if group != Some(path) {
            if group.is_some() {
                add("\n\n", theme::text_faint());
            }
            let (folder, name) = path.split_at(path.rfind('/').map_or(0, |slash| slash + 1));
            add(folder, theme::text_faint());
            add(name, theme::text());
            group = Some(path);
        }
        add(&format!("\n{number:<gutter$}"), theme::text_faint());
        let mut rest = code.trim_end();
        while let Some((before, after)) = query.and_then(|query| rest.split_once(query)) {
            add(before, theme::text_muted());
            add(query.unwrap_or_default(), theme::text_strong());
            rest = after;
        }
        add(rest, theme::text_muted());
    }
    Some(job)
}

#[cfg(test)]
mod tests {
    use super::{grouped_hits, reads_as_page, trimmed};

    #[test]
    fn only_outer_blank_lines_are_dropped() {
        assert_eq!(trimmed("\n \n  first\n\nlast\n\n\n"), "  first\n\nlast");
        assert_eq!(trimmed("  one"), "  one");
        assert_eq!(trimmed(" \n"), "");
        assert_eq!(trimmed(""), "");
    }

    #[test]
    fn search_hits_group_by_file_and_anything_else_stays_as_written() {
        let hits = "src/a.rs:9:let pad = 4;\nsrc/a.rs:120:  use(pad);\nsrc/b.rs:7:pad:1\n";
        let job = grouped_hits(hits, Some("pad")).expect("every line is a hit");
        assert_eq!(
            job.text,
            "src/a.rs\n9    let pad = 4;\n120    use(pad);\n\nsrc/b.rs\n7    pad:1"
        );
        let strong = job
            .sections
            .iter()
            .filter(|section| section.format.color == crate::theme::text_strong())
            .map(|section| &job.text[section.byte_range.start.0..section.byte_range.end.0])
            .collect::<Vec<_>>();
        assert_eq!(strong, ["pad", "pad", "pad"]);
        for other in [
            "src/a.rs\nsrc/b.rs",
            "src/a.rs:9:hit\nsrc/a.rs-10-context",
            "https://example.com:80:text",
            "Found 3 files",
            "",
        ] {
            assert!(grouped_hits(other, None).is_none(), "{other:?}");
        }
    }

    #[test]
    fn only_bounded_markdown_is_read_as_a_page() {
        assert!(reads_as_page("Intro\n\n## Related Pages"));
        assert!(reads_as_page("See [Home](https://example.com)"));
        for other in [
            "<h1>Title</h1>\n# not markdown",
            "{\"a\": \"](http\"}",
            "plain words",
            "#!/bin/sh",
            "####### seven",
        ] {
            assert!(!reads_as_page(other), "{other:?}");
        }
        let page = |length: usize| format!("# {}", "a".repeat(length - 2));
        assert!(reads_as_page(&page(super::MAX_FORMATTED_BYTES)));
        assert!(!reads_as_page(&page(super::MAX_FORMATTED_BYTES + 1)));
    }
}
