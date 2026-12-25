# Option

Potion has no `null`. A value that may be missing is an `Option<T>`: either `Ok(value)` or `#none`. The type makes you look before you use it.

`Ok(4)` is a short name for the tuple `(#ok, 4)`, and that is how it is shown below.

`??` gives a default for a missing value, and `Option.map` changes the value if there is one.
