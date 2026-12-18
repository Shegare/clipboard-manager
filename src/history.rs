use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

pub struct Entry {
    pub id: i64,
    pub content: Content,
    pub copied_at: i64,
    pub pinned: bool,
}

#[derive(Clone)]
pub enum Content {
    Text(Arc<str>),
    Image(PathBuf),
    Files(Arc<[PathBuf]>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selection {
    Recent,
    Row(usize),
}

pub struct Reorder {
    ids: Vec<i64>,
    toward_start: bool,
}

impl Reorder {
    // Both storage and the in-memory model resolve the same IDs in their current order.
    // If an affected entry disappeared or moved relative to the others, the move is stale.
    pub fn slots<T>(&self, rows: impl IntoIterator<Item = (i64, T)>) -> Option<Vec<T>> {
        let members: HashSet<_> = self.ids.iter().copied().collect();
        let rows = rows.into_iter().filter(|(id, _)| members.contains(id));
        let slots = self
            .ids
            .iter()
            .zip(rows)
            .map(|(&expected, (id, slot))| (id == expected).then_some(slot))
            .collect::<Option<Vec<_>>>()?;
        (slots.len() == self.ids.len()).then_some(slots)
    }

    pub fn rotate<T>(&self, slots: &mut [T]) {
        if self.toward_start {
            slots.rotate_left(1);
        } else {
            slots.rotate_right(1);
        }
    }

    pub fn ids(&self) -> impl Iterator<Item = i64> + '_ {
        self.ids.iter().copied()
    }
}

#[derive(Default)]
pub struct History {
    entries: Vec<Entry>,
    visible: Vec<usize>,
    query: String,
    pinned_only: bool,
    recent_id: Option<i64>,
    selected: Option<Selection>,
}

impl History {
    pub fn replace(&mut self, entries: Vec<Entry>, recent_id: Option<i64>) {
        let selection = self.selection_id();
        self.entries = entries;
        self.recent_id = recent_id;
        self.update_visible(selection);
    }

    pub fn filter(&mut self, query: &str, pinned_only: bool) -> bool {
        let query = query.trim().to_lowercase();
        if self.query == query && self.pinned_only == pinned_only {
            return false;
        }
        let selection = self.selection_id();
        self.query = query;
        self.pinned_only = pinned_only;
        self.update_visible(selection);
        true
    }

    pub fn has_query(&self) -> bool {
        !self.query.is_empty()
    }

    fn update_visible(&mut self, selection: Option<(Selection, i64)>) {
        self.visible = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| self.matches_filter(entry).then_some(index))
            .collect();
        self.restore_selection(selection);
    }

    pub fn prepend(&mut self, entry: Entry) -> Option<&Entry> {
        self.entries.insert(0, entry);
        for index in &mut self.visible {
            *index += 1;
        }
        if !self.matches_filter(&self.entries[0]) {
            return None;
        }
        self.visible.insert(0, 0);
        if let Some(Selection::Row(index)) = self.selected {
            self.selected = Some(Selection::Row(index + 1));
        }
        self.entries.first()
    }

    pub fn remove(&mut self, id: i64) -> Option<usize> {
        let selection = self.selection_id();
        let index = self.index_of(id)?;
        let visible_index = self.visible.binary_search(&index).ok();
        if let Some(visible_index) = visible_index {
            self.visible.remove(visible_index);
        }
        for visible in &mut self.visible {
            if *visible > index {
                *visible -= 1;
            }
        }
        self.entries.remove(index);
        if self.recent_id == Some(id) {
            self.recent_id = None;
        }
        self.restore_selection(selection);
        visible_index
    }

    pub fn delete(&mut self, id: i64) -> Option<usize> {
        let selection = self
            .selection()
            .filter(|(_, entry)| entry.id == id)
            .map(|(selection, _)| selection);
        let index = self.remove(id);
        match selection {
            Some(Selection::Recent) => self.select(0),
            Some(Selection::Row(index)) => {
                if let Some(last) = self.visible.len().checked_sub(1) {
                    self.select(index.min(last));
                }
            }
            None => {}
        }
        index
    }

