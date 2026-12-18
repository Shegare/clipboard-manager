mod images;

use std::collections::HashSet;
use std::env;
use std::error::Error;
use std::fs::{self, DirBuilder, OpenOptions, Permissions};
use std::io::{self, Cursor};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use diesel::connection::SimpleConnection;
use diesel::prelude::*;
use diesel_migrations::{EmbeddedMigrations, MigrationHarness, embed_migrations};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_encode};

use crate::clipboard::{Payload, files};
use crate::config::{AgeFrom, Dev, History, millis};
use crate::history::{Content, Entry, Reorder};

use self::images::Images;
pub use self::images::{limited_reader, read_png};

#[cfg(test)]
const LIMITS: Limits = Limits {
    entries: 1000,
    bytes: 1024 * 1024 * 1024,
    age_ms: 0,
    age_from: AgeFrom::Added,
};
const MIGRATIONS: EmbeddedMigrations = embed_migrations!();
const URI_PATH_ENCODE: &AsciiSet = &NON_ALPHANUMERIC.remove(b'/');
type StorageResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

diesel::table! {
    text_history (id) {
        id -> BigInt,
        contents -> Binary,
        added_at -> BigInt,
        copied_at -> BigInt,
        byte_size -> BigInt,
        pinned -> Bool,
        display_order -> BigInt,
        image_bytes -> Nullable<BigInt>,
        is_file_group -> Bool,
    }
}

diesel::table! {
    history_state (id) {
        id -> Integer,
        last_selected_id -> Nullable<BigInt>,
        preview_visible -> Bool,
    }
}

pub enum Event {
    Loaded(Snapshot),
    Changed(Change),
    PreviewVisibilityLoaded(bool),
    PreviewVisibilitySaveFailed,
    Unavailable,
}

pub struct Snapshot {
    pub entries: Vec<Entry>,
    pub recent_id: Option<i64>,
}

pub struct Change {
    pub added: Option<Entry>,
    pub pruned: Vec<i64>,
    pub deleted: Option<i64>,
    pub copied: Option<(i64, i64)>,
    pub pinned: Option<(i64, bool)>,
    pub reordered: Option<Reorder>,
    pub recent_id: Option<i64>,
}

enum Request {
    Capture {
        payload: Payload,
        time: i64,
        initial: bool,
    },
    Copied(i64, i64),
    TogglePin(i64),
    SetPreviewVisible(bool),
    Reorder(Reorder),
    Delete {
        id: i64,
        confirmed: bool,
    },
    Shutdown,
}

#[derive(Clone)]
pub struct Recorder(Sender<Request>);

impl Recorder {
    pub fn capture(&self, payload: Payload, initial: bool) {
        let _ = self.0.send(Request::Capture {
            payload,
            time: now(),
            initial,
        });
    }

    pub fn copied(&self, id: i64) {
        let _ = self.0.send(Request::Copied(id, now()));
    }

    pub fn toggle_pin(&self, id: i64) {
        let _ = self.0.send(Request::TogglePin(id));
    }

    pub fn set_preview_visible(&self, visible: bool) {
        let _ = self.0.send(Request::SetPreviewVisible(visible));
    }

    pub fn reorder(&self, reorder: Reorder) {
        let _ = self.0.send(Request::Reorder(reorder));
    }

    pub fn delete(&self, id: i64, confirmed: bool) {
        let _ = self.0.send(Request::Delete { id, confirmed });
    }
}

pub struct Worker {
    recorder: Recorder,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    pub fn start(
        history: History,
        dev: Dev,
        notify: impl Fn(Event) + Send + 'static,
    ) -> io::Result<Self> {
        let (sender, receiver) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("clipboard-storage".into())
            .spawn(move || {
                if let Err(error) = run(receiver, history.into(), dev, &notify) {
                    eprintln!("clipboard-manager: History storage failed: {error}");
                    notify(Event::Unavailable);
                }
            })?;
        Ok(Self {
            recorder: Recorder(sender),
            thread: Some(thread),
        })
    }

    pub fn recorder(&self) -> Recorder {
        self.recorder.clone()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.recorder.0.send(Request::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(
    requests: Receiver<Request>,
    limits: Limits,
    dev: Dev,
    notify: &impl Fn(Event),
) -> StorageResult<()> {
    let mut store = Store::open(&history_path()?, limits, dev)?;
    let mut version = store.data_version()?;
    notify(Event::PreviewVisibilityLoaded(store.preview_visible()?));
    notify(Event::Loaded(store.load()?));
    let poll_interval = millis(dev.storage_poll_interval_ms);
    let cleanup_interval = millis(dev.history_cleanup_interval_ms);
    let mut next_cleanup = (limits.age_ms > 0).then(|| Instant::now() + cleanup_interval);
    loop {
        if next_cleanup.is_some_and(|deadline| Instant::now() >= deadline) {
            next_cleanup = Some(Instant::now() + cleanup_interval);
            match store.expire(now()) {
                Ok(Some(change)) => notify(Event::Changed(change)),
                Ok(None) => {}
                Err(error) => {
                    eprintln!("clipboard-manager: Failed to expire clipboard history: {error}")
                }
            }
        }
        let timeout = next_cleanup.map_or(poll_interval, |deadline| {
            poll_interval.min(deadline.saturating_duration_since(Instant::now()))
        });
        let result = match requests.recv_timeout(timeout) {
            Ok(Request::Shutdown) | Err(RecvTimeoutError::Disconnected) => return Ok(()),
            Ok(Request::Capture {
                payload,
                time,
                initial,
            }) => match payload {
                Payload::Text(text) => store.record(text, time, initial),
                Payload::Png(png) => store.record_image(&png, time, initial),
                Payload::Files(paths) => store.record_files(paths, time, initial),
            },
            Ok(Request::Copied(id, time)) => store.touch(id, time),
            Ok(Request::TogglePin(id)) => store.toggle_pin(id),
            Ok(Request::SetPreviewVisible(visible)) => {
                if let Err(error) = store.set_preview_visible(visible) {
                    eprintln!("clipboard-manager: Failed to save preview visibility: {error}");
                    notify(Event::PreviewVisibilitySaveFailed);
                }
                continue;
            }
            Ok(Request::Reorder(reorder)) => store.reorder(reorder),
            Ok(Request::Delete { id, confirmed }) => store.delete(id, confirmed),
            Err(RecvTimeoutError::Timeout) => Ok(None),
        };
        let change = match result {
            Ok(change) => change,
            Err(error) => {
                eprintln!("clipboard-manager: Failed to save clipboard history: {error}");
                notify(Event::Unavailable);
                continue;
            }
        };

        // A second Wayland session may write to the same database.
        let current_version = store.data_version()?;
        let reload = current_version != version;
        // The UI needs the explicit deletion to move selection before replacing its snapshot.
        if let Some(change) = change
            && (!reload || change.deleted.is_some())
        {
            notify(Event::Changed(change));
        }
        if reload {
            notify(Event::Loaded(store.load()?));
            version = current_version;
        }
    }
}

fn now() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_millis() as i64,
        Err(error) => -(error.duration().as_millis() as i64),
    }
}

fn history_path() -> io::Result<PathBuf> {
    let data_home = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute());
    let data_home = data_home
        .or_else(|| {
            env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .map(|home| home.join(".local/share"))
        })
        .ok_or_else(|| io::Error::other("Set XDG_DATA_HOME or HOME to an absolute path"))?;
    Ok(data_home.join("clipboard-manager/history.db"))
}

