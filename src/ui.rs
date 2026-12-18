mod files;
mod geometry;
mod pictures;
mod preview;

use std::cell::{Cell, RefCell};
use std::error::Error;
use std::rc::Rc;
use std::sync::mpsc::{self, Sender};

use chrono::{DateTime, Datelike, Local, NaiveDate, NaiveDateTime};
use slint::{CloseRequestResponse, ComponentHandle, Model, PlatformError, SharedString, VecModel};

use crate::clipboard::paste::{self, Target};
use crate::clipboard::{self, CopyRequest, Failure};
use crate::config::{Config, Dev};
use crate::history::{Content, Entry, History, Selection};
use crate::ipc::{Command, Reply, Server};
use crate::locale::Locale;
use crate::{storage, tray};

use self::{pictures::Thumbnails, preview::Preview};

slint::include_modules!();

enum Event {
    History(storage::Event),
    ClipboardUnavailable(Failure),
    Copied(u64),
    PreviewReady(preview::Ready),
    ThumbnailReady(pictures::ThumbnailReady),
}

#[derive(Default)]
struct PasteState {
    pending_hide: Cell<Option<u64>>,
    target: Cell<Option<Target>>,
}

pub fn run(server: Server, initial_show: bool, config: Config) -> Result<(), Box<dyn Error>> {
    let locale = config.general.language;
    let window = ClipboardWindow::new()?;
    apply_locale(&window, locale);
    apply_config(&window, &config);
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
    let (tray_visibility, visibility_changes) = mpsc::channel();
    let date_window = window.as_weak();
    let date_history = history.clone();
    let date_rows = rows.clone();
    window.on_refresh_dates(move || {
        if let Some(window) = date_window.upgrade() {
            let history = date_history.borrow();
            let today = Local::now().date_naive();
            refresh_rows(&window, &date_rows, &history, today, locale);
            show_recent(&window, &history, today, locale);
        }
    });

    let weak_window = window.as_weak();
    let event_history = history.clone();
    let event_paste = paste_state.clone();
    let event_visibility = tray_visibility.clone();
    let (events, receiver) = mpsc::channel();
    let event_window = window.as_weak();
    let notify = move |event| {
        if events.send(event).is_ok() {
            let _ = event_window.upgrade_in_event_loop(|window| window.invoke_receive_events());
        }
    };
    let notify_history = notify.clone();
    let storage = storage::Worker::start(config.history, config.dev, move |event| {
        notify_history(Event::History(event))
    });
    if let Err(error) = &storage {
        eprintln!("clipboard-manager: Failed to start history storage: {error}");
        notify(Event::History(storage::Event::Unavailable));
    }
    let recorder = storage.as_ref().ok().map(storage::Worker::recorder);
    let preview_visibility_initialized = Rc::new(Cell::new(false));
    let toggle_preview_window = window.as_weak();
    let toggle_preview_recorder = recorder.clone();
    let toggle_preview_initialized = preview_visibility_initialized.clone();
    window.on_toggle_preview(move || {
        if let Some(window) = toggle_preview_window.upgrade() {
            toggle_preview_initialized.set(true);
            let visible = !window.get_preview_visible();
            window.set_preview_visible(visible);
            if let Some(recorder) = &toggle_preview_recorder {
                recorder.set_preview_visible(visible);
            }
        }
    });
    let clipboard_recorder = recorder.clone();
    let notify_preview = notify.clone();
    let notify_thumbnail = notify.clone();
    let clipboard = clipboard::start(config.dev, move |event| match event {
        clipboard::Event::Captured { payload, initial } => {
            if let Some(recorder) = &clipboard_recorder {
                recorder.capture(payload, initial);
            }
        }
        clipboard::Event::Confirmed {
            entry_id,
            hide_request,
        } => {
            if let Some(recorder) = &clipboard_recorder {
                recorder.copied(entry_id);
            }
            if let Some(id) = hide_request {
                notify(Event::Copied(id));
            }
        }
        clipboard::Event::Unavailable(failure) => notify(Event::ClipboardUnavailable(failure)),
    });
    if let Err(error) = &clipboard {
        eprintln!("clipboard-manager: Failed to start clipboard monitoring: {error}");
        window.set_error_message(locale.get_string("clipboard-start-failed").into());
    }

    let preview = Rc::new(
        Preview::start(config.dev, locale, move |ready| {
            notify_preview(Event::PreviewReady(ready));
        })
        .map_err(|error| {
            std::io::Error::other(format!("Failed to start preview worker: {error}"))
        })?,
    );
    let thumbnails = Rc::new(
        Thumbnails::start(config.dev, move |ready| {
            notify_thumbnail(Event::ThumbnailReady(ready))
        })
        .map_err(|error| {
            std::io::Error::other(format!("Failed to start thumbnail worker: {error}"))
        })?,
    );
    let thumbnail_window = window.as_weak();
    let thumbnail_history = history.clone();
    let visible_thumbnails = thumbnails.clone();
    window.on_refresh_thumbnails(move || {
        if let Some(window) = thumbnail_window.upgrade()
            && let Ok(history) = thumbnail_history.try_borrow()
        {
            visible_thumbnails.refresh(&window, &history);
        }
    });
    let event_preview = preview.clone();
    let event_clipboard = clipboard.as_ref().ok().cloned();
    window.on_receive_events(move || {
        let Some(window) = weak_window.upgrade() else {
            return;
        };
        for event in receiver.try_iter() {
            match event {
                Event::History(storage::Event::PreviewVisibilityLoaded(visible)) => {
                    // A click can arrive before the asynchronous database load completes.
                    if !preview_visibility_initialized.replace(true) {
                        window.set_preview_visible(visible);
                    }
                }
                Event::History(storage::Event::PreviewVisibilitySaveFailed) => {
                    window.set_error_message(
                        locale.get_string("preview-visibility-save-failed").into(),
                    );
                }
                Event::History(storage::Event::Loaded(snapshot)) => {
                    window.invoke_cancel_reorder();
                    event_history
                        .borrow_mut()
                        .replace(snapshot.entries, snapshot.recent_id);
                    window.invoke_refresh_dates();
                    show_selection(&window, &event_history.borrow(), &event_preview);
                    window.invoke_refresh_thumbnails();
                }
                Event::History(storage::Event::Changed(change)) => {
                    if change.added.is_some()
                        || change.deleted.is_some()
                        || change.pinned.is_some()
                        || change.reordered.is_some()
                        || !change.pruned.is_empty()
                    {
                        window.invoke_cancel_reorder();
                    }
                    apply_history_change(
                        &window,
                        &mut event_history.borrow_mut(),
                        &rows,
                        &event_preview,
                        &thumbnails,
                        change,
                        locale,
                    );
                }
                Event::History(storage::Event::Unavailable) => {
                    window.set_error_message(locale.get_string("history-unavailable").into());
                }
                Event::ClipboardUnavailable(failure) => {
                    event_paste.pending_hide.set(None);
                    let key = match failure {
                        Failure::Connection => "clipboard-no-connection",
                        Failure::MissingProtocol => "clipboard-missing-protocol",
                        Failure::Monitoring => "clipboard-monitoring-unavailable",
                        Failure::MonitoringStopped => "clipboard-monitoring-stopped",
                        Failure::Transfer => "clipboard-transfer-failed",
                        Failure::ImageUnavailable => "clipboard-image-unavailable",
                        Failure::FileUnavailable => "preview-file-unavailable",
                    };
                    window.set_error_message(locale.get_string(key).into());
                }
                Event::Copied(id) if event_paste.pending_hide.get() == Some(id) => {
                    let paste = event_paste
                        .target
                        .take()
                        .and_then(|target| target.confirm(id));
                    if let Err(error) =
                        hide(&window, &event_paste, &event_visibility, &event_preview)
                    {
                        show_window_error(&window, &error);
                    } else if let Some(paste) = paste
                        && let Some(sender) = &event_clipboard
                        && sender.send(clipboard::Command::Paste(paste)).is_err()
                    {
                        eprintln!(
                            "clipboard-manager: Clipboard service stopped before automatic paste."
                        );
                    }
                }
                Event::Copied(_) => {}
                Event::PreviewReady(ready) => event_preview.show(&window, ready),
                Event::ThumbnailReady(ready) => {
                    thumbnails.finish(ready);
                    window.invoke_refresh_thumbnails();
                }
            }
        }
    });

    let search_window = window.as_weak();
    let search_history = history.clone();
    let search_preview = preview.clone();
    window.on_filter_changed(move |query, pinned_only| {
        let Some(window) = search_window.upgrade() else {
            return;
        };
        let changed = search_history
            .borrow_mut()
            .filter(query.as_str(), pinned_only);
        if changed {
            window.invoke_cancel_reorder();
            let history = search_history.borrow();
            window.set_has_query(history.has_query());
            window.invoke_refresh_dates();
            show_selection(&window, &history, &search_preview);
            if matches!(history.selection(), Some((Selection::Row(_), _))) {
                window.invoke_reveal_selection();
            } else {
                window.invoke_reset_history_scroll();
            }
            window.invoke_refresh_thumbnails();
        }
    });

    let type_window = window.as_weak();
    window.on_type_into_search(move |text| {
        if text.is_empty()
            || text.chars().any(|character| {
                character.is_control() || ('\u{f700}'..='\u{f7ff}').contains(&character)
            })
        {
            return false;
        }
        if let Some(window) = type_window.upgrade() {
            window.invoke_append_to_search(text);
            return true;
        }
        false
    });

    let reorder_history = history.clone();
    let reorder_recorder = recorder.clone();
    window.on_reorder_rows(move |source, gap| {
        if let Some(recorder) = &reorder_recorder
            && let (Ok(source), Ok(gap)) = (usize::try_from(source), usize::try_from(gap))
            && let Some(reorder) = reorder_history.borrow().plan_reorder(source, gap)
        {
            recorder.reorder(reorder);
        }
    });

    let pin_history = history.clone();
    let pin_recorder = recorder.clone();
    window.on_toggle_pin(move |index| {
        if let Some(recorder) = &pin_recorder
            && let Ok(index) = usize::try_from(index)
            && let Some(entry) = pin_history.borrow().visible_entry(index)
        {
            recorder.toggle_pin(entry.id);
        }
    });

    let pending_deletion = Rc::new(Cell::new(None));
    let delete_history = history.clone();
    let delete_recorder = recorder.clone();
    let delete_window = window.as_weak();
    let delete_target = pending_deletion.clone();
    window.on_delete_selection(move || {
        if let Some(recorder) = &delete_recorder
            && let Some((_, entry)) = delete_history.borrow().selection()
            && let Some(window) = delete_window.upgrade()
        {
            if entry.pinned {
                delete_target.set(Some(entry.id));
                window.invoke_open_delete_prompt(entry_summary(
                    entry,
                    window.get_summary_chars() as usize,
                    locale,
                ));
            } else {
                recorder.delete(entry.id, false);
            }
        }
    });
    let confirm_window = window.as_weak();
    let confirm_recorder = recorder.clone();
    window.on_finish_deletion(move |confirmed| {
        if let Some(id) = pending_deletion.take()
            && let Some(window) = confirm_window.upgrade()
        {
            window.invoke_close_delete_prompt();
            if confirmed && let Some(recorder) = &confirm_recorder {
                recorder.delete(id, true);
            }
        }
    });

    let query_clipboard = clipboard.as_ref().ok().cloned();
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
    let copy_history = history.clone();
    let copy_paste = paste_state.clone();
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
                .is_ok_and(|sender| sender.send(clipboard::Command::Copy(request)).is_ok())
            {
                copy_paste.pending_hide.set(hide_request);
                window.set_error_message(SharedString::default());
            } else {
                show_copy_error(&window);
            }
        }
    });

    let recent_window = window.as_weak();
    let recent_history = history.clone();
    let recent_preview = preview.clone();
    window.on_copy_recent(move || {
        if let Some(window) = recent_window.upgrade() {
            recent_history.borrow_mut().select_recent();
            show_selection(&window, &recent_history.borrow(), &recent_preview);
            window.invoke_copy_selection(true);
        }
    });

    let activate_window = window.as_weak();
    let activate_history = history.clone();
    let activate_preview = preview.clone();
    window.on_activate(move |index| {
        let Some(window) = activate_window.upgrade() else {
            return;
        };
        if index == window.get_selected_index() {
            window.invoke_copy_selection(true);
        } else if let Ok(index) = usize::try_from(index) {
            activate_history.borrow_mut().select(index);
            show_selection(&window, &activate_history.borrow(), &activate_preview);
        }
    });

    let navigation_window = window.as_weak();
    let navigation_history = history.clone();
    let navigation_preview = preview.clone();
    window.on_navigate(move |direction| {
        if let Some(window) = navigation_window.upgrade() {
            navigation_history
                .borrow_mut()
                .move_selection(direction as isize);
            let history = navigation_history.borrow();
            show_selection(&window, &history, &navigation_preview);
            if matches!(history.selection(), Some((Selection::Row(_), _))) {
                window.invoke_reveal_selection();
            }
        }
    });

    let dismiss_window = window.as_weak();
    let dismiss_paste = paste_state.clone();
    let dismiss_visibility = tray_visibility.clone();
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

    if initial_show {
        show(
            &window,
            &history,
            &tray_visibility,
            &preview,
            &paste_state,
            config.dev,
        )?;
    }
    let quit_reply = Rc::new(Cell::new(None));
    let dispatch = connect_commands(
        &window,
        history,
        paste_state,
        tray_visibility,
        preview,
        quit_reply.clone(),
        config.dev,
    );
    let ipc_dispatch = dispatch.clone();
    server.start(move |command, reply| ipc_dispatch(command, Some(reply)))?;
    tray::start(
        window.window().is_visible(),
        visibility_changes,
        locale,
        move |command| {
            dispatch(command, None);
        },
    );
    let result = slint::run_event_loop_until_quit();
    drop(storage);
    drop(server);
    if let Some(reply) = quit_reply.take() {
        reply.send(result.is_ok());
    }
    result.map_err(Into::into)
}

