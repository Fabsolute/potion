# Annotations with ${names}

This is how the routes of `potion_web` work. `...` in the type lets a function have more parameters, and the annotation's text names each of them: `${a}`. The compiler checks that they agree.

The annotation takes a `Template`, a text in parts: `"/add ${a}"` is `Template(["/add ", Param("a")])`. A name can also stand by itself, where an annotation takes a `Param`: `@Queue.on(["sensors", room])`.

`call` then takes a map with a text for each name, and gives an `Option`: `#none` when a name is missing, or when the text is no number and the parameter is an `int`.

Here it makes a small chat bot. Write a command of your own, or misspell a name in one.
