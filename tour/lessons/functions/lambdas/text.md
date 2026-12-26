# Lambdas and Fn

A lambda is a function without a name: `x -> x * 2`. One parameter needs no parentheses. They stay around several, around none, and around one with a type: `(a, b) -> a + b`, `() -> 1`, `(x: int) -> x * x`.

You can leave the types out when the compiler knows which function is expected, as in `twice(x -> x - 1, 0)`. `square` stands alone, so it has to say `int`.

A function's type is written with `Fn`: the types of its parameters, then that of its result. `Fn<int, int>` takes an `int` and gives one, and `Fn<int>` takes nothing. With more than three parameters, use an arrow and give the type a name: `type Handler = (int, string, bool, float) -> int;`.

A lambda can read the variables around it, as `factor` in `multiply_by`. A named function is a value too: write its name without parentheses.
