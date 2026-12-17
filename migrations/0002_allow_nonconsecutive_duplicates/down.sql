ALTER TABLE text_history RENAME TO text_history_previous;

CREATE TABLE text_history (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    contents BLOB NOT NULL UNIQUE,
    added_at INTEGER NOT NULL,
    copied_at INTEGER NOT NULL,
    byte_size INTEGER GENERATED ALWAYS AS (length(contents)) STORED NOT NULL,
    CHECK (byte_size <= 10485760)
);

-- A rollback with existing duplicates must fail to preserve the history.
INSERT INTO text_history (id, contents, added_at, copied_at)
SELECT id, contents, added_at, copied_at FROM text_history_previous;

DELETE FROM sqlite_sequence WHERE name = 'text_history';
INSERT INTO sqlite_sequence (name, seq)
SELECT 'text_history', seq FROM sqlite_sequence WHERE name = 'text_history_previous';

DROP TABLE text_history_previous;
CREATE INDEX text_history_added_at ON text_history (added_at, id);
