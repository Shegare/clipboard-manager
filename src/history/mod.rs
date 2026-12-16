use std::sync::Arc;

#[derive(Default)]
pub struct History {
    entries: Vec<Arc<str>>,
    selected: Option<usize>,
}

impl History {
    pub fn record(&mut self, text: Arc<str>) -> bool {
        if self.entries.contains(&text) {
            return false;
        }

        self.entries.insert(0, text);
        self.selected = self.selected.map(|index| index + 1);
        true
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

    pub fn selection(&self) -> Option<(usize, &Arc<str>)> {
        let index = self.selected?;
        Some((index, &self.entries[index]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_preserves_order_selection_and_original_text() {
        let mut history = History::default();
        let original = "  первая строка\n\tвторая строка  ";
        assert!(history.record(original.into()));
        assert!(history.record("B".into()));
        history.select(1);

        assert!(!history.record(original.into()));
        assert_eq!(history.entries.as_slice(), ["B".into(), original.into()]);
        assert_eq!(history.selection(), Some((1, &Arc::from(original))));

        assert!(history.record("C".into()));
        assert_eq!(history.selection(), Some((2, &Arc::from(original))));
    }

    #[test]
    fn navigation_handles_empty_history_and_list_boundaries() {
        let mut history = History::default();
        history.move_selection(1);
        assert!(history.selection().is_none());
        history.record("A".into());
        history.record("B".into());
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
        history.record("A".into());
        history.record("B".into());
        history.select(1);
        history.clear_selection();

        assert!(history.selection().is_none());
        history.move_selection(1);
        assert_eq!(history.selection(), Some((0, &Arc::from("B"))));
        assert_eq!(history.entries.len(), 2);
    }
}
