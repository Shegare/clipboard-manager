ALTER TABLE text_history
    ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0 CHECK (pinned IN (0, 1));

DROP INDEX text_history_added_at;
CREATE INDEX text_history_unpinned_added_at ON text_history (added_at, id) WHERE pinned = 0;
