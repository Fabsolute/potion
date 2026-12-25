create table products (
    id bigint generated always as identity primary key,
    name text not null constraint products_name unique,
    price numeric(10, 2) not null,
    stock int not null constraint products_stock check (stock >= 0),
    tags text[] not null default '{}'
);

create table orders (
    id bigint generated always as identity primary key,
    product_id bigint not null references products (id),
    count int not null,
    note text,
    placed timestamptz not null default now()
);
