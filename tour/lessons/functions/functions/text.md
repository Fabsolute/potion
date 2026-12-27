# Functions

A function lists its parameters with their types, and then the type it returns, which the next lesson leaves out. Every path through it must return a value.

A body that is only one value can be written after `->`, without `return`.

Functions are private to their module. `export` lets other modules call one, as in `Kitchen.brew(...)`. A file holds one module, so everything in this tour is in `Main`, but `String.upper` and the others are ordinary exported functions.
