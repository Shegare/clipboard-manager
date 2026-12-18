use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::io::{self, BufReader, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use image::codecs::png::PngDecoder;
use image::{DynamicImage, ImageDecoder, ImageReader};

use super::StorageResult;

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

fn decode_limits(max_bytes: u64) -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(max_bytes);
    limits
}

pub fn limited_reader<R: io::BufRead + io::Seek>(
    mut reader: ImageReader<R>,
    max_bytes: u64,
) -> ImageReader<R> {
    reader.limits(decode_limits(max_bytes));
    reader
}

pub fn read_png(path: &Path, max_bytes: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take((max_bytes + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > max_bytes || !bytes.starts_with(PNG_SIGNATURE) {
        return Err(io::Error::other("Invalid stored PNG"));
    }
    Ok(bytes)
}

pub(super) fn pixels(
    input: impl io::BufRead + io::Seek,
    max_bytes: u64,
) -> StorageResult<DynamicImage> {
    let decoder = PngDecoder::with_limits(input, decode_limits(max_bytes))?;
    let (width, height) = decoder.dimensions();
    if u64::from(width) * u64::from(height) > max_bytes / 8 {
        return Err(io::Error::other("PNG requires too much decoded memory").into());
    }
    // Compare RGBA samples across encoding choices without discarding 16-bit precision.
    let mut pixels = DynamicImage::from_decoder(decoder)?.into_rgba16();
    for sample in pixels.as_mut() {
        *sample = sample.to_le();
    }
    Ok(DynamicImage::ImageRgba16(pixels))
}

pub(super) struct Images(PathBuf);

impl Images {
    pub(super) fn open(path: PathBuf) -> io::Result<Self> {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&path)?;
        fs::set_permissions(&path, Permissions::from_mode(0o700))?;
        Ok(Self(path))
    }

    pub(super) fn path(&self, id: i64) -> PathBuf {
        self.0.join(format!("{id}.png"))
    }

    pub(super) fn matches(&self, id: i64, image: &DynamicImage, max_bytes: u64) -> bool {
        match File::open(self.path(id))
            .map(BufReader::new)
            .map_err(Into::into)
            .and_then(|reader| pixels(reader, max_bytes))
        {
            Ok(stored) => {
                stored.width() == image.width()
                    && stored.height() == image.height()
                    && stored.as_bytes() == image.as_bytes()
            }
            Err(error) => {
                eprintln!("clipboard-manager: Failed to compare a stored PNG: {error}");
                false
            }
        }
    }

    pub(super) fn save(&self, id: i64, bytes: &[u8]) -> io::Result<()> {
        let path = self.path(id);
        // The SQLite writer lock prevents another session from claiming this ID.
        // A rolled-back insert can leave a file with the same ID behind.
        self.remove(id)?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        File::open(&self.0)?.sync_all()
    }

    pub(super) fn remove(&self, id: i64) -> io::Result<()> {
        match fs::remove_file(self.path(id)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }

    pub(super) fn cleanup_unreferenced(
        &self,
        mut referenced: impl FnMut(i64) -> bool,
    ) -> io::Result<()> {
        for file in fs::read_dir(&self.0)? {
            let file = file?;
            if let Some(id) = file
                .file_name()
                .to_str()
                .and_then(|name| name.strip_suffix(".png"))
                .and_then(|stem| stem.parse::<i64>().ok())
                .filter(|id| !referenced(*id))
            {
                self.remove(id)?;
            }
        }
        Ok(())
    }
}
