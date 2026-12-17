pub mod paste;

use std::collections::VecDeque;
use std::error::Error;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use calloop::channel::{self, Channel, Sender};
use calloop::generic::Generic;
use calloop::timer::{TimeoutAction, Timer};
use calloop::{EventLoop, Interest, LoopHandle, Mode, PostAction, RegistrationToken};
use calloop_wayland_source::WaylandSource;
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use rustix::pipe::{PipeFlags, pipe_with};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_callback, wl_registry, wl_seat::WlSeat};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, delegate_noop, event_created_child,
};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{self as device, ExtDataControlDeviceV1},
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::{self as offer, ExtDataControlOfferV1},
    ext_data_control_source_v1::{self as source, ExtDataControlSourceV1},
};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
    zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};

use crate::history::Content;
use crate::storage::{MAX_PNG_BYTES, MAX_TEXT_BYTES, read_png};

use self::paste::{Attempt, Focus, Keyboard};

const TEXT_MIMES: [&str; 3] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];
const PNG_MIME: &str = "image/png";
const MAX_PENDING_READS: usize = 16;
const READ_TIMEOUT: Duration = Duration::from_secs(3);

pub enum Event {
    Captured {
        payload: Payload,
        initial: bool,
    },
    Confirmed {
        entry_id: i64,
        hide_request: Option<u64>,
    },
    Unavailable(Failure),
}

pub enum Failure {
    Connection,
    MissingProtocol,
    Monitoring,
    MonitoringStopped,
    Transfer,
    ImageUnavailable,
}

pub struct CopyRequest {
    pub entry_id: Option<i64>,
    pub content: Content,
    pub hide_request: Option<u64>,
}

#[derive(Clone)]
pub enum Payload {
    Text(Arc<str>),
    Png(Arc<Vec<u8>>),
}

impl Payload {
    fn bytes(&self) -> &[u8] {
        match self {
            Self::Text(text) => text.as_bytes(),
            Self::Png(png) => png,
        }
    }
}

pub enum Command {
    Copy(CopyRequest),
    Paste(Attempt),
}

enum WaylandSync {
    InitialSelection,
    Copied {
        entry_id: i64,
        hide_request: Option<u64>,
    },
}

pub fn start(notify: impl Fn(Event) + Send + 'static) -> io::Result<Sender<Command>> {
    let (sender, commands) = channel::channel();
    thread::Builder::new()
        .name("wayland-clipboard".into())
        .spawn(move || {
            let notify: Rc<dyn Fn(Event)> = Rc::new(notify);
            if let Err(error) = run(commands, notify.clone()) {
                eprintln!("clipboard-manager: Clipboard monitoring failed: {error}");
                notify(Event::Unavailable(Failure::Monitoring));
            }
        })?;
    Ok(sender)
}

