# Map patterns

`const {tea, coffee: c} = menu;` takes a map apart: `tea` gets the value of the key `#tea`, and `c` that of `#coffee`. The map may have more keys.

Patterns nest, and work in parameters and in `match` too. There, a map without the key does not fit, and the next arm is tried. `...others` is the rest of the map.
