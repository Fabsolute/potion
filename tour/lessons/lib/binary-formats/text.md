# Binary formats

The pieces of `bytes[...]` can have any size: `u4` is half a byte, `i32` a number with a sign, `f64` a float. `le` at the end means that the smallest byte comes first, as in `u32le`.

Text and plain numbers in a pattern have to be there exactly. That is how the first bytes of a file tell what it is.
