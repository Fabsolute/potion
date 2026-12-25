# Several constraints

`&` asks for more than one interface: `<T: Money & Named>` takes structs that implement both. A struct lists its interfaces with commas.

Such a function gets one `T` for the whole call. A list with kronor and euros in it does not fit.
