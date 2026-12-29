use crate::attachments::{ImageJobs, ImageResult, ImageSource, SelectedAttachment};
use crate::preview::Reopening;
use egui::Ui;
use meridian_server::attachments::{LIMITS, MAX_FILES, MAX_MESSAGE_BYTES, validate_name};
use std::path::PathBuf;
use std::sync::{Arc, mpsc};

const STILL_REOPENING: &str =
    "Not added, because the message’s own attachments were still coming back. Add it again.";

#[derive(Default)]
pub struct Draft {
    pub text: String,
    pub files: Vec<SelectedAttachment>,
    pub(super) error: Option<String>,
    pub(super) preparing_image: Option<mpsc::Receiver<ImageResult>>,
    pub(super) reopening: Option<Reopening>,
    reopened_files: Vec<u64>,
}

impl Draft {
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.files.is_empty() && !self.is_preparing()
    }

    pub(crate) fn is_preparing(&self) -> bool {
        self.preparing().is_some()
    }

    pub(crate) fn preparing(&self) -> Option<&'static str> {
        if self.reopening.is_some() {
            Some("Preparing attachments…")
        } else {
            self.preparing_image
                .as_ref()
                .map(|_| "Preparing pasted image…")
        }
    }

    pub(crate) fn has_original_files(&self) -> bool {
        self.preparing_image.is_none()
            && self
                .files
                .iter()
                .map(SelectedAttachment::selection)
                .eq(self.reopened_files.iter().copied())
    }

    pub(crate) fn reopened(text: String, files: Option<Reopening>) -> Self {
        Self {
            text,
            reopening: files,
            ..Self::default()
        }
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

    fn held_bytes(&self) -> usize {
        self.files
            .iter()
            .map(|file| match file {
                SelectedAttachment::File { .. } => 0,
                SelectedAttachment::InMemory { file, .. } => file.len(),
            })
            .sum()
    }

    pub(super) fn within_limits(&self) -> bool {
        self.files.len() <= MAX_FILES && self.held_bytes() <= MAX_MESSAGE_BYTES
    }

    pub(super) fn add_files(&mut self, paths: Vec<PathBuf>) {
        if self.reopening.is_some() {
            self.error = Some(STILL_REOPENING.into());
            return;
        }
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
        if self.reopening.is_some() {
            self.error = Some(STILL_REOPENING.into());
        } else if self.files.len() >= MAX_FILES || self.held_bytes() >= MAX_MESSAGE_BYTES {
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

    pub(super) fn finish_reopening(&mut self) {
        let Some(reopening) = &self.reopening else {
            return;
        };
        let reopened = match reopening.files.try_recv() {
            Ok(reopened) => reopened,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err(String::new()),
        };
        self.reopening = None;
        match reopened {
            Ok(files) => {
                self.reopened_files = files.iter().map(SelectedAttachment::selection).collect();
                self.files.splice(0..0, files);
                if !self.within_limits() {
                    self.error = Some(LIMITS.into());
                }
            }
            Err(_) => {
                self.error =
                    Some("Couldn’t bring the attachments along. Attach them again.".into());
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
            Ok(file)
                if self.files.len() < MAX_FILES
                    && self.held_bytes() + file.len() <= MAX_MESSAGE_BYTES =>
            {
                let name = std::iter::once("Pasted image.png".to_owned())
                    .chain((2..).map(|index| format!("Pasted image {index}.png")))
                    .find(|name| self.files.iter().all(|file| file.name() != name))
                    .expect("a pasted image name is available");
                self.files.push(SelectedAttachment::InMemory { name, file });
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

#[cfg(test)]
mod tests;
