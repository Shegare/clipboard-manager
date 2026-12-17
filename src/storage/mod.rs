use std::env;
use std::error::Error;
use std::fs::{self, DirBuilder, OpenOptions, Permissions};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use diesel::connection::SimpleConnection;
use diesel::prelude::*;
use diesel_migrations::{EmbeddedMigrations, MigrationHarness, embed_migrations};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_encode};

use crate::history::Entry;

pub const MAX_TEXT_BYTES: usize = 10 * 1024 * 1024;
const LIMITS: Limits = Limits {
    entries: 1000,
    bytes: 1024 * 1024 * 1024,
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
    }
}

pub enum Event {
    Loaded(Vec<Entry>),
    Changed(Change),
    Unavailable,
}

pub struct Change {
    pub added: Option<Entry>,
    pub removed: Vec<i64>,
}

enum Request {
    Capture {
        text: Arc<str>,
        time: i64,
        initial: bool,
    },
    Copied(i64, i64),
    Shutdown,
}

#[derive(Clone)]
pub struct Recorder(Sender<Request>);

impl Recorder {
    pub fn capture(&self, text: Arc<str>, initial: bool) {
        let _ = self.0.send(Request::Capture {
            text,
            time: now(),
            initial,
        });
    }

    pub fn copied(&self, id: i64) {
        let _ = self.0.send(Request::Copied(id, now()));
    }
}

