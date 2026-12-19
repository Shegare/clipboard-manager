use std::collections::HashSet;

use super::History;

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

impl History {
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
}
