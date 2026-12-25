# Union types

`A | B` is a value that is either an `A` or a `B`. `type` gives a type a name.

A union has to be taken apart with `match` before you can use what is inside. The compiler knows all the members, so it tells you when a case is missing. Add `| Triangle` to `Shape`, with a struct for it, and see what it says.
