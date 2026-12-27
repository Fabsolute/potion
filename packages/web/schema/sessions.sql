create table sessions (
    key text primary key,
    value text not null,
    ends timestamptz not null
);
create index on sessions (ends);
