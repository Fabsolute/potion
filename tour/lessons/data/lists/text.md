# Lists

A `list<T>` holds any number of values of one type. `...` puts the elements of one list into another.

Adding at the front, `[0, ...xs]`, is fast and copies nothing. A list has no `xs[0]`: use `List.first`, `List.nth` or a pattern.

The `List` module has much more: `map`, `filter`, `reduce`, `sort_by`, `zip`, `sum`, ...
