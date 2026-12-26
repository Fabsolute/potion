# SqlDatabase

`SqlDatabase` is the type of a database when the code does not care which package runs it. `App.Db` can be given wherever one is expected, and `all`, `one`, `run` and `transaction` work on it.

A package uses this to keep its own table in your database. Here `Counter` could come from one: your program only hands it `App.Db`.
