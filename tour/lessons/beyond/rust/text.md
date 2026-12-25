# Calling Rust

Pure functions become Rust, so they can call Rust as well: functions of the standard library, of a crate, or of `.rs` files in your project. An `extern rust module` declares them.

A crate is one line in `potion.toml`:

```toml
[rust-dependencies]
libm = "0.2"
```

A declaration may have a body in Potion. It runs wherever the Rust function cannot, and it is what you see here: the tour's server has no Rust. On your own machine, `F64.sqrt` is the processor's own square root.
