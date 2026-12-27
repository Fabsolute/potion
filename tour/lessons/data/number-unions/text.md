# Either int or float: number

`number` is the lib's name for `int | float`. Most unions cannot be calculated with until `match` has taken them apart, but with this one you can: `+`, `-`, `*`, `/` and the comparisons work on it as it is.

Each value stays what it is, so `half(7)` is 3 and `half(7.0)` is 3.5. A `list<number>` holds both kinds, and `List.sum` of it is a `number`.

`<T: number>` is something else: `T` is one kind of number, and the function gives back the kind it took. `double` of an `int` is an `int`, so it fits in `cups`. `half` promises only a `number`. Try `half(4)` there.

`%` is only for integers, as a `number` may be a `float`.
