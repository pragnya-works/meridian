use super::jobs::{ext_in, native_image};
use crate::widgets::Icon;
use egui::{TextureHandle, Ui};
use std::io::Write;
use std::path::Path;

pub(super) fn fit_image(
    ui: &mut Ui,
    texture: &TextureHandle,
    width: f32,
    height: f32,
    alt: String,
) {
    let size = texture.size_vec2();
    let factor = ((width - 24.0) / size.x).min((height - 24.0) / size.y);
    let size = size * factor;
    ui.add_space((height - size.y) / 2.0);
    ui.add(
        egui::Image::new(texture)
            .fit_to_exact_size(size)
            .alt_text(alt),
    );
}

#[cfg(target_os = "macos")]
pub(super) fn show_document(
    ui: &mut Ui,
    texture: &TextureHandle,
    width: f32,
    height: f32,
    id: (usize, usize),
    alt: String,
) {
    let size = texture.size_vec2();
    let size = size * ((width.min(784.0) - 32.0) / size.x).min((height * 1.65) / size.y);
    egui::ScrollArea::vertical()
        .id_salt(id)
        .max_height(height)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(((height - size.y) / 2.0).max(12.0));
                ui.add(
                    egui::Image::new(texture)
                        .fit_to_exact_size(size)
                        .alt_text(alt),
                );
                ui.add_space(12.0);
            });
        });
}

pub(super) fn extension(name: &str) -> Option<&str> {
    name.rsplit_once('.').map(|(_, ext)| ext).filter(|ext| {
        !ext.is_empty() && ext.len() <= 12 && ext.bytes().all(|b| b.is_ascii_alphanumeric())
    })
}

pub(super) fn file_details(name: &str, size: usize) -> String {
    let format = extension(name).map_or("File".to_owned(), |ext| {
        format!("{} file", ext.to_ascii_uppercase())
    });
    format!("{format} · {size} bytes")
}

pub(crate) fn tile_detail(name: &str, size: Option<usize>) -> String {
    let kind = extension(name).map_or("File".to_owned(), str::to_ascii_uppercase);
    match size {
        Some(size) => format!("{kind} · {}", byte_size(size)),
        None => kind,
    }
}

pub(crate) fn byte_size(bytes: usize) -> String {
    match bytes {
        1 => return "1 byte".to_owned(),
        0..1024 => return format!("{bytes} bytes"),
        _ => {}
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = "KiB";
    for larger in ["MiB", "GiB"] {
        if value < 1023.5 {
            break;
        }
        value /= 1024.0;
        unit = larger;
    }
    if value < 9.95 {
        format!("{value:.1} {unit}")
    } else {
        format!("{value:.0} {unit}")
    }
}

pub(super) fn save_copy(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "attachment copy has no directory",
        )
    })?)?;
    file.write_all(bytes)?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

pub(crate) fn icon_for(name: &str) -> Icon {
    if native_image(name)
        || ext_in(
            name,
            &[
                "png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "ico",
            ],
        )
    {
        Icon::Image
    } else {
        Icon::File
    }
}