    pub fn set_recent(&mut self, recent_id: Option<i64>) {
        if self.recent_id != recent_id {
            let selection = self.selection_id();
            self.recent_id = recent_id;
            self.restore_selection(selection);
        }
    }

    pub fn recent(&self) -> Option<&Entry> {
        self.recent_id
            .and_then(|id| self.index_of(id))
            .map(|index| &self.entries[index])
    }

    pub fn update_copy_time(&mut self, id: i64, copied_at: i64) -> Option<(usize, &Entry)> {
        let index = self.index_of(id)?;
        self.entries[index].copied_at = copied_at;
        let visible = self.visible.binary_search(&index).ok()?;
        Some((visible, &self.entries[index]))
    }

    pub fn set_pinned(&mut self, id: i64, pinned: bool) {
        let Some(index) = self.index_of(id) else {
            return;
        };
        let selection = self.selection_id();
        self.entries[index].pinned = pinned;
        if self.pinned_only {
            match self.visible.binary_search(&index) {
                Ok(visible) if !pinned => {
                    self.visible.remove(visible);
                }
                Err(visible) if self.matches_filter(&self.entries[index]) => {
                    self.visible.insert(visible, index);
                }
                _ => {}
            }
            self.restore_selection(selection);
        }
    }

    fn matches_filter(&self, entry: &Entry) -> bool {
        (!self.pinned_only || entry.pinned)
            && (self.query.is_empty()
                || match &entry.content {
                    Content::Text(text) => matches_query(text, &self.query),
                    Content::Files(paths) => paths
                        .iter()
                        .any(|path| matches_query(&path.to_string_lossy(), &self.query)),
                    Content::Image(_) => false,
                })
    }

    pub fn visible_entry(&self, index: usize) -> Option<&Entry> {
        self.visible.get(index).map(|&index| &self.entries[index])
    }

    pub fn visible_entries(&self) -> impl Iterator<Item = &Entry> {
        self.visible.iter().map(|&index| &self.entries[index])
    }

    pub fn plan_reorder(&self, source: usize, gap: usize) -> Option<Reorder> {
        if source >= self.visible.len() || gap > self.visible.len() {
            return None;
        }
        let destination = gap - usize::from(gap > source);
        if source == destination {
            return None;
        }
        let range = source.min(destination)..=source.max(destination);
        let ids = self.visible[range]
            .iter()
            .map(|&index| self.entries[index].id)
            .collect();
        Some(Reorder {
            ids,
            toward_start: destination < source,
        })
    }

    pub fn apply_reorder(&mut self, reorder: &Reorder) -> bool {
        let Some(mut slots) = reorder.slots(
            self.entries
                .iter()
                .enumerate()
                .map(|(index, entry)| (entry.id, index)),
        ) else {
            return false;
        };
        let selected = self.selection_id();
        let shown: HashSet<_> = self.visible_entries().map(|entry| entry.id).collect();
        if reorder.toward_start {
            slots.reverse();
        }
        for pair in slots.windows(2) {
            self.entries.swap(pair[0], pair[1]);
        }
        self.visible = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| shown.contains(&entry.id).then_some(index))
            .collect();
        self.restore_selection(selected);
        true
    }

    fn index_of(&self, id: i64) -> Option<usize> {
        self.entries.iter().position(|entry| entry.id == id)
    }

    fn selection_id(&self) -> Option<(Selection, i64)> {
        self.selection()
            .map(|(selection, entry)| (selection, entry.id))
    }

    fn restore_selection(&mut self, selection: Option<(Selection, i64)>) {
        self.selected = selection.and_then(|(selection, id)| {
            let index = self.index_of(id)?;
            if selection == Selection::Recent && self.recent_id == Some(id) {
                return Some(Selection::Recent);
            }
            self.visible.binary_search(&index).ok().map(Selection::Row)
        });
    }

    pub fn select(&mut self, index: usize) {
        if index < self.visible.len() {
            self.selected = Some(Selection::Row(index));
        }
    }

    pub fn select_recent(&mut self) {
        if self.recent().is_some() {
            self.selected = Some(Selection::Recent);
        }
    }

    pub fn clear_selection(&mut self) {
        self.selected = None;
    }

    pub fn move_selection(&mut self, direction: isize) {
        match self.selected {
            Some(Selection::Row(index)) => {
                if let Some(next) = index.checked_add_signed(direction) {
                    self.select(next);
                } else {
                    self.select_recent();
                }
            }
            None if direction < 0 => self.select_recent(),
            _ if direction > 0 => self.select(0),
            _ => {}
        }
    }

    pub fn selection(&self) -> Option<(Selection, &Entry)> {
        let selection = self.selected?;
        let entry = match selection {
            Selection::Recent => self.recent()?,
            Selection::Row(index) => &self.entries[self.visible[index]],
        };
        Some((selection, entry))
    }
}

