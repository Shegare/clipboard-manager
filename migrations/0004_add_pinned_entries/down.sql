DROP INDEX text_history_unpinned_added_at;
ALTER TABLE text_history DROP COLUMN pinned;
CREATE INDEX text_history_added_at ON text_history (added_at, id);
