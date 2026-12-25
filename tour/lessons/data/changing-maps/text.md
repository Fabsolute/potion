# Changing maps

`{...menu, tea: 28}` is a copy of `menu` with one key added or replaced. `{...menu, ...specials}` puts two maps together. When both have a key, the later one wins.

With a `let` variable you can also write `stock.tea = 5` or `stock["tea"] += 1`: the variable gets the changed copy.

`Map.remove` leaves a key out, `Map.map` changes every value, and `Map.filter` keeps some of the entries.