fn run(commands: Channel<Command>, notify: Rc<dyn Fn(Event)>) -> Result<(), Box<dyn Error>> {
    let connection = match Connection::connect_to_env() {
        Ok(connection) => connection,
        Err(error) => {
            eprintln!("clipboard-manager: Failed to connect to Wayland: {error}");
            notify(Event::Unavailable(Failure::Connection));
            return Ok(());
        }
    };
    let (globals, queue) = registry_queue_init::<State>(&connection)?;
    let queue_handle = queue.handle();
    let manager: ExtDataControlManagerV1 = match globals.bind(&queue_handle, 1..=1, ()) {
        Ok(manager) => manager,
        Err(error) => {
            eprintln!("clipboard-manager: Failed to bind ext-data-control-v1: {error}");
            notify(Event::Unavailable(Failure::MissingProtocol));
            return Ok(());
        }
    };
    let seat: WlSeat = globals.bind(&queue_handle, 1..=1, ())?;
    let device = manager.get_data_device(&seat, &queue_handle, ());
    let keyboard = if std::env::var_os("NIRI_SOCKET").is_some() {
        globals
            .bind::<ZwpVirtualKeyboardManagerV1, _, _>(&queue_handle, 1..=1, ())
            .map_err(io::Error::other)
            .and_then(|manager| Keyboard::new(manager, seat, &connection))
            .inspect_err(|error| {
                eprintln!("clipboard-manager: Automatic paste is unavailable: {error}")
            })
            .ok()
    } else {
        None
    };

    let mut event_loop = EventLoop::try_new()?;
    let handle = event_loop.handle();
    let display = connection.display();
    display.sync(&queue_handle, WaylandSync::InitialSelection);
    WaylandSource::new(connection, queue).insert(handle.clone())?;
    handle.insert_source(commands, move |command, (), state| match command {
        channel::Event::Msg(Command::Copy(copy)) => {
            let payload = match copy.content {
                Content::Text(text) => Payload::Text(text),
                Content::Image(path) => match read_png(&path) {
                    Ok(bytes) => Payload::Png(Arc::new(bytes)),
                    Err(error) => {
                        eprintln!("clipboard-manager: Failed to read a stored image: {error}");
                        (state.notify)(Event::Unavailable(Failure::ImageUnavailable));
                        return;
                    }
                },
            };
            let source = state.publish(payload);
            state.pending_paste = copy.hide_request.map(|id| (id, source));
            if let Some(entry_id) = copy.entry_id {
                display.sync(
                    &state.queue_handle,
                    WaylandSync::Copied {
                        entry_id,
                        hide_request: copy.hide_request,
                    },
                );
            }
        }
        channel::Event::Msg(Command::Paste(attempt)) => state.schedule_paste(attempt),
        channel::Event::Closed => state.stopped = true,
    })?;
    let mut state = State {
        manager,
        device,
        queue_handle,
        handle,
        notify,
        own_mime: format!("application/x-clipboard-manager-{}", std::process::id()),
        generation: 0,
        receiving_initial_selection: true,
        captures: VecDeque::new(),
        backup: None,
        selection_empty: false,
        stopped: false,
        keyboard,
        pending_paste: None,
    };

    while !state.stopped {
        let timeout = state
            .captures
            .front()
            .map(|capture| capture.deadline.saturating_duration_since(Instant::now()));
        event_loop.dispatch(timeout, &mut state)?;
        state.deliver_captures();
        if state.selection_empty
            && let Some(payload) = state.backup.take()
        {
            state.publish(payload);
        }
    }

    Ok(())
}

struct Capture {
    generation: u64,
    initial: bool,
    deadline: Instant,
    transfer: Option<RegistrationToken>,
    payload: Option<Payload>,
}

struct State {
    manager: ExtDataControlManagerV1,
    device: ExtDataControlDeviceV1,
    queue_handle: QueueHandle<Self>,
    handle: LoopHandle<'static, Self>,
    notify: Rc<dyn Fn(Event)>,
    own_mime: String,
    generation: u64,
    receiving_initial_selection: bool,
    captures: VecDeque<Capture>,
    backup: Option<Payload>,
    selection_empty: bool,
    stopped: bool,
    keyboard: Option<Keyboard>,
    pending_paste: Option<(u64, ExtDataControlSourceV1)>,
}

impl State {
    fn publish(&mut self, payload: Payload) -> ExtDataControlSourceV1 {
        self.generation += 1;
        self.backup = None;
        self.selection_empty = false;
        self.pending_paste = None;
        let mimes: &[_] = match &payload {
            Payload::Text(_) => &TEXT_MIMES,
            Payload::Png(_) => &[PNG_MIME],
        };
        let source = self.manager.create_data_source(&self.queue_handle, payload);
        for &mime in mimes {
            source.offer(mime.into());
        }
        source.offer(self.own_mime.clone());
        self.device.set_selection(Some(&source));
        source
    }

