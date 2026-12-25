# Match

`match` compares a value with patterns, from top to bottom, and gives the value of the first arm that fits. It is an expression, so it can be returned or stored.

A pattern can be a value, a range, several alternatives with `|`, or a shape with names in it. `_` fits everything.

Forgetting a case is a compile error. So is an arm that can never run.
