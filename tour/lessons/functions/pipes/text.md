# The pipe: |>

`x |> f(y)` is `f(x, y)`: the pipe passes the value on its left as the first argument of the call on its right. Steps then read in the order they happen.

When the value belongs somewhere else, put `_` there: `2 |> List.take(numbers, _)`.

The lib's functions take their data first, so they all chain.
