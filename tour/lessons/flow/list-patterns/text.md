# List patterns

`[first, ...rest]` fits a list with at least one element: `first` is the element and `rest` is the list after it. `[]` fits the empty list, and `[a, b]` a list of exactly two.

With a function that calls itself, this is enough to walk any list.

A call in the last position, as in `count` below, does not use up the stack, so the list can be as long as you like.