#[derive(Clone, Copy)]
struct Limits {
    entries: usize,
    bytes: i64,
    age_ms: i64,
    age_from: AgeFrom,
}

impl From<History> for Limits {
    fn from(history: History) -> Self {
        Self {
            entries: history.max_entries,
            bytes: i64::from(history.max_mib) * 1024 * 1024,
            age_ms: i64::from(history.max_age_days) * 24 * 60 * 60 * 1000,
            age_from: history.age_from,
        }
    }
}

impl Limits {
    fn allows_size(self, size: usize) -> bool {
        self.bytes == 0 || size as i64 <= self.bytes
    }
}

struct Store {
    db: SqliteConnection,
    limits: Limits,
    images: Images,
    dev: Dev,
}

impl Store {
    fn open(path: &Path, limits: Limits, dev: Dev) -> StorageResult<Self> {
        use self::text_history::dsl::*;
        let directory = path
            .parent()
            .expect("history database has a parent directory");
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(directory)?;
        fs::set_permissions(directory, Permissions::from_mode(0o700))?;
        let images = Images::open(directory.join("images"))?;
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path)?;
        file.set_permissions(Permissions::from_mode(0o600))?;

        // Pass a SQLite URI so POSIX paths with special characters or non-UTF-8 bytes work.
        let path = percent_encode(path.as_os_str().as_bytes(), URI_PATH_ENCODE);
        let mut db = SqliteConnection::establish(&format!("file:{path}?mode=rw"))?;
        db.batch_execute(&format!(
            "PRAGMA busy_timeout = {};",
            dev.sqlite_busy_timeout_ms
        ))?;
        db.batch_execute("PRAGMA auto_vacuum = FULL;")?;
        db.batch_execute("PRAGMA foreign_keys = ON;")?;
        db.immediate_transaction::<_, Box<dyn Error + Send + Sync>, _>(|db| {
            db.run_pending_migrations(MIGRATIONS)?;
            prune(db, limits, now())?;
            Ok(())
        })?;
        // Sweep only after the migration and pruning commit. The writer lock excludes
        // files created by another session whose insert has yet to commit.
        db.immediate_transaction::<_, Box<dyn Error + Send + Sync>, _>(|db| {
            let referenced: HashSet<_> = text_history
                .filter(image_bytes.is_not_null())
                .select(id)
                .load::<i64>(db)?
                .into_iter()
                .collect();
            if let Err(error) =
                images.cleanup_unreferenced(|entry_id| referenced.contains(&entry_id))
            {
                eprintln!("clipboard-manager: Failed to clean up unused PNG files: {error}");
            }
            Ok(())
        })?;
        Ok(Self {
            db,
            limits,
            images,
            dev,
        })
    }

    fn load(&mut self) -> StorageResult<Snapshot> {
        use self::text_history::dsl::*;
        self.db.transaction(|db| {
            let recent_id = recent_id(db)?;
            let entries = text_history
                .select((
                    id,
                    contents,
                    copied_at,
                    pinned,
                    image_bytes.is_not_null(),
                    is_file_group,
                ))
                .order(display_order.desc())
                .load_iter::<(i64, Vec<u8>, i64, bool, bool, bool), _>(db)?
                .map(|row| {
                    let (entry_id, bytes, copy_time, is_pinned, is_image, is_files) = row?;
                    let content = if is_image {
                        Content::Image(self.images.path(entry_id))
                    } else {
                        let text = String::from_utf8(bytes).map_err(|_| {
                            io::Error::other("Invalid UTF-8 in the history database")
                        })?;
                        if is_files {
                            let paths = files::decode(&text).ok_or_else(|| {
                                io::Error::other("Invalid file group in the history database")
                            })?;
                            Content::Files(paths.into())
                        } else {
                            Content::Text(text.into())
                        }
                    };
                    Ok(Entry {
                        id: entry_id,
                        content,
                        copied_at: copy_time,
                        pinned: is_pinned,
                    })
                })
                .collect::<StorageResult<_>>()?;
            Ok(Snapshot { entries, recent_id })
        })
    }

    fn data_version(&mut self) -> QueryResult<i64> {
        #[derive(QueryableByName)]
        struct Version {
            #[diesel(sql_type = diesel::sql_types::BigInt)]
            data_version: i64,
        }
        diesel::sql_query("PRAGMA data_version")
            .get_result::<Version>(&mut self.db)
            .map(|version| version.data_version)
    }

    fn preview_visible(&mut self) -> QueryResult<bool> {
        history_state::table
            .find(1)
            .select(history_state::preview_visible)
            .first(&mut self.db)
    }

    fn set_preview_visible(&mut self, visible: bool) -> QueryResult<()> {
        diesel::update(history_state::table.find(1))
            .set(history_state::preview_visible.eq(visible))
            .execute(&mut self.db)?;
        Ok(())
    }

    fn record(
        &mut self,
        text: Arc<str>,
        time: i64,
        initial: bool,
    ) -> StorageResult<Option<Change>> {
        use self::text_history::dsl::*;
        // A replay at startup is not a new copy. In particular, it can contain a deleted entry.
        if initial || text.len() > self.dev.max_text_bytes() || !self.limits.allows_size(text.len())
        {
            return Ok(None);
        }

        let limits = self.limits;
        self.update(|db, _| {
            let latest = text_history
                .select((
                    id,
                    image_bytes
                        .is_null()
                        .and(is_file_group.eq(false))
                        .and(contents.eq(text.as_bytes())),
                ))
                .order(id.desc())
                .first::<(i64, bool)>(db)
                .optional()?;
            if let Some((latest_id, true)) = latest {
                return Ok(record_copy(db, latest_id, time)?);
            }

            let change = append(db, text.as_bytes(), None, false, time, limits)?;
            change
                .with_added(time, |_| Ok(Content::Text(text)))
                .map(Some)
        })
    }

    fn record_image(
        &mut self,
        png: &[u8],
        time: i64,
        initial: bool,
    ) -> StorageResult<Option<Change>> {
        use self::text_history::dsl::*;
        if initial || png.len() > self.dev.max_png_bytes() || !self.limits.allows_size(png.len()) {
            return Ok(None);
        }
        let decode_bytes = self.dev.max_decode_bytes();
        let Ok(pixels) = images::pixels(Cursor::new(png), decode_bytes) else {
            return Ok(None);
        };
        let checksum = crc32fast::hash(pixels.as_bytes()).to_le_bytes();
        let limits = self.limits;
        self.update(|db, images| {
            let candidates = text_history
                .filter(
                    image_bytes
                        .is_not_null()
                        .and(contents.eq(checksum.as_slice())),
                )
                .select(id)
                .load::<i64>(db)?;
            if let Some(existing) = candidates
                .into_iter()
                .find(|&candidate| images.matches(candidate, &pixels, decode_bytes))
            {
                return Ok(record_copy(db, existing, time)?);
            }
            let change = append(db, &checksum, Some(png.len() as i64), false, time, limits)?;
            change
                .with_added(time, |entry_id| {
                    images.save(entry_id, png)?;
                    Ok(Content::Image(images.path(entry_id)))
                })
                .map(Some)
        })
    }

    fn record_files(
        &mut self,
        paths: Arc<[PathBuf]>,
        time: i64,
        initial: bool,
    ) -> StorageResult<Option<Change>> {
        use self::text_history::dsl::*;
        if initial {
            return Ok(None);
        }
        let uris = files::encode(&paths, "\n");
        if uris.len() > self.dev.max_text_bytes() || !self.limits.allows_size(uris.len()) {
            return Ok(None);
        }
        let limits = self.limits;
        self.update(|db, _| {
            let existing = text_history
                .filter(is_file_group.and(contents.eq(uris.as_bytes())))
                .select(id)
                .first::<i64>(db)
                .optional()?;
            if let Some(entry_id) = existing {
                return Ok(record_copy(db, entry_id, time)?);
            }
            let change = append(db, uris.as_bytes(), None, true, time, limits)?;
            change
                .with_added(time, |_| Ok(Content::Files(paths)))
                .map(Some)
        })
    }

    fn touch(&mut self, entry_id: i64, time: i64) -> StorageResult<Option<Change>> {
        self.update(|db, _| Ok(record_copy(db, entry_id, time)?))
    }

    fn toggle_pin(&mut self, entry_id: i64) -> StorageResult<Option<Change>> {
        use self::text_history::dsl::*;
        let limits = self.limits;
        self.update(|db, _| {
            let Some(is_pinned) = diesel::update(text_history.find(entry_id))
                .set(pinned.eq(diesel::dsl::not(pinned)))
                .returning(pinned)
                .get_result::<bool>(db)
                .optional()?
            else {
                return Ok(None);
            };
            let removed = if is_pinned {
                Vec::new()
            } else {
                prune(db, limits, now())?
            };
            Ok(Some(Change {
                added: None,
                pinned: (!removed.contains(&entry_id)).then_some((entry_id, is_pinned)),
                reordered: None,
                pruned: removed,
                deleted: None,
                copied: None,
                recent_id: recent_id(db)?,
            }))
        })
    }

    fn delete(&mut self, entry_id: i64, confirmed: bool) -> StorageResult<Option<Change>> {
        use self::text_history::dsl::*;
        self.update(|db, _| {
            // Recheck the stored flag in case another session pinned the entry.
            let entry = text_history.find(entry_id);
            let deleted = if confirmed {
                diesel::delete(entry).execute(db)?
            } else {
                diesel::delete(entry.filter(pinned.eq(false))).execute(db)?
            };
            if deleted == 0 {
                return Ok(None);
            }
            Ok(Some(Change {
                added: None,
                pruned: Vec::new(),
                deleted: Some(entry_id),
                copied: None,
                pinned: None,
                reordered: None,
                recent_id: recent_id(db)?,
            }))
        })
    }

    fn expire(&mut self, time: i64) -> StorageResult<Option<Change>> {
        let limits = self.limits;
        self.update(|db, _| {
            let pruned = prune_age(db, limits, time)?;
            if pruned.is_empty() {
                return Ok(None);
            }
            Ok(Some(Change {
                added: None,
                pruned,
                deleted: None,
                copied: None,
                pinned: None,
                reordered: None,
                recent_id: recent_id(db)?,
            }))
        })
    }

    fn reorder(&mut self, reorder: Reorder) -> StorageResult<Option<Change>> {
        use self::text_history::dsl::*;
        self.update(|db, _| {
            let rows = text_history
                .select((id, display_order))
                .order(display_order.desc())
                .load::<(i64, i64)>(db)?;
            let Some(mut positions) = reorder.slots(rows) else {
                return Ok(None);
            };
            reorder.rotate(&mut positions);
            for (entry_id, position) in reorder.ids().zip(positions) {
                diesel::update(text_history.find(entry_id))
                    .set(display_order.eq(position))
                    .execute(db)?;
            }
            Ok(Some(Change {
                added: None,
                pruned: Vec::new(),
                deleted: None,
                copied: None,
                pinned: None,
                reordered: Some(reorder),
                recent_id: recent_id(db)?,
            }))
        })
    }

    fn update(
        &mut self,
        operation: impl FnOnce(&mut SqliteConnection, &Images) -> StorageResult<Option<Change>>,
    ) -> StorageResult<Option<Change>> {
        let change = self
            .db
            .immediate_transaction(|db| operation(db, &self.images))?;
        if let Some(change) = &change {
            for id in change.pruned.iter().copied().chain(change.deleted) {
                if let Err(error) = self.images.remove(id) {
                    eprintln!("clipboard-manager: Failed to remove an unused PNG: {error}");
                }
            }
        }
        Ok(change)
    }
}

