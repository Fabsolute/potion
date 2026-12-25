# JSON of any shape

Sometimes nobody can say beforehand what a JSON text holds. `Json.decode<Json>` reads all of it, and `match` finds out what came.

`Json` is an ordinary type of the lib: `#null`, a `bool`, a number, a `string`, a list of `Json`, or a map from strings to `Json`.
