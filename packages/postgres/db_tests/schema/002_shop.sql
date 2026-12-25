create table users (
    id bigint generated always as identity primary key,
    name text not null,
    email text,
    age int not null constraint users_age_positive check (age > 0),
    created timestamp not null default localtimestamp,
    constraint users_email_unique unique (email)
);

create table orders (
    id bigint generated always as identity primary key,
    user_id bigint not null constraint orders_user references users (id) on delete restrict,
    total int not null
);

-- Checked at the commit.
create table seats (
    id int primary key,
    number int not null,
    constraint seats_number unique (number) deferrable initially deferred
);

create table bookings (
    room int not null,
    during int4range not null,
    constraint bookings_overlap exclude using gist (during with &&)
);
