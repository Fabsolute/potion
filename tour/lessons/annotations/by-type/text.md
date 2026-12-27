# annotations<V, Field, T>()

The annotations of fields belong to the struct, not to one value of it. So `annotations` needs no value here: the struct is the last type argument, and the parentheses stay empty.

`T` can also be a type parameter. `Table.columns<T>()` works for every struct, and the call says for which one: `Table.columns<User>()`. It has to be `inline`, because the compiler reads the annotations and must know the struct. A struct without such annotations gives an empty list.

What is left in the program is the finished list. Open `main.erl` at the bottom to see it.