fn matches_query(text: &str, query: &str) -> bool {
    text.contains(query) || text.to_lowercase().contains(query)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insertion_and_eviction_keep_selection_on_the_same_entry() {
        with_history(Vec::new(), None, |history| {
            history.prepend(entry(1, "A"));
            history.prepend(entry(2, "B"));
            history.select(1);
            history.prepend(entry(3, "C"));
            assert_eq!(selection(history), Some((Selection::Row(2), 1)));
            assert_eq!(history.remove(2), Some(1));
            assert_eq!(selection(history), Some((Selection::Row(1), 1)));
            assert_eq!(history.remove(1), Some(1));
            assert!(history.selection().is_none());
        });
    }

    #[test]
    fn deleting_selected_row_prefers_the_next_row_then_the_previous() {
        with_history(
            vec![entry(3, "C"), entry(2, "B"), entry(1, "A")],
            Some(3),
            |history| {
                history.select(1);

                assert_eq!(history.delete(2), Some(1));
                assert_eq!(selection(history), Some((Selection::Row(1), 1)));
                assert_eq!(history.delete(1), Some(1));
                assert_eq!(selection(history), Some((Selection::Row(0), 3)));
                assert_eq!(history.delete(3), Some(0));
                assert!(history.selection().is_none());
                assert!(history.recent().is_none());
            },
        );
    }

    #[test]
    fn deleting_recent_moves_to_the_first_remaining_history_row() {
        with_history(
            vec![entry(3, "C"), entry(2, "B"), entry(1, "A")],
            Some(1),
            |history| {
                history.select_recent();

                assert_eq!(history.delete(1), Some(2));
                assert_eq!(selection(history), Some((Selection::Row(0), 3)));
                assert!(history.recent().is_none());
            },
        );
    }

    #[test]
    fn deleting_a_row_after_selection_changed_keeps_the_new_selection() {
        with_history(
            vec![entry(3, "C"), entry(2, "B"), entry(1, "A")],
            None,
            |history| {
                history.select(2);

                assert_eq!(history.delete(3), Some(0));
                assert_eq!(selection(history), Some((Selection::Row(1), 1)));
            },
        );
    }

    #[test]
    fn navigation_handles_empty_history_and_list_boundaries() {
        with_history(Vec::new(), None, |history| {
            history.move_selection(1);
            assert!(history.selection().is_none());
            history.prepend(entry(1, "A"));
            history.prepend(entry(2, "B"));
            history.move_selection(-1);
            assert!(history.selection().is_none());
            history.move_selection(1);
            history.move_selection(-1);
            assert_eq!(selection(history), Some((Selection::Row(0), 2)));
            history.move_selection(1);
            history.move_selection(1);
            assert_eq!(selection(history), Some((Selection::Row(1), 1)));
        });
    }

    #[test]
    fn reopening_clears_selection_and_keeps_history() {
        with_history(vec![entry(2, "B"), entry(1, "A")], Some(1), |history| {
            history.select(1);
            history.clear_selection();

            assert!(history.selection().is_none());
            history.move_selection(1);
            assert_eq!(selection(history), Some((Selection::Row(0), 2)));
            assert_eq!(history.recent().unwrap().id, 1);
            assert_eq!(history.entries.len(), 2);
        });
    }

    #[test]
    fn recent_has_its_own_focus_and_changing_it_preserves_the_previewed_entry() {
        with_history(vec![entry(2, "B"), entry(1, "A")], Some(1), |history| {
            history.move_selection(-1);
            assert_eq!(selection(history), Some((Selection::Recent, 1)));
            history.move_selection(1);
            assert_eq!(selection(history), Some((Selection::Row(0), 2)));
            history.move_selection(-1);
            history.set_recent(Some(2));
            assert_eq!(selection(history), Some((Selection::Row(1), 1)));
            history.remove(2);
            assert!(history.recent().is_none());
            assert_eq!(selection(history), Some((Selection::Row(0), 1)));
        });
    }

    #[test]
    fn filtering_finds_cyrillic_in_full_text_and_restores_order() {
        let long = format!("{}\nПрИвЕт из конца записи", "строка ".repeat(120));
        with_history(
            vec![
                entry(3, &long),
                entry(2, "Без совпадений"),
                entry(1, "ПРИВЕТ!"),
            ],
            None,
            |history| {
                history.select(2);

                assert!(history.filter("  привет ", false));
                assert_eq!(visible_ids(history), [3, 1]);
                assert_eq!(selection(history), Some((Selection::Row(1), 1)));
                assert!(!history.filter("ПРИВЕТ", false));
                assert!(history.filter("из конца", false));
                assert_eq!(visible_ids(history), [3]);
                assert!(history.selection().is_none());
                assert!(history.filter("", false));
                assert_eq!(visible_ids(history), [3, 2, 1]);
                assert!(history.selection().is_none());
            },
        );
    }

    #[test]
    fn filtering_finds_names_and_parent_paths_of_any_group_member() {
        let files = Entry {
            id: 2,
            content: Content::Files(
                [
                    PathBuf::from("/tmp/Первая папка/отчёт.txt"),
                    PathBuf::from("/tmp/СкрИншОты/Новый Кадр.png"),
                ]
                .into(),
            ),
            copied_at: 20,
            pinned: true,
        };
        with_history(
            vec![entry(3, "новый кадр"), files, entry(1, "другое")],
            Some(2),
            |history| {
                history.select(1);
                assert!(history.filter("НОВЫЙ КАДР", false));
                assert_eq!(visible_ids(history), [3, 2]);
                assert!(history.filter("новый кадр", true));
                assert_eq!(visible_ids(history), [2]);
                assert!(history.filter("скриншоты/новый", true));
                assert_eq!(selection(history), Some((Selection::Row(0), 2)));
                assert!(history.filter("нет такого", false));
                assert!(history.selection().is_none());
            },
        );
    }

    #[test]
    fn filtered_changes_use_visible_positions_and_keep_selected_entry() {
        with_history(
            vec![
                entry(4, "A new"),
                entry(3, "B"),
                entry(2, "A older"),
                entry(1, "A oldest"),
            ],
            Some(3),
            |history| {
                history.filter("a", false);
                history.select(1);
                assert_eq!(selection(history), Some((Selection::Row(1), 2)));

                assert!(history.prepend(entry(5, "C")).is_none());
                assert!(history.prepend(entry(6, "A first")).is_some());
                assert_eq!(visible_ids(history), [6, 4, 2, 1]);
                assert_eq!(selection(history), Some((Selection::Row(2), 2)));
                assert!(history.update_copy_time(5, 50).is_none());
                assert_eq!(history.update_copy_time(2, 50).unwrap().0, 2);

                assert_eq!(history.delete(2), Some(2));
                assert_eq!(selection(history), Some((Selection::Row(2), 1)));
                assert!(history.remove(5).is_none());
                assert_eq!(history.delete(1), Some(2));
                assert_eq!(selection(history), Some((Selection::Row(1), 4)));
                history.filter("", false);
                assert_eq!(visible_ids(history), [6, 4, 3]);
            },
        );
    }

    #[test]
    fn filtered_snapshot_conserves_selection_and_recent_stays_independent() {
        with_history(
            vec![entry(2, "hello"), entry(1, "recent")],
            Some(1),
            |history| {
                history.filter("hello", false);
                history.move_selection(-1);
                assert_eq!(selection(history), Some((Selection::Recent, 1)));
                history.move_selection(1);
                assert_eq!(selection(history), Some((Selection::Row(0), 2)));

                history.replace(
                    vec![
                        entry(3, "another hello"),
                        entry(2, "hello"),
                        entry(1, "recent"),
                    ],
                    Some(1),
                );
                assert_eq!(selection(history), Some((Selection::Row(1), 2)));
                history.move_selection(-1);
                history.move_selection(-1);
                assert_eq!(selection(history), Some((Selection::Recent, 1)));
                assert!(history.delete(1).is_none());
                assert!(history.recent().is_none());
                assert_eq!(selection(history), Some((Selection::Row(0), 3)));
            },
        );
    }

    #[test]
    fn pinned_filter_preserves_query_order_and_selection_of_visible_rows() {
        with_history(
            vec![
                entry(5, "Новый Привет"),
                entry(4, "Привет"),
                entry(3, "Пока"),
                entry(2, "Старый ПРИВЕТ"),
                entry(1, "Привет"),
            ],
            Some(5),
            |history| {
                for id in [4, 3, 2] {
                    history.set_pinned(id, true);
                }
                history.filter("привет", false);
                history.select(2);
                assert!(history.filter("привет", true));
                assert_eq!(visible_ids(history), [4, 2]);
                assert_eq!(selection(history), Some((Selection::Row(1), 2)));
                assert_eq!(history.recent().unwrap().id, 5);
                assert!(history.prepend(entry(6, "Привет снова")).is_none());
                history.set_pinned(1, true);
                assert_eq!(visible_ids(history), [4, 2, 1]);
                history.set_pinned(2, false);
                assert_eq!(visible_ids(history), [4, 1]);
                assert!(history.selection().is_none());
                history.move_selection(1);
                assert_eq!(selection(history), Some((Selection::Row(0), 4)));
                assert!(history.filter("привет", false));
                assert_eq!(visible_ids(history), [6, 5, 4, 2, 1]);
                assert_eq!(selection(history), Some((Selection::Row(2), 4)));
            },
        );
    }

    #[test]
    fn reordering_filtered_entries_preserves_hidden_slots_and_selection() {
        with_history(
            vec![
                entry(5, "A match"),
                entry(4, "B match"),
                entry(3, "C"),
                entry(2, "D match"),
                entry(1, "E"),
            ],
            Some(5),
            |history| {
                for id in [4, 3, 2] {
                    history.set_pinned(id, true);
                }
                history.filter("match", true);
                history.select(1);
                assert!(history.plan_reorder(1, 1).is_none());
                assert!(history.plan_reorder(1, 2).is_none());
                assert!(history.plan_reorder(1, 3).is_none());
                let swap = history.plan_reorder(1, 0).unwrap();
                assert!(history.apply_reorder(&swap));
                assert!(!history.apply_reorder(&swap));
                assert_eq!(visible_ids(history), [2, 4]);
                assert_eq!(selection(history), Some((Selection::Row(0), 2)));
                assert_eq!(history.recent().unwrap().id, 5);
                history.filter("", false);
                assert_eq!(visible_ids(history), [5, 2, 3, 4, 1]);

                let to_end = history.plan_reorder(0, 5).unwrap();
                // The user can change filters while a committed request is being saved.
                history.filter("match", false);
                assert!(history.apply_reorder(&to_end));
                assert_eq!(visible_ids(history), [2, 4, 5]);
                assert_eq!(selection(history), Some((Selection::Row(0), 2)));
            },
        );
    }

    fn with_history(entries: Vec<Entry>, recent_id: Option<i64>, check: impl FnOnce(&mut History)) {
        check(&mut history_with_entries(entries, recent_id));
    }

    fn history_with_entries(entries: Vec<Entry>, recent_id: Option<i64>) -> History {
        let mut history = History::default();
        history.replace(entries, recent_id);
        history
    }

    fn visible_ids(history: &History) -> Vec<i64> {
        history.visible_entries().map(|entry| entry.id).collect()
    }

    fn entry(id: i64, text: &str) -> Entry {
        Entry {
            id,
            content: Content::Text(text.into()),
            copied_at: 0,
            pinned: false,
        }
    }

    fn selection(history: &History) -> Option<(Selection, i64)> {
        history
            .selection()
            .map(|(selection, entry)| (selection, entry.id))
    }
}
