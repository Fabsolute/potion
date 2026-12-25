# Functions as values

A function can be stored in a variable, passed to another function and returned from one. Its type is written like `(int) => int`.

A lambda is a function without a name: `(x) => x * 2`. It can read the variables around it. When the compiler knows which function type is expected, the parameter types can be left out. A variable that is assigned again later is read as `n as const`, its value at that moment.

A named function is used as a value by writing its name without parentheses.
