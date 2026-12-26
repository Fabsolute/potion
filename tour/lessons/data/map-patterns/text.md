# Map patterns

`const {tea, coffee: c} = menu;` takes a map apart: `tea` gets the value of the key `#tea`, and `c` that of `#coffee`. The map may have more keys. As in any read, the compiler must know that the keys are there. If it does not, `else` says what to do without them, and `= unchecked menu;` skips the check.

Patterns nest, and work in `match` too. There, a map without the key does not fit, and the next arm is tried. `...others` is the rest of the map.
