# SQL

`sql"..."` is a query. What you put in it with `${...}` does not become text: it is sent to the database apart from the query, as `$1`, so nobody can smuggle SQL in through a name.

The compiler reads your schema, the `create table` files of your project, and checks every query against it when it builds. A misspelled column or a comparison of the wrong types never gets to run.

Change `name` to `nam` in the query and run it.
