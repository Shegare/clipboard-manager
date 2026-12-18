use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::error::Error;
use std::io::{self, Cursor};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{self, Sender};
use std::thread;

use image::{DynamicImage, GenericImageView, ImageFormat, ImageReader, RgbaImage, imageops};
use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer, VecModel};

use crate::history::{Content, Entry, History};
use crate::storage::{limited_reader, read_png};

use super::{ClipboardWindow, HistoryThumbnail, ThumbnailStrip};

const THUMBNAIL_SIZE: u32 = 64;
const THUMBNAIL_CAPACITY: usize = 64;
pub(super) type Pixels = SharedPixelBuffer<Rgba8Pixel>;

pub(super) fn load_png(path: &Path) -> Result<DynamicImage, Box<dyn Error>> {
    let reader = ImageReader::with_format(Cursor::new(read_png(path)?), ImageFormat::Png);
    Ok(limited_reader(reader).decode()?)
}

pub(super) fn pixel_buffer(image: RgbaImage) -> Pixels {
    Pixels::clone_from_slice(image.as_raw(), image.width(), image.height())
}

fn thumbnail(image: &DynamicImage) -> Pixels {
    let (width, height) = (image.width(), image.height());
    let side = width.min(height);
    let square = image.view((width - side) / 2, (height - side) / 2, side, side);
    let size = side.min(THUMBNAIL_SIZE);
    pixel_buffer(imageops::thumbnail(&*square, size, size))
}

struct ThumbnailRequest {
    id: i64,
    path: PathBuf,
}

pub(super) struct ThumbnailReady {
    id: i64,
    pixels: Option<Pixels>,
}

#[derive(Default)]
struct ThumbnailCache(VecDeque<(i64, Image)>);

impl ThumbnailCache {
    fn get(&mut self, id: i64) -> Option<Image> {
        let index = self.0.iter().position(|(key, _)| *key == id)?;
        let (_, image) = self.0.remove(index)?;
        self.0.push_back((id, image.clone()));
        Some(image)
    }

    fn insert(&mut self, id: i64, image: Image) {
        if self.0.len() == THUMBNAIL_CAPACITY {
            self.0.pop_front();
        }
        self.0.push_back((id, image));
    }
}

pub(super) struct Thumbnails {
    cache: RefCell<ThumbnailCache>,
    loading: Cell<bool>,
    requests: Sender<ThumbnailRequest>,
}

impl Thumbnails {
    pub(super) fn start(notify: impl Fn(ThumbnailReady) + Send + 'static) -> io::Result<Self> {
        let (requests, receiver) = mpsc::channel::<ThumbnailRequest>();
        thread::Builder::new()
            .name("clipboard-thumbnails".into())
            .spawn(move || {
                for ThumbnailRequest { id, path } in receiver {
                    let pixels = load_png(&path).ok().map(|image| thumbnail(&image));
                    notify(ThumbnailReady { id, pixels });
                }
            })?;
        Ok(Self {
            cache: RefCell::default(),
            loading: Cell::new(false),
            requests,
        })
    }

    pub(super) fn finish(&self, ready: ThumbnailReady) {
        let image = ready.pixels.map(Image::from_rgba8).unwrap_or_default();
        self.cache.borrow_mut().insert(ready.id, image);
        self.loading.set(false);
    }

    pub(super) fn refresh(&self, window: &ClipboardWindow, history: &History) {
        if !window.window().is_visible() {
            return;
        }
        let first = window.get_first_thumbnail_row().max(0);
        let end = window.get_end_thumbnail_row();
        let recent = history.recent().map(|entry| self.for_entry(entry));
        let items = (first..end)
            .map_while(|index| history.visible_entry(index as usize))
            .map(|entry| self.for_entry(entry))
            .collect::<Vec<_>>();
        window.set_recent_thumbnail(recent.unwrap_or_default());
        window.set_thumbnail_strip(ThumbnailStrip {
            first,
            items: Rc::new(VecModel::from(items)).into(),
        });
    }

    fn for_entry(&self, entry: &Entry) -> HistoryThumbnail {
        let Content::Image(path) = &entry.content else {
            return HistoryThumbnail::default();
        };
        let cached = self.cache.borrow_mut().get(entry.id);
        // Request one image at a time so scrolling never queues up obsolete rows.
        if cached.is_none() && !self.loading.get() {
            let request = ThumbnailRequest {
                id: entry.id,
                path: path.clone(),
            };
            self.loading.set(self.requests.send(request).is_ok());
        }
        HistoryThumbnail {
            key: entry.id.to_string().into(),
            source: cached.unwrap_or_default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_thumbnail_request_leaves_loading_clear() {
        let (requests, receiver) = mpsc::channel();
        let thumbnails = Thumbnails {
            cache: RefCell::default(),
            loading: Cell::new(false),
            requests,
        };
        drop(receiver);
        let entry = Entry {
            id: 1,
            content: Content::Image("image.png".into()),
            copied_at: 0,
            pinned: false,
        };

        thumbnails.for_entry(&entry);

        assert!(!thumbnails.loading.get());
    }

    #[test]
    fn thumbnail_is_bounded_and_cropped_from_the_center() {
        let image = RgbaImage::from_fn(160, 80, |x, _| {
            if (40..120).contains(&x) {
                [0, 0, 255, 255].into()
            } else {
                [255, 0, 0, 255].into()
            }
        });
        let preview = thumbnail(&DynamicImage::ImageRgba8(image));
        assert_eq!(
            (preview.width(), preview.height()),
            (THUMBNAIL_SIZE, THUMBNAIL_SIZE)
        );
        assert!(
            preview
                .as_bytes()
                .chunks_exact(4)
                .all(|pixel| pixel == [0, 0, 255, 255])
        );
    }

    #[test]
    fn cache_keeps_recently_viewed_thumbnails_within_capacity() {
        let mut cache = ThumbnailCache::default();
        for id in 0..THUMBNAIL_CAPACITY as i64 {
            cache.insert(id, Image::default());
        }
        assert!(cache.get(0).is_some());
        cache.insert(THUMBNAIL_CAPACITY as i64, Image::default());
        assert!(cache.get(0).is_some());
        assert!(cache.get(1).is_none());
        assert_eq!(cache.0.len(), THUMBNAIL_CAPACITY);
    }
}
