# Generic pure functions

A pure function can have type parameters: `count_if` below takes a list of anything. Rust needs to know the types, so the compiler makes a copy for each type that your pure code uses. `report` needs two of `count_if`, one for `int` and one for `string`. Look for them in `main.rs`, at the bottom.

Ordinary code, such as `main`, runs a generic pure function on the BEAM. To have it run in Rust, call it from a pure function with fixed types, as `report` is.

Constraints such as `<T: number>` do not work in pure functions yet.
