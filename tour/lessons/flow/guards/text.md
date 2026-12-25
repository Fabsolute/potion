# Guards, and == and as in patterns

`if` after a pattern adds a condition, called a guard.

- `"user:" + id` fits a string that starts with `user:`, and `id` is the rest.
- `==home` fits a value equal to the variable `home`.
- `pattern as name` also names the whole value.
- `n: int` picks a member of a union by its type.
