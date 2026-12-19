use super::{Content, Entry, History, Selection};

impl History {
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

    pub(super) fn update_visible(&mut self, selection: Option<(Selection, i64)>) {
        self.visible = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| self.matches_filter(entry).then_some(index))
            .collect();
        self.restore_selection(selection);
    }

    pub(super) fn matches_filter(&self, entry: &Entry) -> bool {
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
}

fn matches_query(text: &str, query: &str) -> bool {
    text.contains(query) || text.to_lowercase().contains(query)
}
