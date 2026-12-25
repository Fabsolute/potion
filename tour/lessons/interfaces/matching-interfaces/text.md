# Matching an interface

A `Shape` can be any struct that implements it. `match` and clauses can still ask which one it is, by the name of the struct.

New structs can always come along, so the last case has to be `_`.
