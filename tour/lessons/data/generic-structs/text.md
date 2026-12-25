# Generic structs

A struct can take type parameters. `Page<string>` holds strings and `Page<int>` numbers, and the compiler works out which from the values you give.

The struct's functions write the parameters themselves: `function size<T>(page: Page<T>)`.
