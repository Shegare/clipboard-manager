use diesel::prelude::*;

use crate::config::{AgeFrom, HistoryLimits};

use super::schema::text_history;
use super::{Change, StorageResult, Store, recent_id};

impl Store {
    pub(super) fn expire(&mut self, time: i64) -> StorageResult<Option<Change>> {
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
}

fn prune_age(db: &mut SqliteConnection, limits: HistoryLimits, time: i64) -> QueryResult<Vec<i64>> {
    use self::text_history::dsl::*;
    let Some((age_from, cutoff)) = limits.expiration_cutoff(time) else {
        return Ok(Vec::new());
    };
    let unpinned = text_history.filter(pinned.eq(false));
    match age_from {
        AgeFrom::Added => diesel::delete(unpinned.filter(added_at.le(cutoff)))
            .returning(id)
            .get_results(db),
        AgeFrom::LastCopy => diesel::delete(unpinned.filter(copied_at.le(cutoff)))
            .returning(id)
            .get_results(db),
    }
}

pub(super) fn prune(
    db: &mut SqliteConnection,
    limits: HistoryLimits,
    time: i64,
) -> QueryResult<Vec<i64>> {
    use self::text_history::dsl::*;
    let mut removed = prune_age(db, limits, time)?;
    if !limits.has_capacity_limit() {
        return Ok(removed);
    }
    let entries = text_history
        .filter(pinned.eq(false))
        .select((id, byte_size, image_bytes))
        .order((added_at.asc(), id.asc()))
        .load::<(i64, i64, Option<i64>)>(db)?;
    let minimum_removals = limits.minimum_removals(entries.len());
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
                if index >= minimum_removals && limits.allows_total_bytes(*remaining_bytes) {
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