impl Change {
    // In particular, save PNG data only when the inserted entry survives pruning.
    fn with_added(
        self,
        time: i64,
        make_content: impl FnOnce(i64) -> StorageResult<Content>,
    ) -> StorageResult<Self> {
        let added = match self.recent_id {
            Some(id) => Some(Entry {
                id,
                content: make_content(id)?,
                copied_at: time,
                pinned: false,
            }),
            None => None,
        };
        Ok(Self { added, ..self })
    }
}

fn append(
    db: &mut SqliteConnection,
    data: &[u8],
    png_size: Option<i64>,
    file_group: bool,
    time: i64,
    limits: Limits,
) -> QueryResult<Change> {
    use self::text_history::dsl::*;
    let entry_id = diesel::insert_into(text_history)
        .values((
            contents.eq(data),
            image_bytes.eq(png_size),
            is_file_group.eq(file_group),
            added_at.eq(time),
            copied_at.eq(time),
        ))
        .returning(id)
        .get_result(db)?;
    set_recent(db, entry_id)?;
    let removed = prune(db, limits, time)?;
    Ok(Change {
        added: None,
        recent_id: (!removed.contains(&entry_id)).then_some(entry_id),
        pruned: removed,
        deleted: None,
        copied: None,
        pinned: None,
        reordered: None,
    })
}

