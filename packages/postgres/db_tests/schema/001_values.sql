create extension if not exists postgis;
create extension if not exists citext;
create extension if not exists ltree;
create extension if not exists hstore;

create type tier as enum ('free', 'pro', 'on hold');
create domain email as text check (value like '%@%');

-- A column of each type Potion reads, and an array of each.
create table samples (
    id int primary key,
    small smallint,
    big bigint,
    real4 real,
    real8 double precision,
    exact numeric,
    price numeric(10, 2),
    words text,
    short varchar(20),
    fixed char(4),
    folded citext,
    key uuid,
    data bytea,
    yes boolean,
    day date,
    at timestamptz,
    doc json,
    docb jsonb,
    level tier,
    owner email,
    smalls smallint[],
    ints int[],
    bigs bigint[],
    reals double precision[],
    exacts numeric[],
    texts text[],
    keys uuid[],
    datas bytea[],
    bools boolean[],
    days date[],
    ats timestamptz[],
    docs jsonb[],
    levels tier[]
);

-- Types of `extern sql`.
create table places (
    id int primary key,
    at geometry(Point, 4326),
    shape geometry,
    shapes geometry[],
    ip inet,
    ips inet[],
    path ltree,
    paths ltree[],
    took interval,
    extra hstore,
    extras hstore[]
);
