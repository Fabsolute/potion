# Union types

`A | B` is a value that is either an `A` or a `B`. `type` gives a type a name.

`match` finds out which one it is, and gives you what is inside. The compiler knows all the members, so it tells you when a case is missing. Add `| Triangle` to `Shape`, with a struct for it, and see what it says.
