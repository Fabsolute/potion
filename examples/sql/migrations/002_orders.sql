create table orders (
    id bigint generated always as identity primary key,
    user_id bigint not null references users (id),
    total int not null,
    placed_on date not null,
    tags text[] not null default '{}'
);
