# Numbers

An `int` is a whole number of any size: it never overflows. A `float` has a decimal point.

`/` between two `int`s gives an `int`, without the remainder; `%` is the remainder. Digits may be grouped with `_`.

An `int` becomes a `float` by itself where a `float` is expected. The other way needs a cast, `(int) x`, which cuts off the decimals. `Float.round` rounds instead.
