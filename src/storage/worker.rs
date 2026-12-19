use std::env;
use std::io;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use crate::clipboard::Payload;
use crate::config::{Dev, HistoryLimits};
use crate::history::Reorder;

use super::{Event, StorageResult, Store, now};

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
        limits: HistoryLimits,
        dev: Dev,
        notify: impl Fn(Event) + Send + 'static,
    ) -> io::Result<Self> {
        let (sender, receiver) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("clipboard-storage".into())
            .spawn(move || {
                if let Err(error) = run(receiver, limits, dev, &notify) {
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
    limits: HistoryLimits,
    dev: Dev,
    notify: &impl Fn(Event),
) -> StorageResult<()> {
    let mut store = Store::open(&history_path()?, limits, dev)?;
    let mut version = store.data_version()?;
    notify(Event::PreviewVisibilityLoaded(store.preview_visible()?));
    notify(Event::Loaded(store.load()?));
    let poll_interval = dev.storage_poll_interval();
    let cleanup_interval = dev.history_cleanup_interval();
    let mut next_cleanup = limits
        .has_age_limit()
        .then(|| Instant::now() + cleanup_interval);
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
