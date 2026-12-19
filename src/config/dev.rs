use std::time::Duration;

use diesel::{QueryResult, SqliteConnection, connection::SimpleConnection};
use serde::Deserialize;

#[derive(Clone, Copy, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Dev {
    pub read_timeout_ms: u32,
    pub max_pending_reads: usize,
    max_text_mib: u16,
    max_png_mib: u16,
    max_decode_mib: u16,
    ipc_startup_timeout_ms: u32,
    ipc_io_timeout_ms: u32,
    ipc_retry_delay_ms: u32,
    niri_ipc_timeout_ms: u32,
    niri_reply_limit_kib: u32,
    paste_focus_timeout_ms: u32,
    paste_retry_delay_ms: u32,
    sqlite_busy_timeout_ms: u32,
    storage_poll_interval_ms: u32,
    history_cleanup_interval_ms: u32,
    pub thumbnail_size: u16,
    pub thumbnail_cache_entries: usize,
    pub file_thumbnail_width: u16,
    pub file_thumbnail_height: u16,
    pub preview_block_bytes: usize,
    pub summary_chars: u16,
    pub drag_interval_ms: u16,
}

impl Default for Dev {
    fn default() -> Self {
        Self {
            read_timeout_ms: 3000,
            max_pending_reads: 16,
            max_text_mib: 10,
            max_png_mib: 100,
            max_decode_mib: 256,
            ipc_startup_timeout_ms: 5000,
            ipc_io_timeout_ms: 2000,
            ipc_retry_delay_ms: 25,
            niri_ipc_timeout_ms: 40,
            niri_reply_limit_kib: 1024,
            paste_focus_timeout_ms: 250,
            paste_retry_delay_ms: 8,
            sqlite_busy_timeout_ms: 3000,
            storage_poll_interval_ms: 1000,
            history_cleanup_interval_ms: 60_000,
            thumbnail_size: 64,
            thumbnail_cache_entries: 64,
            file_thumbnail_width: 320,
            file_thumbnail_height: 180,
            preview_block_bytes: 2048,
            summary_chars: 240,
            drag_interval_ms: 16,
        }
    }
}

impl Dev {
    pub fn max_text_bytes(self) -> usize {
        usize::from(self.max_text_mib) * 1024 * 1024
    }

    pub fn max_png_bytes(self) -> usize {
        usize::from(self.max_png_mib) * 1024 * 1024
    }

    pub fn max_decode_bytes(self) -> u64 {
        u64::from(self.max_decode_mib) * 1024 * 1024
    }

    pub fn ipc_startup_timeout(self) -> Duration {
        millis(self.ipc_startup_timeout_ms)
    }

    pub fn ipc_io_timeout(self) -> Duration {
        millis(self.ipc_io_timeout_ms)
    }

    pub fn ipc_retry_delay(self) -> Duration {
        millis(self.ipc_retry_delay_ms)
    }

    pub fn niri_ipc_timeout(self) -> Duration {
        millis(self.niri_ipc_timeout_ms)
    }

    pub fn niri_reply_limit_bytes(self) -> u64 {
        u64::from(self.niri_reply_limit_kib) * 1024
    }

    pub fn paste_focus_timeout(self) -> Duration {
        millis(self.paste_focus_timeout_ms)
    }

    pub fn paste_retry_delay(self) -> Duration {
        millis(self.paste_retry_delay_ms)
    }

    pub fn apply_sqlite_busy_timeout(self, db: &mut SqliteConnection) -> QueryResult<()> {
        db.batch_execute(&format!(
            "PRAGMA busy_timeout = {};",
            self.sqlite_busy_timeout_ms
        ))
    }

    pub fn storage_poll_interval(self) -> Duration {
        millis(self.storage_poll_interval_ms)
    }

    pub fn history_cleanup_interval(self) -> Duration {
        millis(self.history_cleanup_interval_ms)
    }

    pub(super) fn validate(self) -> Result<(), String> {
        let positive = [
            ("read_timeout_ms", u64::from(self.read_timeout_ms)),
            ("max_pending_reads", self.max_pending_reads as u64),
            ("max_text_mib", u64::from(self.max_text_mib)),
            ("max_png_mib", u64::from(self.max_png_mib)),
            ("max_decode_mib", u64::from(self.max_decode_mib)),
            (
                "ipc_startup_timeout_ms",
                u64::from(self.ipc_startup_timeout_ms),
            ),
            ("ipc_io_timeout_ms", u64::from(self.ipc_io_timeout_ms)),
            ("ipc_retry_delay_ms", u64::from(self.ipc_retry_delay_ms)),
            ("niri_ipc_timeout_ms", u64::from(self.niri_ipc_timeout_ms)),
            ("niri_reply_limit_kib", u64::from(self.niri_reply_limit_kib)),
            (
                "paste_focus_timeout_ms",
                u64::from(self.paste_focus_timeout_ms),
            ),
            ("paste_retry_delay_ms", u64::from(self.paste_retry_delay_ms)),
            (
                "storage_poll_interval_ms",
                u64::from(self.storage_poll_interval_ms),
            ),
            (
                "history_cleanup_interval_ms",
                u64::from(self.history_cleanup_interval_ms),
            ),
            ("thumbnail_size", u64::from(self.thumbnail_size)),
            (
                "thumbnail_cache_entries",
                self.thumbnail_cache_entries as u64,
            ),
            ("file_thumbnail_width", u64::from(self.file_thumbnail_width)),
            (
                "file_thumbnail_height",
                u64::from(self.file_thumbnail_height),
            ),
            ("summary_chars", u64::from(self.summary_chars)),
            ("drag_interval_ms", u64::from(self.drag_interval_ms)),
        ];
        if let Some((name, _)) = positive.iter().find(|(_, value)| *value == 0) {
            return Err(format!("Dev.{name} must be positive"));
        }
        if self.preview_block_bytes < 4 {
            return Err("Dev.preview_block_bytes must be at least 4".into());
        }
        if i32::try_from(self.sqlite_busy_timeout_ms).is_err() {
            return Err("Dev.sqlite_busy_timeout_ms exceeds the SQLite timeout range".into());
        }
        let largest_input = self.max_text_mib.max(self.max_png_mib);
        if u64::from(largest_input) * 1024 * 1024 >= isize::MAX as u64 {
            return Err("Dev input limits exceed the platform's allocation range".into());
        }
        Ok(())
    }
}

pub fn millis(value: u32) -> Duration {
    Duration::from_millis(value.into())
}
