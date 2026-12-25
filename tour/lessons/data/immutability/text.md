# Values never change

Values are immutable. `order.total += 10` looks like a change, but it puts a changed copy into the variable `order`; whoever holds the old value still has it.

So a function can never change your data behind your back, and values can be shared between processes safely.
