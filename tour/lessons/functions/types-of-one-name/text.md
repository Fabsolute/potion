# Types of one name

Several `type`s can share a name when they take different numbers of type arguments. `Page<string>` below is the first one, and `Page<string, string>` the second.

The first is written with the second here: a page counts with an `int` unless you say something else. The built-in `Fn` works the same way: `Fn<int>`, `Fn<int, int>` and `Fn<int, int, int>` are three declarations.
