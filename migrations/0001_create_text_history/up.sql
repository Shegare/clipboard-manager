CREATE TABLE text_history (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    contents BLOB NOT NULL UNIQUE,
    added_at INTEGER NOT NULL,
    copied_at INTEGER NOT NULL,
    byte_size INTEGER GENERATED ALWAYS AS (length(contents)) STORED NOT NULL,
    CHECK (byte_size <= 10485760)
);

CREATE INDEX text_history_added_at ON text_history (added_at, id);
