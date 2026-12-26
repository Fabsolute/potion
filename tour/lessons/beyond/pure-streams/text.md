# Streams in pure functions

Streams work in pure functions as everywhere: they can be endless, and only what is asked for is made. `for` also goes over a struct of your own, when its `iterate` is a `pure function`.

A stream holds functions, so it stays on its side, like a lambda. `first_primes` runs in Rust, because a number goes in and a list comes out. A pure function that takes or returns a stream runs in Rust only when pure code calls it.

Each element passes through every step by itself, and that costs more in Rust than on the BEAM. It pays off only when there is much to calculate for each element.
