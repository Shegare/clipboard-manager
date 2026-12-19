use std::cell::Cell;
use std::rc::Rc;
use std::sync::mpsc::Sender;

use calloop::channel::Sender as CalloopSender;
use slint::{ComponentHandle, SharedString};

use crate::clipboard::{self, CopyRequest};
use crate::history::Content;

use super::history::show_selection;
use super::preview::Preview;
use super::window::{hide, show_window_error};
use super::{ClipboardWindow, PasteState, Ui, loc};

impl Ui {
    pub(super) fn connect_copy_actions(
        &self,
        clipboard: Option<CalloopSender<clipboard::Command>>,
        preview: &Rc<Preview>,
    ) {
        let window = &self.window;
        let query_clipboard = clipboard.clone();
        let query_window = window.as_weak();
        window.on_copy_query_selection(move |query, anchor, focus| {
            let start = anchor.min(focus) as usize;
            let end = anchor.max(focus) as usize;
            if start != end
                && let Some(text) = query.get(start..end)
                && let Some(window) = query_window.upgrade()
            {
                let request = CopyRequest {
                    entry_id: None,
                    content: Content::Text(text.into()),
                    hide_request: None,
                };
                if query_clipboard
                    .as_ref()
                    .is_some_and(|sender| sender.send(clipboard::Command::Copy(request)).is_ok())
                {
                    window.set_error_message(SharedString::default());
                } else {
                    show_copy_error(&window);
                }
            }
        });

        let copy_window = window.as_weak();
        let copy_history = self.history.clone();
        let copy_paste = self.paste_state.clone();
        let sequence = Cell::new(0);
        window.on_copy_selection(move |confirm| {
            if copy_paste.pending_hide.get().is_some() {
                return;
            }
            let history = copy_history.borrow();
            if let Some((_, entry)) = history.selection()
                && let Some(window) = copy_window.upgrade()
            {
                let hide_request = confirm.then(|| {
                    let id = sequence.get() + 1;
                    sequence.set(id);
                    id
                });
                let request = CopyRequest {
                    entry_id: Some(entry.id),
                    content: entry.content.clone(),
                    hide_request,
                };
                if clipboard
                    .as_ref()
                    .is_some_and(|sender| sender.send(clipboard::Command::Copy(request)).is_ok())
                {
                    copy_paste.pending_hide.set(hide_request);
                    window.set_error_message(SharedString::default());
                } else {
                    show_copy_error(&window);
                }
            }
        });

        let recent_window = window.as_weak();
        let recent_history = self.history.clone();
        let recent_preview = preview.clone();
        window.on_copy_recent(move || {
            if let Some(window) = recent_window.upgrade() {
                recent_history.borrow_mut().select_recent();
                show_selection(&window, &recent_history.borrow(), &recent_preview);
                window.invoke_copy_selection(true);
            }
        });
    }
}

fn show_copy_error(window: &ClipboardWindow) {
    eprintln!("clipboard-manager: Clipboard service is unavailable for copying.");
    window.set_error_message(
        window
            .global::<loc>()
            .invoke_get_string("clipboard-copy-failed".into()),
    );
}

pub(super) fn finish_copy(
    window: &ClipboardWindow,
    paste_state: &PasteState,
    tray_visibility: &Sender<bool>,
    preview: &Preview,
    clipboard: Option<&CalloopSender<clipboard::Command>>,
    id: u64,
) {
    let paste = paste_state
        .target
        .take()
        .and_then(|target| target.confirm(id));
    if let Err(error) = hide(window, paste_state, tray_visibility, preview) {
        show_window_error(window, &error);
    } else if let Some(paste) = paste
        && let Some(sender) = clipboard
        && sender.send(clipboard::Command::Paste(paste)).is_err()
    {
        eprintln!("clipboard-manager: Clipboard service stopped before automatic paste.");
    }
}
