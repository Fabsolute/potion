# Named patterns: pattern

Small unions are often tuples with an atom in front, such as `(#circle, 2.0)`. A `pattern` gives such a shape a name, which then works in three places: to build the value, to take it apart, and as a type.

It is only another spelling. `Circle(2.0)` and `(#circle, 2.0)` are the same value.

`Ok` and `Error`, which you will meet soon, are patterns of the lib.
