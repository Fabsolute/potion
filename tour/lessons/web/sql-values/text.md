# Your own types in queries

A struct that implements `SqlValue` can go into a query and come out of one. `to_sql` gives what the column stores, and `from_sql` reads it back, or says why it cannot.

So an `Email` is an `Email` everywhere in your program, and a piece of text only in the database. The check still holds: an `Email` does not fit the column `age`.
