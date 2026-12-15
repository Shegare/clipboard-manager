use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc;

use slint::{ComponentHandle, SharedString, VecModel};

use crate::clipboard::{self, Event};
use crate::history::History;

slint::include_modules!();

pub fn run() -> Result<(), slint::PlatformError> {
    let window = ClipboardWindow::new()?;
    let history = Rc::new(RefCell::new(History::default()));
    let rows = Rc::new(VecModel::default());
    window.set_entries(rows.clone().into());

    let weak_window = window.as_weak();
    let clipboard_history = history.clone();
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
                Event::Unavailable(error) => {
                    window.set_error_message(format!("Буфер обмена недоступен. {error}").into());
                }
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
        window.set_error_message(format!("Не удалось запустить наблюдение. {error}").into());
    }

    let copy_window = window.as_weak();
    let copy_history = history.clone();
    window.on_copy_selection(move || {
        let history = copy_history.borrow();
        if let Some((_, text)) = history.selection()
            && let Some(window) = copy_window.upgrade()
        {
            if clipboard
                .as_ref()
                .is_ok_and(|sender| sender.send(text.clone()).is_ok())
            {
                window.set_error_message(SharedString::default());
            } else {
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
            window.invoke_copy_selection();
        } else if let Ok(index) = usize::try_from(index) {
            let mut history = activate_history.borrow_mut();
            history.select(index);
            show_selection(&window, &history);
        }
    });

    let navigation_window = window.as_weak();
    window.on_navigate(move |direction| {
        if let Some(window) = navigation_window.upgrade() {
            let mut history = history.borrow_mut();
            history.move_selection(direction as isize);
            show_selection(&window, &history);
            if history.selection().is_some() {
                window.invoke_reveal_selection();
            }
        }
    });

    window.run()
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
