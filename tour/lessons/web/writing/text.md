# insert, update and NULL

Queries that write are checked as well. An `insert` has to give every column that is `not null` and has no default, and each value has to fit its column.

A column that may be NULL takes and gives an `Option`: `#none` is NULL. `returning` gives columns back, as a `select` does.

Leave out `name` in the `insert` and run it.
