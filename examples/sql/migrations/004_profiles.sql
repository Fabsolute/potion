-- `vector` comes with the pgvector extension. Potion's check does not run
-- this line: src/Profiles.potion declares the type, with a struct for a
-- `vector(3)`.
create extension if not exists vector;

-- A domain of the schema, whose values src/Profiles.potion declares as
-- `Email`s (the struct of src/Queries.potion).
create domain email_address as text check (value like '%@%');

create table profiles (
    user_id bigint primary key references users (id),
    contact email_address not null,
    taste vector(3) not null
);