fn apply_locale(window: &ClipboardWindow, locale: Locale) {
    let loc = window.global::<loc>();
    loc.on_get_string(move |key| locale.get_string(key.as_str()).into());
    loc.on_get_string_with_args(move |key, args| {
        let values = args
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string().into()));
        locale.get_string_with_args(key.as_str(), values).into()
    });
}

fn apply_config(window: &ClipboardWindow, config: &Config) {
    let theme = window.global::<Theme>();
    let palette = &config.palette;
    theme.set_background(palette.background.0.into());
    theme.set_surface(palette.surface.0.into());
    theme.set_text(palette.text.0.into());
    theme.set_muted(palette.muted.0.into());
    theme.set_border(palette.border.0.into());
    theme.set_selected(palette.selected.0.into());
    theme.set_accent(palette.accent.0.into());
    theme.set_icon(palette.icon.0.into());
    theme.set_pin_active(palette.pin_active.0.into());
    theme.set_pin_needle(palette.pin_needle.0.into());
    theme.set_image_background(palette.image_background.0.into());
    theme.set_overlay(palette.overlay.0.into());

    let fonts = &config.fonts;
    theme.set_mono(fonts.mono.as_str().into());
    theme.set_label_size(fonts.label_size.into());
    theme.set_caption_size(fonts.caption_size.into());
    theme.set_preview_size(fonts.preview_size.into());
    theme.set_preview_line_height(fonts.preview_line_height);

    let layout = &config.layout;
    theme.set_panel_padding(layout.panel_padding.into());
    theme.set_panel_padding_right(layout.panel_padding_right.into());
    theme.set_panel_padding_bottom(layout.panel_padding_bottom.into());
    theme.set_panel_gap(layout.panel_gap.into());
    theme.set_toolbar_height(layout.toolbar_height.into());
    theme.set_toolbar_gap(layout.toolbar_gap.into());
    theme.set_content_gap(layout.content_gap.into());
    theme.set_search_padding(layout.search_padding.into());
    theme.set_search_icon_size(layout.search_icon_size.into());
    theme.set_search_icon_gap(layout.search_icon_gap.into());
    theme.set_recent_padding(layout.recent_padding.into());
    theme.set_pin_size(layout.pin_size.into());
    theme.set_item_height(layout.item_height.into());
    theme.set_row_gap(layout.row_gap.into());
    theme.set_grip_width(layout.grip_width.into());
    theme.set_scrollbar_gutter(layout.scrollbar_gutter.into());
    theme.set_scrollbar_vertical_padding(layout.scrollbar_vertical_padding.into());
    theme.set_scrollbar_thumb_vertical_padding(layout.scrollbar_thumb_vertical_padding.into());
    theme.set_drag_threshold(layout.drag_threshold.into());
    theme.set_drag_edge(layout.drag_edge.into());
    theme.set_drag_scroll_step(layout.drag_scroll_step.into());
    theme.set_corner(layout.corner.into());
    theme.set_row_corner(layout.row_corner.into());
    theme.set_icon_corner(layout.icon_corner.into());
    theme.set_recent_height(layout.recent_height.into());
    theme.set_resize_border_width(layout.resize_border_width.into());
    theme.set_stacked_gap(layout.stacked_gap.into());
    theme.set_preview_padding(layout.preview_padding.into());
    theme.set_preview_compact_at_width(layout.preview_compact_at_width.into());
    theme.set_confirmation_width(layout.confirmation_width.into());
    theme.set_resize_handle_length(layout.resize_handle_length.into());
    theme.set_drag_interval(config.dev.drag_interval_ms.into());

    window.set_initial_width(config.window.width);
    window.set_initial_height(config.window.height);
    window.set_initial_history_share(f32::from(config.window.history_share) / 100.0);
    window.set_configured_min_width(config.window.min_width);
    window.set_configured_max_width(config.window.max_width);
    window.set_configured_min_height(config.window.min_height);
    window.set_configured_max_height(config.window.max_height);
    window.set_stacked_at_width(config.window.stacked_at_width.into());
    window.set_hide_time_at_width(config.window.hide_time_at_width.into());
    window.set_stacked_history_share(f32::from(config.window.stacked_history_share) / 100.0);
    window.set_min_history_share(f32::from(config.window.min_history_share) / 100.0);
    window.set_max_history_share(f32::from(config.window.max_history_share) / 100.0);
    window.set_panel_resize_step(f32::from(config.window.panel_resize_step) / 100.0);
    window.set_window_resize_step(config.window.window_resize_step.into());
    window.set_zoom_wheel_step(config.window.zoom_wheel_step.into());
    window.set_zoom_step_factor(config.window.zoom_step_factor);
    window.set_zoom_max_steps(config.window.zoom_max_steps.into());
    window.set_zoom_out_limit(config.window.zoom_out_limit);
    window.set_zoom_in_limit(config.window.zoom_in_limit);
    window.set_summary_chars(config.dev.summary_chars.into());
}

