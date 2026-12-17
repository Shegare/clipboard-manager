-- Refuse a downgrade that would reinterpret file groups as text.
CREATE TEMP TABLE no_file_groups (remaining INTEGER CHECK (remaining = 0));
INSERT INTO no_file_groups SELECT count(*) FROM text_history WHERE is_file_group;
DROP TABLE no_file_groups;

ALTER TABLE text_history DROP COLUMN is_file_group;
