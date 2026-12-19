use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::mpsc::{self, Sender};

use slint::{CloseRequestResponse, ComponentHandle, PlatformError, VecModel};

use crate::clipboard::paste::{self, Target};
use crate::config::{Config, Dev, ui::apply_config};
use crate::history::History;
use crate::ipc::{Command, Reply};

use super::preview::Preview;
use super::{ClipboardWindow, PasteState, Ui, geometry, loc};

impl Ui {
    pub(super) fn new(
        config: &Config,
        tray_visibility: Sender<bool>,
    ) -> Result<Self, PlatformError> {
        let window = ClipboardWindow::new()?;
        apply_config(&window, config);
        super::interaction::connect(&window);
        slint::set_xdg_app_id(paste::APP_ID)?;
        let resize_window = window.as_weak();
        window.on_resize_window(move |width, height| {
            if let Some(window) = resize_window.upgrade() {
                geometry::resize(&window, width, height);
            }
        });
        let history = Rc::new(RefCell::new(History::default()));
        let paste_state = Rc::new(PasteState::default());
        let rows = Rc::new(VecModel::default());
        window.set_entries(rows.clone().into());
        Ok(Self {
            window,
            history,
            rows,
            paste_state,
            tray_visibility,
            locale: config.general.language,
            dev: config.dev,
        })
    }

    pub(super) fn connect_window_close(&self, preview: &Rc<Preview>) {
        let window = &self.window;
        let dismiss_window = window.as_weak();
        let dismiss_paste = self.paste_state.clone();
        let dismiss_visibility = self.tray_visibility.clone();
        let dismiss_preview = preview.clone();
        window.on_dismiss(move || {
            if let Some(window) = dismiss_window.upgrade()
                && let Err(error) = hide(
                    &window,
                    &dismiss_paste,
                    &dismiss_visibility,
                    &dismiss_preview,
                )
            {
                show_window_error(&window, &error);
            }
        });

        let close_window = window.as_weak();
        window.window().on_close_requested(move || {
            if let Some(window) = close_window.upgrade() {
                window.invoke_dismiss();
            }
            CloseRequestResponse::KeepWindowShown
        });
    }

    pub(super) fn connect_commands(
        &self,
        preview: Rc<Preview>,
        quit_reply: Rc<Cell<Option<Reply>>>,
    ) -> impl Fn(Command, Option<Reply>) + Clone + Send + 'static {
        let window = &self.window;
        let history = self.history.clone();
        let paste_state = self.paste_state.clone();
        let tray_visibility = self.tray_visibility.clone();
        let dev = self.dev;
        let window_weak = window.as_weak();
        let (commands, receiver) = mpsc::channel::<(Command, Option<Reply>)>();
        window.on_receive_commands(move || {
            let Some(window) = window_weak.upgrade() else {
                return;
            };
            for (command, reply) in receiver.try_iter() {
                let result = match command {
                    Command::Toggle if window.window().is_visible() => {
                        hide(&window, &paste_state, &tray_visibility, &preview)
                    }
                    Command::Show | Command::Toggle => show(
                        &window,
                        &history,
                        &tray_visibility,
                        &preview,
                        &paste_state,
                        dev,
                    ),
                    Command::Hide => hide(&window, &paste_state, &tray_visibility, &preview),
                    Command::Daemon => Ok(()),
                    Command::Quit => {
                        if slint::quit_event_loop().is_ok() {
                            quit_reply.set(reply);
                            break;
                        }
                        if let Some(reply) = reply {
                            reply.send(false);
                        }
                        continue;
                    }
                };
                if let Err(error) = &result {
                    show_window_error(&window, error);
                }
                if let Some(reply) = reply {
                    reply.send(result.is_ok());
                }
            }
        });
        let window_weak = window.as_weak();
        move |command, reply| {
            if commands.send((command, reply)).is_ok() {
                let _ =
                    window_weak.upgrade_in_event_loop(|window| window.invoke_receive_commands());
            }
        }
    }
}

pub(super) fn show(
    window: &ClipboardWindow,
    history: &RefCell<History>,
    tray_visibility: &Sender<bool>,
    preview: &Preview,
    paste_state: &PasteState,
    dev: Dev,
) -> Result<(), PlatformError> {
    if !window.window().is_visible() {
        history.borrow_mut().clear_selection();
        window.invoke_clear_filter();
        window.set_selected_index(-1);
        window.set_recent_selected(false);
        geometry::reset(window);
        window.invoke_refresh_dates();
        window.invoke_reset_view();
        paste_state.target.set(Target::capture(dev));
        window.show()?;
        preview.select(window, history.borrow().recent());
        window.invoke_refresh_thumbnails();
        let _ = tray_visibility.send(true);
    }
    Ok(())
}

pub(super) fn hide(
    window: &ClipboardWindow,
    paste_state: &PasteState,
    tray_visibility: &Sender<bool>,
    preview: &Preview,
) -> Result<(), PlatformError> {
    paste_state.pending_hide.set(None);
    window.hide()?;
    window.invoke_cancel_reorder();
    window.invoke_finish_deletion(false);
    preview.select(window, None);
    let _ = tray_visibility.send(false);
    Ok(())
}

pub(super) fn show_window_error(window: &ClipboardWindow, error: &PlatformError) {
    eprintln!("clipboard-manager: Window operation failed: {error}");
    window.set_error_message(
        window
            .global::<loc>()
            .invoke_get_string("window-operation-failed".into()),
    );
}
