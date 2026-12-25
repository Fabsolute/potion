# Annotations with {names}

This is how the routes of `potion_web` work. `...` in the type lets a function have more parameters, and each comes from a `{name}` in the annotation's text. The compiler checks that they agree.

`call` then takes a map with a text for each name, and gives an `Option`: `#none` when a name is missing, or when the text is no number and the parameter is an `int`.

Here it makes a small chat bot. Write a command of your own.
