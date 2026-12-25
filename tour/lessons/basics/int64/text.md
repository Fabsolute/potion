# int64 and casts

`int64` is a whole number of exactly 64 bits, as databases and binary formats have them. A result that does not fit raises an error; nothing wraps around.

An `int64` becomes an `int` by itself. The other way needs a cast, `(int64) n`, because the number may be too big. `(int) x` and `(float) n` are the other casts.

`try` turns the error into a value here. A later lesson is about it.
