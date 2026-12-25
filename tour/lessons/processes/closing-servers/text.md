# idle_timeout and terminate

`idle_timeout`, behind an entry of a supervisor, closes a server that nobody has used for that many milliseconds. It is for servers that are opened per key: a cart nobody touches goes away and leaves no memory behind.

`terminate` runs when the server ends, with the last state and the reason: `#normal` when it closed because it was idle, `#shutdown` when it was stopped, `Crash(why)` after an error.

The next use of `App.Cart("ada")` opens a new cart.
