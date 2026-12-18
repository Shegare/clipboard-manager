use std::fs::{File, Metadata};
use std::io::BufReader;
use std::path::{Path, PathBuf};

use image::{DynamicImage, ImageDecoder, ImageReader};
use rustix::fs::{Mode, OFlags, open};
use slint::SharedString;

use crate::clipboard::files::accessible_metadata;
use crate::config::Dev;
use crate::locale::Locale;
use crate::storage::limited_reader;

use super::pictures::{Pixels, pixel_buffer};
use super::{FilePreviewField, FilePreviewIcon};

pub(super) struct Details {
    pub fields: Vec<FilePreviewField>,
    pub thumbnail: Option<Pixels>,
}

pub(super) fn load(
    paths: &[PathBuf],
    dev: Dev,
    locale: Locale,
    current: impl Fn() -> bool,
) -> Details {
    if let [path] = paths {
        return single(path, dev, locale);
    }

    let fields = std::iter::once(field(
        locale.get_string_with_args("history-file-group", [("count", paths.len().into())]),
        "",
    ))
    .chain(
        paths
            .iter()
            .take_while(|_| current())
            .map(|path| group_item(path, locale)),
    )
    .collect();
    Details {
        fields,
        thumbnail: None,
    }
}

fn group_item(path: &Path, locale: Locale) -> FilePreviewField {
    let metadata = accessible_metadata(path);
    let icon = if metadata.as_ref().is_ok_and(|metadata| metadata.is_dir()) {
        FilePreviewIcon::Folder
    } else {
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        match extension.to_ascii_lowercase().as_str() {
            "apng" | "avif" | "bmp" | "gif" | "heic" | "heif" | "ico" | "jpeg" | "jpg" | "jxl"
            | "png" | "svg" | "tif" | "tiff" | "webp" => FilePreviewIcon::Image,
            "pdf" => FilePreviewIcon::Pdf,
            "avi" | "m4v" | "mkv" | "mov" | "mp4" | "mpeg" | "mpg" | "ogv" | "webm" | "wmv" => {
                FilePreviewIcon::Video
            }
            "aac" | "aif" | "aiff" | "flac" | "m4a" | "mp3" | "oga" | "ogg" | "opus" | "wav"
            | "wma" => FilePreviewIcon::Audio,
            "7z" | "bz2" | "gz" | "rar" | "tar" | "tbz" | "tbz2" | "tgz" | "txz" | "xz" | "zip"
            | "zst" => FilePreviewIcon::Archive,
            _ => FilePreviewIcon::File,
        }
    };
    FilePreviewField {
        label: name(path),
        value: if metadata.is_ok() {
            "".into()
        } else {
            locale.get_string("preview-file-unavailable").into()
        },
        icon,
    }
}

fn single(path: &Path, dev: Dev, locale: Locale) -> Details {
    let metadata = accessible_metadata(path).ok();
    let kind = match &metadata {
        Some(metadata) => field(
            locale.get_string("preview-file-type"),
            file_kind(path, metadata, locale),
        ),
        None => field(locale.get_string("preview-file-unavailable"), ""),
    };
    let file_size = metadata
        .filter(Metadata::is_file)
        .map(|metadata| metadata.len());
    let parent = path.parent().unwrap_or(path);
    let fields = [
        Some(field(locale.get_string("preview-file-name"), name(path))),
        Some(kind),
        file_size.map(|size| {
            field(
                locale.get_string("preview-file-size"),
                format_size(size, locale),
            )
        }),
        Some(field(
            locale.get_string("preview-file-location"),
            parent.to_string_lossy().as_ref(),
        )),
    ]
    .into_iter()
    .flatten()
    .collect();
    let thumbnail = file_size.and_then(|size| load_thumbnail(path, size, dev));
    Details { fields, thumbnail }
}

fn field(label: impl Into<SharedString>, value: impl Into<SharedString>) -> FilePreviewField {
    FilePreviewField {
        label: label.into(),
        value: value.into(),
        icon: FilePreviewIcon::None,
    }
}

fn name(path: &Path) -> SharedString {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .as_ref()
        .into()
}

fn file_kind(path: &Path, metadata: &Metadata, locale: Locale) -> String {
    if metadata.is_dir() {
        return locale.get_string("preview-file-folder");
    }
    match path.extension() {
        Some(extension) => locale.get_string_with_args(
            "preview-file-kind-with-extension",
            [(
                "extension",
                extension.to_string_lossy().to_uppercase().into(),
            )],
        ),
        None => locale.get_string("preview-file-kind"),
    }
}

