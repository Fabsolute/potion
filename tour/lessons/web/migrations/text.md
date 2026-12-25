# potion migrate

The files of your schema are also its history. `[sql]` in `potion.toml` names their folder, and the compiler reads them in order to know your tables:

```toml
[sql]
dialect = "postgres"
schema = "migrations"
```

A change is a new file, as `002_email.sql` here. `potion migrate` applies the files that the database does not have yet, each in a transaction of its own; on a server, `bin/shop migrate` does the same.

Remove the second file, and the query no longer compiles.
