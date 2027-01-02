# SQL queries

Potion writes queries in SQL itself: a `sql"..."` literal is a query, and
its values are parameters, never text. There is no query builder.

What is here now: the literal, its parameters, merging queries, the
`[sql]` section with the schema, checking each query against the schema
when the program is built, `extern sql` for SQL functions and types the
schema's files do not make, `SqlValue` for structs stored in a column,
also as the type of a column (`type geometry(Point) as Point;`), and the
calls that run queries on a database package's server
(`App.Db.all<User>(sql"...")`, see [Running queries](#running-queries)).
Postgres is the only dialect for now.

## The schema: `[sql]`

```toml
[project]
name = "shop"

[sql]
dialect = "postgres"
schema = "migrations"
```

- A program that uses `sql"..."` needs this section in its potion.toml; a
  `sql"..."` without it is an error, as is a `sql"..."` in a file outside a
  project. Each package that writes queries has its own `[sql]`.
- `schema` names a folder of `.sql` files, applied in the order of their
  names (`001_users.sql`, `002_orders.sql`, ...), or one `.sql` file such
  as `schema.sql`, relative to potion.toml. The queries are checked
  against the tables these files make, without a database (see [Checking
  queries](#checking-queries)). The same files are the migrations,
  with no down files: [`potion migrate`](#applying-the-schema-potion-migrate)
  applies those the database has not had yet.
- `dialect` is `"postgres"`.
- The files are read when the program is built, statement by statement and
  in order: `create table` (with `if not exists`, `primary key`, `not null`,
  defaults, identity and serial columns, generated columns, `partition
  of`), `alter table` (adding, dropping and renaming columns and the table,
  `set` and `drop not null`, a column's type and default, an added `primary
  key`), `create view` (also `materialized`), `create type ... as enum` and
  `alter type ... add value`, `create domain`, `create function`, and
  their `drop`s. `unique` constraints and unique indexes are read for `on
  conflict`. Other statements, such as other indexes, extensions, triggers,
  grants, comments and `insert`s of data, change nothing a query needs and
  are skipped.
- A mistake in them is an error at its place in its file: a statement that
  alters a table no earlier statement made, a table made twice, a column
  dropped that is not there. So is a statement that would change the
  schema and that Potion cannot read.
- `potion start --watch` builds again when one of these files changes, or
  a new one comes.

The samples on this page use this schema:

```sql
-- file: migrations/001_users.sql
create type tier as enum ('free', 'pro');

create table users (
    id bigint generated always as identity primary key,
    name text not null,
    email text,
    age int not null,
    tier tier not null default 'free'
);
```

## `sql"..."`

```potion
module Users {
    export function adults(min: int): Sql {
        return sql"
            select id, name
            from users
            where age >= ${min}
            order by name";
    }

    export function text_of(min: int): string {
        // "... where age >= $1 ...": the value goes apart from the text.
        return Sql.text(adults(min));
    }
}
```

- `sql"..."` is a value of type `Sql`. It may span lines, also as
  `sql"""..."""`, with `"` in it (see [text of several lines](language.md#text-of-several-lines)).
- `${value}` is a parameter: the value is sent apart from the text and is
  never part of it, so text that came from a user cannot change the query.
  `${...}` holds any expression, as in a string: `${page * 20}`.
- Nothing inside is an escape but `\"`, a `"` (for a quoted name, as in
  `\"order\"`), and `\$`, a `$` (so `\${` is text). A backslash and the
  character after it stay as they are: `like 'a\_%'` reaches the database
  as written.
- `Sql.text(query)` gives the text as Postgres takes it, the parameters
  numbered in order: `$1`, `$2`, ...
- A `Sql` cannot be built from text: only `sql"..."` makes one. It is not
  usable in pure functions.
- `unchecked sql"..."` is a query that will not be checked against the
  schema (see the start of this page), for SQL the check cannot follow:
  its values are still parameters, and its text is still read as below.

```potion
module Sample {
    export function some(percent: float): Sql {
        return unchecked sql"select id from users tablesample system (${percent})";
    }
}
```

### Parameters

| Type of the value | Sent as |
|---|---|
| `int`, `float`, `string`, `bytes`, `bool` | itself |
| `Date`, `DateTime`, `Json` | itself (the driver turns it into what its database client takes) |
| atom literals, `#free \| #pro` | its text, for a Postgres enum: `'free'` |
| a struct that implements `SqlValue<Raw>` | what its `to_sql` gives, sent as a `Raw` is (see [Structs in columns](#structs-in-columns)) |
| `list<T>` of these | an array: `where id = any(${ids})` |
| `Option<T>` of these | the value, or NULL for `#none` (the atom `none`, which the driver turns into its client's NULL) |
| `Sql` | its text and parameters, merged in (see below) |

Any other type is an error, as is `atom` (it could be any name: give atom
literals, or the text with `Atom.to_string(a)`), an `Option` of an `Option`,
and a type parameter.

```potion
module Search {
    export function by_tier(tier: Option<#free | #pro>): Sql {
        return sql"select id, name from users where ${tier}::tier is null or tier = ${tier}";
    }

    export function named(names: list<string>): Sql {
        return sql"select id from users where name = any(${names})";
    }

    // A pattern for `like` is a value too: put the `%`s around it in SQL.
    export function containing(text: string): Sql {
        return sql"select id from users where name like '%' || ${text} || '%'";
    }
}
```

A parameter's SQL type comes from where it stands in the query (see
[Checking queries](#checking-queries)): `${tier} is null` alone gives it
none, so `by_tier` gives it one with a cast.

### Structs in columns

A struct that implements the lib's `SqlValue<Raw>` (lib/Core/SqlValue.potion)
is a value that a column holds: `to_sql` gives what the column stores, a
`Raw` that a query takes as a parameter, and `from_sql` reads it back, or
says why it cannot.

```potion
struct Email(text: string): SqlValue<string> {
    export function to_sql(e: Email): string -> String.lower(e.text);
    export function from_sql(raw: string): Result<Email, string> ->
        String.contains(raw, "@") ? Ok(Email(raw)) : Error("not an email: ${raw}");
}

module Accounts {
    export function by_email(email: Email): Sql {
        return sql"select id, name from users where email = ${email}";
    }

    export function any_of(emails: list<Email>): Sql {
        return sql"select id from users where email = any(${emails})";
    }
}
```

- A `${value}` of such a struct goes into the query as its `to_sql` gives
  it, when the query is made: `by_email(Email("Ada@Example.com"))` sends
  `"ada@example.com"`. It goes where its `Raw` may go: an `Email` fits a
  `text` column and not an `integer` one, and a `Raw` of atom literals
  fits an enum.
- `list<Email>` is an array and `Option<Email>` the value or NULL, as for
  the other kinds. `Raw` cannot be an `Option`: NULL is the `#none` of an
  `Option<Email>`, which the check sees.
- A value of the interface, `SqlValue<string>`, goes in as the `to_sql` of
  the struct it is, found when the program runs.
- `from_sql` reads a column back, for the calls that run queries: its
  `Error` makes the query give `Error((#read, "..."))` (see [Reading
  rows](#reading-rows)).
- A column of a type declared in `extern sql`, as `type inet as string;`,
  takes its own form and the structs declared for it, not others (see
  [Structs for SQL types](#structs-for-sql-types)).
- `SqlValue` is the lib's: a declaration of that name is an error. A
  server cannot implement it, as its state is in its process.

### Merging queries

A `Sql` in `${...}` brings its text and its parameters, which keep their
order: parts of a query can be chosen when the program runs, from parts
that are all written as `sql"..."`.

```potion
module Pages {
    export function people(newest: bool, min_age: Option<int>, page: int): Sql {
        const order = newest ? sql"order by id desc" : sql"order by name";
        const filter = match (min_age) {
            Ok(age) -> sql"where age >= ${age}",
            #none -> sql"",
        };
        return sql"select id, name from users ${filter} ${order} limit 20 offset ${page * 20}";
    }
}
```

`Sql.text(people(true, Ok(30), 2))` is
`select id, name from users where age >= $1 order by id desc limit 20 offset $2`,
and the parameters are `30` and `40`.

### The text

When the program is built, the text of each literal is read as Postgres
SQL, apart from the parts merged into it:

- A `${...}` stands where a parameter can stand: not in a quoted string,
  a quoted name or a comment, where it would not be a parameter, and not
  run into a name, a number or another `${...}`.
- A parameter is written `${value}`: a `$1` in the text is an error.
- The text must read as SQL: a quote that is not closed is an error, at
  the quote.

```potion
// error: this `${...}` is in a quoted string of the SQL
module Wrong {
    export function containing(text: string): Sql {
        return sql"select id from users where name like '%${text}%'";
    }
}
```

```potion
// error: a parameter is written as `${value}`: `$1` in the text is not one
module Wrong {
    export function by_id(): Sql {
        return sql"select name from users where id = $1";
    }
}
```

```potion
// error: `(int, int)` cannot be a SQL parameter
module Wrong {
    export function at(point: (int, int)): Sql {
        return sql"select name from users where id = ${point}";
    }
}
```

## Checking queries

When the program is built, each query is checked against the schema, as
Postgres would read it, without a database:

- Each table, view and column it names must be in the schema, and each
  function must be one of Postgres's own, made by the schema's `create
  function`, or declared in `extern sql` (see [Functions and types the
  schema does not make](#functions-and-types-the-schema-does-not-make)).
  A name that is not there is an error, which shows the nearest one that
  is.
- Each `${...}` takes the SQL type of the place it stands in, and its
  value must fit that type (see [Types](#types)). Where Postgres cannot
  tell that type, as in `${tier} is null`, the query needs a cast:
  `${tier}::tier is null`.
- Rows written into a table must fit it (see [Writing](#writing)).
- What the query gives is worked out: each column's name, its type, and
  whether it can be NULL. The calls that run queries read rows by these
  (see [Reading rows](#reading-rows)).

The samples below use a second schema file:

```sql
-- file: migrations/002_orders.sql
create table orders (
    id bigint generated always as identity primary key,
    user_id bigint not null references users (id),
    total int not null,
    placed_on date not null default current_date
);
```

```potion
module Spending {
    // `spent` can be NULL: a user with no orders has a row, where
    // `o.total` is NULL. `orders`, a count, cannot.
    export function per_user(): Sql {
        return sql"
            select u.name, count(o.id) as orders, sum(o.total) as spent
            from users u
            left join orders o on o.user_id = u.id
            group by u.name";
    }
}
```

### Types

| SQL | Potion |
|---|---|
| `smallint`, `integer`, `bigint` (and the `serial`s) | `int` |
| `real`, `double precision` | `float` |
| `numeric` | `Decimal`, or `string`, its exact digits (a parameter may also be an `int` or a `float`) |
| `text`, `varchar`, `char`, `citext`, `uuid` | `string` |
| `bytea` | `bytes` |
| `boolean` | `bool` |
| `date` | `Date` |
| `timestamptz` | `DateTime` |
| `json`, `jsonb` | `Json` |
| an enum, `create type tier as enum ('free', 'pro')` | its values as atom literals, `#free \| #pro` (a parameter may also be a `string`) |
| a domain | the type it is made from, or a struct declared for it, `type email as Email;` |
| `T[]` | `list<T>` |
| a type declared in `extern sql`, `type geometry;` | `bytes`, or `string` with `as string`; or a struct declared for it, `type geometry(Point) as Point;` |

`timestamp` (without a time zone), `time`, `interval` and other types have
no Potion type yet. They may be in the schema and in a query, but reading
one, or sending a parameter where one is wanted, is an error that names a
cast to write instead: `created at time zone 'UTC'` (a `timestamptz`), or
`length::text`. Other types, such as `inet` or an extension's `geometry`,
can be declared in `extern sql` instead.

### NULL

A column of what a query gives can be NULL, and is read as an `Option`:

- if its table's column has no `not null`;
- if it comes from the far side of an outer join (`left join`, ...);
- if what makes it can give NULL: a subquery that may give no row (one
  with an aggregate and no `group by`, `(select count(*) from orders)`,
  always gives one), `case` without `else`, `->` and `->>` of JSON,
  `nullif`, an aggregate such as `sum` or `max` (over no rows, in a query
  without `group by`), or a function given a NULL.

`coalesce` is NULL only if all its arguments are, and `count` never is. A
`where` keeps a column from being NULL when one of its top-level `and`s
is `c is not null`, or compares `c` (a NULL there leaves the row out); a
`not null` column of an outer-joined table kept so brings back its whole
row. When the check is not sure, a column can be NULL.

### Writing

- An `insert` names columns that exist, each once, and gives as many
  values in each row; with no list of columns, the values go to the
  table's first columns.
- Each value fits its column's type, and a `not null` column takes no
  `null` and no `Option` parameter.
- An `insert` gives every `not null` column that has no default (an
  identity, a `serial` type or a generated column has one).
- A `generated always` column is made by the database: only `default` can
  be written into it (and, with `overriding system value`, into an
  identity).
- `update ... set` follows the same rules, and `on conflict ... do update`
  sees the new row as `excluded`. `returning` gives columns as a `select`
  does.

```potion
module Accounts {
    export function add(name: string, age: int, email: Option<string>): Sql {
        return sql"insert into users (name, age, email) values (${name}, ${age}, ${email}) returning id";
    }

    export function rename(id: int, name: string): Sql {
        return sql"update users set name = ${name} where id = ${id}";
    }
}
```

### Grouping and order

Postgres's rules for these are checked too:

- In a query with a `group by`, an aggregate or a `having`, each column
  is in the `group by`, in an aggregate, or of a table whose primary key
  is in the `group by`: `select u.name, count(*) ... group by u.id` is
  fine. An expression counts when it is the same in both places. With a
  `${...}` in it, it is not (each is a parameter of its own): write its
  place, `group by 1`, or its name.
- An aggregate cannot be in a `where` (use `having`), a `join ... on`, a
  `group by`, a `set`, a `returning` or another aggregate; a window
  function cannot be in these, nor in a `having`.
- A number in `group by`, `order by` or `distinct on` is a column of the
  select list, which has that many.
- `select distinct` is ordered by what it selects, and the `order by` of
  a `select distinct on (...)` starts with the expressions of its
  `distinct on`.
- `on conflict (a, b)` needs a primary key, a `unique` constraint or a
  unique index of just those columns; an index with a `where` needs a
  `where` after the columns too.

A function declared in `extern sql` may be an aggregate, which the check
cannot tell: the columns in it need not be in the `group by`.

```potion
// error: `name` is not in the `group by`, and a group can have several values of it
module Wrong {
    export function by_age(): Sql {
        return sql"select name, count(*) from users group by age";
    }
}
```

```potion
// error: an aggregate cannot be in a `where`, which picks rows before they are grouped: use `having`
module Wrong {
    export function busy(): Sql {
        return sql"select user_id from orders where count(*) > 3 group by user_id";
    }
}
```

### Parts

A query with parts merged into it (see [Merging queries](#merging-queries))
is checked each way they can be put together, at most 64 ways, and all of
them must give the same columns. A literal is a part when it is written in
the `${...}` (also chosen there with `?:` or `match`), or when it is the
value of a `const` of the same function that is used only in `${...}`s: it
is checked where it is merged. Every other literal is a whole query. So a
part returned from a function, kept in a `let`, or used elsewhere is
checked as a statement, which it is not: write it as `unchecked sql"..."`.

A merge the check cannot follow, a `Sql` parameter, a call or a `let`, is
an error: which statement the query makes cannot be told. Write its parts
in the query or in a `const`, or write the query (or one of its parts) as
`unchecked sql"..."`, which is then not checked:

```potion
// error: Potion cannot tell which statement this query makes, so it cannot check it against the schema: the part merged here is the parameter `order`
module Lists {
    export function people(order: Sql): Sql {
        return sql"select id, name from users ${order}";
    }
}
```

```potion
module Lists {
    // A part made elsewhere: neither the part nor the query is checked.
    export function by_name(): Sql -> unchecked sql"order by name";

    export function people(order: Sql): Sql {
        return unchecked sql"select id, name from users ${order}";
    }

    export function named(): Sql -> people(by_name());
}
```

### Functions and types the schema does not make

A function or a type that an extension makes (`create extension pg_trgm`
makes `similarity`), or one of Postgres's own that the check does not
know, is declared in an `extern sql` block, in any file of the project.
Its declarations are for the queries of every file:

```potion
extern sql {
    type inet as string;
    function similarity(a: string, b: string): float;
    function word_similarity(a: string, b: string): Option<float>;
    function uuid_generate_v4(): uuid;
}

module Search {
    export function similar(text: string): Sql {
        return sql"
            select id, name, similarity(name, ${text}) as score
            from users
            where similarity(name, ${text}) > 0.3
            order by score desc";
    }
}
```

- A function's types are Potion types (`int`, `float`, `string`, `bytes`,
  `bool`, `Date`, `DateTime`, `Json`, or a `list<...>` of one) or SQL
  types: Postgres's own (`uuid`, `bigint`, `numeric`), the schema's (an
  enum, a domain), or one declared with `type`. Potion's `int`, `float`
  and `bool` are SQL's `integer`, `double precision` and `boolean`.
- Its result is NULL only when an argument is, unless it is declared
  `Option<...>`: then it can be NULL in any case. An argument is not
  written as an `Option`: any argument can be NULL.
- A function is declared once for each list of argument types it takes. A
  call uses the declaration its arguments fit, by their types (a
  parameter's by its value's Potion type); without a function's result,
  `function refresh();`, it gives nothing to read.
- `type geometry;` declares a SQL type with no Potion type, such as
  PostGIS's `geometry`: it is read and sent as `bytes`, its binary form,
  whatever is in its parentheses (`geometry(Point, 4326)`). With `as
  string` (`type inet as string;`) it is read and sent as its text. A
  type can also have structs (see [Structs for SQL
  types](#structs-for-sql-types)).
- Declaring one of Postgres's own functions that the check knows, a
  function or type the schema makes (a domain's struct, `type email as
  Email;`, is declared), or one of Postgres's types that Potion reads, is
  an error; so is a function declared twice with the same types, a type
  declared twice with the same modifiers, and an `extern sql` block in a
  project without `[sql]`.

The check takes the declarations as they are written: it does not
compare them with a database.

```potion
// error: there is no SQL function `unaccent` in the schema: declare it, as in `extern sql { function unaccent(a: string): T; }`
module Wrong {
    export function plain(): Sql {
        return sql"select unaccent(name) from users";
    }
}
```

```potion
// error: `lower` is one of Postgres's own functions, which Potion checks: it needs no declaration
extern sql {
    function lower(a: string): string;
}

module Wrong {
    export function names(): Sql {
        return sql"select lower(name) from users";
    }
}
```

#### Structs for SQL types

A struct that implements `SqlValue` (see [Structs in
columns](#structs-in-columns)) can be the type of a column: `extern sql`
declares it for a type, `type email as Email;` for a domain of the
schema, or for the columns of some modifiers of a declared type, `type
geometry(Point) as Point;`. A column of such a type then takes those
structs, and the form they are stored as.

```sql
-- file: migrations/003_places.sql
create extension if not exists postgis;

create domain email as text check (value like '%@%');

create table places (
    id bigint generated always as identity primary key,
    owner email not null,
    at geometry(Point, 4326) not null,
    area geometry(Polygon),
    shape geometry
);
```

```potion
// PostGIS's binary form, made and read by an Erlang module of the
// project (src/wkb.erl).
extern module wkb {
    function point(lon: float, lat: float): bytes;
    function read_point(raw: bytes): Result<(float, float), string>;
}

struct Point(lon: float, lat: float): SqlValue<bytes> {
    export function to_sql(p: Point): bytes -> wkb.point(p.lon, p.lat);
    export function from_sql(raw: bytes): Result<Point, string> -> match (wkb.read_point(raw)) {
        Ok((lon, lat)) -> Ok(Point(lon, lat)),
        Error(why) -> Error(why),
    };
}

struct Email(text: string): SqlValue<string> {
    export function to_sql(e: Email): string -> String.lower(e.text);
    export function from_sql(raw: string): Result<Email, string> -> Ok(Email(raw));
}

extern sql {
    type geometry;
    type geometry(Point) as Point;
    type email as Email;
}

module Places {
    export function add(owner: Email, at: Point): Sql {
        return sql"insert into places (owner, at, shape) values (${owner}, ${at}, ${at})";
    }
}
```

- A column whose modifiers start with those of a declaration takes its
  struct: `geometry(Point, 4326)` takes a `Point`, and the longest
  declared modifiers win. Their case does not matter.
- A column of the type without modifiers, as `shape` here, takes any
  struct declared for the type (a value read back will be checked by the
  struct's `from_sql`). A column whose modifiers have no struct, as
  `geometry(LineString)`, takes none.
- The form a column is stored as fits it too: `bytes` for a `geometry`,
  `string` for the `email` domain (whose struct is stored as its type is).
  A column of a domain of the type, `create domain spot as
  geometry(Point, 4326)`, takes what its type takes.
- Another struct is an error, even one stored as the same form, and so
  is a `SqlValue<bytes>` value, which may be any struct.
- The type of a declaration with modifiers is declared too, as `type
  geometry;` (its structs are stored as it is, here as `bytes`). A
  declaration without modifiers, `type ltree as Path;`, declares the type
  itself, stored as its struct is (`bytes` or `string`).
- A struct is named as its file means it (its namespace, its `use`s); in
  a file of extern declarations alone, by its full name, `Shop.Email`. It
  takes no type arguments.
- A type and its modifiers are declared once; the same struct may be
  declared for several. The schema's enums, which take a struct of their
  values (`SqlValue<#free | #pro>`) where their values go, and Postgres's
  own types, where a struct goes as its `Raw` does, have no structs.

```potion
// error: here the query wants `geometry(Point, 4326)`, which is `Shape` in Potion (or `bytes`, as it is stored)
struct Shape(wkb: bytes): SqlValue<bytes> {
    export function to_sql(s: Shape): bytes -> s.wkb;
    export function from_sql(raw: bytes): Result<Shape, string> -> Ok(Shape(raw));
}

struct Line(wkb: bytes): SqlValue<bytes> {
    export function to_sql(l: Line): bytes -> l.wkb;
    export function from_sql(raw: bytes): Result<Line, string> -> Ok(Line(raw));
}

extern sql {
    type geometry;
    type geometry(point) as Shape;
}

module Wrong {
    export function move(line: Line): Sql {
        return sql"update places set at = ${line}";
    }
}
```

### What the check cannot follow

Postgres's SQL is large. An expression, a function or a clause the check
does not follow is an error that says so: if Postgres takes it, write the
query as `unchecked sql"..."`, which is not checked against the schema (its
values are still parameters). A query is one `select`, `insert`, `update`,
`delete`, `with` or `values` statement: other statements belong in the
schema's files.

```potion
// error: there is no column `nmae` in `users` (did you mean `name`?)
module Wrong {
    export function names(): Sql {
        return sql"select nmae from users";
    }
}
```

```potion
// error: this parameter is `string`, and here the query wants `integer`, which is `int` in Potion
module Wrong {
    export function older(age: string): Sql {
        return sql"select id from users where age > ${age}";
    }
}
```

```potion
// error: Postgres cannot tell the type of this parameter from where it stands
module Wrong {
    export function by_tier(tier: Option<#free | #pro>): Sql {
        return sql"select id from users where ${tier} is null or tier = ${tier}";
    }
}
```

```potion
// error: `users.name` is `not null`, and this parameter can be NULL (it is an `Option`)
module Wrong {
    export function add(name: Option<string>, age: int): Sql {
        return sql"insert into users (name, age) values (${name}, ${age})";
    }
}
```

## Running queries

A database is an [extern server](language.md#extern-servers) that
implements the lib's `SqlDatabase`: a database package gives one, for its
pool of connections, and the program runs it under a supervisor. Each such
server has four calls:

- `all<T>(query)` gives `Result<list<T>, SqlError>`, a `T` for each row;
- `one<T>(query)` gives `Result<Option<T>, SqlError>`, for a query of at
  most one row (more raises);
- `run(query)` gives `Result<int, SqlError>`, how many rows the statement
  read or wrote;
- `transaction(work)` runs `work` in a transaction (see
  [Transactions](#transactions)).

```potion
// A database package's server, here over a made-up library `pool` (see
// "A database package" below).
extern module pool {
    unchecked function start_link(name: atom, url: string): Result<pid<void>, string>;
    unchecked function query(connection: unknown, text: string, params: list<unknown>): Result<SqlRows, SqlError>;
    unchecked function transaction(connection: unknown, work: Fn<unknown, Result<unknown, unknown>>): Result<unknown, unknown>;
}

extern server Database(url: string): SqlDatabase {
    function start(state: Database, name: atom): Result<pid<void>, string> -> pool.start_link(name, state.url);

    export function query(connection: unknown, text: string, params: list<unknown>): Result<SqlRows, SqlError> ->
        pool.query(connection, text, params);

    export function transaction(connection: unknown, work: Fn<unknown, Result<unknown, unknown>>): Result<unknown, unknown> ->
        pool.transaction(connection, work);
}

struct User(id: int, name: string, email: Option<string>, tier: #free | #pro);

supervisor App {
    Database(url: Env.require("DATABASE_URL")) as Db;
}

module Users {
    export function adults(min: int): Result<list<User>, SqlError> {
        return App.Db.all<User>(sql"select id, name, email, tier from users where age >= ${min}");
    }

    export function count(): Result<int, SqlError> {
        const n = App.Db.one<int>(sql"select count(*) from users")?;
        return Ok(n ?? 0);
    }

    export function rename(id: int, name: string): Result<int, SqlError> {
        return App.Db.run(sql"update users set name = ${name} where id = ${id}");
    }
}
```

### Reading rows

- **A struct** is read from the columns of its fields' names: `select id,
  name` fills `User(id: ..., name: ...)`. The order of the columns does
  not matter, and columns no field names are left out. A field with a
  default takes it when the query gives no column of its name.
- **Another type**, such as `int`, a struct that implements `SqlValue` or
  an `Option<string>`, is read from a query of one column: `one<int>(sql"
  select count(*) from users")`.
- A field's type is the column's Potion type (see [Types](#types)), or a
  struct that implements `SqlValue` for it, read by its `from_sql`; for
  a column that can be NULL (see [NULL](#null)) it is an `Option`. A
  column that cannot be NULL may be read as an `Option` too. An enum's
  column is read as atom literals that take all of its values, or as a
  `string`. A column of a type with structs declared in `extern sql` is
  read as one of those structs (the one `T` names) or as the form it is
  stored as.
- The compiler writes the reader for `T` at each call, as it does for
  `Json.decode<T>`. `T` is a concrete type: not a type parameter.
- **When the query is written in the call**, `App.Db.all<User>(sql"...")`,
  its columns are checked against `T` when the program is built: a field
  with no column of its name, two columns of that name, or a column of
  another type is an error. A column that no field reads needs no Potion
  type, and neither does one of a query given to `run`: `run(sql"update
  ... returning created")` with a `timestamp` column builds.
- **Otherwise** (a query that a function gives, or an `unchecked
  sql"..."`), the rows are checked when they are read. A value that does
  not fit, a missing column, or a `from_sql` that gives an `Error` makes
  the call give `Error((#read, "..."))`, which names the column.

```potion
// error: this query gives no column `email` for the field `email` of `User`
extern module pool {
    unchecked function start_link(name: atom): Result<pid<void>, string>;
    unchecked function query(connection: unknown, text: string, params: list<unknown>): Result<SqlRows, SqlError>;
    unchecked function transaction(connection: unknown, work: Fn<unknown, Result<unknown, unknown>>): Result<unknown, unknown>;
}

extern server Database(): SqlDatabase {
    function start(state: Database, name: atom): Result<pid<void>, string> -> pool.start_link(name);
    export function query(connection: unknown, text: string, params: list<unknown>): Result<SqlRows, SqlError> -> pool.query(connection, text, params);
    export function transaction(connection: unknown, work: Fn<unknown, Result<unknown, unknown>>): Result<unknown, unknown> -> pool.transaction(connection, work);
}

struct User(id: int, name: string, email: Option<string>);

module Wrong {
    export function all(db: server<Database>): Result<list<User>, SqlError> {
        return db.all<User>(sql"select id, name from users");
    }
}
```

### Transactions

```potion
extern module pool {
    unchecked function start_link(name: atom): Result<pid<void>, string>;
    unchecked function query(connection: unknown, text: string, params: list<unknown>): Result<SqlRows, SqlError>;
    unchecked function transaction(connection: unknown, work: Fn<unknown, Result<unknown, unknown>>): Result<unknown, unknown>;
}

extern server Database(): SqlDatabase {
    function start(state: Database, name: atom): Result<pid<void>, string> -> pool.start_link(name);
    export function query(connection: unknown, text: string, params: list<unknown>): Result<SqlRows, SqlError> -> pool.query(connection, text, params);
    export function transaction(connection: unknown, work: Fn<unknown, Result<unknown, unknown>>): Result<unknown, unknown> -> pool.transaction(connection, work);
}

module Accounts {
    export function birthday(db: server<Database>, id: int): Result<int, SqlError | string> {
        return db.transaction((tx): Result<int, SqlError | string> -> {
            const n = tx.run(sql"update users set age = age + 1 where id = ${id}")?;
            if (n == 0) {
                return Error("no such user");    // rolled back
            }
            return Ok(n);
        });
    }
}
```

- `work` takes the server, `tx`, of the same type as `App.Db`: its calls
  run in the transaction. It gives a `Result<T, E>`: `Ok` commits, and an
  `Error` rolls back, as does a `raise`, which goes on after it.
- The call gives `Result<T, E | SqlError>`: a commit can fail on a
  constraint too. `?` needs the lambda's return type, as in
  `(tx): Result<int, SqlError> -> ...`.
- In the transaction, every query on that server in the same process runs
  in it, `App.Db.all(...)` too: the process keeps the transaction's
  connection while `work` runs. A process that `work` starts does not.
  A transaction in a transaction is as the package makes it.

### Any database

`SqlDatabase` is also the type of a database whose package the code does
not know. `App.Db` goes wherever a `SqlDatabase` is expected (a parameter,
a struct's field, a list), and the value has the same four calls, checked
in the same way. So a package can keep something in the program's database, in a table of
its own:

```sql
-- file: counters.sql
create table counters (name text primary key, n bigint not null);
```

```potion
struct Counters(db: SqlDatabase) {
    export function up(c: Counters, name: string): Result<int, SqlError> -> c.db.transaction((tx): Result<int, SqlError> -> {
        tx.run(sql"update counters set n = n + 1 where name = ${name}")?;
        const n = tx.one<int>(sql"select n from counters where name = ${name}")?;
        return Ok(n ?? 0);
    });
}
```

- The program writes `Counters(App.Db)`. In a transaction of `App.Db`, the
  queries of `Counters` run in it too: it is the same database.
- A package's queries are checked against the schema of its own `[sql]`,
  not the program's: it ships a schema with the tables it uses, and its
  README tells the program to add them to its migrations.
- A database that is not running raises, as a query on `App.Db` does.

### Errors

A `SqlError` is `(#unique | #foreign_key | #not_null | #check |
#exclusion | #read, string)`:

- a constraint that fails, with its name: `(#unique, "users_email_key")`,
  or for `#not_null` the column's;
- `#read`: a row that does not fit `T` when the program runs (see
  [Reading rows](#reading-rows)).

Any other failure raises: SQL the database does not take, a lost
connection, a timeout. A query of `one` that gives two rows raises too.

### A database package

[potion_postgres](https://github.com/potion-lang/postgres) is one, for Postgres.

A package implements `SqlDatabase` (lib/Core/SqlDatabase.potion) for its
server, with the library's pool as the server's process:

```text
interface SqlDatabase for T {
    function query(connection: unknown, text: string, params: list<unknown>): Result<SqlRows, SqlError>;
    function transaction(connection: unknown, work: Fn<unknown, Result<unknown, unknown>>): Result<unknown, unknown>;
    function migration_transaction(connection: unknown, work: Fn<unknown, Result<unknown, unknown>>): Result<unknown, unknown> -> T.transaction(connection, work);
}
struct SqlRows(columns: list<string>, rows: list<list<unknown>>, count: int);
```

- `connection` is the server's value, the name the pool is registered
  under, or in a transaction what the package gave `work`.
- **`query`** takes the text with `$1`, `$2`, ... and the values of the
  parameters, in order: `int`, `float`, `string`, `bytes`, `bool`, `Date`,
  `DateTime`, `Json`, lists of those (arrays) and `#none` (NULL), as the
  program's `to_sql`s give them. It gives the columns' names, the rows
  (each a list of values in the order of the columns) and how many rows the
  statement read or wrote. A value is given as its Potion type is: an
  `int`, a `float`, a `string` (also `numeric` as its digits, `uuid` as its
  text and an enum's label), `bytes`, a `bool`, a `Date`, a `DateTime`, a
  `Json`, a list for an array, and `#none` for NULL. A constraint that
  fails is an `Error` with its kind and name; anything else raises.
- **`transaction`** runs `work` in the calling process, in a transaction,
  with the connection its queries go through. `Ok` commits and is given;
  an `Error` rolls back and is given; a raise rolls back and is raised
  again. A commit that fails on a constraint is an `Error` of a `SqlError`.
- **`migration_transaction`** is the transaction of one file of [`potion
  migrate`](#applying-the-schema-potion-migrate): `transaction` unless the
  package writes its own, as one that drops its time limit, since a
  migration may take long.
- **`Sql.declared_types()`** gives the SQL types that the `extern sql`
  blocks of the program and its packages declare, each once, by the name
  Postgres keeps (`pg_type.typname`: no schema, no modifiers), with
  `#bytes` when their values travel in the type's binary form and
  `#string` otherwise: `[("geometry", #bytes), ("inet", #string)]` for
  `type geometry;` and `type inet as string;`. A type declared for a
  struct is `#bytes` when the struct's `SqlValue` is `bytes`. A package
  reads it in its server's `start` (to tell its client which types come
  in their binary form), as it cannot see the program's declarations; it
  is `[]` outside a project.
- The server exports no `all`, `one` or `run` of its own, and only extern
  servers implement `SqlDatabase`. The program cannot call its `query`
  (`App.Db.query(...)` is an error: the text would go past `sql"..."` and
  its check). Its other exported functions are called as an extern
  server's are, with the name: in a transaction too, they do not get the
  transaction's connection.

## Applying the schema: `potion migrate`

```toml
[project]
name = "shop"

[sql]
dialect = "postgres"
schema = "migrations"
migrate.database = "App.Db"   # only with several database entries
```

```bash
potion migrate                 # in the project
bin/shop migrate               # in a release (`potion release`)
```

- The schema's files are the migrations, applied in name order. Each runs
  once: a file already applied is left alone, and a new one (`003_tags.sql`)
  is applied at the next run. There are no down files.
- They go to the database entry of the program's supervisors, an extern
  server that implements `SqlDatabase` (`Postgres(url: ...) as Db;` in
  `supervisor App`), so the connection settings are written once. Only
  that entry starts, with the `config` function, the `.env` files and the
  Hex packages' applications before it; the rest of the application does
  not. With several entries, `migrate.database` names the one (`"App.Db"`,
  the supervisor and the entry's name); a name that is no entry is an
  error when the program is built. One schema per project.
- A table `potion_migrations` (made if it is not there) keeps each applied
  file's name, the MD5 of its text and when it was applied.
- **Each file is one transaction**: its statements, then its row in
  `potion_migrations`. A statement that fails rolls the file back, stops
  the run with the file, the line and why, and leaves the files before it
  applied. Statements that Postgres does not run in a transaction, such as
  `create index concurrently`, cannot be in a migration yet.
- **A file is sent a statement at a time**, split at its `;`s; strings,
  quoted names, `$$` bodies, a SQL function's `begin atomic ... end` body and comments stay whole, and comments between
  statements are not sent.
- **A file applied and changed since** stops the run before anything is
  applied: a migration stays as it ran, so the change goes in a new file
  (or is undone). A file applied before and no longer in the folder is
  noted and left alone.
- **With `POTION_MIGRATE_STRICT=true`** in the environment, a file applied
  before and no longer in the folder is an error, and nothing is applied:
  for CI, where a schema made anew must be the one that grew. `1` is the
  same as `true`; not set, empty, `false` and `0` leave it off, and anything
  else is an error.
- **Two runs at once** (two machines deploying) do not apply a file twice:
  each file's transaction first locks `potion_migrations`, so the second
  run waits, then finds the file applied and goes on.
- **A file is one transaction, so it cannot end one**: `begin`, `commit`,
  `rollback`, `savepoint` and the like in a schema file are an error when
  the program is built. Statements that must be apart go in files of
  their own.
- **A statement that fails** stops with its file and line and why: a
  constraint by its kind and name ("the unique constraint users_email_key
  failed"), anything else as the package raised it, and a deferred
  constraint that fails at the commit says so.
- **One `schema.sql`** is a migration too: applied once, then it cannot
  change. A project that wants to grow its schema moves to a folder, with
  `schema.sql` as its first file under the same name.
- Each file runs in the package's `migration_transaction`, which is its
  `transaction` unless the package writes one without a time limit (see [A
  database package](#a-database-package)); with a package that does not,
  a long migration needs a larger time limit on the entry.
- It works through the entry's `query` and `transaction` only, so any
  database package does.

The [SQL example](../examples/sql) applies its migrations through its
stand-in, which prints each statement: `cd examples/sql && potion migrate`.
