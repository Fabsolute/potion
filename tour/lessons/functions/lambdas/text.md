# Lambdas

A function can be stored in a variable, passed to another function and returned from one. Its type is written with `Fn`: the types of its parameters, then of its result. `Fn<int, int>` takes an `int` and gives an `int`. A function type with more than three parameters is written with an arrow and gets a name: `type Handler = (int, string, bool, float) -> int;`.

A lambda is a function without a name: `x -> x * 2`. Parentheses stand around several parameters, none, or one with a type: `(a, b) -> a + b`, `(x: int) -> x * x`. It can read the variables around it. When the compiler knows which function type is expected, the parameter types can be left out. A variable that is assigned again later is read as `n as const`, its value at that moment.

A named function is used as a value by writing its name without parentheses.
