# A default: ??

`a ?? b` is the value inside `a`, or `b` when `a` has none: `Map.get(prices, "tea") ?? 0`. It works on an `Option`, on a `Result` and on a type such as `int | #none`.

`b` runs only when it is needed. Several can follow each other, and the first one with a value wins. At the end there may be a `raise`, for a value that has to be there.

`0`, `false` and `""` are values like any other: only `#none` and `Error` count as missing. The reason of an `Error` is lost, so use `match` when you want to know it.
