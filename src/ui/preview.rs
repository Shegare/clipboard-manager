use std::cell::Cell;
use std::io;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::thread;

use slint::{Image, SharedString, VecModel};

use crate::config::Dev;
use crate::history::{Content, Entry};
use crate::locale::Locale;

use super::{ClipboardWindow, files, pictures};

struct Request {
    generation: u64,
    content: Content,
}

pub(super) struct Ready {
    generation: u64,
    content: Rendered,
}

enum Rendered {
    Text(Vec<SharedString>),
    Image(pictures::Pixels),
    Files(files::Details),
    ImageUnavailable,
}

pub(super) struct Preview {
    selected_id: Cell<Option<i64>>,
    generation: Arc<AtomicU64>,
    requests: Sender<Request>,
    block_bytes: usize,
    locale: Locale,
}

impl Preview {
    pub(super) fn start(
        dev: Dev,
        locale: Locale,
        notify: impl Fn(Ready) + Send + 'static,
    ) -> io::Result<Self> {
        let (requests, receiver) = mpsc::channel::<Request>();
        let generation = Arc::new(AtomicU64::new(0));
        let current = generation.clone();
        thread::Builder::new()
            .name("clipboard-preview".into())
            .spawn(move || {
                for request in receiver {
                    if request.generation != current.load(Ordering::Relaxed) {
                        continue;
                    }
                    let content = match request.content {
                        Content::Text(text) => Rendered::Text(
                            text_blocks(&text, dev.preview_block_bytes)
                                .take_while(|_| {
                                    request.generation == current.load(Ordering::Relaxed)
                                })
                                .map(SharedString::from)
                                .collect(),
                        ),
                        Content::Image(path) => load_image(path, dev),
                        Content::Files(paths) => {
                            Rendered::Files(files::load(&paths, dev, locale, || {
                                request.generation == current.load(Ordering::Relaxed)
                            }))
                        }
                    };
                    if request.generation == current.load(Ordering::Relaxed) {
                        notify(Ready {
                            generation: request.generation,
                            content,
                        });
                    }
                }
            })?;
        Ok(Self {
            selected_id: Cell::new(None),
            generation,
            requests,
            block_bytes: dev.preview_block_bytes,
            locale,
        })
    }

    pub(super) fn refresh_selection(&self) {
        self.selected_id.set(None);
    }

    pub(super) fn select(&self, window: &ClipboardWindow, entry: Option<&Entry>) {
        let id = entry.map(|entry| entry.id);
        if self.selected_id.replace(id) == id {
            return;
        }

        let generation = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
        window.set_preview_blocks(Default::default());
        window.set_file_fields(Default::default());
        window.set_file_thumbnail(Image::default());
        window.set_preview_status(SharedString::default());
        window.set_preview_image(Image::default());
        window.invoke_reset_preview();

        let Some(entry) = entry else {
            return;
        };
        if let Content::Text(text) = &entry.content
            && text.len() <= self.block_bytes
        {
            let block = SharedString::from(text.as_ref());
            window.set_preview_blocks(Rc::new(VecModel::from(vec![block])).into());
            return;
        }

        window.set_preview_status(self.locale.get_string("preview-loading").into());
        if self
            .requests
            .send(Request {
                generation,
                content: entry.content.clone(),
            })
            .is_err()
        {
            eprintln!("clipboard-manager: Preview worker is unavailable.");
            window.set_preview_status(self.locale.get_string("preview-load-failed").into());
        }
    }

    pub(super) fn show(&self, window: &ClipboardWindow, ready: Ready) {
        if ready.generation != self.generation.load(Ordering::Relaxed) {
            return;
        }
        window.set_preview_status(SharedString::default());
        match ready.content {
            Rendered::Text(blocks) => {
                window.set_preview_blocks(Rc::new(VecModel::from(blocks)).into())
            }
            Rendered::Image(pixels) => window.set_preview_image(Image::from_rgba8(pixels)),
            Rendered::Files(details) => {
                window.set_file_fields(Rc::new(VecModel::from(details.fields)).into());
                if let Some(pixels) = details.thumbnail {
                    window.set_file_thumbnail(Image::from_rgba8(pixels));
                }
            }
            Rendered::ImageUnavailable => window
                .set_preview_status(self.locale.get_string("preview-image-load-failed").into()),
        }
    }
}

fn load_image(path: PathBuf, dev: Dev) -> Rendered {
    match pictures::load_png(&path, dev) {
        Ok(image) => Rendered::Image(pictures::pixel_buffer(image.into_rgba8())),
        Err(error) => {
            eprintln!("clipboard-manager: Failed to load the image preview: {error}");
            Rendered::ImageUnavailable
        }
    }
}

fn text_blocks(mut text: &str, block_bytes: usize) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        if text.is_empty() {
            return None;
        }
        if text.len() <= block_bytes {
            return Some(std::mem::take(&mut text));
        }

        let limit = text.floor_char_boundary(block_bytes);
        let prefix = &text[..limit];
        let line_prefix = if text.as_bytes().get(limit) == Some(&b'\n') {
            &text[..limit + 1]
        } else {
            prefix
        };
        if let Some((block, _)) = line_prefix.rsplit_once('\n') {
            // Stacking blocks supplies the line break that separates them.
            text = &text[block.len() + 1..];
            return Some(block.strip_suffix('\r').unwrap_or(block));
        }

        let split = prefix
            .char_indices()
            .rev()
            .find(|(_, character)| character.is_whitespace())
            .map_or(limit, |(index, character)| index + character.len_utf8());
        let (block, rest) = text.split_at(split);
        text = rest;
        Some(block)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLOCK_BYTES: usize = 16;

    #[test]
    fn preview_blocks_keep_multiline_text_and_blank_lines() {
        let block_bytes = Dev::default().preview_block_bytes;
        let first = "a".repeat(block_bytes - 4);
        let text = format!("{first}\r\n\r\n\r\nпоследняя строка\n");

        assert_eq!(
            text_blocks(&text, block_bytes).collect::<Vec<_>>(),
            [format!("{first}\r\n"), "\r\nпоследняя строка\n".into()]
        );
    }

    #[test]
    fn preview_blocks_bound_the_size_without_splitting_unicode_characters() {
        let text = "🦀й界".repeat(BLOCK_BYTES);
        let blocks = text_blocks(&text, BLOCK_BYTES).collect::<Vec<_>>();

        assert!(blocks.len() > 1);
        assert!(blocks.iter().all(|block| block.len() <= BLOCK_BYTES));
        assert_eq!(blocks.concat(), text);
    }

    #[test]
    fn preview_blocks_do_not_insert_a_blank_line_at_the_byte_limit() {
        let first = "a".repeat(BLOCK_BYTES - 1);
        let text = format!("{first}\r\nnext");

        assert_eq!(
            text_blocks(&text, BLOCK_BYTES).collect::<Vec<_>>(),
            [first, "next".into()]
        );
    }
}
