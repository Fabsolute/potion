# Defer

`defer` runs a call when its block ends, however that happens: at the end, by `return`, by `?` or by an error. Write the cleanup next to the thing it cleans up.

Several `defer`s run in reverse order.
