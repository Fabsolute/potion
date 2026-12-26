# Your own checks: Json.Check

A check of your own is an annotation that gives a `Json.Check<T>`: a function that says whether a value is right, and the message for when it is not. `T` is the type of the fields it may stand on, so `@Checks.even` on a `string` does not compile.

A check can take arguments, as `one_of` does, and be generic. Several on one field run in the order they are written.

`Json.decode` stops at the first mistake. `Json.decode_texts`, which reads forms, gives a message for each field.