    fn schedule_paste(&self, attempt: Attempt) {
        if self.keyboard.is_none() {
            return;
        }
        let result = self
            .handle
            .insert_source(Timer::immediate(), move |_, (), state| {
                if state.stopped
                    || !matches!(&state.pending_paste, Some((id, _)) if *id == attempt.copy_id)
                {
                    return TimeoutAction::Drop;
                }
                let Some(keyboard) = &state.keyboard else {
                    return TimeoutAction::Drop;
                };
                match keyboard.paste(&attempt, &state.queue_handle) {
                    Ok(Focus::Restoring) => {
                        return TimeoutAction::ToDuration(Duration::from_millis(8));
                    }
                    Ok(Focus::Changed) => {
                        eprintln!(
                            "clipboard-manager: Skipped automatic paste because the focus changed."
                        );
                    }
                    Err(error) => {
                        eprintln!("clipboard-manager: Automatic paste was skipped: {error}")
                    }
                    Ok(Focus::Target) => {}
                }
                state.pending_paste = None;
                TimeoutAction::Drop
            });
        if let Err(error) = result {
            eprintln!("clipboard-manager: Failed to schedule automatic paste: {error}");
        }
    }

    fn read_offer(&mut self, offer: &ExtDataControlOfferV1) {
        self.generation += 1;
        self.backup = None;
        self.selection_empty = false;
        let Some(mime) = offer.data::<Mutex<Vec<String>>>().and_then(|mimes| {
            let mimes = mimes.lock().ok()?;
            choose_mime(&mimes, &self.own_mime).cloned()
        }) else {
            return;
        };

        if self.captures.len() == MAX_PENDING_READS
            && let Some(capture) = self.captures.pop_front()
        {
            self.deliver(capture);
        }
        if let Ok(transfer) = self.receive(offer, mime) {
            self.captures.push_back(Capture {
                generation: self.generation,
                initial: self.receiving_initial_selection,
                deadline: Instant::now() + READ_TIMEOUT,
                transfer: Some(transfer),
                payload: None,
            });
        }
    }

