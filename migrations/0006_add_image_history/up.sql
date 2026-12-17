ALTER TABLE text_history ADD COLUMN image_bytes INTEGER
    CHECK (image_bytes IS NULL OR (image_bytes BETWEEN 1 AND 104857600 AND length(contents) = 4));

CREATE INDEX text_history_image_checksum ON text_history (contents) WHERE image_bytes IS NOT NULL;
