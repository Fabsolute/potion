# Transactions

`transaction` runs several queries as one: either all of them count, or none does. The function gets `tx`, which is used like `App.Db`.

`Ok` keeps the changes. An `Error` undoes them, also one that `?` passes on, and so does a `raise`.

The stand-in for a database says what it would do. Here it finds the accounts 1 and 2, but no account 9.
