use super::sheet::sheet;
use crate::diff::{DiffLine, DiffLineKind, FileDiff, diff_stats};
use crate::file_inspector::FileSelection;
use crate::widgets::{self, Icon};
use crate::{selection, theme};
use egui::{CornerRadius, Id, Rect, RichText, Sense, Ui, Vec2, pos2, vec2};

pub(super) const MAX_DIFF_LINES: usize = 400;

#[derive(Clone, Copy)]
pub(super) enum Heading<'a> {
    Hidden,
    Label,
    Opens(&'a str),
}

pub(super) fn diff_view(
    ui: &mut Ui,
    id: Id,
    diff: &FileDiff,
    max_lines: usize,
    heading: Heading<'_>,
    file_selection: &mut Option<FileSelection>,
) {
    sheet(ui, |ui| {
        match heading {
            Heading::Hidden => {}
            Heading::Label => heading_row(ui, diff, None, file_selection),
            Heading::Opens(source) => heading_row(ui, diff, Some(source), file_selection),
        }
        diff_lines(
            ui,
            id,
            &diff.lines,
            max_lines,
            widgets::code_language(&diff.path),
        );
    });
}

fn heading_row(
    ui: &mut Ui,
    diff: &FileDiff,
    source: Option<&str>,
    file_selection: &mut Option<FileSelection>,
) {
    let (added, removed) = diff_stats(std::slice::from_ref(diff));
    let sense = if source.is_some() {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), sense);
    if let Some(source) = source {
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                ui.is_enabled(),
                format!("View diff: {}", diff.path),
            )
        });
        if response.clicked() {
            *file_selection = Some(FileSelection::diff(&diff.path, source));
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            ui.painter().rect_filled(
                rect,
                CornerRadius {
                    nw: theme::RADIUS_MD,
                    ne: theme::RADIUS_MD,
                    sw: 0,
                    se: 0,
                },
                theme::surface_hover(),
            );
        }
    }
    file_heading(
        ui,
        rect.shrink2(vec2(12.0, 0.0)),
        &diff.path,
        added,
        removed,
    );
}

pub(super) fn file_heading(ui: &Ui, rect: Rect, path: &str, added: usize, removed: usize) {
    let painter = ui.painter().with_clip_rect(rect);
    let mut right = rect.right();
    let counts = [
        (removed, format!("−{removed}"), theme::diff_del()),
        (added, format!("+{added}"), theme::diff_add()),
    ];
    for (_, text, color) in counts.into_iter().filter(|(count, ..)| *count > 0) {
        let galley = painter.layout_no_wrap(text, theme::mono(11.5), color);
        right -= galley.size().x;
        painter.galley(
            pos2(right, rect.center().y - galley.size().y / 2.0),
            galley,
            color,
        );
        right -= 8.0;
    }
    widgets::paint_icon(
        ui,
        Rect::from_center_size(
            pos2(rect.left() + widgets::ICON_INLINE / 2.0, rect.center().y),
            Vec2::splat(widgets::ICON_INLINE),
        ),
        Icon::File,
        theme::text_faint(),
    );
    let (dir, name) = match path.rfind('/') {
        Some(index) => path.split_at(index + 1),
        None => ("", path),
    };
    let mut job = egui::text::LayoutJob::default();
    job.append(
        dir,
        0.0,
        egui::TextFormat::simple(theme::mono(12.0), theme::text_faint()),
    );
    job.append(
        name,
        0.0,
        egui::TextFormat::simple(theme::mono(12.0), theme::text()),
    );
    let left = rect.left() + widgets::ICON_INLINE + 8.0;
    job.wrap.max_width = (right - 12.0 - left).max(0.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = painter.layout_job(job);
    painter.galley(
        pos2(left, rect.center().y - galley.size().y / 2.0),
        galley,
        theme::text(),
    );
}

pub(super) fn diff_lines(
    ui: &mut Ui,
    id: Id,
    lines: &[DiffLine],
    max_lines: usize,
    language: Option<&str>,
) {
    ui.add_space(6.0);
    ui.spacing_mut().item_spacing.y = 0.0;
    ui.spacing_mut().interact_size.y = 0.0;
    for (index, line) in lines.iter().take(max_lines).enumerate() {
        let (fg, bg, sign, language) = match line.kind {
            DiffLineKind::Add => (theme::diff_add(), Some(theme::diff_add_bg()), "+", language),
            DiffLineKind::Remove => (theme::diff_del(), Some(theme::diff_del_bg()), "−", language),
            DiffLineKind::Hunk => (theme::text_faint(), None, "", None),
            DiffLineKind::Note => (theme::text_faint(), None, "", None),
            DiffLineKind::Context => (theme::text_muted(), None, " ", language),
        };
        let font = theme::mono(12.0);
        let mut job = egui::text::LayoutJob::default();
        job.append(
            &format!("{sign} "),
            0.0,
            egui::TextFormat::simple(font.clone(), fg),
        );
        let code = widgets::code_job(ui, &line.text, language, font, fg);
        for section in code.sections {
            let range = section.byte_range.start.0..section.byte_range.end.0;
            job.append(&code.text[range], section.leading_space, section.format);
        }
        let background = ui.painter().add(egui::Shape::Noop);
        let row = ui
            .horizontal(|ui| {
                ui.add_space(12.0);
                selection::text(ui, id.with(index), job);
            })
            .response
            .rect;
        if let Some(bg) = bg {
            ui.painter().set(
                background,
                egui::Shape::rect_filled(
                    Rect::from_x_y_ranges(ui.max_rect().x_range(), row.y_range()),
                    CornerRadius::ZERO,
                    bg,
                ),
            );
        }
    }
    if lines.len() > max_lines {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.label(
                RichText::new(format!("{} more lines", lines.len() - max_lines))
                    .font(theme::body(12.0))
                    .color(theme::text_faint()),
            );
        });
    }
    ui.add_space(6.0);
}
