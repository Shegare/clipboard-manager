ALTER TABLE history_state ADD COLUMN preview_visible BOOLEAN NOT NULL DEFAULT 1
    CHECK (preview_visible IN (0, 1));
