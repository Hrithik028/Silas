use std::path::Path;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use silas_core::{model::{Attachment, Message}, sealed};

/// Largest image sent to a model; providers refuse bigger ones.
const MAX_IMAGE_BYTES: u64 = 5 * 1024 * 1024;
const MAX_IMAGES: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub mime: String,
    pub base64: String,
    /// The image's file; empty for a picture that a tool took.
    pub path: String,
}

impl Image {
    /// A PNG picture from a tool.
    pub fn png(bytes: &[u8]) -> Self {
        Self { mime: "image/png".into(), base64: STANDARD.encode(bytes), path: String::new() }
    }

    /// A file that another program can read, which the stored one cannot once it is encrypted.
    pub(crate) fn readable_path(&self) -> String {
        match sealed::readable_copy(Path::new(&self.path)) {
            Ok(path) => path.to_string_lossy().into_owned(),
            Err(_) => self.path.clone(),
        }
    }

    pub(crate) fn data_url(&self) -> String {
        format!("data:{};base64,{}", self.mime, self.base64)
    }
}

fn read(file: &Attachment) -> Option<Image> {
    if !file.is_image() || std::fs::metadata(&file.path).ok()?.len() > MAX_IMAGE_BYTES {
        return None;
    }
    let bytes = sealed::read_file(Path::new(&file.path)).ok()?;
    Some(Image { mime: file.mime.clone(), base64: STANDARD.encode(bytes), path: file.path.clone() })
}

/// The images attached to the person's newest message, which the model is answering.
pub(crate) fn latest(history: &[Message]) -> Vec<Image> {
    history
        .iter()
        .rev()
        .find(|m| m.role == "user" && matches!(m.kind.as_str(), "" | "text"))
        .map(|m| m.attachments.iter().filter_map(read).take(MAX_IMAGES).collect())
        .unwrap_or_default()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn with_image(dir: &std::path::Path) -> Message {
        let path = dir.join("shot.png");
        std::fs::write(&path, [1u8, 2, 3]).unwrap();
        let file = |name: &str, mime: &str, path: &std::path::Path| Attachment {
            name: name.into(),
            mime: mime.into(),
            path: path.to_string_lossy().into_owned(),
            ..Attachment::default()
        };
        Message {
            role: "user".into(),
            kind: "text".into(),
            text: "What is this?".into(),
            attachments: vec![file("shot.png", "image/png", &path), file("cv.pdf", "application/pdf", &path)],
            ..Message::default()
        }
    }

    #[test]
    fn only_the_newest_messages_images_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let older = with_image(dir.path());
        let newest = Message { role: "user".into(), text: "Thanks".into(), ..Message::default() };
        assert!(latest(&[older.clone(), newest]).is_empty());
        let found = latest(&[older]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].data_url(), "data:image/png;base64,AQID");
    }
}
