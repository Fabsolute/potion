# Building lists

A list is cheap to extend at the front and expensive at the back: `[...squares, n]` copies all of `squares` first. In a loop that adds up quickly, so the compiler warns about it.

Put new elements in front and turn the list around once at the end, or say what you mean with a comprehension.

Change `[n * n, ...squares]` to `[...squares, n * n]` and drop the `List.reverse` to see the warning.
