use std::cell::Cell;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender};

use calloop::channel::Sender as CalloopSender;
use slint::ComponentHandle;

use crate::clipboard::{self, Failure};
use crate::storage;

use super::Ui;
use super::clipboard::finish_copy;
use super::history::{apply_history_change, show_selection};
use super::pictures::{self, Thumbnails};
use super::preview::{self, Preview};

pub(super) enum Event {
    History(storage::Event),
    ClipboardUnavailable(Failure),
    Copied(u64),
    PreviewReady(preview::Ready),
    ThumbnailReady(pictures::ThumbnailReady),
}

impl Ui {
    pub(super) fn event_notifier(
        &self,
        events: Sender<Event>,
    ) -> impl Fn(Event) + Clone + Send + 'static {
        let event_window = self.window.as_weak();
        move |event| {
            if events.send(event).is_ok() {
                let _ = event_window.upgrade_in_event_loop(|window| window.invoke_receive_events());
            }
        }
    }

    pub(super) fn connect_callbacks(
        &self,
        receiver: Receiver<Event>,
        recorder: Option<storage::Recorder>,
        clipboard: Option<CalloopSender<clipboard::Command>>,
        preview: &Rc<Preview>,
        thumbnails: Rc<Thumbnails>,
    ) {
        let preview_visibility_initialized = self.connect_preview_toggle(&recorder);
        self.connect_thumbnail_refresh(&thumbnails);
        self.connect_events(
            receiver,
            preview_visibility_initialized,
            clipboard.clone(),
            preview.clone(),
            thumbnails,
        );
        self.connect_search(preview);
        self.connect_history_actions(&recorder);
        self.connect_copy_actions(clipboard, preview);
        self.connect_navigation(preview);
        self.connect_window_close(preview);
    }

    fn connect_preview_toggle(&self, recorder: &Option<storage::Recorder>) -> Rc<Cell<bool>> {
        let preview_visibility_initialized = Rc::new(Cell::new(false));
        let toggle_preview_window = self.window.as_weak();
        let toggle_preview_recorder = recorder.clone();
        let toggle_preview_initialized = preview_visibility_initialized.clone();
        self.window.on_toggle_preview(move || {
            if let Some(window) = toggle_preview_window.upgrade() {
                toggle_preview_initialized.set(true);
                let visible = !window.get_preview_visible();
                window.set_preview_visible(visible);
                if let Some(recorder) = &toggle_preview_recorder {
                    recorder.set_preview_visible(visible);
                }
            }
        });
        preview_visibility_initialized
    }

    fn connect_thumbnail_refresh(&self, thumbnails: &Rc<Thumbnails>) {
        let thumbnail_window = self.window.as_weak();
        let thumbnail_history = self.history.clone();
        let visible_thumbnails = thumbnails.clone();
        self.window.on_refresh_thumbnails(move || {
            if let Some(window) = thumbnail_window.upgrade()
                && let Ok(history) = thumbnail_history.try_borrow()
            {
                visible_thumbnails.refresh(&window, &history);
            }
        });
    }

    fn connect_events(
        &self,
        receiver: Receiver<Event>,
        preview_visibility_initialized: Rc<Cell<bool>>,
        event_clipboard: Option<CalloopSender<clipboard::Command>>,
        event_preview: Rc<Preview>,
        thumbnails: Rc<Thumbnails>,
    ) {
        let weak_window = self.window.as_weak();
        let event_history = self.history.clone();
        let event_paste = self.paste_state.clone();
        let event_visibility = self.tray_visibility.clone();
        let rows = self.rows.clone();
        let locale = self.locale;
        let mut history_loaded = false;
        self.window.on_receive_events(move || {
            let Some(window) = weak_window.upgrade() else {
                return;
            };
            for event in receiver.try_iter() {
                match event {
                    Event::History(storage::Event::PreviewVisibilityLoaded(visible)) => {
                        // A click can arrive before the asynchronous database load completes.
                        if !preview_visibility_initialized.replace(true) {
                            window.set_preview_visible(visible);
                        }
                    }
                    Event::History(storage::Event::PreviewVisibilitySaveFailed) => {
                        window.set_error_message(
                            locale.get_string("preview-visibility-save-failed").into(),
                        );
                    }
                    Event::History(storage::Event::Loaded(snapshot)) => {
                        window.invoke_cancel_reorder();
                        event_history
                            .borrow_mut()
                            .replace(snapshot.entries, snapshot.recent_id);
                        window.invoke_refresh_dates();
                        let history = event_history.borrow();
                        show_selection(&window, &history, &event_preview);
                        if !history_loaded
                            && window.window().is_visible()
                            && history.selection().is_none()
                        {
                            event_preview.select(&window, history.recent());
                        }
                        history_loaded = true;
                        window.invoke_refresh_thumbnails();
                    }
                    Event::History(storage::Event::Changed(change)) => {
                        if change.added.is_some()
                            || change.deleted.is_some()
                            || change.pinned.is_some()
                            || change.reordered.is_some()
                            || !change.pruned.is_empty()
                        {
                            window.invoke_cancel_reorder();
                        }
                        apply_history_change(
                            &window,
                            &mut event_history.borrow_mut(),
                            &rows,
                            &event_preview,
                            &thumbnails,
                            change,
                            locale,
                        );
                    }
                    Event::History(storage::Event::Unavailable) => {
                        window.set_error_message(locale.get_string("history-unavailable").into());
                    }
                    Event::ClipboardUnavailable(failure) => {
                        event_paste.pending_hide.set(None);
                        let key = match failure {
                            Failure::Connection => "clipboard-no-connection",
                            Failure::MissingProtocol => "clipboard-missing-protocol",
                            Failure::Monitoring => "clipboard-monitoring-unavailable",
                            Failure::MonitoringStopped => "clipboard-monitoring-stopped",
                            Failure::Transfer => "clipboard-transfer-failed",
                            Failure::ImageUnavailable => "clipboard-image-unavailable",
                            Failure::FileUnavailable => "preview-file-unavailable",
                        };
                        window.set_error_message(locale.get_string(key).into());
                    }
                    Event::Copied(id) if event_paste.pending_hide.get() == Some(id) => {
                        finish_copy(
                            &window,
                            &event_paste,
                            &event_visibility,
                            &event_preview,
                            event_clipboard.as_ref(),
                            id,
                        );
                    }
                    Event::Copied(_) => {}
                    Event::PreviewReady(ready) => event_preview.show(&window, ready),
                    Event::ThumbnailReady(ready) => {
                        thumbnails.finish(ready);
                        window.invoke_refresh_thumbnails();
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::history::{Content, Entry};
    use slint::Model;
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    use slint::platform::{Platform, WindowAdapter};
    use std::sync::mpsc;

    #[test]
    fn opening_previews_the_recent_entry_before_or_after_history_load() {
        struct TestPlatform;
        impl Platform for TestPlatform {
            fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
                Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
            }
        }

        slint::platform::set_platform(Box::new(TestPlatform)).unwrap();
        let config: Config = toml::from_str(include_str!("../../config.example.toml")).unwrap();
        for open_first in [true, false] {
            let (visibility, _updates) = mpsc::channel();
            let ui = Ui::new(&config, visibility).unwrap();
            ui.connect_date_refresh();
            let (sender, receiver) = mpsc::channel();
            let (preview, thumbnails) = ui.start_preview_workers(|_| {}).unwrap();
            ui.connect_callbacks(receiver, None, None, &preview, thumbnails);

            let open = || {
                super::super::window::show(
                    &ui.window,
                    &ui.history,
                    &ui.tray_visibility,
                    &preview,
                    &ui.paste_state,
                    ui.dev,
                )
                .unwrap();
            };
            if open_first {
                open();
            }
            let text = "The complete content of the recent clipboard entry";
            assert!(
                sender
                    .send(Event::History(storage::Event::Loaded(storage::Snapshot {
                        entries: vec![Entry {
                            id: 1,
                            content: Content::Text(text.into()),
                            copied_at: 0,
                            pinned: false,
                        }],
                        recent_id: Some(1),
                    })))
                    .is_ok()
            );
            ui.window.invoke_receive_events();
            if !open_first {
                open();
            }

            let blocks = ui.window.get_preview_blocks();
            assert_eq!(blocks.row_count(), 1);
            assert_eq!(blocks.row_data(0).unwrap().as_str(), text);
            assert!(ui.history.borrow().selection().is_none());
        }
    }
}
