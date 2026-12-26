# Functions of one name

Functions with the same name are different functions when they take different numbers of arguments. The number in a call picks one: `factorial(5)` runs the first, which calls the second.

Each has its own return type and its own `export`, so a helper can share the name and stay private. Passed as a value, the one that fits is taken: `List.map` calls its function with one argument.

Call `area(1, 2, 3)` to see what the compiler says when none takes that many.
