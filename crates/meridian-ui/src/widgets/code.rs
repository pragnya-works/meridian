//! Syntax highlighting for code blocks, diffs and file previews.

use crate::emoji::cluster::keep_sections_whole;
use crate::theme;
use egui::text::LayoutJob;
use egui::{Color32, Ui};
use egui_extras::syntax_highlighting::highlight;

/// The highlighter language for a file path, from its extension.
pub fn code_language(path: &str) -> Option<&str> {
    std::path::Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
}

/// Code in the Meridian syntax palette, or in `color` when the language is
/// unknown. Highlighting only contributes color; the caller picks the font.
pub fn code_job(
    ui: &Ui,
    text: &str,
    language: Option<&str>,
    font: egui::FontId,
    color: Color32,
) -> LayoutJob {
    let Some(language) = language.filter(|_| !text.trim().is_empty()) else {
        return LayoutJob::simple(text.to_owned(), font, color, f32::INFINITY);
    };
    let mut job = highlight(
        ui.ctx(),
        ui.style(),
        &theme::code_theme(font.clone()),
        text,
        language,
    );
    for section in &mut job.sections {
        section.format.font_id = font.clone();
        // egui renders languages it cannot parse as one gray run.
        if matches!(
            section.format.color,
            Color32::LIGHT_GRAY | Color32::DARK_GRAY
        ) {
            section.format.color = color;
        }
    }
    keep_sections_whole(&mut job);
    job
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme;

    #[test]
    fn code_without_a_known_language_keeps_the_callers_color_and_font() {
        let ctx = egui::Context::default();
        let font = theme::mono(12.0);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            for (path, text) in [
                ("notes.txt", "fn main() {}"),
                ("Makefile", "all: build"),
                ("a.rs", "   "),
            ] {
                let job = code_job(
                    ui,
                    text,
                    code_language(path),
                    font.clone(),
                    theme::diff_add(),
                );
                assert_eq!(job.text, text);
                assert!(
                    job.sections
                        .iter()
                        .all(|section| section.format.color == theme::diff_add()
                            && section.format.font_id == font),
                    "{path} must not be highlighted"
                );
            }
            let job = code_job(
                ui,
                "fn main() {}",
                code_language("src/main.rs"),
                font.clone(),
                theme::diff_add(),
            );
            assert!(
                job.sections
                    .iter()
                    .all(|section| section.format.font_id == font)
            );
            assert!(
                job.sections
                    .iter()
                    .any(|section| section.format.color == theme::syntax_keyword())
            );
        });
        output.textures_delta.clear();
    }
}
