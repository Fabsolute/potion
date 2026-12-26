# Narrowing and ??=

After a check, a variable has the type that is left. `port` starts as `int | #none`, and once an `if` has sent the `#none` away, it is an `int` you can count with. This works on both sides of `c ? a : b`, after `&&` and `||`, and in comprehensions.

`port ??= 80;` gives a value to a variable, a field or a key that is `#none`, and leaves any other value alone. After it, the `#none` is gone from the type too.

`#none` is not special here: in `twice`, the first arm takes `#idle` and `#busy`, so `n` is an `int` in the second.

Take the `if` out of `next`, and the compiler refuses `port + 1`, as `port` may still be `#none`. An `Option` narrows as well, but its value stays in `Ok(...)`.
