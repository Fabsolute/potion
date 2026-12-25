# Pure functions

A `pure function` only computes: it may not print, send messages, or call anything that is not pure. The compiler checks that.

In return it is compiled to native code, through Rust, and loaded into the BEAM. `main.rs`, at the bottom, shows that Rust. For heavy calculations that can be a few times faster, and the call looks the same.

The tour's server runs pure functions as ordinary BEAM code. On your own machine, `potion build` makes the native version.
