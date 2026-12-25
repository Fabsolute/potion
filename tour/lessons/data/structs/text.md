# Structs

A `struct` is a value with named fields. It is declared next to the module, with its functions inside its braces. A field can have a default.

When a function takes the struct as its first parameter, call it with a dot: `ada.birthday()`. There is no `this`; the struct is an ordinary parameter.

`{...user, age: 37}` is a copy with some fields changed.
