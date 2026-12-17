CREATE TABLE history_state (
    id INTEGER PRIMARY KEY NOT NULL CHECK (id = 1),
    last_selected_id INTEGER REFERENCES text_history (id) ON DELETE SET NULL
);

INSERT INTO history_state (id, last_selected_id)
VALUES (1, (SELECT id FROM text_history ORDER BY copied_at DESC, id DESC LIMIT 1));