fn recent_id(db: &mut SqliteConnection) -> QueryResult<Option<i64>> {
    history_state::table
        .find(1)
        .select(history_state::last_selected_id)
        .first(db)
}

fn set_recent(db: &mut SqliteConnection, entry_id: i64) -> QueryResult<()> {
    diesel::update(history_state::table.find(1))
        .set(history_state::last_selected_id.eq(entry_id))
        .execute(db)?;
    Ok(())
}

fn record_copy(db: &mut SqliteConnection, entry_id: i64, time: i64) -> QueryResult<Option<Change>> {
    use self::text_history::dsl::*;
    let updated = diesel::update(text_history.find(entry_id))
        .set(copied_at.eq(time))
        .execute(db)?;
    if updated == 0 {
        return Ok(None);
    }
    set_recent(db, entry_id)?;
    Ok(Some(Change {
        added: None,
        pruned: Vec::new(),
        deleted: None,
        copied: Some((entry_id, time)),
        pinned: None,
        reordered: None,
        recent_id: Some(entry_id),
    }))
}

fn prune_age(db: &mut SqliteConnection, limits: Limits, time: i64) -> QueryResult<Vec<i64>> {
    use self::text_history::dsl::*;
    if limits.age_ms == 0 {
        return Ok(Vec::new());
    }
    let cutoff = time.saturating_sub(limits.age_ms);
    let unpinned = text_history.filter(pinned.eq(false));
    match limits.age_from {
        AgeFrom::Added => diesel::delete(unpinned.filter(added_at.le(cutoff)))
            .returning(id)
            .get_results(db),
        AgeFrom::LastCopy => diesel::delete(unpinned.filter(copied_at.le(cutoff)))
            .returning(id)
            .get_results(db),
    }
}

