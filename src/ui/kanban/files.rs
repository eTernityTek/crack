//! Files attached to cards. Autokan keeps them as `/uploads/<id>` links in a card's
//! description and comments (`![name](...)` for images and videos, `[name](...)` for
//! other files). The card shows images as previews and the rest as chips; a click
//! fetches the file through the client (it needs the session) and opens it.

use super::KanbanView;
use crate::ui::input::TextInput;
use crate::ui::theme;
use gpui::{Context, Entity, PathPromptOptions, SharedString, div, img, prelude::*, px};
use std::collections::HashMap;
use std::sync::Arc;

/// A file a description or comment links to.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Attachment {
    pub name: String,
    /// What follows `/uploads/`: a uuid and the file's extension.
    pub id: String,
    /// Written as an image (`![...]`): an image or a video.
    pub media: bool,
}

impl Attachment {
    fn format(&self) -> Option<gpui::ImageFormat> {
        let ext = self
            .id
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())?;
        Some(match ext.as_str() {
            "png" => gpui::ImageFormat::Png,
            "jpg" | "jpeg" => gpui::ImageFormat::Jpeg,
            "gif" => gpui::ImageFormat::Gif,
            "webp" => gpui::ImageFormat::Webp,
            _ => return None,
        })
    }
}

/// A preview, once asked for.
pub(crate) enum Preview {
    Loading,
    /// Decoded and scaled down already, so it draws at once.
    Image(Arc<gpui::RenderImage>),
    Failed,
}

/// The widest a preview is kept.
const PREVIEW_WIDTH: u32 = 480;

/// `bytes` decoded and scaled to preview size, in the pixel order GPUI draws.
fn decode(bytes: &[u8]) -> anyhow::Result<gpui::RenderImage> {
    let picture = image::load_from_memory(bytes)?;
    let picture = if picture.width() > PREVIEW_WIDTH {
        picture.resize(
            PREVIEW_WIDTH,
            u32::MAX,
            image::imageops::FilterType::Triangle,
        )
    } else {
        picture
    };
    let mut pixels = picture.to_rgba8();
    // GPUI draws BGRA.
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Ok(gpui::RenderImage::new(vec![image::Frame::new(pixels)]))
}

/// The previews fetched so far, by upload id.
pub(crate) type Previews = HashMap<String, Preview>;

/// The `/uploads/` links in `markdown`, in order, each once.
pub(crate) fn attachments(markdown: &str) -> Vec<Attachment> {
    let mut found: Vec<Attachment> = Vec::new();
    let mut rest = markdown;
    while let Some(at) = rest.find("](/uploads/") {
        let before = &rest[..at];
        let after = &rest[at + "](/uploads/".len()..];
        rest = after;
        let Some(open) = before.rfind('[') else {
            continue;
        };
        let Some(end) = after.find(')') else { break };
        let id = &after[..end];
        let valid = !id.is_empty()
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.');
        if !valid || found.iter().any(|a| a.id == id) {
            continue;
        }
        found.push(Attachment {
            name: before[open + 1..].to_owned(),
            id: id.to_owned(),
            media: before[..open].ends_with('!'),
        });
    }
    found
}

/// `markdown` with its attached images and videos taken out (they're shown below it
/// instead); links to other files keep their names in the text.
pub(crate) fn without_media(markdown: &str) -> String {
    let mut out = markdown.to_owned();
    for attachment in attachments(markdown).into_iter().filter(|a| a.media) {
        out = out.replace(
            &format!("![{}](/uploads/{})", attachment.name, attachment.id),
            "",
        );
    }
    out
}

