ALTER TABLE text_history ADD COLUMN is_file_group BOOLEAN NOT NULL DEFAULT 0
    CHECK (is_file_group IN (0, 1)
           AND (is_file_group = 0 OR (image_bytes IS NULL AND length(contents) > 0)));
