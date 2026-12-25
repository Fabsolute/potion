# Inline functions

An `inline function` is copied into every place that calls it, so the call itself costs nothing. It suits small functions that only wrap another one.

It behaves like any other function: arguments are evaluated once, and `return` leaves only the inlined body. It can be passed as a value too.

`main.erl`, at the bottom, shows the difference: there is no function `clamp` in it, only its body, where the calls were.
