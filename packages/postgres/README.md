# potion_postgres

Postgres for Potion's [checked SQL queries](https://github.com/Fabsolute/potion/blob/main/docs/sql.md):
a pool of connections that a supervisor runs, on
[Postgrex](https://github.com/elixir-ecto/postgrex).

```potion
use PotionPostgres;

supervisor App {
    Postgres(url: Env.require("DATABASE_URL"), pool_size: 10) as Db;
}

struct User(id: int, name: string, email: Option<string>);

module Users {
    export function adults(min: int): Result<list<User>, SqlError> {
        return App.Db.all<User>(sql"select id, name, email from users where age >= ${min}");
    }
}
```

`App.Db` has the four calls of every Potion database: `all<T>`, `one<T>`,
`run` and `transaction`. [example/](example) is a small shop that uses them.

## Install

It is not on Hex yet. Depend on the folder:

```toml
[dependencies]
potion_postgres = { path = "../potion/packages/postgres" }

[sql]
dialect = "postgres"
schema = "migrations"
```

`potion migrate` (or `bin/<name> migrate` in a release) then applies the
files of `migrations/` to the database. A file must finish within
`timeout`, and so must a run that waits for another one.

It needs Erlang/OTP 29 or newer, as Potion does, and Elixir's Mix to fetch
Postgrex. It is tested with Postgres 16.

## Settings

| Field of `Postgres(...)` | Default | |
|---|---|---|
| `url` | | the database, see below |
| `pool_size` | `10` | how many connections are open: how many queries run at once |
| `timeout` | `15_000` | milliseconds a query, or a whole transaction, may take; then it raises and its connection is closed |
| `binary_types` | `["geometry", "geography"]` | the SQL types read and sent as `bytes` (see [Types](#types)) |

`Postgres.start(url: ...)` starts a pool without a supervisor, for a script
or a test; it ends with the process that started it.

The URL is `postgres://user:password@host:5432/name`. A `/`, `@`, `:`, `#`,
`?` or `%` in the password is percent-encoded (`@` as `%40`). After a `?` may
follow, joined with `&`:

- `sslmode`: `disable` (the default), `require` (encrypted, the server's
  certificate is not checked), `verify-ca`, or `verify-full` (the
  certificate and its name are checked). Use `verify-full` over a network
  you do not control.
- `sslrootcert`: a file with the certificates to trust, instead of the
  system's
- `channel_binding`: `prefer` (the default), `require` or `disable`
- `application_name`, `connect_timeout` (seconds)
- `host`: a folder, for a Unix socket: `postgres:///shop?host=/var/run/postgresql`

Any other setting is an error. What the URL leaves out comes from `PGUSER`,
`PGPASSWORD` and `PGDATABASE`.

A wrong URL stops the supervisor from starting. A database that cannot be
reached does not: the pool logs it and goes on trying, and queries raise
until it connects.

## Types

Values are Potion's, as [docs/sql.md](https://github.com/Fabsolute/potion/blob/main/docs/sql.md#types)
lists them. In particular:

- `numeric` is its exact digits, `"12.50"`; a parameter may also be an `int`
  or a `float`. A `string` that is not a number raises.
- `timestamptz` is a `DateTime`: microseconds are cut to milliseconds.
- `real` has fewer digits than a `float`: `1.1` in a `real` column is read
  as `1.100000023841858`.
- `NaN` and `Infinity` in a float column, `infinity` in a date or a
  `timestamptz`, and dates before the year 0 have no Potion value: reading
  one gives `Error((#read, ...))`.
- JSON's `null` is `#null`, and NULL is `#none`.
- A type declared in `extern sql` `as string` (`type inet as string;`) needs
  nothing more. One declared without (`type geometry;`), which is `bytes`,
  must be in `binary_types`, unless it is PostGIS's `geometry` or
  `geography`. The names count for every pool of the program.

## Errors

A constraint that fails is an `Error` with its name, `(#unique,
"users_email_key")`, or for `#not_null` the column's. Anything else raises,
with Postgres's message: SQL it does not take, a value that does not fit, a
timeout, a lost connection.

## Transactions

```potion
App.Db.transaction((tx): Result<int, SqlError> => {
    tx.run(sql"update accounts set balance = balance - ${n} where id = ${from}")?;
    return tx.run(sql"update accounts set balance = balance + ${n} where id = ${to}");
});
```

- `Ok` commits; an `Error` or a `raise` rolls back.
- After a query of a transaction fails, Postgres takes no other in it. A
  `work` that goes on and gives `Ok` anyway raises: nothing was committed.
- To go on after a query that may fail, run it in a transaction of its own
  inside the first, `tx.transaction(...)`: a savepoint, whose `Error` undoes
  only its own work.
- A constraint that is `deferrable initially deferred` is checked at the
  commit, and its failure is the transaction's `Error`. Postgrex then closes
  that connection, logs it and opens another.

## Tests

```sh
cd packages/postgres && potion test       # no database needed
cd packages/postgres/db_tests && ./run.sh postgres://postgres:secret@localhost:5432/potion_test
```

The second drops and makes again the schema `public` of the database it is
given, which must have PostGIS available.
