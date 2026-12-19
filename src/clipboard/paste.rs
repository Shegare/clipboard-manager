use std::ffi::CString;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use calloop::timer::{TimeoutAction, Timer};
use rustix::fs::{MemfdFlags, memfd_create};
use rustix::net::{UCred, sockopt};
use serde::Deserialize;
use wayland_client::backend::WaylandError;
use wayland_client::protocol::{wl_keyboard, wl_seat::WlSeat};
use wayland_client::{Connection, QueueHandle};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1;
use xkbcommon::xkb;

use crate::config::Dev;

use super::State;

pub const APP_ID: &str = "clipboard-manager";

#[derive(Deserialize)]
struct Window {
    id: u64,
    app_id: Option<String>,
}

#[derive(Deserialize)]
enum NiriResponse {
    FocusedWindow(Option<Window>),
}

fn focused_window(
    expected_peer: Option<UCred>,
    timeout: Duration,
    reply_limit_bytes: u64,
) -> io::Result<(UCred, Option<Window>)> {
    let path = std::env::var_os("NIRI_SOCKET")
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "NIRI_SOCKET is unset"))?;
    let mut stream = UnixStream::connect(path)?;
    let peer = sockopt::socket_peercred(&stream)?;
    if expected_peer.is_some_and(|expected| expected != peer) {
        return Err(io::Error::other("The niri IPC peer changed"));
    }
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    stream.write_all(b"\"FocusedWindow\"\n")?;
    let reply = BufReader::new(stream)
        .take(reply_limit_bytes)
        .lines()
        .next()
        .transpose()?
        .unwrap_or_default();
    match serde_json::from_str::<Result<NiriResponse, String>>(&reply)? {
        Ok(NiriResponse::FocusedWindow(window)) => Ok((peer, window)),
        Err(_) => Err(io::Error::other("niri rejected the focused window request")),
    }
}

#[derive(Clone, Copy)]
pub struct Target {
    peer: UCred,
    id: u64,
    terminal: bool,
    dev: Dev,
}

impl Target {
    pub fn capture(dev: Dev) -> Option<Self> {
        let (peer, window) =
            focused_window(None, dev.niri_ipc_timeout(), dev.niri_reply_limit_bytes()).ok()?;
        let window = window?;
        let app_id = window.app_id.as_deref().unwrap_or_default();
        (app_id != APP_ID).then(|| Self {
            peer,
            id: window.id,
            terminal: is_terminal(app_id),
            dev,
        })
    }

    pub fn confirm(self, copy_id: u64) -> Option<Attempt> {
        let (_, manager) = focused_window(
            Some(self.peer),
            self.dev.niri_ipc_timeout(),
            self.dev.niri_reply_limit_bytes(),
        )
        .ok()?;
        let manager = manager.filter(|window| window.app_id.as_deref() == Some(APP_ID))?;
        Some(Attempt {
            target: self,
            manager_id: manager.id,
            copy_id,
            deadline: Instant::now() + self.dev.paste_focus_timeout(),
        })
    }
}

fn is_terminal(app_id: &str) -> bool {
    matches!(
        app_id.to_ascii_lowercase().as_str(),
        "alacritty"
            | "com.gexperts.tilix"
            | "com.mitchellh.ghostty"
            | "foot"
            | "footclient"
            | "kitty"
            | "org.gnome.console"
            | "org.gnome.ptyxis"
            | "org.gnome.terminal"
            | "org.gnome.terminal.desktop"
            | "org.kde.konsole"
            | "org.wezfurlong.wezterm"
            | "rio"
            | "st"
            | "terminator"
            | "urxvt"
            | "xfce4-terminal"
            | "xterm"
    )
}

pub struct Attempt {
    target: Target,
    manager_id: u64,
    pub(super) copy_id: u64,
    deadline: Instant,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Focus {
    Target,
    Restoring,
    Changed,
}

impl Attempt {
    pub(super) fn focus(&self, compositor: UCred) -> io::Result<Focus> {
        if self.target.peer != compositor {
            return Err(io::Error::other(
                "niri IPC and Wayland use different compositors",
            ));
        }
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Paste focus was not restored in time",
            ));
        }
        let dev = self.target.dev;
        let (_, window) = focused_window(
            Some(compositor),
            remaining.min(dev.niri_ipc_timeout()),
            dev.niri_reply_limit_bytes(),
        )?;
        Ok(self.classify_focus(window.map(|window| window.id), Instant::now()))
    }

    fn classify_focus(&self, focused_id: Option<u64>, now: Instant) -> Focus {
        if now >= self.deadline {
            return Focus::Changed;
        }
        match focused_id {
            Some(id) if id == self.target.id => Focus::Target,
            Some(id) if id == self.manager_id => Focus::Restoring,
            None => Focus::Restoring,
            Some(_) => Focus::Changed,
        }
    }
}

