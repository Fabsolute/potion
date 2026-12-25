# Keyword lists

Erlang and Elixir libraries take their options as a list of keys and values. Potion writes such a list with keys, as in a map: `[port: 4000, #inet]`. The order stays, and a key may come twice.

The type is written the same way. Every key is optional.

`Keyword.get` finds a key's value. Its type comes from the key: `#port` gives an `Option<int>`, and a key that `Options` does not have is a compile error. `?? 80` gives the value to use when the key is not there.
