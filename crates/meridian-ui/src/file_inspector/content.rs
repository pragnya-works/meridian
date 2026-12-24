use super::code;
use crate::client::{DecodedImage, LoadedFile};
use crate::local_open::LocalApps;
use egui::{ColorImage, Context, TextureHandle};
use meridian_server::workspace_files::WorkspaceFile;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::Receiver;

#[derive(Default)]
pub(crate) enum AppScan {
    #[default]
    Idle,
    Loading(Receiver<Result<LocalApps, String>>),
    Ready(LocalApps),
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    File,
    Changes,
}

#[derive(Default)]
pub(crate) enum Content {
    #[default]
    Idle,
    Loading,
    Text {
        text: String,
        lines: Vec<std::ops::Range<usize>>,
        columns: usize,
        truncated: bool,
    },
    Image(Image),
    Unavailable(&'static str),
    Error(String),
}

pub(crate) struct Image {
    pub media_type: String,
    pub size: u64,
    pub state: ImageState,
}

pub(crate) enum ImageState {
    Decoded(Arc<ColorImage>, [u32; 2]),
    Ready(TextureHandle, [u32; 2]),
    Failed(&'static str),
}

const MAX_IMAGE_SIDE: u32 = 4096;

pub(crate) fn load(file: WorkspaceFile) -> LoadedFile {
    match file {
        WorkspaceFile::Text {
            contents,
            truncated,
        } => LoadedFile::Text {
            contents,
            truncated,
        },
        WorkspaceFile::Image {
            media_type,
            data,
            size,
        } => {
            use base64::Engine;
            const INVALID: &str = "The image data could not be read.";
            let image = base64::engine::general_purpose::STANDARD
                .decode(data)
                .map_err(|_| INVALID)
                .and_then(|bytes| {
                    let format = image::guess_format(&bytes).map_err(|_| INVALID)?;
                    crate::preview::decode_image(&bytes, format, MAX_IMAGE_SIDE)
                })
                .map(|(pixels, size)| DecodedImage {
                    pixels: Arc::new(pixels),
                    size,
                });
            LoadedFile::Image {
                media_type,
                size,
                image,
            }
        }
        WorkspaceFile::NotText => {
            LoadedFile::Unavailable("This file isn’t text or an image Meridian can preview.")
        }
        WorkspaceFile::TooLarge => LoadedFile::Unavailable(
            "This file is over the preview limit: 2 MiB for text, 10 MiB for images.",
        ),
    }
}

pub(super) fn settle_image(ctx: &Context, path: &str, image: &mut Image) {
    if let ImageState::Decoded(pixels, size) = &image.state {
        let texture = ctx.load_texture(
            format!("inspector:{path}"),
            Arc::unwrap_or_clone(pixels.clone()),
            egui::TextureOptions::LINEAR,
        );
        image.state = ImageState::Ready(texture, *size);
    }
}

pub(crate) fn is_markdown(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ["md", "markdown", "mdx", "mdown", "mkd", "mkdn"]
                .iter()
                .any(|known| ext.eq_ignore_ascii_case(known))
        })
}

impl From<Result<LoadedFile, String>> for Content {
    fn from(result: Result<LoadedFile, String>) -> Self {
        match result {
            Ok(LoadedFile::Text {
                contents,
                truncated,
            }) => {
                let mut offset = 0;
                let mut columns = 0;
                let mut lines: Vec<_> = contents
                    .split_inclusive('\n')
                    .map(|line| {
                        let line_len = line
                            .strip_suffix('\n')
                            .map_or(line, |line| line.strip_suffix('\r').unwrap_or(line))
                            .len();
                        let start = offset;
                        offset += line.len();
                        columns = columns.max(code::columns(&line[..line_len]));
                        start..start + line_len
                    })
                    .collect();
                if contents.ends_with('\n') {
                    lines.push(offset..offset);
                }
                Self::Text {
                    text: contents,
                    lines,
                    columns,
                    truncated,
                }
            }
            Ok(LoadedFile::Image {
                media_type,
                size,
                image,
            }) => Self::Image(Image {
                media_type,
                size,
                state: match image {
                    Ok(decoded) => ImageState::Decoded(decoded.pixels, decoded.size),
                    Err(message) => ImageState::Failed(message),
                },
            }),
            Ok(LoadedFile::Unavailable(message)) => Self::Unavailable(message),
            Err(message) => Self::Error(message),
        }
    }
}

pub(super) fn app_cache_key(path: &str) -> String {
    let path = Path::new(path);
    match path.extension().and_then(|extension| extension.to_str()) {
        Some(extension) => format!(".{}", extension.to_ascii_lowercase()),
        None => path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase(),
    }
}
