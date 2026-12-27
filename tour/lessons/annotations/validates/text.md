# @validates and unique: true

Some annotations make no sense together, or not with these arguments. `@validates(from, to)` marks a function that the compiler calls for each field with both of them. It gets their arguments, in that order. `Ok()` means they are fine, and `Error(text)` is a compile error with your text.

It runs while compiling, so it is a `pure function` with one expression as its body.

`unique: true` says that an annotation goes on a field only once.

Swap the 9 and the 17 of `start`, or give it a second `@Hours.from`, and press Run.
