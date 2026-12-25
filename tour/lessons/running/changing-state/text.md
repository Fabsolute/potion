# When the state changes

New code often wants a different state. For the simple cases there is nothing to do: a field that stays keeps its value, a new field gets its default, and a removed field is dropped.

A field whose type changes is another matter: no rule can turn `"3 cups"` into a number. Such a server starts again from its first state, and the message says so. The next lesson shows how to keep it.

In version 0.2, make `cups` a `float = 0.0` (in `sell` too) and see what happens to the two cups.
