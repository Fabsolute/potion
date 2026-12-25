# SQL queries

Potion writes queries in SQL itself: a `sql"..."` literal is a query, and
its values are parameters, never text. There is no query builder.

What is here now: the literal, its parameters, merging queries, and the
`[sql]` section with the schema. Next come checking each query against the
schema's tables and columns when the program is built, `extern sql` for SQL
types and functions the schema files do not declare, `SqlValue` for
structs stored in a column, and the calls that run queries
(`App.Db.all<User>(sql"...")`). Postgres is the only dialect for now.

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
  as `schema.sql`, relative to potion.toml. The queries will be checked
  against the tables these files make, without a database. The same files
  will be the migrations, with no down files.
- `dialect` is `"postgres"`.
- The files are read when the program is built, statement by statement and
  in order: `create table` (with `if not exists`, `primary key`, `not null`,
  defaults, identity and serial columns, generated columns, `partition
  of`), `alter table` (adding, dropping and renaming columns and the table,
  `set` and `drop not null`, a column's type and default, an added `primary
  key`), `create view` (also `materialized`), `create type ... as enum` and
  `alter type ... add value`, `create domain`, `create function`, and
  their `drop`s. Other statements, such as indexes, extensions, triggers,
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

- `sql"..."` is a value of type `Sql`. It may span lines.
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
| `list<T>` of these | an array: `where id = any(${ids})` |
| `Option<T>` of these | the value, or NULL for `#none` (the atom `none`, which the driver turns into its client's NULL) |
| `Sql` | its text and parameters, merged in (see below) |

Any other type is an error, as is `atom` (it could be any name: give atom
literals, or the text with `Atom.to_string(a)`), an `Option` of an `Option`,
and a type parameter.

```potion
module Search {
    export function by_tier(tier: Option<#free | #pro>): Sql {
        return sql"select id, name from users where ${tier} is null or tier = ${tier}";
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
