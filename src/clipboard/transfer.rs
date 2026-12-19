use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use calloop::generic::Generic;
use calloop::{Interest, Mode, PostAction, RegistrationToken};
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use rustix::pipe::{PipeFlags, pipe_with};
use wayland_client::Proxy;
use wayland_protocols::ext::data_control::v1::client::ext_data_control_offer_v1::ExtDataControlOfferV1;

use crate::config::millis;

use super::mime::{PNG_MIME, Received, TEXT_MIMES, choose_mime, decode, find_mime};
use super::{Event, Payload, State, files};

pub(super) struct Capture {
    generation: u64,
    initial: bool,
    deadline: Instant,
    primary: ReadTransfer,
    fallback: ReadTransfer,
}

#[derive(Default)]
struct ReadTransfer {
    token: Option<RegistrationToken>,
    result: Option<Received>,
}

impl State {
    pub(super) fn capture_timeout(&self) -> Option<Duration> {
        self.captures
            .front()
            .map(|capture| capture.deadline.saturating_duration_since(Instant::now()))
    }

    pub(super) fn read_offer(&mut self, offer: &ExtDataControlOfferV1) {
        self.generation += 1;
        self.backup = None;
        self.selection_empty = false;
        let Some((mime, fallback)) = offer.data::<Mutex<Vec<String>>>().and_then(|mimes| {
            let mimes = mimes.lock().ok()?;
            let mime = choose_mime(&mimes, &self.own_mime)?;
            let fallback = mime
                .eq_ignore_ascii_case(files::URI_LIST)
                .then(|| find_mime(&mimes, &TEXT_MIMES))
                .flatten();
            Some((mime.clone(), fallback.cloned()))
        }) else {
            return;
        };

        if self.captures.len() == self.dev.max_pending_reads
            && let Some(capture) = self.captures.pop_front()
        {
            self.deliver(capture);
        }
        if let Ok(primary) = self.receive(offer, mime, false) {
            let fallback = fallback.and_then(|mime| self.receive(offer, mime, true).ok());
            self.captures.push_back(Capture {
                generation: self.generation,
                initial: self.receiving_initial_selection,
                deadline: Instant::now() + millis(self.dev.read_timeout_ms),
                primary: ReadTransfer {
                    token: Some(primary),
                    result: None,
                },
                fallback: ReadTransfer {
                    token: fallback,
                    result: None,
                },
            });
        }
    }

    fn receive(
        &self,
        offer: &ExtDataControlOfferV1,
        mime: String,
        fallback: bool,
    ) -> io::Result<RegistrationToken> {
        let (reader, writer) = pipe_with(PipeFlags::CLOEXEC)?;
        fcntl_setfl(&reader, OFlags::NONBLOCK)?;
        let generation = self.generation;
        let is_png = mime.eq_ignore_ascii_case(PNG_MIME);
        let receive_mime = mime.clone();
        let max_bytes = if is_png {
            self.dev.max_png_bytes()
        } else {
            self.dev.max_text_bytes()
        };
        let mut bytes = Vec::new();
        let transfer = self
            .handle
            .insert_source(
                Generic::new(File::from(reader), Interest::READ, Mode::Level),
                move |_, file, state| {
                    let remaining = (max_bytes + 1 - bytes.len()) as u64;
                    let read = file.as_ref().take(remaining).read_to_end(&mut bytes);
                    if matches!(&read, Err(error) if error.kind() == io::ErrorKind::WouldBlock)
                        && bytes.len() <= max_bytes
                    {
                        return Ok(PostAction::Continue);
                    }

                    if let Some(capture) = state
                        .captures
                        .iter_mut()
                        .find(|c| c.generation == generation)
                    {
                        let transfer = if fallback {
                            &mut capture.fallback
                        } else {
                            &mut capture.primary
                        };
                        transfer.token = None;
                        if read.is_ok() && bytes.len() <= max_bytes {
                            transfer.result = decode(&receive_mime, std::mem::take(&mut bytes));
                        }
                    }
                    Ok(PostAction::Remove)
                },
            )
            .map_err(|error| error.error)?;
        offer.receive(mime, writer.as_fd());
        Ok(transfer)
    }

    pub(super) fn deliver_captures(&mut self) {
        let now = Instant::now();
        // Different sources can finish out of order. Deliver the history in selection order.
        while self.captures.front().is_some_and(|capture| {
            capture.deadline <= now
                || (capture.primary.token.is_none()
                    && (!matches!(capture.primary.result, Some(Received::WebLinks))
                        || capture.fallback.token.is_none()))
        }) {
            if let Some(capture) = self.captures.pop_front() {
                self.deliver(capture);
            }
        }
    }

    fn deliver(&mut self, capture: Capture) {
        for transfer in [capture.primary.token, capture.fallback.token]
            .into_iter()
            .flatten()
        {
            self.handle.remove(transfer);
        }
        let received = if matches!(capture.primary.result, Some(Received::WebLinks)) {
            capture.fallback.result
        } else {
            capture.primary.result
        };
        if let Some(Received::Data { payload, retain }) = received {
            if retain && capture.generation == self.generation {
                self.backup = Some(payload.clone());
            }
            (self.notify)(Event::Captured {
                payload,
                initial: capture.initial,
            });
        }
    }

    pub(super) fn send(&self, fd: OwnedFd, payload: Payload, mime: &str) -> io::Result<()> {
        fcntl_setfl(&fd, fcntl_getfl(&fd)? | OFlags::NONBLOCK)?;
        let file_data = match &payload {
            Payload::Files(paths) if mime == files::GNOME_FILES => {
                // Nautilus rejects an empty line, including one after the final URI.
                format!(
                    "copy\n{}",
                    files::encode(paths, "\n").trim_end_matches('\n')
                )
            }
            Payload::Files(paths) => files::encode(paths, "\r\n"),
            _ => String::new(),
        };
        let mut offset = 0;
        self.handle
            .insert_source(
                Generic::new(File::from(fd), Interest::WRITE, Mode::Level),
                move |_, file, _| {
                    let bytes = match &payload {
                        Payload::Text(text) => text.as_bytes(),
                        Payload::Png(png) => png,
                        Payload::Files(_) => file_data.as_bytes(),
                    };
                    let remaining = &bytes[offset..];
                    if remaining.is_empty() {
                        return Ok(PostAction::Remove);
                    }
                    match file.as_ref().write(remaining) {
                        Ok(written) if written > 0 => {
                            offset += written;
                            if offset < bytes.len() {
                                return Ok(PostAction::Continue);
                            }
                        }
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                            return Ok(PostAction::Continue);
                        }
                        _ => {}
                    }
                    Ok(PostAction::Remove)
                },
            )
            .map_err(|error| error.error)?;
        Ok(())
    }
}
