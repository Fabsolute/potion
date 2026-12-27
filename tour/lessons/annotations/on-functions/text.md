# Annotations on functions

With a function type between the brackets, an annotation goes on the functions of a struct that fit the type. The struct itself, their first parameter, is not counted.

`annotations` then gives a `call` as well, which calls the function on the value you passed. So a program can find functions by what is said about them: here all jobs of a certain hour.

Annotations are read while compiling, and `run` alone cannot tell whose they are: `owner` may be anything. As an `inline` function it is copied into the call, where the owner is a `House`. Take `inline` away and see.

A function that takes something else, or returns no `string`, cannot be `@Jobs.at`: the compiler refuses it.
