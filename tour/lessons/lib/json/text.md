# JSON

`Json.encode` writes a value as JSON. `Json.decode<T>` reads JSON straight into the type you ask for, and checks it on the way: the error says which part did not fit.

A field with a default, or an `Option`, may be missing from the text.
