# Monitors

A process that crashes takes nothing else with it. `monitor` tells you when one ends: a `(#down, key, reason)` message arrives, with the key you chose.

The reason is `#normal` when the function simply returned, and `(#crash, text)` after an error. Give `main` zero people to see one.
