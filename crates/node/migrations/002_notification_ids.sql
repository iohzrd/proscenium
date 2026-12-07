-- A notification id is 16 bytes, written as 32 hex digits: the first half of the
-- SHA-256 digest that the 64-digit ids hold.
UPDATE notifications SET id = substr(id, 1, 32);
