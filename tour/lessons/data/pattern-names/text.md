# Patterns of one name

Like functions, patterns with the same name are different patterns when they take different numbers of values. `Rect(2)` has one, so it is the square, and `Rect(2, 3)` is the rectangle.

A `match` needs a case for each, as they are different shapes. Remove one, and the program no longer compiles.

The lib does this too: `Ok(value)` is a success with a value, and `Ok()` is one without.
