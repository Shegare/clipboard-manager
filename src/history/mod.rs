use std::sync::Arc;

pub struct Entry {
    pub id: i64,
    pub text: Arc<str>,
    pub copied_at: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selection {
    Recent,
    Row(usize),
}

#[derive(Default)]
pub struct History {
    entries: Vec<Entry>,
    recent_id: Option<i64>,
    selected: Option<Selection>,
}

impl History {
    pub fn replace(&mut self, entries: Vec<Entry>, recent_id: Option<i64>) {
        let selection = self
            .selection()
            .map(|(selection, entry)| (selection, entry.id));
        self.entries = entries;
        self.recent_id = recent_id;
        self.selected = selection.and_then(|(selection, id)| {
            if selection == Selection::Recent && recent_id == Some(id) {
                Some(Selection::Recent)
            } else {
                self.index_of(id).map(Selection::Row)
            }
        });
    }

    pub fn prepend(&mut self, entry: Entry) {
        self.entries.insert(0, entry);
        if let Some(Selection::Row(index)) = self.selected {
            self.selected = Some(Selection::Row(index + 1));
        }
    }

    pub fn remove(&mut self, id: i64) -> Option<usize> {
        let index = self.index_of(id)?;
        self.entries.remove(index);
        self.selected = match self.selected {
            Some(Selection::Row(selected)) if selected == index => None,
            Some(Selection::Row(selected)) if selected > index => {
                Some(Selection::Row(selected - 1))
            }
            selection => selection,
        };
        if self.recent_id == Some(id) {
            self.set_recent(None);
        }
        Some(index)
    }

    pub fn delete(&mut self, id: i64) -> Option<usize> {
        let selection = self
            .selection()
            .filter(|(_, entry)| entry.id == id)
            .map(|(selection, _)| selection);
        let index = self.remove(id)?;
        match selection {
            Some(Selection::Recent) => self.select(0),
            Some(Selection::Row(_)) => {
                if let Some(last) = self.entries.len().checked_sub(1) {
                    self.select(index.min(last));
                }
            }
            None => {}
        }
        Some(index)
    }

    pub fn set_recent(&mut self, recent_id: Option<i64>) {
        if self.selected == Some(Selection::Recent) && self.recent_id != recent_id {
            self.selected = self
                .recent_id
                .and_then(|id| self.index_of(id))
                .map(Selection::Row);
        }
        self.recent_id = recent_id;
    }

    pub fn recent(&self) -> Option<&Entry> {
        self.recent_id
            .and_then(|id| self.index_of(id))
            .map(|index| &self.entries[index])
    }

    pub fn update_copy_time(&mut self, id: i64, copied_at: i64) -> Option<(usize, &Entry)> {
        let index = self.index_of(id)?;
        self.entries[index].copied_at = copied_at;
        Some((index, &self.entries[index]))
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    fn index_of(&self, id: i64) -> Option<usize> {
        self.entries.iter().position(|entry| entry.id == id)
    }

    pub fn select(&mut self, index: usize) {
        if index < self.entries.len() {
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
            Selection::Row(index) => &self.entries[index],
        };
        Some((selection, entry))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insertion_and_eviction_keep_selection_on_the_same_entry() {
        let mut history = History::default();
        history.prepend(entry(1, "A"));
        history.prepend(entry(2, "B"));
        history.select(1);
        history.prepend(entry(3, "C"));
        assert_eq!(selection(&history), Some((Selection::Row(2), 1)));
        assert_eq!(history.remove(2), Some(1));
        assert_eq!(selection(&history), Some((Selection::Row(1), 1)));
        assert_eq!(history.remove(1), Some(1));
        assert!(history.selection().is_none());
    }

    #[test]
    fn deleting_selected_row_prefers_the_next_row_then_the_previous() {
        let mut history = History::default();
        history.replace(vec![entry(3, "C"), entry(2, "B"), entry(1, "A")], Some(3));
        history.select(1);

        assert_eq!(history.delete(2), Some(1));
        assert_eq!(selection(&history), Some((Selection::Row(1), 1)));
        assert_eq!(history.delete(1), Some(1));
        assert_eq!(selection(&history), Some((Selection::Row(0), 3)));
        assert_eq!(history.delete(3), Some(0));
        assert!(history.selection().is_none());
        assert!(history.recent().is_none());
    }

    #[test]
    fn deleting_recent_moves_to_the_first_remaining_history_row() {
        let mut history = History::default();
        history.replace(vec![entry(3, "C"), entry(2, "B"), entry(1, "A")], Some(1));
        history.select_recent();

        assert_eq!(history.delete(1), Some(2));
        assert_eq!(selection(&history), Some((Selection::Row(0), 3)));
        assert!(history.recent().is_none());
    }

    #[test]
    fn deleting_a_row_after_selection_changed_keeps_the_new_selection() {
        let mut history = History::default();
        history.replace(vec![entry(3, "C"), entry(2, "B"), entry(1, "A")], None);
        history.select(2);

        assert_eq!(history.delete(3), Some(0));
        assert_eq!(selection(&history), Some((Selection::Row(1), 1)));
    }

    #[test]
    fn navigation_handles_empty_history_and_list_boundaries() {
        let mut history = History::default();
        history.move_selection(1);
        assert!(history.selection().is_none());
        history.prepend(entry(1, "A"));
        history.prepend(entry(2, "B"));
        history.move_selection(-1);
        assert!(history.selection().is_none());
        history.move_selection(1);
        history.move_selection(-1);
        assert_eq!(selection(&history), Some((Selection::Row(0), 2)));
        history.move_selection(1);
        history.move_selection(1);
        assert_eq!(selection(&history), Some((Selection::Row(1), 1)));
    }

    #[test]
    fn reopening_clears_selection_and_keeps_history() {
        let mut history = History::default();
        history.replace(vec![entry(2, "B"), entry(1, "A")], Some(1));
        history.select(1);
        history.clear_selection();

        assert!(history.selection().is_none());
        history.move_selection(1);
        assert_eq!(selection(&history), Some((Selection::Row(0), 2)));
        assert_eq!(history.recent().unwrap().id, 1);
        assert_eq!(history.entries.len(), 2);
    }

    #[test]
    fn recent_has_its_own_focus_and_changing_it_preserves_the_previewed_entry() {
        let mut history = History::default();
        history.replace(vec![entry(2, "B"), entry(1, "A")], Some(1));
        history.move_selection(-1);
        assert_eq!(selection(&history), Some((Selection::Recent, 1)));
        history.move_selection(1);
        assert_eq!(selection(&history), Some((Selection::Row(0), 2)));
        history.move_selection(-1);
        history.set_recent(Some(2));
        assert_eq!(selection(&history), Some((Selection::Row(1), 1)));
        history.remove(2);
        assert!(history.recent().is_none());
        assert_eq!(selection(&history), Some((Selection::Row(0), 1)));
    }

    fn entry(id: i64, text: &str) -> Entry {
        Entry {
            id,
            text: text.into(),
            copied_at: 0,
        }
    }

    fn selection(history: &History) -> Option<(Selection, i64)> {
        history
            .selection()
            .map(|(selection, entry)| (selection, entry.id))
    }
}
