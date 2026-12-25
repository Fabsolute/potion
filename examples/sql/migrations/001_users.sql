create type tier as enum ('free', 'pro');

create table users (
    id bigint generated always as identity primary key,
    name text not null,
    email text,
    age int not null,
    tier tier not null default 'free'
);
