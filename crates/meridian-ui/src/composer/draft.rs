use crate::attachments::{ImageJobs, ImageResult, ImageSource, SelectedAttachment};
use egui::Ui;
use meridian_server::attachments::{LIMITS, MAX_FILES, MAX_MESSAGE_BYTES, validate_name};
use std::path::PathBuf;
use std::sync::{Arc, mpsc};

#[derive(Default)]
pub struct Draft {
    pub text: String,
    pub files: Vec<SelectedAttachment>,
    pub(super) error: Option<String>,
    pub(super) preparing_image: Option<mpsc::Receiver<ImageResult>>,
}

impl Draft {
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.files.is_empty() && self.preparing_image.is_none()
    }

    pub(crate) fn from_text(text: String) -> Self {
        Self {
            text,
            ..Self::default()
        }
    }

    pub fn restore(&mut self, draft: Draft) {
        if !draft.text.is_empty() {
            if !self.text.is_empty() {
                self.text.insert_str(0, "\n\n");
            }
            self.text.insert_str(0, &draft.text);
        }
        let newer = std::mem::replace(&mut self.files, draft.files);
        for file in newer {
            if !self
                .files
                .iter()
                .any(|existing| existing.same_selection(&file))
            {
                self.files.push(file);
            }
        }
        if !self.within_limits() {
            self.error = Some(LIMITS.into());
        }
    }

    fn pasted_bytes(&self) -> usize {
        self.files
            .iter()
            .map(|file| match file {
                SelectedAttachment::File { .. } => 0,
                SelectedAttachment::PastedImage { png, .. } => png.len(),
            })
            .sum()
    }

    pub(super) fn within_limits(&self) -> bool {
        self.files.len() <= MAX_FILES && self.pasted_bytes() <= MAX_MESSAGE_BYTES
    }

    pub(super) fn add_files(&mut self, paths: Vec<PathBuf>) {
        self.error = None;
        for path in paths {
            if self
                .files
                .iter()
                .any(|file| matches!(file, SelectedAttachment::File { path: existing, .. } if existing == &path))
            {
                continue;
            }
            if self.files.len() >= MAX_FILES {
                self.error = Some(LIMITS.into());
                break;
            }
            match path.file_name().and_then(|name| name.to_str()) {
                Some(name) => match validate_name(name) {
                    Ok(()) => self.files.push(SelectedAttachment::file(path)),
                    Err(error) => self.error = Some(error),
                },
                None => self.error = Some("Choose files with valid Unicode names.".into()),
            }
        }
    }

    pub(super) fn start_image(
        &mut self,
        source: ImageSource,
        jobs: &ImageJobs,
        context: &egui::Context,
    ) {
        if self.files.len() >= MAX_FILES || self.pasted_bytes() >= MAX_MESSAGE_BYTES {
            self.error = Some(LIMITS.into());
        } else if self.preparing_image.is_some() {
            self.error = Some("An image is already being prepared.".into());
        } else {
            match jobs.prepare(source, context.clone()) {
                Ok(result) => {
                    self.preparing_image = Some(result);
                    self.error = None;
                }
                Err(error) => self.error = Some(error),
            }
        }
    }

    pub(super) fn finish_image(&mut self) {
        let Some(receiver) = &self.preparing_image else {
            return;
        };
        let result = match receiver.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err("Could not prepare the pasted image.".into())
            }
        };
        self.preparing_image = None;
        match result {
            Ok(png)
                if self.files.len() < MAX_FILES
                    && self.pasted_bytes() + png.len() <= MAX_MESSAGE_BYTES =>
            {
                let name = std::iter::once("Pasted image.png".to_owned())
                    .chain((2..).map(|index| format!("Pasted image {index}.png")))
                    .find(|name| self.files.iter().all(|file| file.name() != name))
                    .expect("a pasted image name is available");
                self.files
                    .push(SelectedAttachment::PastedImage { name, png });
            }
            Ok(_) => self.error = Some(LIMITS.into()),
            Err(error) => self.error = Some(error),
        }
    }
}

pub(super) fn paste_image_event(ui: &Ui) -> Option<Arc<egui::ColorImage>> {
    ui.input_mut(|input| {
        let mut pasted = None;
        input.events.retain(|event| {
            if let egui::Event::PasteImage(image) = event {
                if pasted.is_none() {
                    pasted = Some(image.clone());
                }
                false
            } else {
                true
            }
        });
        pasted
    })
}
