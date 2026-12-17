use std::cell::Cell;
use std::io;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::thread;

use slint::{SharedString, VecModel};

use crate::history::{Content, Entry};

use super::ClipboardWindow;

const BLOCK_BYTES: usize = 2048;

struct Request {
    generation: u64,
    text: Arc<str>,
}

pub(super) struct Ready {
    generation: u64,
    blocks: Vec<SharedString>,
}

pub(super) struct Preview {
    selected_id: Cell<Option<i64>>,
    generation: Arc<AtomicU64>,
    requests: Sender<Request>,
}

impl Preview {
    pub(super) fn start(notify: impl Fn(Ready) + Send + 'static) -> io::Result<Self> {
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
                    let mut blocks = Vec::new();
                    for block in text_blocks(&request.text) {
                        if request.generation != current.load(Ordering::Relaxed) {
                            break;
                        }
                        blocks.push(SharedString::from(block));
                    }
                    if request.generation == current.load(Ordering::Relaxed) {
                        notify(Ready {
                            generation: request.generation,
                            blocks,
                        });
                    }
                }
            })?;
        Ok(Self {
            selected_id: Cell::new(None),
            generation,
            requests,
        })
    }

    pub(super) fn select(&self, window: &ClipboardWindow, entry: Option<&Entry>) {
        let id = entry.map(|entry| entry.id);
        if self.selected_id.replace(id) == id {
            return;
        }

        let generation = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
        window.set_preview_blocks(Default::default());
        window.set_preview_status(SharedString::default());
        window.invoke_reset_preview();

        let Some(entry) = entry else {
            return;
        };
        let Content::Text(text) = &entry.content else {
            window.set_preview_status("Изображение PNG".into());
            return;
        };
        if text.len() <= BLOCK_BYTES {
            let block = SharedString::from(text.as_ref());
            window.set_preview_blocks(Rc::new(VecModel::from(vec![block])).into());
            return;
        }

        window.set_preview_status("Загрузка…".into());
        if self
            .requests
            .send(Request {
                generation,
                text: text.clone(),
            })
            .is_err()
        {
            eprintln!("clipboard-manager: Preview worker is unavailable.");
            window.set_preview_status("Не удалось загрузить предпросмотр".into());
        }
    }

    pub(super) fn show(&self, window: &ClipboardWindow, ready: Ready) {
        if ready.generation == self.generation.load(Ordering::Relaxed) {
            window.set_preview_blocks(Rc::new(VecModel::from(ready.blocks)).into());
            window.set_preview_status(SharedString::default());
        }
    }
}

fn text_blocks(mut text: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        if text.is_empty() {
            return None;
        }
        if text.len() <= BLOCK_BYTES {
            return Some(std::mem::take(&mut text));
        }

        let limit = text.floor_char_boundary(BLOCK_BYTES);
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

    #[test]
    fn preview_blocks_keep_multiline_text_and_blank_lines() {
        let first = "a".repeat(BLOCK_BYTES - 4);
        let text = format!("{first}\r\n\r\n\r\nпоследняя строка\n");

        assert_eq!(
            text_blocks(&text).collect::<Vec<_>>(),
            [format!("{first}\r\n"), "\r\nпоследняя строка\n".into()]
        );
    }

    #[test]
    fn preview_blocks_bound_the_size_without_splitting_unicode_characters() {
        let text = "🦀й界".repeat(BLOCK_BYTES);
        let blocks = text_blocks(&text).collect::<Vec<_>>();

        assert!(blocks.len() > 1);
        assert!(blocks.iter().all(|block| block.len() <= BLOCK_BYTES));
        assert_eq!(blocks.concat(), text);
    }

    #[test]
    fn preview_blocks_do_not_insert_a_blank_line_at_the_byte_limit() {
        let first = "a".repeat(BLOCK_BYTES - 1);
        let text = format!("{first}\r\nnext");

        assert_eq!(
            text_blocks(&text).collect::<Vec<_>>(),
            [first, "next".into()]
        );
    }
}
