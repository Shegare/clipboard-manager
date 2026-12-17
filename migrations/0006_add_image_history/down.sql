-- Refuse a downgrade that would reinterpret image checksums as text.
CREATE TEMP TABLE no_images (remaining INTEGER CHECK (remaining = 0));
INSERT INTO no_images SELECT count(*) FROM text_history WHERE image_bytes IS NOT NULL;
DROP TABLE no_images;

DROP INDEX text_history_image_checksum;
ALTER TABLE text_history DROP COLUMN image_bytes;
