use std::cell::Cell;
use std::rc::Rc;

use chrono::{DateTime, Datelike, Local, NaiveDate, NaiveDateTime};
use slint::{ComponentHandle, Model, SharedString, VecModel};

use crate::history::{Content, Entry, History, Selection};
use crate::locale::Locale;
use crate::storage;

use super::pictures::Thumbnails;
use super::preview::Preview;
use super::{ClipboardWindow, HistoryItem, Ui};

impl Ui {
    pub(super) fn connect_date_refresh(&self) {
        let date_window = self.window.as_weak();
        let date_history = self.history.clone();
        let date_rows = self.rows.clone();
        let locale = self.locale;
        self.window.on_refresh_dates(move || {
            if let Some(window) = date_window.upgrade() {
                let history = date_history.borrow();
                let today = Local::now().date_naive();
                refresh_rows(&window, &date_rows, &history, today, locale);
                show_recent(&window, &history, today, locale);
            }
        });
    }

    pub(super) fn connect_search(&self, preview: &Rc<Preview>) {
        let window = &self.window;
        let search_window = window.as_weak();
        let search_history = self.history.clone();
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
    }

    pub(super) fn connect_history_actions(&self, recorder: &Option<storage::Recorder>) {
        let window = &self.window;
        let locale = self.locale;
        let reorder_history = self.history.clone();
        let reorder_recorder = recorder.clone();
        window.on_reorder_rows(move |source, gap| {
            if let Some(recorder) = &reorder_recorder
                && let (Ok(source), Ok(gap)) = (usize::try_from(source), usize::try_from(gap))
                && let Some(reorder) = reorder_history.borrow().plan_reorder(source, gap)
            {
                recorder.reorder(reorder);
            }
        });

        let pin_history = self.history.clone();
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
        let delete_history = self.history.clone();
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
    }

    pub(super) fn connect_navigation(&self, preview: &Rc<Preview>) {
        let window = &self.window;
        let activate_window = window.as_weak();
        let activate_history = self.history.clone();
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
        let navigation_history = self.history.clone();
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
    }
}

pub(super) fn apply_history_change(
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

pub(super) fn show_selection(window: &ClipboardWindow, history: &History, preview: &Preview) {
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
