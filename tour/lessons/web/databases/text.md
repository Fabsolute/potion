# Running queries

A database is an entry of your supervisor. With the package `potion_postgres`:

```potion
use PotionPostgres;

supervisor App {
    Postgres(url: Env.require("DATABASE_URL")) as Db;
}
```

`App.Db.all<User>(query)` reads each row into a `User`, by the names of its fields. `one` is for at most one row, and `run` tells how many rows changed. `transaction` undoes everything when its function gives an `Error`.

The same check goes on here: a field of `User` with no column, or with the wrong type, does not compile. `potion migrate` applies your schema files to the real database.

There is no database on the tour's server, so a small stand-in answers here: `Database` is what a database package contains.