pub(super) struct Keyboard {
    connection: Connection,
    manager: ZwpVirtualKeyboardManagerV1,
    seat: WlSeat,
    compositor: UCred,
    keymap: File,
    keymap_len: u32,
    key_v: u32,
    ctrl: u32,
    shift: u32,
}

impl Keyboard {
    pub(super) fn new(
        manager: ZwpVirtualKeyboardManagerV1,
        seat: WlSeat,
        connection: &Connection,
    ) -> io::Result<Self> {
        let compositor = sockopt::socket_peercred(connection.backend().poll_fd())?;
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let map = xkb::Keymap::new_from_names(
            &context,
            "evdev",
            "pc105",
            "us",
            "",
            Some(String::new()),
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .ok_or_else(|| io::Error::other("Failed to load the paste keymap"))?;
        // XKB keycodes include an offset of 8. The virtual keyboard uses evdev codes.
        let key_v = map
            .key_by_name("AB04")
            .ok_or_else(|| io::Error::other("No V key in paste keymap"))?
            .raw()
            - 8;
        let modifier = |name| {
            1u32.checked_shl(map.mod_get_index(name))
                .ok_or_else(|| io::Error::other("Missing modifier in paste keymap"))
        };
        let ctrl = modifier(xkb::MOD_NAME_CTRL)?;
        let shift = modifier(xkb::MOD_NAME_SHIFT)?;
        let keymap_text = CString::new(map.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1))
            .map_err(io::Error::other)?;
        let bytes = keymap_text.as_bytes_with_nul();
        let keymap_len = u32::try_from(bytes.len()).map_err(io::Error::other)?;
        let mut keymap = File::from(memfd_create("clipboard-paste-keymap", MemfdFlags::CLOEXEC)?);
        keymap.write_all(bytes)?;
        Ok(Self {
            connection: connection.clone(),
            manager,
            seat,
            compositor,
            keymap,
            keymap_len,
            key_v,
            ctrl,
            shift,
        })
    }

    pub(super) fn paste(&self, attempt: &Attempt, queue: &QueueHandle<State>) -> io::Result<Focus> {
        let focus = attempt.focus(self.compositor)?;
        if focus != Focus::Target {
            return Ok(focus);
        }
        let keyboard = self.manager.create_virtual_keyboard(&self.seat, queue, ());
        keyboard.keymap(
            wl_keyboard::KeymapFormat::XkbV1 as u32,
            self.keymap.as_fd(),
            self.keymap_len,
        );
        let modifiers = self.ctrl
            | if attempt.target.terminal {
                self.shift
            } else {
                0
            };
        keyboard.modifiers(modifiers, 0, 0, 0);
        keyboard.key(0, self.key_v, wl_keyboard::KeyState::Pressed as u32);
        keyboard.key(0, self.key_v, wl_keyboard::KeyState::Released as u32);
        keyboard.modifiers(0, 0, 0, 0);
        keyboard.destroy();
        match self.connection.flush() {
            Ok(()) => {}
            Err(WaylandError::Io(error)) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(io::Error::other(error)),
        }
        Ok(focus)
    }
}

impl State {
    pub(super) fn schedule_paste(&self, attempt: Attempt) {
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
                        return TimeoutAction::ToDuration(state.dev.paste_retry_delay());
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_terminal_app_ids() {
        assert!(is_terminal("Alacritty"));
        assert!(is_terminal("kitty"));
        assert!(is_terminal("org.wezfurlong.wezterm"));
        assert!(!is_terminal("chromium"));
        assert!(!is_terminal("dev.zed.Zed"));
    }

    #[test]
    fn waits_for_only_the_saved_target_and_honors_the_deadline() {
        let now = Instant::now();
        let (peer, _) = UnixStream::pair().unwrap();
        let dev = Dev::default();
        let attempt = Attempt {
            target: Target {
                peer: sockopt::socket_peercred(&peer).unwrap(),
                id: 1,
                terminal: false,
                dev,
            },
            manager_id: 2,
            copy_id: 3,
            deadline: now + dev.paste_focus_timeout(),
        };
        assert_eq!(attempt.classify_focus(Some(1), now), Focus::Target);
        assert_eq!(attempt.classify_focus(Some(2), now), Focus::Restoring);
        assert_eq!(attempt.classify_focus(None, now), Focus::Restoring);
        assert_eq!(attempt.classify_focus(Some(4), now), Focus::Changed);
        assert_eq!(
            attempt.classify_focus(Some(1), attempt.deadline),
            Focus::Changed
        );
    }
}
