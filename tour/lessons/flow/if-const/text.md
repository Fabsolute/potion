# If with a pattern

When only one case matters, `if (const pattern = value)` is shorter than a `match`. The block runs if the pattern fits, and only there do its names exist.

It can have an `else`, and more `else if` branches with patterns or plain conditions.
