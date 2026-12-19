mod commands;
mod connection;
pub mod files;
mod mime;
pub mod paste;
mod transfer;

use std::collections::VecDeque;
use std::error::Error;
use std::io;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::thread;

use calloop::LoopHandle;
use calloop::channel::{self, Channel, Sender};
use wayland_client::globals::GlobalListContents;
use wayland_client::protocol::{wl_callback, wl_registry, wl_seat::WlSeat};
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop, event_created_child};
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

use crate::config::Dev;
use crate::history::Content;

use self::mime::{PNG_MIME, TEXT_MIMES};
use self::paste::{Attempt, Keyboard};
use self::transfer::Capture;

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
    FileUnavailable,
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
    Files(Arc<[PathBuf]>),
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

pub fn start(dev: Dev, notify: impl Fn(Event) + Send + 'static) -> io::Result<Sender<Command>> {
    let (sender, commands) = channel::channel();
    thread::Builder::new()
        .name("wayland-clipboard".into())
        .spawn(move || {
            let notify: Rc<dyn Fn(Event)> = Rc::new(notify);
            if let Err(error) = run(commands, dev, notify.clone()) {
                eprintln!("clipboard-manager: Clipboard monitoring failed: {error}");
                notify(Event::Unavailable(Failure::Monitoring));
            }
        })?;
    Ok(sender)
}

fn run(
    commands: Channel<Command>,
    dev: Dev,
    notify: Rc<dyn Fn(Event)>,
) -> Result<(), Box<dyn Error>> {
    let Some((mut event_loop, mut state)) = State::connect(commands, dev, notify)? else {
        return Ok(());
    };

    while !state.stopped {
        let timeout = state.capture_timeout();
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
    dev: Dev,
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
            Payload::Files(_) => &files::MIMES,
        };
        let source = self.manager.create_data_source(&self.queue_handle, payload);
        for &mime in mimes {
            source.offer(mime.into());
        }
        source.offer(self.own_mime.clone());
        self.device.set_selection(Some(&source));
        source
    }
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
                if let Err(error) = state.send(fd, payload.clone(), &mime_type) {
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
    use super::mime::{Received, choose_mime, decode};
    use super::*;

    #[test]
    fn prefers_utf8_and_ignores_unsupported_and_own_offers() {
        let own = "application/x-test-owner";
        let cases = [
            ("text/html", None),
            ("text/plain", Some("text/plain")),
            ("text/plain;charset=UTF-8", Some("text/plain;charset=UTF-8")),
            (PNG_MIME, Some(PNG_MIME)),
            (files::URI_LIST, Some(files::URI_LIST)),
            (files::GNOME_FILES, Some(files::GNOME_FILES)),
            (own, None),
        ];
        let mimes = cases.map(|(mime, _)| mime.to_owned());
        for (index, (_, expected)) in cases.into_iter().enumerate() {
            let offer = &mimes[..=index];
            assert_eq!(
                choose_mime(offer, own).map(String::as_str),
                expected,
                "{offer:?}"
            );
        }
    }

    #[test]
    fn file_cut_and_unspecified_operations_are_captured_without_retaking_ownership() {
        for (mime, text, can_retain) in [
            (files::GNOME_FILES, "cut\nfile:///tmp/a", false),
            (files::GNOME_FILES, "copy\nfile:///tmp/a", true),
            (files::URI_LIST, "file:///tmp/a\r\n", false),
        ] {
            let Some(Received::Data {
                payload: Payload::Files(paths),
                retain,
            }) = decode(mime, text.as_bytes().to_vec())
            else {
                panic!("expected a file group");
            };
            assert_eq!(paths.as_ref(), [PathBuf::from("/tmp/a")]);
            assert_eq!(retain, can_retain);
        }
        assert!(matches!(
            decode(files::URI_LIST, b"https://example.test/\r\n".to_vec()),
            Some(Received::WebLinks)
        ));
    }
}