fn format_size(size: u64, locale: Locale) -> String {
    let (unit, bytes) = [
        ("preview-unit-eib", 1 << 60),
        ("preview-unit-pib", 1 << 50),
        ("preview-unit-tib", 1 << 40),
        ("preview-unit-gib", 1 << 30),
        ("preview-unit-mib", 1 << 20),
        ("preview-unit-kib", 1 << 10),
    ]
    .into_iter()
    .find(|&(_, bytes)| size >= bytes)
    .unwrap_or(("preview-unit-byte", 1));
    let number = if bytes == 1 {
        size.to_string()
    } else {
        format!("{:.1}", size as f64 / bytes as f64)
            .trim_end_matches(".0")
            .replace('.', &locale.get_string("preview-decimal-separator"))
    };
    locale.get_string_with_args(
        "preview-file-size-value",
        [
            ("number", number.into()),
            ("unit", locale.get_string(unit).into()),
        ],
    )
}

fn load_thumbnail(path: &Path, bytes: u64, dev: Dev) -> Option<Pixels> {
    let max_file_bytes = dev.max_png_bytes() as u64;
    if bytes > max_file_bytes {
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
    if !metadata.is_file() || metadata.len() > max_file_bytes {
        return None;
    }
    let reader = ImageReader::new(BufReader::new(file))
        .with_guessed_format()
        .ok()?;
    let decoder = limited_reader(reader, dev.max_decode_bytes())
        .into_decoder()
        .ok()?;
    if decoder.total_bytes() > dev.max_decode_bytes() {
        return None;
    }
    let image = DynamicImage::from_decoder(decoder).ok()?;
    Some(pixel_buffer(
        image
            .thumbnail(
                dev.file_thumbnail_width.into(),
                dev.file_thumbnail_height.into(),
            )
            .into_rgba8(),
    ))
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
        let preview = load(
            std::slice::from_ref(&path),
            Dev::default(),
            Locale::Russian,
            || true,
        );
        assert_eq!(preview.fields[0].value, "Фото.jpg");
        assert_eq!(preview.fields[1].value, "Файл JPG");
        assert_eq!(
            preview.fields[2].value,
            format_size(fs::metadata(&path).unwrap().len(), Locale::Russian)
        );
        assert_eq!(preview.fields[3].value, directory.path().to_str().unwrap());
        let pixels = preview.thumbnail.unwrap();
        assert_eq!((pixels.width(), pixels.height()), (320, 160));

        fs::remove_file(&path).unwrap();
        let missing = load(&[path], Dev::default(), Locale::Russian, || true);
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
        let preview = load(
            &[video.clone(), folder, missing],
            Dev::default(),
            Locale::Russian,
            || true,
        );
        assert_eq!(preview.fields[0].label, "Группа файлов (3)");
        assert_eq!(preview.fields[0].icon, FilePreviewIcon::None);
        assert_eq!(preview.fields[1].label, "видео.mkv");
        assert_eq!(preview.fields[1].icon, FilePreviewIcon::Video);
        assert!(preview.fields[1].value.is_empty());
        assert_eq!(preview.fields[2].icon, FilePreviewIcon::Folder);
        assert!(preview.fields[2].value.is_empty());
        assert_eq!(preview.fields[3].value, "Файл недоступен");
        let preview = load(&[video], Dev::default(), Locale::Russian, || true);
        assert_eq!(preview.fields[2].value, "10 ГиБ");
        assert!(preview.thumbnail.is_none());
        assert_eq!(format_size(1536, Locale::Russian), "1,5 КиБ");
        assert_eq!(format_size(1536, Locale::English), "1.5 KiB");
    }

    #[test]
    fn group_uses_file_type_icons_without_repeating_the_extensions() {
        let directory = tempfile::tempdir().unwrap();
        let samples = [
            ("снимок.GiF", FilePreviewIcon::Image),
            ("отчёт.PDF", FilePreviewIcon::Pdf),
            ("запись.FLAC", FilePreviewIcon::Audio),
            ("папка.TAR.GZ", FilePreviewIcon::Archive),
            ("неизвестный", FilePreviewIcon::File),
        ];
        let paths = samples.each_ref().map(|(name, _)| {
            let path = directory.path().join(name);
            File::create(&path).unwrap();
            path
        });
        let preview = load(&paths, Dev::default(), Locale::Russian, || true);
        for (row, (name, icon)) in preview.fields[1..].iter().zip(samples) {
            assert_eq!(row.label, name);
            assert_eq!(row.icon, icon);
            assert!(row.value.is_empty());
        }
    }
}
