# JSON checks: @Json.min, @Json.max

A type says that an age is an `int`. That it is at least 18 is said by an annotation: `@Json.min(18)`. `@Json.max` is for the largest value, and both work on `int`, `int64` and `float`.

`@Json.min_length` and `@Json.max_length` count the characters of a `string` or the elements of a `list`. On an `Option` a check is for the value inside, and `#none` is fine.

`Json.decode` checks, and so do `Json.decode_texts` and the web package's forms. Your own code may still write `Signup("", 7)`: the checks are for what comes from outside.

The compiler refuses checks that no value can pass, such as `@Json.min(18) @Json.max(7)`.
