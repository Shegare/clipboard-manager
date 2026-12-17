ALTER TABLE text_history ADD COLUMN display_order BIGINT NOT NULL DEFAULT 0;
UPDATE text_history SET display_order = id;
CREATE INDEX text_history_display_order ON text_history (display_order);

CREATE TRIGGER text_history_default_order
AFTER INSERT ON text_history
WHEN NEW.display_order = 0
BEGIN
    UPDATE text_history SET display_order = NEW.id WHERE id = NEW.id;
END;
