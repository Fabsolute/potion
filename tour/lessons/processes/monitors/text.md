# Monitors

A process that crashes takes nothing else with it. `monitor` tells you when one ends: a `Down(key, reason)` message arrives, with the key you chose.

The reason is `#normal` when the function simply returned, and `(#crash, text)` after an error. Change `watch(4)` to `watch(0)` to see one.
