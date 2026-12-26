# Function types with ...

`Fn<..., string, string>` is any function whose last parameter is a `string` and that returns one. What comes before does not matter. So functions with different parameters fit in one list.

Such a function can be stored and passed on, but Potion code cannot call it: the type does not say what to pass. That is for a library that finds out while the program runs. Here Erlang makes the call; the other tab has its declaration, and a later lesson explains it.

Add `String.length` as a command: it returns an `int`, so it does not fit.
