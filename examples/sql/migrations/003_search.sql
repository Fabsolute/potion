-- `similarity` comes with the pg_trgm extension, which makes it when the
-- database runs this file. Potion's check does not run it: the function
-- is declared in src/Sql.potion, with `extern sql`.
create extension if not exists pg_trgm;

-- An `inet` (an IP address) has no Potion type of its own: src/Sql.potion
-- declares it, read and sent as its text.
alter table users add column last_ip inet;
