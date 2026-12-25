# Maps

A `map<K, V>` finds values by key. Names are the usual keys: `{coffee: 35}` has the atom `#coffee` as its key, and `menu.coffee` reads it. `menu[#coffee]` is the same.

`{tea}` is short for `{tea: tea}`: the variable's name is the key, and its value the value. It mixes with other entries.

Reading a key that is not there is an error when the program runs.