fn connect_commands(
    window: &ClipboardWindow,
    history: Rc<RefCell<History>>,
    paste_state: Rc<PasteState>,
    tray_visibility: Sender<bool>,
    preview: Rc<Preview>,
    quit_reply: Rc<Cell<Option<Reply>>>,
    dev: Dev,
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
            let _ = window_weak.upgrade_in_event_loop(|window| window.invoke_receive_commands());
        }
    }
}

fn show(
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
        preview.select(window, None);
        geometry::reset(window);
        window.invoke_refresh_dates();
        window.invoke_reset_view();
        paste_state.target.set(Target::capture(dev));
        window.show()?;
        window.invoke_refresh_thumbnails();
        let _ = tray_visibility.send(true);
    }
    Ok(())
}

fn hide(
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

fn show_window_error(window: &ClipboardWindow, error: &PlatformError) {
    eprintln!("clipboard-manager: Window operation failed: {error}");
    window.set_error_message(
        window
            .global::<loc>()
            .invoke_get_string("window-operation-failed".into()),
    );
}

fn show_copy_error(window: &ClipboardWindow) {
    eprintln!("clipboard-manager: Clipboard service is unavailable for copying.");
    window.set_error_message(
        window
            .global::<loc>()
            .invoke_get_string("clipboard-copy-failed".into()),
    );
}

fn apply_history_change(
    window: &ClipboardWindow,
    history: &mut History,
    rows: &VecModel<HistoryItem>,
    preview: &Preview,
    thumbnails: &Thumbnails,
    change: storage::Change,
    locale: Locale,
) {
    let today = Local::now().date_naive();
    for id in change.pruned {
        if let Some(index) = history.remove(id) {
            rows.remove(index);
        }
    }
    let selected_deleted = match change.deleted {
        Some(id) => {
            let was_selected = history.selection().is_some_and(|(_, entry)| entry.id == id);
            if let Some(index) = history.delete(id) {
                rows.remove(index);
            }
            was_selected
        }
        None => false,
    };
    if let Some(entry) = change.added
        && let Some(entry) = history.prepend(entry)
    {
        rows.insert(
            0,
            row_item(entry, today, window.get_summary_chars() as usize, locale),
        );
        window.invoke_on_prepend();
    }
    if let Some((id, time)) = change.copied
        && let Some((index, entry)) = history.update_copy_time(id, time)
    {
        rows.set_row_data(
            index,
            row_item(entry, today, window.get_summary_chars() as usize, locale),
        );
    }
    if let Some((id, _)) = change.copied
        && history
            .selection()
            .is_some_and(|(_, entry)| entry.id == id && matches!(entry.content, Content::Files(_)))
    {
        preview.refresh_selection();
    }
    if let Some((id, pinned)) = change.pinned {
        history.set_pinned(id, pinned);
        refresh_rows(window, rows, history, today, locale);
    }
    if let Some(reorder) = change.reordered
        && history.apply_reorder(&reorder)
    {
        refresh_rows(window, rows, history, today, locale);
    }
    history.set_recent(change.recent_id);
    show_recent(window, history, today, locale);
    show_selection(window, history, preview);
    if selected_deleted && history.selection().is_some() {
        window.invoke_reveal_selection();
    }
    thumbnails.refresh(window, history);
}

fn show_selection(window: &ClipboardWindow, history: &History, preview: &Preview) {
    let selected = history.selection();
    let selection = selected.map(|(selection, _)| selection);
    let index = match selection {
        Some(Selection::Row(index)) => index as i32,
        _ => -1,
    };
    window.set_selected_index(index);
    window.set_recent_selected(selection == Some(Selection::Recent));
    if window.window().is_visible() {
        preview.select(window, selected.map(|(_, entry)| entry));
    }
}

fn show_recent(window: &ClipboardWindow, history: &History, today: NaiveDate, locale: Locale) {
    let recent = history.recent();
    window.set_has_recent(recent.is_some());
    window.set_recent_entry(
        recent
            .map(|entry| row_item(entry, today, window.get_summary_chars() as usize, locale))
            .unwrap_or_default(),
    );
}

fn refresh_rows(
    window: &ClipboardWindow,
    rows: &VecModel<HistoryItem>,
    history: &History,
    today: NaiveDate,
    locale: Locale,
) {
    rows.set_vec(
        history
            .visible_entries()
            .map(|entry| row_item(entry, today, window.get_summary_chars() as usize, locale))
            .collect::<Vec<_>>(),
    );
}

fn row_item(entry: &Entry, today: NaiveDate, summary_chars: usize, locale: Locale) -> HistoryItem {
    let copied_time = DateTime::from_timestamp_millis(entry.copied_at)
        .map(|date| format_copy_time(date.with_timezone(&Local).naive_local(), today, locale))
        .unwrap_or_default();
    HistoryItem {
        summary: entry_summary(entry, summary_chars, locale),
        copied_time: copied_time.into(),
        pinned: entry.pinned,
        file_group: matches!(entry.content, Content::Files(_)),
        image_key: match &entry.content {
            Content::Image(_) => entry.id.to_string().into(),
            _ => SharedString::default(),
        },
    }
}

fn entry_summary(entry: &Entry, summary_chars: usize, locale: Locale) -> SharedString {
    match &entry.content {
        Content::Text(text) => summarize(text, summary_chars),
        Content::Image(_) => locale.get_string("history-image").into(),
        Content::Files(paths) => match paths.as_ref() {
            [path] => summarize(
                &path
                    .file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy(),
                summary_chars,
            ),
            group => locale
                .get_string_with_args("history-file-group", [("count", group.len().into())])
                .into(),
        },
    }
}

fn format_copy_time(timestamp: NaiveDateTime, today: NaiveDate, locale: Locale) -> String {
    const MONTHS: [&str; 12] = [
        "history-month-jan",
        "history-month-feb",
        "history-month-mar",
        "history-month-apr",
        "history-month-may",
        "history-month-jun",
        "history-month-jul",
        "history-month-aug",
        "history-month-sep",
        "history-month-oct",
        "history-month-nov",
        "history-month-dec",
    ];
    let date = timestamp.date();
    let time = timestamp
        .format(&locale.get_string("history-time-format"))
        .to_string();
    if date == today {
        time
    } else if today.pred_opt() == Some(date) {
        locale.get_string_with_args("history-time-yesterday", [("time", time.into())])
    } else if date.year() == today.year() {
        locale.get_string_with_args(
            "history-time-this-year",
            [
                ("day", date.day().into()),
                (
                    "month",
                    locale.get_string(MONTHS[date.month0() as usize]).into(),
                ),
                ("time", time.into()),
            ],
        )
    } else {
        locale.get_string_with_args(
            "history-time-older",
            [
                ("day", date.format("%d").to_string().into()),
                ("month", date.format("%m").to_string().into()),
                ("year", date.format("%Y").to_string().into()),
                ("time", time.into()),
            ],
        )
    }
}

fn summarize(text: &str, summary_chars: usize) -> SharedString {
    text.chars()
        .take(summary_chars)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_times_use_local_calendar_dates() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 17).unwrap();
        let at = |year, month, day| {
            NaiveDate::from_ymd_opt(year, month, day)
                .unwrap()
                .and_hms_opt(14, 32, 0)
                .unwrap()
        };
        for (locale, expected) in [
            (
                Locale::Russian,
                [
                    "14:32",
                    "Вчера, 14:32",
                    "12 дек., 14:32",
                    "12.12.2025, 14:32",
                ],
            ),
            (
                Locale::English,
                [
                    "2:32 PM",
                    "Yesterday, 2:32 PM",
                    "Dec 12, 2:32 PM",
                    "12/12/2025, 2:32 PM",
                ],
            ),
        ] {
            for (timestamp, expected) in [
                at(2026, 12, 17),
                at(2026, 12, 16),
                at(2026, 12, 12),
                at(2025, 12, 12),
            ]
            .into_iter()
            .zip(expected)
            {
                assert_eq!(format_copy_time(timestamp, today, locale), expected);
            }
        }
        let new_year = NaiveDate::from_ymd_opt(2027, 1, 1).unwrap();
        assert_eq!(
            format_copy_time(at(2026, 12, 31), new_year, Locale::Russian),
            "Вчера, 14:32"
        );
    }
}
