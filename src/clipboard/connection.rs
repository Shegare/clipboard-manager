use std::collections::VecDeque;
use std::error::Error;
use std::io;
use std::rc::Rc;

use calloop::EventLoop;
use calloop::channel::Channel;
use calloop_wayland_source::WaylandSource;
use wayland_client::Connection;
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_protocols::ext::data_control::v1::client::ext_data_control_manager_v1::ExtDataControlManagerV1;
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1;

use crate::config::Dev;

use super::paste::Keyboard;
use super::{Command, Event, Failure, State, WaylandSync};

impl State {
    pub(super) fn connect(
        commands: Channel<Command>,
        dev: Dev,
        notify: Rc<dyn Fn(Event)>,
    ) -> Result<Option<(EventLoop<'static, Self>, Self)>, Box<dyn Error>> {
        let connection = match Connection::connect_to_env() {
            Ok(connection) => connection,
            Err(error) => {
                eprintln!("clipboard-manager: Failed to connect to Wayland: {error}");
                notify(Event::Unavailable(Failure::Connection));
                return Ok(None);
            }
        };
        let (globals, queue) = registry_queue_init::<Self>(&connection)?;
        let queue_handle = queue.handle();
        let manager: ExtDataControlManagerV1 = match globals.bind(&queue_handle, 1..=1, ()) {
            Ok(manager) => manager,
            Err(error) => {
                eprintln!("clipboard-manager: Failed to bind ext-data-control-v1: {error}");
                notify(Event::Unavailable(Failure::MissingProtocol));
                return Ok(None);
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

        let event_loop = EventLoop::try_new()?;
        let handle = event_loop.handle();
        let display = connection.display();
        display.sync(&queue_handle, WaylandSync::InitialSelection);
        WaylandSource::new(connection, queue).insert(handle.clone())?;
        handle.insert_source(commands, move |command, (), state| {
            state.handle_command(command, &display);
        })?;
        let state = Self {
            manager,
            device,
            queue_handle,
            handle,
            notify,
            own_mime: format!("application/x-clipboard-manager-{}", std::process::id()),
            generation: 0,
            receiving_initial_selection: true,
            captures: VecDeque::new(),
            dev,
            backup: None,
            selection_empty: false,
            stopped: false,
            keyboard,
            pending_paste: None,
        };
        Ok(Some((event_loop, state)))
    }
}
