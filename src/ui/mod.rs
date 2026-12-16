use std::cell::{Cell, RefCell};
use std::error::Error;
use std::rc::Rc;
use std::sync::mpsc::{self, Sender};

use slint::{
    CloseRequestResponse, ComponentHandle, LogicalSize, PlatformError, SharedString, VecModel,
};

use crate::clipboard::{self, CopyRequest, Event, Failure};
use crate::history::History;
use crate::ipc::{Command, Reply, Server};
use crate::tray;

slint::include_modules!();

pub fn run(server: Server, initial_show: bool) -> Result<(), Box<dyn Error>> {
    let window = ClipboardWindow::new()?;
    slint::set_xdg_app_id("clipboard-manager")?;
    let history = Rc::new(RefCell::new(History::default()));
    let pending = Rc::new(Cell::new(None));
    let rows = Rc::new(VecModel::default());
    window.set_entries(rows.clone().into());
    let (tray_visibility, visibility_changes) = mpsc::channel();

    let weak_window = window.as_weak();
    let clipboard_history = history.clone();
    let clipboard_pending = pending.clone();
    let clipboard_visibility = tray_visibility.clone();
    let (events, receiver) = mpsc::channel();
    window.on_receive_events(move || {
        let Some(window) = weak_window.upgrade() else {
            return;
        };
        for event in receiver.try_iter() {
            match event {
                Event::Captured(text) => {
                    let mut history = clipboard_history.borrow_mut();
                    if history.record(text.clone()) {
                        rows.insert(0, summarize(&text));
                        window.invoke_on_prepend();
                        if let Some((index, _)) = history.selection() {
                            window.set_selected_index(index as i32);
                        }
                    }
                }
                Event::Unavailable(failure) => {
                    clipboard_pending.set(None);
                    let message = match failure {
                        Failure::Connection => "Нет подключения к Wayland",
                        Failure::MissingProtocol => {
                            "Композитор не предоставляет ext-data-control-v1"
                        }
                        Failure::Monitoring => "Наблюдение за буфером обмена недоступно",
                        Failure::MonitoringStopped => "Наблюдение за буфером обмена завершено",
                        Failure::Transfer => "Не удалось передать текст из буфера обмена",
                    };
                    window.set_error_message(message.into());
                }
                Event::Confirmed(id) if clipboard_pending.get() == Some(id) => {
                    if let Err(error) = hide(&window, &clipboard_pending, &clipboard_visibility) {
                        show_window_error(&window, &error);
                    }
                }
                Event::Confirmed(_) => {}
            }
        }
    });

    let clipboard_window = window.as_weak();
    let clipboard = clipboard::start(move |event| {
        if events.send(event).is_ok() {
            let _ = clipboard_window.upgrade_in_event_loop(|window| window.invoke_receive_events());
        }
    });
    if let Err(error) = &clipboard {
        eprintln!("clipboard-manager: Failed to start clipboard monitoring: {error}");
        window.set_error_message("Не удалось запустить наблюдение за буфером обмена".into());
    }

    let copy_window = window.as_weak();
    let copy_history = history.clone();
    let copy_pending = pending.clone();
    let sequence = Cell::new(0);
    window.on_copy_selection(move |confirm| {
        if copy_pending.get().is_some() {
            return;
        }
        let history = copy_history.borrow();
        if let Some((_, text)) = history.selection()
            && let Some(window) = copy_window.upgrade()
        {
            let confirmation = confirm.then(|| {
                let id = sequence.get() + 1;
                sequence.set(id);
                id
            });
            let request = CopyRequest {
                text: text.clone(),
                confirmation,
            };
            if clipboard
                .as_ref()
                .is_ok_and(|sender| sender.send(request).is_ok())
            {
                copy_pending.set(confirmation);
                window.set_error_message(SharedString::default());
            } else {
                eprintln!("clipboard-manager: Clipboard service is unavailable for copying.");
                window.set_error_message("Не удалось скопировать текст в буфер обмена".into());
            }
        }
    });

    let activate_window = window.as_weak();
    let activate_history = history.clone();
    window.on_activate(move |index| {
        let Some(window) = activate_window.upgrade() else {
            return;
        };
        if index == window.get_selected_index() {
            window.invoke_copy_selection(true);
        } else if let Ok(index) = usize::try_from(index) {
            let mut history = activate_history.borrow_mut();
            history.select(index);
            show_selection(&window, &history);
        }
    });

    let navigation_window = window.as_weak();
    let navigation_history = history.clone();
    window.on_navigate(move |direction| {
        if let Some(window) = navigation_window.upgrade() {
            let mut history = navigation_history.borrow_mut();
            history.move_selection(direction as isize);
            show_selection(&window, &history);
            if history.selection().is_some() {
                window.invoke_reveal_selection();
            }
        }
    });

    let dismiss_window = window.as_weak();
    let dismiss_pending = pending.clone();
    let dismiss_visibility = tray_visibility.clone();
    window.on_dismiss(move || {
        if let Some(window) = dismiss_window.upgrade()
            && let Err(error) = hide(&window, &dismiss_pending, &dismiss_visibility)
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

    if initial_show {
        show(&window, &history, &tray_visibility)?;
    }
    let dispatch = connect_commands(&window, history, pending, tray_visibility);
    let ipc_dispatch = dispatch.clone();
    server.start(move |command, reply| ipc_dispatch(command, Some(reply)))?;
    tray::start(
        window.window().is_visible(),
        visibility_changes,
        move |command| {
            dispatch(command, None);
        },
    );
    slint::run_event_loop_until_quit()?;
    Ok(())
}

fn connect_commands(
    window: &ClipboardWindow,
    history: Rc<RefCell<History>>,
    pending: Rc<Cell<Option<u64>>>,
    tray_visibility: Sender<bool>,
) -> impl Fn(Command, Option<Reply>) + Clone + Send + 'static {
    let window_weak = window.as_weak();
    let (commands, receiver) = mpsc::channel::<(Command, Option<Reply>)>();
    window.on_receive_commands(move || {
        let Some(window) = window_weak.upgrade() else {
            return;
        };
        for (command, reply) in receiver.try_iter() {
            let result = match command {
                Command::Toggle if window.window().is_visible() => {
                    hide(&window, &pending, &tray_visibility)
                }
                Command::Show | Command::Toggle => show(&window, &history, &tray_visibility),
                Command::Hide => hide(&window, &pending, &tray_visibility),
                Command::Daemon => Ok(()),
                Command::Quit => {
                    let success = slint::quit_event_loop().is_ok();
                    if let Some(reply) = reply {
                        reply.send(success);
                    }
                    break;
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
            let _ = window_weak.upgrade_in_event_loop(|window| window.invoke_receive_commands());
        }
    }
}

fn show(
    window: &ClipboardWindow,
    history: &RefCell<History>,
    tray_visibility: &Sender<bool>,
) -> Result<(), PlatformError> {
    if !window.window().is_visible() {
        history.borrow_mut().clear_selection();
        window.set_selected_index(-1);
        window.set_preview_text(SharedString::default());
        window.window().set_size(LogicalSize::new(
            window.get_initial_width() as f32,
            window.get_initial_height() as f32,
        ));
        window.invoke_reset_view();
        window.show()?;
        let _ = tray_visibility.send(true);
    }
    Ok(())
}

fn hide(
    window: &ClipboardWindow,
    pending: &Cell<Option<u64>>,
    tray_visibility: &Sender<bool>,
) -> Result<(), PlatformError> {
    pending.set(None);
    window.hide()?;
    let _ = tray_visibility.send(false);
    Ok(())
}

fn show_window_error(window: &ClipboardWindow, error: &PlatformError) {
    eprintln!("clipboard-manager: Window operation failed: {error}");
    window.set_error_message("Не удалось изменить состояние окна".into());
}

fn show_selection(window: &ClipboardWindow, history: &History) {
    if let Some((index, text)) = history.selection() {
        window.set_selected_index(index as i32);
        window.set_preview_text(text.as_ref().into());
    }
}

fn summarize(text: &str) -> SharedString {
    text.chars()
        .take(240)
        .map(|character| {
            if character.is_whitespace() {
                ' '
            } else {
                character
            }
        })
        .collect::<String>()
        .into()
}
