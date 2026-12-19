use serde::Deserialize;

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct History {
    pub max_entries: usize,
    pub max_mib: u32,
    pub max_age_days: u32,
    pub age_from: AgeFrom,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgeFrom {
    Added,
    LastCopy,
}

impl History {
    pub(crate) fn limits(self) -> HistoryLimits {
        HistoryLimits {
            entries: self.max_entries,
            bytes: i64::from(self.max_mib) * 1024 * 1024,
            age_ms: i64::from(self.max_age_days) * 24 * 60 * 60 * 1000,
            age_from: self.age_from,
        }
    }

    pub(super) fn disable_cleanup(&mut self) {
        self.max_entries = 0;
        self.max_mib = 0;
        self.max_age_days = 0;
    }
}

#[derive(Clone, Copy)]
pub(crate) struct HistoryLimits {
    pub(crate) entries: usize,
    pub(crate) bytes: i64,
    pub(crate) age_ms: i64,
    pub(crate) age_from: AgeFrom,
}

impl HistoryLimits {
    pub(crate) fn allows_size(self, size: usize) -> bool {
        self.allows_total_bytes(size as i64)
    }

    pub(crate) fn has_age_limit(self) -> bool {
        self.age_ms > 0
    }

    pub(crate) fn expiration_cutoff(self, time: i64) -> Option<(AgeFrom, i64)> {
        self.has_age_limit()
            .then(|| (self.age_from, time.saturating_sub(self.age_ms)))
    }

    pub(crate) fn has_capacity_limit(self) -> bool {
        self.entries != 0 || self.bytes != 0
    }

    pub(crate) fn minimum_removals(self, entry_count: usize) -> usize {
        if self.entries == 0 {
            0
        } else {
            entry_count.saturating_sub(self.entries)
        }
    }

    pub(crate) fn allows_total_bytes(self, bytes: i64) -> bool {
        self.bytes == 0 || bytes <= self.bytes
    }
}