fn prune(db: &mut SqliteConnection, limits: Limits, time: i64) -> QueryResult<Vec<i64>> {
    use self::text_history::dsl::*;
    let mut removed = prune_age(db, limits, time)?;
    if limits.entries == 0 && limits.bytes == 0 {
        return Ok(removed);
    }
    let entries = text_history
        .filter(pinned.eq(false))
        .select((id, byte_size, image_bytes))
        .order((added_at.asc(), id.asc()))
        .load::<(i64, i64, Option<i64>)>(db)?;
    let minimum_removals = if limits.entries == 0 {
        0
    } else {
        entries.len().saturating_sub(limits.entries)
    };
    let total_bytes = entries
        .iter()
        .map(|(_, text, png)| png.unwrap_or(*text))
        .sum::<i64>();
    let excess: Vec<_> = entries
        .into_iter()
        .enumerate()
        .scan(
            total_bytes,
            |remaining_bytes, (index, (entry_id, text, png))| {
                if index >= minimum_removals
                    && (limits.bytes == 0 || *remaining_bytes <= limits.bytes)
                {
                    return None;
                }
                *remaining_bytes -= png.unwrap_or(text);
                Some(entry_id)
            },
        )
        .collect();
    for batch in excess.chunks(500) {
        diesel::delete(text_history.filter(id.eq_any(batch))).execute(db)?;
    }
    removed.extend(excess);
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::os::unix::fs::MetadataExt;

    use diesel::migration::MigrationVersion;

    use super::*;
    use crate::history::History;
    use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};

    fn with_store<T>(path: &Path, limits: Limits, check: impl FnOnce(&mut Store) -> T) -> T {
        check(&mut Store::open(path, limits, Dev::default()).unwrap())
    }

    fn png(samples: &[u8], color: ExtendedColorType) -> Vec<u8> {
        let mut bytes = Vec::new();
        PngEncoder::new(&mut bytes)
            .write_image(samples, 1, 1, color)
            .unwrap();
        bytes
    }

    #[test]
    fn age_cleanup_uses_configured_timestamp_and_preserves_pins() {
        let directory = tempfile::tempdir().unwrap();
        let mut store = Store::open(
            &directory.path().join("history.db"),
            Limits {
                entries: 0,
                bytes: 0,
                age_ms: 100,
                age_from: AgeFrom::LastCopy,
            },
            Dev::default(),
        )
        .unwrap();

        let mut record = |text| {
            store
                .record(Arc::from(text), 10, false)
                .unwrap()
                .unwrap()
                .added
                .unwrap()
                .id
        };
        let expired = record("expired");
        let copied = record("copied again");
        let pinned = record("pinned");
        store.toggle_pin(pinned).unwrap();
        store.touch(copied, 80).unwrap();

        let change = store.expire(110).unwrap().unwrap();
        assert_eq!(change.pruned, [expired]);
        assert_eq!(change.recent_id, Some(copied));

        store.limits.age_from = AgeFrom::Added;
        let change = store.expire(110).unwrap().unwrap();
        assert_eq!(change.pruned, [copied]);
        assert_eq!(change.recent_id, None);
        assert_eq!(store.load().unwrap().entries[0].id, pinned);
    }

    #[test]
    fn startup_prunes_expired_images_and_keeps_recent_entries() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("history.db");
        let time = now();
        let old_image = with_store(&path, LIMITS, |store| {
            let image = png(&[255, 0, 0], ExtendedColorType::Rgb8);
            let entry = store
                .record_image(&image, time - 120_000, false)
                .unwrap()
                .unwrap()
                .added
                .unwrap();
            store.record("recent".into(), time, false).unwrap();
            store.images.path(entry.id)
        });
        assert!(old_image.exists());

        with_store(
            &path,
            Limits {
                age_ms: 60_000,
                ..LIMITS
            },
            |store| {
                let snapshot = store.load().unwrap();
                assert_eq!(snapshot.entries.len(), 1);
                assert_eq!(snapshot.recent_id, Some(snapshot.entries[0].id));
                assert!(!old_image.exists());
            },
        );
    }

    fn revert_to(db: &mut SqliteConnection, version: &str) {
        let version = MigrationVersion::from(version);
        for applied in db.applied_migrations().unwrap() {
            if applied > version {
                assert_eq!(db.revert_last_migration(MIGRATIONS).unwrap(), applied);
            }
        }
    }

    #[test]
    fn preview_visibility_defaults_to_shown_and_survives_restart() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("history.db");
        with_store(&path, LIMITS, |store| {
            store
                .record("Сохранённая запись".into(), 10, false)
                .unwrap();
            store.toggle_pin(1).unwrap();
            store.touch(1, 20).unwrap();
            revert_to(&mut store.db, "0007");
        });

        with_store(&path, LIMITS, |store| {
            assert!(store.preview_visible().unwrap());
            store.set_preview_visible(false).unwrap();
        });

        with_store(&path, LIMITS, |store| {
            assert!(!store.preview_visible().unwrap());
            let snapshot = store.load().unwrap();
            assert_eq!(snapshot.recent_id, Some(1));
            let [entry] = snapshot.entries.as_slice() else {
                panic!("expected one preserved history entry");
            };
            assert_eq!((entry.id, entry.copied_at, entry.pinned), (1, 20, true));
            assert_eq!(text_in(entry), "Сохранённая запись");
            store.set_preview_visible(true).unwrap();
        });

        assert!(
            Store::open(&path, LIMITS, Dev::default())
                .unwrap()
                .preview_visible()
                .unwrap()
        );
    }

    #[test]
    fn file_groups_migrate_and_deduplicate_by_ordered_paths() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("history.db");
        let paths: Arc<[PathBuf]> =
            [PathBuf::from("/tmp/файл #.png"), PathBuf::from("/tmp/dir")].into();
        let image = with_store(&path, LIMITS, |store| {
            store.record("старый текст".into(), 10, false).unwrap();
            let image = png(&[10, 30, 50], ExtendedColorType::Rgb8);
            store.record_image(&image, 20, false).unwrap();
            store.toggle_pin(2).unwrap();
            revert_to(&mut store.db, "0006");
            image
        });

        let reversed = with_store(&path, LIMITS, |store| {
            assert!(
                store
                    .record_files(paths.clone(), 30, true)
                    .unwrap()
                    .is_none()
            );
            store.record_files(paths.clone(), 30, false).unwrap();
            store.toggle_pin(3).unwrap();
            store
                .record(files::encode(&paths, "\n").into(), 40, false)
                .unwrap();
            let copied = store
                .record_files(paths.clone(), 50, false)
                .unwrap()
                .unwrap();
            assert_eq!(copied.copied, Some((3, 50)));
            assert_eq!(copied.recent_id, Some(3));
            let reversed: Arc<[PathBuf]> = paths.iter().rev().cloned().collect();
            store.record_files(reversed.clone(), 60, false).unwrap();
            revert_to(&mut store.db, "0007");
            assert!(store.db.revert_last_migration(MIGRATIONS).is_err());
            reversed
        });

        let snapshot = Store::open(&path, LIMITS, Dev::default())
            .unwrap()
            .load()
            .unwrap();
        let entries = snapshot.entries;
        assert_eq!(snapshot.recent_id, Some(5));
        assert_eq!(
            entries
                .iter()
                .map(|entry| (entry.id, entry.copied_at, entry.pinned))
                .collect::<Vec<_>>(),
            [
                (5, 60, false),
                (4, 40, false),
                (3, 50, true),
                (2, 20, true),
                (1, 10, false)
            ]
        );
        assert!(matches!(&entries[0].content, Content::Files(value) if value == &reversed));
        assert_eq!(text_in(&entries[1]), files::encode(&paths, "\n"));
        assert!(matches!(&entries[2].content, Content::Files(value) if value == &paths));
        assert!(
            matches!(&entries[3].content, Content::Image(file) if fs::read(file).unwrap() == image)
        );
        assert_eq!(text_in(&entries[4]), "старый текст");
    }

    #[test]
    fn file_groups_count_only_paths_toward_the_history_limit() {
        let directory = tempfile::tempdir().unwrap();
        let original = directory.path().join("video.mkv");
        let large_size = 10 * 1024 * 1024 * 1024;
        fs::File::create(&original)
            .unwrap()
            .set_len(large_size)
            .unwrap();
        let paths: Arc<[PathBuf]> = [original.clone()].into();
        let limits = Limits {
            entries: 1000,
            bytes: files::encode(&paths, "\n").len() as i64,
            ..LIMITS
        };
        with_store(&directory.path().join("history.db"), limits, |store| {
            store.record("text".into(), 10, false).unwrap();
            let change = store.record_files(paths, 20, false).unwrap().unwrap();
            assert_eq!(change.pruned, [1]);
            assert_eq!(store.load().unwrap().entries.len(), 1);
            store.delete(change.added.unwrap().id, false).unwrap();
        });
        assert_eq!(fs::metadata(original).unwrap().len(), large_size);
    }

    #[test]
    fn images_deduplicate_by_pixels_and_survive_restart_with_text() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("data/history.db");
        let first = with_store(&path, LIMITS, |store| {
            let first = store
                .record("старый текст".into(), 10, false)
                .unwrap()
                .unwrap()
                .added
                .unwrap();
            revert_to(&mut store.db, "0005");
            first
        });

        let rgb = png(&[10, 30, 50], ExtendedColorType::Rgb8);
        let (image_id, last_id, file) = with_store(&path, LIMITS, |store| {
            let rgba = png(&[10, 30, 50, 255], ExtendedColorType::Rgba8);
            assert!(store.record_image(&rgb, 20, true).unwrap().is_none());
            let image = store
                .record_image(&rgb, 20, false)
                .unwrap()
                .unwrap()
                .added
                .unwrap();
            store.toggle_pin(image.id).unwrap();
            let last = store
                .record("новый текст".into(), 30, false)
                .unwrap()
                .unwrap()
                .added
                .unwrap();
            let copy = store.record_image(&rgba, 40, false).unwrap().unwrap();
            assert_eq!(copy.copied, Some((image.id, 40)));
            let Content::Image(file) = image.content else {
                panic!("expected image entry")
            };
            assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o600);
            assert_eq!(
                fs::metadata(file.parent().unwrap()).unwrap().mode() & 0o777,
                0o700
            );
            (image.id, last.id, file)
        });

        let snapshot = Store::open(&path, LIMITS, Dev::default())
            .unwrap()
            .load()
            .unwrap();
        assert_eq!(snapshot.recent_id, Some(image_id));
        assert_eq!(
            snapshot
                .entries
                .iter()
                .map(|entry| entry.id)
                .collect::<Vec<_>>(),
            [last_id, image_id, first.id]
        );
        assert_eq!(snapshot.entries[1].copied_at, 40);
        assert!(snapshot.entries[1].pinned);
        assert!(matches!(&snapshot.entries[1].content, Content::Image(path) if path == &file));
        assert_eq!(
            read_png(&file, Dev::default().max_png_bytes()).unwrap(),
            rgb
        );
    }

    #[test]
    fn matching_checksum_alone_does_not_merge_different_pixels() {
        use self::text_history::dsl::*;
        let directory = tempfile::tempdir().unwrap();
        with_store(&directory.path().join("history.db"), LIMITS, |store| {
            let red = png(&[255, 0, 0], ExtendedColorType::Rgb8);
            let blue = png(&[0, 0, 255], ExtendedColorType::Rgb8);
            let earlier = store
                .record_image(&red, 10, false)
                .unwrap()
                .unwrap()
                .added
                .unwrap();
            let checksum = crc32fast::hash(
                images::pixels(Cursor::new(&blue), Dev::default().max_decode_bytes())
                    .unwrap()
                    .as_bytes(),
            );
            diesel::update(text_history.find(earlier.id))
                .set(contents.eq(checksum.to_le_bytes().as_slice()))
                .execute(&mut store.db)
                .unwrap();
            let later = store
                .record_image(&blue, 20, false)
                .unwrap()
                .unwrap()
                .added
                .unwrap();
            assert_ne!(earlier.id, later.id);
            assert_eq!(
                store
                    .record_image(&blue, 30, false)
                    .unwrap()
                    .unwrap()
                    .copied,
                Some((later.id, 30))
            );
        });
    }

    #[test]
    fn image_limits_and_deletion_clean_png_files() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("history.db");
        let rgb = png(&[10, 30, 50], ExtendedColorType::Rgb8);
        let limits = Limits {
            entries: 2,
            bytes: rgb.len() as i64,
            ..LIMITS
        };
        with_store(&path, limits, |store| {
            assert!(store.record_image(b"invalid", 1, false).unwrap().is_none());
            let image = store
                .record_image(&rgb, 10, false)
                .unwrap()
                .unwrap()
                .added
                .unwrap();
            let file = store.images.path(image.id);
            assert!(file.is_file());

            store.toggle_pin(image.id).unwrap();
            assert!(
                store
                    .record("text".into(), 20, false)
                    .unwrap()
                    .unwrap()
                    .pruned
                    .is_empty()
            );
            assert!(store.delete(image.id, false).unwrap().is_none());
            assert_eq!(
                store.toggle_pin(image.id).unwrap().unwrap().pruned,
                [image.id]
            );
            assert!(!file.exists());

            let copy = store
                .record_image(&rgb, 30, false)
                .unwrap()
                .unwrap()
                .added
                .unwrap();
            assert!(store.images.path(copy.id).is_file());
            store.delete(copy.id, false).unwrap();
            assert!(!store.images.path(copy.id).exists());
            store.images.save(copy.id + 1, &rgb).unwrap();
        });

        with_store(&path, LIMITS, |store| {
            let oversized = vec![0; Dev::default().max_png_bytes() + 1];
            assert!(store.record_image(&oversized, 40, false).unwrap().is_none());
            assert!(store.load().unwrap().entries.is_empty());
            assert_eq!(
                fs::read_dir(path.parent().unwrap().join("images"))
                    .unwrap()
                    .count(),
                0
            );
        });
    }

    #[test]
    fn migration_from_v1_preserves_order_text_ids_and_timestamps() {
        use self::text_history::dsl::*;
        let directory = tempfile::tempdir().unwrap();
        let path = directory
            .path()
            .join(OsStr::from_bytes(b"data #?%\xff/history.db"));
        let text = "  первая строка\n\tвторая\0строка  ";
        with_store(&path, LIMITS, |store| {
            revert_to(&mut store.db, "0001");
            for (entry_id, value, added, copied) in [
                (1_i64, text, 10_i64, 50_i64),
                (2, "B", 20, 20),
                (3, "C", 30, 30),
                (4, "D", 40, 40),
            ] {
                diesel::insert_into(text_history)
                    .values((
                        id.eq(entry_id),
                        contents.eq(value.as_bytes()),
                        added_at.eq(added),
                        copied_at.eq(copied),
                    ))
                    .execute(&mut store.db)
                    .unwrap();
            }
            diesel::delete(text_history.find(4_i64))
                .execute(&mut store.db)
                .unwrap();
        });

        with_store(&path, LIMITS, |store| {
            assert!(store.record(text.into(), 60, true).unwrap().is_none());
            let snapshot = store.load().unwrap();
            let entries = snapshot.entries;
            assert_eq!(
                entries.iter().map(text_in).collect::<Vec<_>>(),
                ["C", "B", text]
            );
            assert_eq!(entries[2].id, 1);
            assert!(entries.iter().all(|entry| !entry.pinned));
            assert_eq!(snapshot.recent_id, Some(1));
            let dates = text_history
                .find(1_i64)
                .select((added_at, copied_at))
                .first::<(i64, i64)>(&mut store.db)
                .unwrap();
            assert_eq!(dates, (10, 50));
            let added = store
                .record(text.into(), 70, false)
                .unwrap()
                .unwrap()
                .added
                .unwrap();
            assert!(added.id > 4);
        });
        assert_eq!(
            fs::metadata(path.parent().unwrap()).unwrap().mode() & 0o777,
            0o700
        );
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
    }

    #[test]
    fn consecutive_repeats_touch_only_the_latest_added_entry() {
        use self::text_history::dsl::*;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("data/history.db");
        let new_id = with_store(&path, LIMITS, |store| {
            let first = store
                .record("Тест".into(), 10, false)
                .unwrap()
                .unwrap()
                .added
                .unwrap();
            let copied = store.record("Тест".into(), 20, false).unwrap().unwrap();
            assert!(copied.added.is_none());
            assert_eq!(copied.recent_id, Some(first.id));
            store.record("Тест2".into(), 30, false).unwrap();
            store.touch(first.id, 35).unwrap();
            let new_id = store
                .record("Тест".into(), 40, false)
                .unwrap()
                .unwrap()
                .added
                .unwrap()
                .id;
            let copied = store.record("Тест".into(), 50, false).unwrap().unwrap();
            assert!(copied.added.is_none());
            assert_eq!(copied.copied, Some((new_id, 50)));

            // Downgrading would reintroduce the old uniqueness rule. Keep all rows on failure.
            revert_to(&mut store.db, "0002");
            assert!(store.db.revert_last_migration(MIGRATIONS).is_err());
            new_id
        });
        with_store(&path, LIMITS, |store| {
            let entries = store.load().unwrap().entries;
            assert_eq!(
                entries.iter().map(text_in).collect::<Vec<_>>(),
                ["Тест", "Тест2", "Тест"]
            );
            assert_eq!(entries[0].id, new_id);
            let times = text_history
                .select((added_at, copied_at))
                .order(id.desc())
                .load::<(i64, i64)>(&mut store.db)
                .unwrap();
            assert_eq!(times, [(40, 50), (30, 30), (10, 35)]);
        });
    }

    fn text_in(entry: &Entry) -> &str {
        match &entry.content {
            Content::Text(text) => text,
            _ => panic!("expected text entry"),
        }
    }

    #[test]
    fn manual_order_survives_migration_reorder_copy_and_restart() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("history.db");
        with_store(&path, LIMITS, |store| {
            for (text, time) in [
                ("E", 10),
                ("D пара", 20),
                ("C", 30),
                ("B пара", 40),
                ("A", 50),
            ] {
                store.record(text.into(), time, false).unwrap();
            }
            store.toggle_pin(2).unwrap();
            store.toggle_pin(4).unwrap();
            revert_to(&mut store.db, "0004");
        });

        let new_id = with_store(&path, LIMITS, |store| {
            let snapshot = store.load().unwrap();
            assert_eq!(snapshot.recent_id, Some(5));
            assert_eq!(
                snapshot
                    .entries
                    .iter()
                    .map(|entry| (entry.id, entry.copied_at, entry.pinned))
                    .collect::<Vec<_>>(),
                [
                    (5, 50, false),
                    (4, 40, true),
                    (3, 30, false),
                    (2, 20, true),
                    (1, 10, false)
                ]
            );
            let mut history = History::default();
            history.replace(snapshot.entries, snapshot.recent_id);
            history.filter("пара", true);
            let move_up = history.plan_reorder(1, 0).unwrap();
            let stale_move = history.plan_reorder(1, 0).unwrap();
            let change = store.reorder(move_up).unwrap().unwrap();
            assert_eq!(change.recent_id, Some(5));
            assert!(store.reorder(stale_move).unwrap().is_none());
            assert!(history.apply_reorder(&change.reordered.unwrap()));
            history.filter("", false);
            store
                .reorder(history.plan_reorder(0, 5).unwrap())
                .unwrap()
                .unwrap();

            let copy = store.record("A".into(), 60, false).unwrap().unwrap();
            assert_eq!(copy.copied, Some((5, 60)));
            assert!(copy.added.is_none());
            assert_eq!(store.touch(2, 65).unwrap().unwrap().copied, Some((2, 65)));
            store
                .record("новая".into(), 70, false)
                .unwrap()
                .unwrap()
                .added
                .unwrap()
                .id
        });

        let snapshot = Store::open(&path, LIMITS, Dev::default())
            .unwrap()
            .load()
            .unwrap();
        assert_eq!(snapshot.recent_id, Some(new_id));
        assert_eq!(
            snapshot
                .entries
                .iter()
                .map(|entry| (entry.id, entry.copied_at, entry.pinned))
                .collect::<Vec<_>>(),
            [
                (new_id, 70, false),
                (2, 65, true),
                (3, 30, false),
                (4, 40, true),
                (1, 10, false),
                (5, 60, false)
            ]
        );
    }

    #[test]
    fn count_and_byte_limits_evict_by_added_date_and_keep_the_newest_ids() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("data/history.db");
        let limits = Limits {
            entries: 3,
            bytes: 6,
            ..LIMITS
        };
        let newest_id = with_store(&path, limits, |store| {
            let a = store
                .record("a".into(), 10, false)
                .unwrap()
                .unwrap()
                .added
                .unwrap();
            store.touch(a.id, 40).unwrap();
            let [b, c, d, e, oversized, outdated] = [
                ("b", 20),
                ("c", 30),
                ("d", 50),
                ("ёж!", 60),
                ("too big", 70),
                ("x", 15),
            ]
            .map(|(text, time)| store.record(text.into(), time, false).unwrap());
            let b = b.unwrap().added.unwrap();
            let c = c.unwrap().added.unwrap();
            let d = d.unwrap();
            assert_eq!(d.pruned, [a.id]);
            let d = d.added.unwrap();
            let e = e.unwrap();
            assert_eq!(e.pruned, [b.id, c.id]);
            let newest_id = e.added.unwrap().id;
            assert!(newest_id > d.id);
            assert!(oversized.is_none());
            assert!(outdated.unwrap().added.is_none());
            assert_eq!(
                store
                    .load()
                    .unwrap()
                    .entries
                    .iter()
                    .map(|entry| entry.id)
                    .collect::<Vec<_>>(),
                [newest_id, d.id]
            );
            newest_id
        });

        let snapshot = Store::open(
            &path,
            Limits {
                entries: 1,
                bytes: 6,
                ..LIMITS
            },
            Dev::default(),
        )
        .unwrap()
        .load()
        .unwrap();
        assert_eq!(snapshot.entries[0].id, newest_id);
        assert_eq!(snapshot.recent_id, None);
    }

    #[test]
    fn rejects_text_over_the_per_entry_limit() {
        let directory = tempfile::tempdir().unwrap();
        with_store(&directory.path().join("data/history.db"), LIMITS, |store| {
            assert!(
                store
                    .record(
                        "x".repeat(Dev::default().max_text_bytes() + 1).into(),
                        1,
                        false
                    )
                    .unwrap()
                    .is_none()
            );
            assert!(store.load().unwrap().entries.is_empty());
        });
    }

    #[test]
    fn pins_survive_restart_and_require_confirmation_to_delete() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("data/history.db");
        let (a, b) = with_store(&path, LIMITS, |store| {
            let a = store
                .record("A".into(), 10, false)
                .unwrap()
                .unwrap()
                .added
                .unwrap();
            let b = store
                .record("B".into(), 20, false)
                .unwrap()
                .unwrap()
                .added
                .unwrap();
            assert_eq!(
                store.toggle_pin(a.id).unwrap().unwrap().pinned,
                Some((a.id, true))
            );
            assert!(store.delete(a.id, false).unwrap().is_none());
            (a, b)
        });

        with_store(&path, LIMITS, |store| {
            let snapshot = store.load().unwrap();
            assert_eq!(snapshot.recent_id, Some(b.id));
            assert_eq!(
                snapshot
                    .entries
                    .iter()
                    .map(|entry| (entry.id, entry.copied_at, entry.pinned))
                    .collect::<Vec<_>>(),
                [(b.id, 20, false), (a.id, 10, true)]
            );
            store.toggle_pin(b.id).unwrap();
            assert!(
                store
                    .record("B".into(), 30, false)
                    .unwrap()
                    .unwrap()
                    .added
                    .is_none()
            );
            assert!(store.load().unwrap().entries[0].pinned);
            assert_eq!(
                store.delete(a.id, true).unwrap().unwrap().deleted,
                Some(a.id)
            );
            let snapshot = store.load().unwrap();
            assert_eq!(snapshot.recent_id, Some(b.id));
            assert_eq!(snapshot.entries.len(), 1);
            assert!(snapshot.entries[0].pinned);
        });
    }

    #[test]
    fn pinned_entries_do_not_count_toward_either_limit() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("data/history.db");
        let limits = Limits {
            entries: 2,
            bytes: 7,
            ..LIMITS
        };
        let (a, e) = with_store(&path, limits, |store| {
            let a = store
                .record("123456".into(), 10, false)
                .unwrap()
                .unwrap()
                .added
                .unwrap();
            store.toggle_pin(a.id).unwrap();
            let b = store.record("1".into(), 20, false).unwrap().unwrap();
            assert!(b.pruned.is_empty());
            let b = b.added.unwrap();
            let c = store.record("22".into(), 30, false).unwrap().unwrap();
            assert!(c.pruned.is_empty());
            let c = c.added.unwrap();
            let d = store.record("333".into(), 40, false).unwrap().unwrap();
            assert_eq!(d.pruned, [b.id]);
            let d = d.added.unwrap();
            let e = store.record("666666".into(), 50, false).unwrap().unwrap();
            assert_eq!(e.pruned, [c.id, d.id]);
            let e = e.added.unwrap();
            (a, e)
        });

        with_store(&path, limits, |store| {
            let snapshot = store.load().unwrap();
            assert_eq!(
                snapshot
                    .entries
                    .iter()
                    .map(|entry| (entry.id, entry.pinned))
                    .collect::<Vec<_>>(),
                [(e.id, false), (a.id, true)]
            );
            let unpinned = store.toggle_pin(a.id).unwrap().unwrap();
            assert_eq!(unpinned.pruned, [a.id]);
            assert!(unpinned.pinned.is_none());
            assert_eq!(store.load().unwrap().entries.len(), 1);
        });
    }

    #[test]
    fn deletion_clears_only_the_deleted_recent_and_remains_deleted_after_restart() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("data/history.db");
        let ids = with_store(&path, LIMITS, |store| {
            store.record("A".into(), 10, false).unwrap();
            store.record("B".into(), 20, false).unwrap();
            store.record("C".into(), 30, false).unwrap();
            let ids = store
                .load()
                .unwrap()
                .entries
                .into_iter()
                .map(|entry| entry.id)
                .collect::<Vec<_>>();
            let chosen = store.touch(ids[2], 40).unwrap().unwrap();
            assert_eq!(chosen.copied, Some((ids[2], 40)));
            assert_eq!(
                store.delete(ids[1], false).unwrap().unwrap().recent_id,
                Some(ids[2])
            );
            ids
        });

        with_store(&path, LIMITS, |store| {
            assert_eq!(store.load().unwrap().recent_id, Some(ids[2]));
            let deleted = store.delete(ids[2], false).unwrap().unwrap();
            assert_eq!(deleted.deleted, Some(ids[2]));
            assert_eq!(deleted.recent_id, None);
            assert!(store.touch(ids[2], 45).unwrap().is_none());
        });

        with_store(&path, LIMITS, |store| {
            assert!(store.record("A".into(), 50, true).unwrap().is_none());
            let snapshot = store.load().unwrap();
            assert_eq!(snapshot.recent_id, None);
            assert_eq!(snapshot.entries.len(), 1);
            assert_eq!(snapshot.entries[0].id, ids[0]);
            assert!(
                store
                    .record("A".into(), 60, false)
                    .unwrap()
                    .unwrap()
                    .added
                    .is_some()
            );
        });
    }

    #[test]
    fn failed_migration_preserves_existing_database() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("history.db");
        let mut db = SqliteConnection::establish(path.to_str().unwrap()).unwrap();
        db.batch_execute(
            "CREATE TABLE text_history (value INTEGER); INSERT INTO text_history VALUES (7);",
        )
        .unwrap();
        assert!(Store::open(&path, LIMITS, Dev::default()).is_err());
        #[derive(QueryableByName)]
        struct ExistingRow {
            #[diesel(sql_type = diesel::sql_types::Integer)]
            value: i32,
        }
        let row: ExistingRow = diesel::sql_query("SELECT value FROM text_history")
            .get_result(&mut db)
            .unwrap();
        assert_eq!(row.value, 7);
    }
}
