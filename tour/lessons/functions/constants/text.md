# Constants: const in a module

A `const` in a module, outside its functions, is a value that every function there can use. Its name is in capitals. With `export`, other modules use it too, as `Sizes.LARGE`.

The compiler works out the value, so it can be made of other constants, but it cannot call a function. It has no cost when the program runs.

A constant works in patterns, in ranges such as `1..SMALL` and as a default. In a pattern, a name in capitals is always a constant: a typing mistake is an error, not a new variable. Try `LARG`.

Structs and servers can have constants as well.