pub struct Worker {
    recorder: Recorder,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    pub fn start(notify: impl Fn(Event) + Send + 'static) -> io::Result<Self> {
        let (sender, receiver) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("clipboard-storage".into())
            .spawn(move || {
                if let Err(error) = run(receiver, &notify) {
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

fn run(requests: Receiver<Request>, notify: &impl Fn(Event)) -> StorageResult<()> {
    let mut store = Store::open(&history_path()?, LIMITS)?;
    let mut version = store.data_version()?;
    notify(Event::Loaded(store.load()?));
    loop {
        let result = match requests.recv_timeout(Duration::from_secs(1)) {
            Ok(Request::Shutdown) | Err(RecvTimeoutError::Disconnected) => return Ok(()),
            Ok(Request::Capture {
                text,
                time,
                initial,
            }) => store.record(text, time, initial),
            Ok(Request::Copied(id, time)) => store.touch(id, time).map(|()| None),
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
        if current_version != version {
            notify(Event::Loaded(store.load()?));
            version = current_version;
        } else if let Some(change) = change {
            notify(Event::Changed(change));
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
}

struct Store {
    db: SqliteConnection,
    limits: Limits,
}

impl Store {
    fn open(path: &Path, limits: Limits) -> StorageResult<Self> {
        let directory = path
            .parent()
            .expect("history database has a parent directory");
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(directory)?;
        fs::set_permissions(directory, Permissions::from_mode(0o700))?;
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
        db.batch_execute("PRAGMA busy_timeout = 3000;")?;
        db.batch_execute("PRAGMA auto_vacuum = FULL;")?;
        db.immediate_transaction::<_, Box<dyn Error + Send + Sync>, _>(|db| {
            db.run_pending_migrations(MIGRATIONS)?;
            prune(db, limits)?;
            Ok(())
        })?;
        Ok(Self { db, limits })
    }

    fn load(&mut self) -> StorageResult<Vec<Entry>> {
        use self::text_history::dsl::*;
        text_history
            .select((id, contents))
            .order(id.desc())
            .load_iter::<(i64, Vec<u8>), _>(&mut self.db)?
            .map(|row| {
                let (entry_id, bytes) = row?;
                let text = String::from_utf8(bytes)
                    .map_err(|_| io::Error::other("Invalid UTF-8 in the history database"))?;
                Ok(Entry {
                    id: entry_id,
                    text: text.into(),
                })
            })
            .collect()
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

    fn record(&mut self, text: Arc<str>, time: i64, initial: bool) -> QueryResult<Option<Change>> {
        use self::text_history::dsl::*;
        if text.len() > MAX_TEXT_BYTES || text.len() as i64 > self.limits.bytes {
            return Ok(None);
        }

        let limits = self.limits;
        self.db.immediate_transaction(|db| {
            let duplicate = if initial {
                // Wayland replays the active clipboard when the manager connects.
                let existing = text_history
                    .filter(byte_size.eq(text.len() as i64))
                    .filter(contents.eq(text.as_bytes()));
                diesel::select(diesel::dsl::exists(existing)).get_result::<bool>(db)?
            } else {
                let latest_id = text_history
                    .select(id)
                    .order(id.desc())
                    .first::<i64>(db)
                    .optional()?;
                if let Some(latest_id) = latest_id {
                    let repeated = text_history
                        .find(latest_id)
                        .filter(contents.eq(text.as_bytes()));
                    diesel::update(repeated)
                        .set(copied_at.eq(time))
                        .execute(db)?
                        != 0
                } else {
                    false
                }
            };
            if duplicate {
                return Ok(None);
            }

            let entry_id = diesel::insert_into(text_history)
                .values((
                    contents.eq(text.as_bytes()),
                    added_at.eq(time),
                    copied_at.eq(time),
                ))
                .returning(id)
                .get_result(db)?;
            let removed = prune(db, limits)?;
            let added = (!removed.contains(&entry_id)).then_some(Entry { id: entry_id, text });
            Ok(Some(Change { added, removed }))
        })
    }

    fn touch(&mut self, entry_id: i64, time: i64) -> QueryResult<()> {
        use self::text_history::dsl::*;
        diesel::update(text_history.find(entry_id))
            .set(copied_at.eq(time))
            .execute(&mut self.db)?;
        Ok(())
    }
}

fn prune(db: &mut SqliteConnection, limits: Limits) -> QueryResult<Vec<i64>> {
    use self::text_history::dsl::*;
    let entries = text_history
        .select((id, byte_size))
        .order((added_at.asc(), id.asc()))
        .load::<(i64, i64)>(db)?;
    let mut count = entries.len();
    let mut bytes = entries.iter().map(|(_, size)| size).sum::<i64>();
    let mut removed = Vec::new();
    for (entry_id, size) in entries {
        if count <= limits.entries && bytes <= limits.bytes {
            break;
        }
        count -= 1;
        bytes -= size;
        removed.push(entry_id);
    }
    if !removed.is_empty() {
        diesel::delete(text_history.filter(id.eq_any(&removed))).execute(db)?;
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::os::unix::fs::MetadataExt;

    use super::*;

    #[test]
    fn migration_from_v1_preserves_order_text_ids_and_timestamps() {
        use self::text_history::dsl::*;
        let directory = tempfile::tempdir().unwrap();
        let path = directory
            .path()
            .join(OsStr::from_bytes(b"data #?%\xff/history.db"));
        let text = "  первая строка\n\tвторая\0строка  ";
        let (first, last_id) = {
            let mut store = Store::open(&path, LIMITS).unwrap();
            store.db.revert_last_migration(MIGRATIONS).unwrap();
            let first = store
                .record(text.into(), 10, true)
                .unwrap()
                .unwrap()
                .added
                .unwrap();
            store.record("B".into(), 20, false).unwrap();
            store.record("C".into(), 30, false).unwrap();
            let last_id = store
                .record("D".into(), 40, false)
                .unwrap()
                .unwrap()
                .added
                .unwrap()
                .id;
            diesel::delete(text_history.find(last_id))
                .execute(&mut store.db)
                .unwrap();
            store.touch(first.id, 50).unwrap();
            (first, last_id)
        };

        let mut store = Store::open(&path, LIMITS).unwrap();
        assert!(store.record(text.into(), 60, true).unwrap().is_none());
        let entries = store.load().unwrap();
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.text.as_ref())
                .collect::<Vec<_>>(),
            ["C", "B", text]
        );
        assert_eq!(entries[2].id, first.id);
        let dates = text_history
            .find(first.id)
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
        assert!(added.id > last_id);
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
        let mut store = Store::open(&path, LIMITS).unwrap();
        let first = store
            .record("Тест".into(), 10, false)
            .unwrap()
            .unwrap()
            .added
            .unwrap();
        assert!(store.record("Тест".into(), 20, false).unwrap().is_none());
        store.record("Тест2".into(), 30, false).unwrap();
        store.touch(first.id, 35).unwrap();
        let new_id = store
            .record("Тест".into(), 40, false)
            .unwrap()
            .unwrap()
            .added
            .unwrap()
            .id;
        assert!(store.record("Тест".into(), 50, false).unwrap().is_none());

        // Downgrading would reintroduce the old uniqueness rule. Keep all rows on failure.
        assert!(store.db.revert_last_migration(MIGRATIONS).is_err());
        drop(store);
        let mut store = Store::open(&path, LIMITS).unwrap();
        let entries = store.load().unwrap();
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.text.as_ref())
                .collect::<Vec<_>>(),
            ["Тест", "Тест2", "Тест"]
        );
        assert_eq!(entries[0].id, new_id);
        let times = text_history
            .select((added_at, copied_at))
            .order(id.desc())
            .load::<(i64, i64)>(&mut store.db)
            .unwrap();
        assert_eq!(times, [(40, 50), (30, 30), (10, 35)]);
    }

    #[test]
    fn count_and_byte_limits_evict_by_added_date_and_keep_the_newest_ids() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("data/history.db");
        let mut store = Store::open(
            &path,
            Limits {
                entries: 3,
                bytes: 6,
            },
        )
        .unwrap();
        let a = store
            .record("a".into(), 10, false)
            .unwrap()
            .unwrap()
            .added
            .unwrap();
        store.touch(a.id, 40).unwrap();
        let mut record = |text: &str, time| store.record(text.into(), time, false).unwrap();
        let b = record("b", 20).unwrap().added.unwrap();
        let c = record("c", 30).unwrap().added.unwrap();
        let d = record("d", 50).unwrap();
        assert_eq!(d.removed, [a.id]);
        let d = d.added.unwrap();
        let e = record("ёж!", 60).unwrap();
        assert_eq!(e.removed, [b.id, c.id]);
        let e = e.added.unwrap();
        assert!(e.id > d.id);
        assert!(record("too big", 70).is_none());
        assert_eq!(record("x", 15).unwrap().added.map(|entry| entry.id), None);
        assert_eq!(
            store
                .load()
                .unwrap()
                .iter()
                .map(|entry| entry.id)
                .collect::<Vec<_>>(),
            [e.id, d.id]
        );

        let mut store = Store::open(
            &path,
            Limits {
                entries: 1,
                bytes: 6,
            },
        )
        .unwrap();
        assert_eq!(store.load().unwrap()[0].id, e.id);
    }

    #[test]
    fn rejects_text_over_the_per_entry_limit() {
        let directory = tempfile::tempdir().unwrap();
        let mut store = Store::open(&directory.path().join("data/history.db"), LIMITS).unwrap();
        assert!(
            store
                .record("x".repeat(MAX_TEXT_BYTES + 1).into(), 1, false)
                .unwrap()
                .is_none()
        );
        assert!(store.load().unwrap().is_empty());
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
        assert!(Store::open(&path, LIMITS).is_err());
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