impl KanbanView {
    /// The previews and chips for the files `markdown` links to, if any.
    pub(crate) fn render_attachments(
        &mut self,
        key: &str,
        markdown: &str,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        let found = attachments(markdown);
        if found.is_empty() {
            return None;
        }
        let mut row = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_start()
            .gap(px(8.));
        for (n, attachment) in found.into_iter().enumerate() {
            let id = SharedString::from(format!("{key}-file-{n}"));
            let open = attachment.clone();
            let mut tile = div()
                .id(id)
                .cursor_pointer()
                .bg(theme::raised_high())
                .on_click(
                    cx.listener(move |this, _, _, cx| this.open_attachment(open.clone(), cx)),
                );
            match attachment
                .format()
                .filter(|_| attachment.media)
                .map(|_| self.preview(&attachment, cx))
            {
                Some(Some(image)) => {
                    tile = tile
                        .p(px(4.))
                        .rounded(px(6.))
                        // A size of its own: an image without one shrinks to nothing in a row.
                        .w(px(248.))
                        .h(px(158.))
                        .child(img(image).size_full())
                }
                Some(None) => {
                    tile = tile
                        .w(px(240.))
                        .h(px(80.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(theme::muted())
                        .child(attachment.name.clone())
                }
                None => {
                    let mark = if attachment.media { "▶" } else { "📎" };
                    tile = tile
                        .px(px(8.))
                        .py(px(4.))
                        .text_color(theme::text())
                        .child(format!("{mark} {}", attachment.name));
                }
            }
            row = row.child(tile);
        }
        Some(row)
    }

    /// The image for `attachment`, fetching it the first time it's asked for.
    fn preview(
        &mut self,
        attachment: &Attachment,
        cx: &mut Context<Self>,
    ) -> Option<Arc<gpui::RenderImage>> {
        match self.previews.get(&attachment.id) {
            Some(Preview::Image(image)) => return Some(image.clone()),
            Some(_) => return None,
            None => {}
        }
        let (Some(client), Some(_)) = (self.client.clone(), attachment.format()) else {
            return None;
        };
        self.previews
            .insert(attachment.id.clone(), Preview::Loading);
        let id = attachment.id.clone();
        let task = crate::runtime::spawn({
            let id = id.clone();
            // Fetched and decoded off the window's thread.
            async move {
                let bytes = client.file(&id).await?;
                tokio::task::spawn_blocking(move || decode(&bytes)).await?
            }
        });
        cx.spawn(async move |this, cx| {
            let preview = match task.await.map_err(anyhow::Error::from).and_then(|r| r) {
                Ok(image) => Preview::Image(Arc::new(image)),
                Err(_) => Preview::Failed,
            };
            let _ = this.update(cx, |view, cx| {
                view.previews.insert(id, preview);
                cx.notify();
            });
        })
        .detach();
        None
    }

    /// Fetches the file into mage's temporary folder and opens it with the system's
    /// program for it.
    fn open_attachment(&mut self, attachment: Attachment, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let task = crate::runtime::spawn(async move {
            let bytes = client.file(&attachment.id).await?;
            let dir = std::env::temp_dir()
                .join("mage-kanban")
                .join(attachment.id.replace('.', "-"));
            std::fs::create_dir_all(&dir)?;
            // The name the person gave it, without anything that would leave the folder.
            let name: String = attachment
                .name
                .chars()
                .map(|c| {
                    if matches!(c, '/' | '\\' | '\0') {
                        '_'
                    } else {
                        c
                    }
                })
                .collect();
            let name = if name.trim().is_empty() || name.starts_with('.') {
                attachment.id.clone()
            } else {
                name
            };
            let path = dir.join(name);
            std::fs::write(&path, bytes)?;
            anyhow::Ok(path)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(anyhow::Error::from).and_then(|r| r);
            let _ = this.update(cx, |view, cx| {
                match result {
                    Ok(path) => cx.open_with_system(&path),
                    Err(error) => {
                        view.notice = Some((format!("Couldn't open the file: {error:#}"), true))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Asks for files, attaches them to `board` and adds their links to `input`.
    pub(crate) fn attach_files(
        &mut self,
        board: i64,
        input: Entity<TextInput>,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let task = crate::runtime::spawn(async move {
                let mut links = Vec::new();
                for path in paths {
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "file".into());
                    let bytes = tokio::fs::read(&path).await?;
                    links.push(client.upload(board, &name, bytes).await?);
                }
                anyhow::Ok(links)
            });
            let result = task.await.map_err(anyhow::Error::from).and_then(|r| r);
            let _ = this.update(cx, |view, cx| {
                match result {
                    Ok(links) => input.update(cx, |input, cx| {
                        let mut text = input.text().trim_end().to_owned();
                        for link in links {
                            if !text.is_empty() {
                                text.push('\n');
                            }
                            text.push_str(&link);
                        }
                        input.set_text(text, cx);
                    }),
                    Err(error) => view.notice = Some((format!("Couldn't attach: {error:#}"), true)),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_to_uploads_are_attachments() {
        let text = "Look: ![shot.png](/uploads/1b2c-3d.png) and [log](/uploads/9f.txt).\n\
            Again ![shot.png](/uploads/1b2c-3d.png), and [a site](https://example.com).";
        assert_eq!(
            attachments(text),
            vec![
                Attachment {
                    name: "shot.png".into(),
                    id: "1b2c-3d.png".into(),
                    media: true
                },
                Attachment {
                    name: "log".into(),
                    id: "9f.txt".into(),
                    media: false
                },
            ]
        );
        assert_eq!(
            without_media(text),
            "Look:  and [log](/uploads/9f.txt).\nAgain , and [a site](https://example.com)."
        );
        // Something that only looks like a link is left alone.
        assert!(attachments("[x](/uploads/../../etc/passwd)").is_empty());
    }
}
