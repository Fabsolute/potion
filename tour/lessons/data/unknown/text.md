# Unknown

`unknown` is the type of a value you know nothing about yet, such as a message from another program. Any value fits it, but you cannot do anything with it before you have looked.

`match` looks: a typed pattern like `n: int` is checked when the program runs. `Unknown.to<T>` checks a whole value at once, down to every element of a list, and gives a `Result`.

Try `v + 1` in `describe`: it does not compile.
