# Map keys

A key can be of any type, as long as all keys of the map have the same one. A string key is written in quotes. Brackets take any expression as the key: a variable, `[name]:`, or a tuple. These keys are read with `prices["tea"]` or `prices[name]`.

When a key may be missing, `Map.get` gives an `Option` and `Map.get_or` a default. `Map.has_key`, `Map.keys`, `Map.values` and `Map.size` tell what is in a map.

Change `prices["tea"]` to `prices["juice"]`: `prices` has no such key, so it does not compile.
