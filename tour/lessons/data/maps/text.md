# Maps

A `map<K, V>` finds values by key. In a literal, `tea:` is the atom key `#tea`, `"tea":` a string key, and `[name]:` uses the value of a variable.

`prices["tea"]` reads a key and is an error at run time if it is missing. `Map.get` gives an `Option` instead, and `Map.get_or` a default.
