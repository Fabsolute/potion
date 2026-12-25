# Data in pure functions

Pure functions take more than numbers: strings, lists, tuples, structs, `match`, `?` and JSON all become Rust. Each type gets a Rust type of its own, as `main.rs` at the bottom shows.

A whole module can be pure, with `pure module`. Maps, lambdas and streams do not work in pure functions yet, and the compiler says so.

An `int` still has no limit: Rust counts in 64 bits, and the BEAM takes over when a number does not fit.
