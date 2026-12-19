use std::sync::Arc;

use calloop::channel;
use wayland_client::protocol::wl_display::WlDisplay;

use crate::history::Content;
use crate::storage::read_png;

use super::{Command, CopyRequest, Event, Failure, Payload, State, WaylandSync, files};

impl State {
    pub(super) fn handle_command(&mut self, command: channel::Event<Command>, display: &WlDisplay) {
        match command {
            channel::Event::Msg(Command::Copy(copy)) => self.copy(copy, display),
            channel::Event::Msg(Command::Paste(attempt)) => self.schedule_paste(attempt),
            channel::Event::Closed => self.stopped = true,
        }
    }

    fn copy(&mut self, copy: CopyRequest, display: &WlDisplay) {
        let Some(payload) = self.prepare_payload(copy.content) else {
            return;
        };
        let source = self.publish(payload);
        self.pending_paste = copy.hide_request.map(|id| (id, source));
        if let Some(entry_id) = copy.entry_id {
            display.sync(
                &self.queue_handle,
                WaylandSync::Copied {
                    entry_id,
                    hide_request: copy.hide_request,
                },
            );
        }
    }

    fn prepare_payload(&self, content: Content) -> Option<Payload> {
        let payload = match content {
            Content::Text(text) => Payload::Text(text),
            Content::Image(path) => match read_png(&path, self.dev.max_png_bytes()) {
                Ok(bytes) => Payload::Png(Arc::new(bytes)),
                Err(error) => {
                    eprintln!("clipboard-manager: Failed to read a stored image: {error}");
                    (self.notify)(Event::Unavailable(Failure::ImageUnavailable));
                    return None;
                }
            },
            Content::Files(paths) => {
                if let Err(error) = files::check_access(&paths) {
                    eprintln!("clipboard-manager: A clipboard file is unavailable: {error}");
                    (self.notify)(Event::Unavailable(Failure::FileUnavailable));
                    return None;
                }
                Payload::Files(paths)
            }
        };
        Some(payload)
    }
}
