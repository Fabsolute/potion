# Lambdas in pure functions

`List.map` with a lambda works in a pure function too, and so do your own pure functions that take or return a function. A lambda in pure code may only call pure code: put `IO.println` into one to see the message.

A function never crosses from the BEAM to Rust. So `count_if` runs in Rust when a pure function calls it, as `report` does. When `main` calls it, it runs on the BEAM, and there it takes any function.

Native code is not always the faster one. Bringing a list into Rust and back takes time for each element. With one small step per element, as here, ordinary functions are quicker; from about ten steps on, Rust wins. When in doubt, measure.
