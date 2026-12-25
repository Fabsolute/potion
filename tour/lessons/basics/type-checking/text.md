# Type checking

The compiler checks every type before anything runs. This program does not compile, because `add` takes two `int`s and one of its arguments is a `string`.

The message says where the problem is and what was expected. Fix the call and run it again.

Mistakes that are not wrong enough to stop the program are warnings: a variable that never changes but was declared with `let`, a function nobody calls.