    fn receive(
        &self,
        offer: &ExtDataControlOfferV1,
        mime: String,
    ) -> io::Result<RegistrationToken> {
        let (reader, writer) = pipe_with(PipeFlags::CLOEXEC)?;
        fcntl_setfl(&reader, OFlags::NONBLOCK)?;
        let generation = self.generation;
        let is_png = mime.eq_ignore_ascii_case(PNG_MIME);
        let max_bytes = if is_png {
            MAX_PNG_BYTES
        } else {
            MAX_TEXT_BYTES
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
                        capture.transfer = None;
                        if read.is_ok() && bytes.len() <= max_bytes {
                            let bytes = std::mem::take(&mut bytes);
                            capture.payload = if is_png {
                                Some(Payload::Png(Arc::new(bytes)))
                            } else {
                                String::from_utf8(bytes)
                                    .ok()
                                    .map(|text| Payload::Text(text.into()))
                            };
                        }
                    }
                    Ok(PostAction::Remove)
                },
            )
            .map_err(|error| error.error)?;
        offer.receive(mime, writer.as_fd());
        Ok(transfer)
    }

    fn deliver_captures(&mut self) {
        let now = Instant::now();
        // Different sources can finish out of order. Deliver the history in selection order.
        while self
            .captures
            .front()
            .is_some_and(|capture| capture.transfer.is_none() || capture.deadline <= now)
        {
            if let Some(capture) = self.captures.pop_front() {
                self.deliver(capture);
            }
        }
    }

    fn deliver(&mut self, capture: Capture) {
        if let Some(transfer) = capture.transfer {
            self.handle.remove(transfer);
        }
        if let Some(payload) = capture.payload {
            if capture.generation == self.generation {
                self.backup = Some(payload.clone());
            }
            (self.notify)(Event::Captured {
                payload,
                initial: capture.initial,
            });
        }
    }

    fn send(&self, fd: OwnedFd, payload: Payload) -> io::Result<()> {
        fcntl_setfl(&fd, fcntl_getfl(&fd)? | OFlags::NONBLOCK)?;
        let mut offset = 0;
        self.handle
            .insert_source(
                Generic::new(File::from(fd), Interest::WRITE, Mode::Level),
                move |_, file, _| {
                    let bytes = payload.bytes();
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

fn choose_mime<'a>(mimes: &'a [String], own_mime: &str) -> Option<&'a String> {
    if mimes.iter().any(|mime| mime == own_mime) {
        return None;
    }
    let file_offer = mimes.iter().any(|mime| {
        mime.eq_ignore_ascii_case("text/uri-list")
            || mime.eq_ignore_ascii_case("x-special/gnome-copied-files")
    });
    if !file_offer
        && let Some(png) = mimes
            .iter()
            .find(|mime| mime.eq_ignore_ascii_case(PNG_MIME))
    {
        return Some(png);
    }
    TEXT_MIMES.iter().find_map(|preferred| {
        mimes
            .iter()
            .find(|mime| mime.eq_ignore_ascii_case(preferred))
    })
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtDataControlDeviceV1, ()> for State {
    event_created_child!(Self, ExtDataControlDeviceV1, [
        device::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, Mutex::<Vec<String>>::default())
    ]);

    fn event(
        state: &mut Self,
        _: &ExtDataControlDeviceV1,
        event: device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            device::Event::Selection { id: Some(offer) } => {
                state.read_offer(&offer);
                offer.destroy();
            }
            device::Event::Selection { id: None } => state.selection_empty = true,
            device::Event::PrimarySelection { id: Some(offer) } => offer.destroy(),
            device::Event::Finished => {
                state.stopped = true;
                eprintln!("clipboard-manager: The compositor stopped clipboard monitoring.");
                (state.notify)(Event::Unavailable(Failure::MonitoringStopped));
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtDataControlOfferV1, Mutex<Vec<String>>> for State {
    fn event(
        _: &mut Self,
        _: &ExtDataControlOfferV1,
        event: offer::Event,
        mimes: &Mutex<Vec<String>>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let offer::Event::Offer { mime_type } = event
            && let Ok(mut mimes) = mimes.lock()
        {
            mimes.push(mime_type);
        }
    }
}

impl Dispatch<ExtDataControlSourceV1, Payload> for State {
    fn event(
        state: &mut Self,
        source: &ExtDataControlSourceV1,
        event: source::Event,
        payload: &Payload,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            source::Event::Send { mime_type, fd } if mime_type != state.own_mime => {
                if let Err(error) = state.send(fd, payload.clone()) {
                    eprintln!("clipboard-manager: Clipboard transfer failed: {error}");
                    (state.notify)(Event::Unavailable(Failure::Transfer));
                }
            }
            source::Event::Cancelled => {
                if matches!(&state.pending_paste, Some((_, pending)) if pending == source) {
                    state.pending_paste = None;
                }
                source.destroy();
            }
            _ => {}
        }
    }
}

delegate_noop!(State: ignore ExtDataControlManagerV1);
delegate_noop!(State: ignore WlSeat);
delegate_noop!(State: ignore ZwpVirtualKeyboardManagerV1);
delegate_noop!(State: ignore ZwpVirtualKeyboardV1);

impl Dispatch<wl_callback::WlCallback, WaylandSync> for State {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        sync: &WaylandSync,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match *sync {
            WaylandSync::InitialSelection => state.receiving_initial_selection = false,
            WaylandSync::Copied {
                entry_id,
                hide_request,
            } => {
                (state.notify)(Event::Confirmed {
                    entry_id,
                    hide_request,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_utf8_and_ignores_unsupported_and_own_offers() {
        let own = "application/x-test-owner";
        let mut mimes = vec!["image/png".into(), "text/uri-list".into()];
        assert_eq!(choose_mime(&mimes, own), None);
        mimes.extend(["text/plain".into(), "text/plain;charset=UTF-8".into()]);
        assert_eq!(
            choose_mime(&mimes, own).map(String::as_str),
            Some("text/plain;charset=UTF-8")
        );
        mimes.remove(1);
        assert_eq!(choose_mime(&mimes, own).map(String::as_str), Some(PNG_MIME));
        mimes.push(own.into());
        assert_eq!(choose_mime(&mimes, own), None);
    }
}
