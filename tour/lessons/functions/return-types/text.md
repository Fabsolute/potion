# Leaving out the return type

A function's return type may be left out: what it returns tells it, also with `export`. `total` gives a `float`, and `state` gives `#open | #paid`, a union of the two atoms.

A written type still helps: a mistake in the body is then an error there, not where the function is called. Write `: int` after `total(...)` to see.

A function that returns nothing is `void`. But `-> f(x);` returns what `f` gives. Write `: void` to run `f` and drop its value, as `remind` does. Take it away, and `remind` gives a `string`.
