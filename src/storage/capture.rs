use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Arc;

use diesel::prelude::*;

use crate::clipboard::files;
use crate::config::HistoryLimits;
use crate::history::{Content, Entry};

use super::cleanup::prune;
use super::schema::{history_state, text_history};
use super::{Change, StorageResult, Store, images};

impl Store {
    pub(super) fn record(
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

    pub(super) fn record_image(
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

    pub(super) fn record_files(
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

    pub(super) fn touch(&mut self, entry_id: i64, time: i64) -> StorageResult<Option<Change>> {
        self.update(|db, _| Ok(record_copy(db, entry_id, time)?))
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
    limits: HistoryLimits,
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
