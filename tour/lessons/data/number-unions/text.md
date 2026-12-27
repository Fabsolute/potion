# Numbers that are either: int | float

A union cannot be calculated with until `match` has taken it apart. `int | float` is the exception: `+`, `-`, `*`, `/` and the comparisons work on it as it is.

Each value stays what it is. Two integers give an integer, so `half(7)` is 3. As soon as one of them is a float, so is the result.

Comparing goes by the value: `1` equals `1.0`. `%` is only for integers. Try `x % 2` in `half`.
