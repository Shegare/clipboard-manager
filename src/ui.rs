mod clipboard;
mod events;
mod files;
mod geometry;
mod history;
mod interaction;
mod pictures;
mod prelude;
mod preview;
mod window;

use std::cell::{Cell, RefCell};
use std::error::Error;
use std::io;
use std::rc::Rc;
use std::sync::mpsc::{self, Sender};

use calloop::channel::Sender as CalloopSender;
use slint::{ComponentHandle, VecModel};

use crate::clipboard::paste::Target;
use crate::config::{Config, Dev, HistoryLimits};
use crate::history::History;
use crate::ipc::Server;
use crate::locale::Locale;
use crate::{clipboard as wayland_clipboard, storage, tray};

use self::events::Event;
use self::pictures::Thumbnails;
use self::preview::Preview;
use self::window::show;

slint::include_modules!();

#[derive(Default)]
struct PasteState {
    pending_hide: Cell<Option<u64>>,
    target: Cell<Option<Target>>,
}

pub fn run(server: Server, initial_show: bool, config: Config) -> Result<(), Box<dyn Error>> {
    let (tray_visibility, visibility_changes) = mpsc::channel();
    let ui = Ui::new(&config, tray_visibility)?;
    ui.connect_date_refresh();

    let (events, receiver) = mpsc::channel();
    let notify = ui.event_notifier(events);
    let storage = ui.start_storage(config.history.limits(), notify.clone());
    let recorder = storage.as_ref().ok().map(storage::Worker::recorder);
    let clipboard = ui.start_clipboard(recorder.clone(), notify.clone());
    let (preview, thumbnails) = ui.start_preview_workers(notify)?;
    ui.connect_callbacks(receiver, recorder, clipboard, &preview, thumbnails);

    if initial_show {
        show(
            &ui.window,
            &ui.history,
            &ui.tray_visibility,
            &preview,
            &ui.paste_state,
            ui.dev,
        )?;
    }

    let quit_reply = Rc::new(Cell::new(None));
    let dispatch = ui.connect_commands(preview, quit_reply.clone());
    let ipc_dispatch = dispatch.clone();
    server.start(move |command, reply| ipc_dispatch(command, Some(reply)))?;
    tray::start(
        ui.window.window().is_visible(),
        visibility_changes,
        ui.locale,
        move |command| {
            dispatch(command, None);
        },
    );
    let result = slint::run_event_loop_until_quit();
    drop(storage);
    drop(server);
    if let Some(reply) = quit_reply.take() {
        reply.send(result.is_ok());
    }
    result.map_err(Into::into)
}

struct Ui {
    window: ClipboardWindow,
    history: Rc<RefCell<History>>,
    rows: Rc<VecModel<HistoryItem>>,
    paste_state: Rc<PasteState>,
    tray_visibility: Sender<bool>,
    locale: Locale,
    dev: Dev,
}

impl Ui {
    fn start_storage(
        &self,
        limits: HistoryLimits,
        notify: impl Fn(Event) + Clone + Send + 'static,
    ) -> io::Result<storage::Worker> {
        let notify_history = notify.clone();
        let storage = storage::Worker::start(limits, self.dev, move |event| {
            notify_history(Event::History(event))
        });
        if let Err(error) = &storage {
            eprintln!("clipboard-manager: Failed to start history storage: {error}");
            notify(Event::History(storage::Event::Unavailable));
        }
        storage
    }

    fn start_clipboard(
        &self,
        clipboard_recorder: Option<storage::Recorder>,
        notify: impl Fn(Event) + Send + 'static,
    ) -> Option<CalloopSender<wayland_clipboard::Command>> {
        let clipboard = wayland_clipboard::start(self.dev, move |event| match event {
            wayland_clipboard::Event::Captured { payload, initial } => {
                if let Some(recorder) = &clipboard_recorder {
                    recorder.capture(payload, initial);
                }
            }
            wayland_clipboard::Event::Confirmed {
                entry_id,
                hide_request,
            } => {
                if let Some(recorder) = &clipboard_recorder {
                    recorder.copied(entry_id);
                }
                if let Some(id) = hide_request {
                    notify(Event::Copied(id));
                }
            }
            wayland_clipboard::Event::Unavailable(failure) => {
                notify(Event::ClipboardUnavailable(failure));
            }
        });
        if let Err(error) = &clipboard {
            eprintln!("clipboard-manager: Failed to start clipboard monitoring: {error}");
            self.window
                .set_error_message(self.locale.get_string("clipboard-start-failed").into());
        }
        clipboard.ok()
    }

    fn start_preview_workers(
        &self,
        notify: impl Fn(Event) + Clone + Send + 'static,
    ) -> io::Result<(Rc<Preview>, Rc<Thumbnails>)> {
        let notify_preview = notify.clone();
        let notify_thumbnail = notify;
        let preview = Rc::new(
            Preview::start(self.dev, self.locale, move |ready| {
                notify_preview(Event::PreviewReady(ready));
            })
            .map_err(|error| {
                io::Error::other(format!("Failed to start preview worker: {error}"))
            })?,
        );
        let thumbnails = Rc::new(
            Thumbnails::start(self.dev, move |ready| {
                notify_thumbnail(Event::ThumbnailReady(ready))
            })
            .map_err(|error| {
                io::Error::other(format!("Failed to start thumbnail worker: {error}"))
            })?,
        );
        Ok((preview, thumbnails))
    }
}
