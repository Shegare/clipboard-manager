use std::fs::{File, Metadata};
use std::io::BufReader;
use std::path::{Path, PathBuf};

use image::{DynamicImage, ImageDecoder, ImageReader};
use rustix::fs::{Mode, OFlags, open};
use slint::SharedString;

use crate::clipboard::files::accessible_metadata;
use crate::storage::MAX_PNG_BYTES;

use super::FilePreviewField;
use super::pictures::{MAX_DECODE_BYTES, Pixels, pixel_buffer};

pub(super) struct Details {
    pub fields: Vec<FilePreviewField>,
    pub thumbnail: Option<Pixels>,
}

pub(super) fn load(paths: &[PathBuf], current: impl Fn() -> bool) -> Details {
    if let [path] = paths {
        return single(path);
    }

    let fields = std::iter::once(field(format!("Группа файлов ({})", paths.len()), ""))
        .chain(paths.iter().take_while(|_| current()).map(|path| {
            let kind = match accessible_metadata(path) {
                Ok(metadata) => file_kind(path, &metadata),
                Err(_) => "Файл недоступен".into(),
            };
            field(name(path), kind)
        }))
        .collect();
    Details {
        fields,
        thumbnail: None,
    }
}

fn single(path: &Path) -> Details {
    let mut fields = vec![field("Имя", name(path))];
    let mut thumbnail = None;
    match accessible_metadata(path) {
        Ok(metadata) => {
            fields.push(field("Тип", file_kind(path, &metadata)));
            if metadata.is_file() {
                fields.push(field("Размер", format_size(metadata.len())));
                thumbnail = load_thumbnail(path, metadata.len());
            }
        }
        Err(_) => fields.push(field("Файл недоступен", "")),
    }
    let parent = path.parent().unwrap_or(path);
    fields.push(field("Расположение", parent.to_string_lossy().as_ref()));
    Details { fields, thumbnail }
}

fn field(label: impl Into<SharedString>, value: impl Into<SharedString>) -> FilePreviewField {
    FilePreviewField {
        label: label.into(),
        value: value.into(),
    }
}

fn name(path: &Path) -> SharedString {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .as_ref()
        .into()
}

fn file_kind(path: &Path, metadata: &Metadata) -> SharedString {
    if metadata.is_dir() {
        return "Папка".into();
    }
    match path.extension() {
        Some(extension) => format!("Файл {}", extension.to_string_lossy().to_uppercase()).into(),
        None => "Файл".into(),
    }
}

fn format_size(size: u64) -> String {
    for (unit, bytes) in [
        ("ЭиБ", 1 << 60),
        ("ПиБ", 1 << 50),
        ("ТиБ", 1 << 40),
        ("ГиБ", 1 << 30),
        ("МиБ", 1 << 20),
        ("КиБ", 1 << 10),
    ] {
        if size >= bytes {
            let number = format!("{:.1}", size as f64 / bytes as f64);
            return format!("{} {unit}", number.trim_end_matches(".0").replace('.', ","));
        }
    }
    format!("{size} Б")
}

fn load_thumbnail(path: &Path, bytes: u64) -> Option<Pixels> {
    if bytes > MAX_PNG_BYTES as u64 {
        return None;
    }
    // The path can change after the metadata check, including becoming a FIFO.
    let fd = open(
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .ok()?;
    let file = File::from(fd);
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > MAX_PNG_BYTES as u64 {
        return None;
    }
    let mut reader = ImageReader::new(BufReader::new(file))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    let decoder = reader.into_decoder().ok()?;
    if decoder.total_bytes() > MAX_DECODE_BYTES {
        return None;
    }
    let image = DynamicImage::from_decoder(decoder).ok()?;
    Some(pixel_buffer(image.thumbnail(320, 180).into_rgba8()))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn previews_file_metadata_and_decodes_a_thumbnail_from_the_live_path() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Фото.jpg");
        image::RgbImage::new(480, 240).save(&path).unwrap();
        let preview = load(std::slice::from_ref(&path), || true);
        assert_eq!(preview.fields[0].value, "Фото.jpg");
        assert_eq!(preview.fields[1].value, "Файл JPG");
        assert_eq!(
            preview.fields[2].value,
            format_size(fs::metadata(&path).unwrap().len())
        );
        assert_eq!(preview.fields[3].value, directory.path().to_str().unwrap());
        let pixels = preview.thumbnail.unwrap();
        assert_eq!((pixels.width(), pixels.height()), (320, 160));

        fs::remove_file(&path).unwrap();
        let missing = load(&[path], || true);
        assert_eq!(missing.fields[1].label, "Файл недоступен");
        assert!(missing.thumbnail.is_none());
    }

    #[test]
    fn previews_group_in_order_and_reports_large_files_without_decoding() {
        let directory = tempfile::tempdir().unwrap();
        let folder = directory.path().join("папка.txt");
        let video = directory.path().join("видео.mkv");
        let missing = directory.path().join("ушёл");
        fs::create_dir(&folder).unwrap();
        File::create(&video).unwrap().set_len(10 << 30).unwrap();
        let preview = load(&[video.clone(), folder, missing], || true);
        assert_eq!(preview.fields[0].label, "Группа файлов (3)");
        assert_eq!(
            (
                preview.fields[1].label.as_str(),
                preview.fields[1].value.as_str()
            ),
            ("видео.mkv", "Файл MKV")
        );
        assert_eq!(preview.fields[2].value, "Папка");
        assert_eq!(preview.fields[3].value, "Файл недоступен");
        let preview = load(&[video], || true);
        assert_eq!(preview.fields[2].value, "10 ГиБ");
        assert!(preview.thumbnail.is_none());
    }
}
