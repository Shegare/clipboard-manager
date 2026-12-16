use std::sync::Arc;

pub struct Entry {
    pub id: i64,
    pub text: Arc<str>,
}

#[derive(Default)]
pub struct History {
    entries: Vec<Entry>,
    selected: Option<usize>,
}

impl History {
    pub fn replace(&mut self, entries: Vec<Entry>) {
        let selected_id = self.selection().map(|(_, entry)| entry.id);
        self.selected = selected_id.and_then(|id| entries.iter().position(|entry| entry.id == id));
        self.entries = entries;
    }

    pub fn prepend(&mut self, entry: Entry) {
        self.entries.insert(0, entry);
        self.selected = self.selected.map(|index| index + 1);
    }

    pub fn remove(&mut self, id: i64) -> Option<usize> {
        let index = self.entries.iter().position(|entry| entry.id == id)?;
        self.entries.remove(index);
        self.selected = self
            .selected
            .and_then(|selected| match selected.cmp(&index) {
                std::cmp::Ordering::Less => Some(selected),
                std::cmp::Ordering::Equal => None,
                std::cmp::Ordering::Greater => Some(selected - 1),
            });
        Some(index)
    }

    pub fn select(&mut self, index: usize) {
        if index < self.entries.len() {
            self.selected = Some(index);
        }
    }

    pub fn clear_selection(&mut self) {
        self.selected = None;
    }

    pub fn move_selection(&mut self, direction: isize) {
        let next = match self.selected {
            Some(index) => index.checked_add_signed(direction),
            None if direction > 0 => Some(0),
            None => None,
        };
        if let Some(index) = next {
            self.select(index);
        }
    }

    pub fn selection(&self) -> Option<(usize, &Entry)> {
        let index = self.selected?;
        Some((index, &self.entries[index]))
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
        assert_eq!(selection(&history), Some((2, 1)));
        assert_eq!(history.remove(2), Some(1));
        assert_eq!(selection(&history), Some((1, 1)));
        assert_eq!(history.remove(1), Some(1));
        assert!(history.selection().is_none());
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
        assert_eq!(history.selection().map(|(index, _)| index), Some(0));
        history.move_selection(1);
        history.move_selection(1);
        assert_eq!(history.selection().map(|(index, _)| index), Some(1));
    }

    #[test]
    fn reopening_clears_selection_and_keeps_history() {
        let mut history = History::default();
        history.replace(vec![entry(2, "B"), entry(1, "A")]);
        history.select(1);
        history.clear_selection();

        assert!(history.selection().is_none());
        history.move_selection(1);
        assert_eq!(selection(&history), Some((0, 2)));
        assert_eq!(history.entries.len(), 2);
    }

    fn entry(id: i64, text: &str) -> Entry {
        Entry {
            id,
            text: text.into(),
        }
    }

    fn selection(history: &History) -> Option<(usize, i64)> {
        history.selection().map(|(index, entry)| (index, entry.id))
    }
}
