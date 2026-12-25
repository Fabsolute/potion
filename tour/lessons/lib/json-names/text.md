# JSON names: @Json.name

The keys of somebody else's JSON are not always good names for a field, or cannot be one at all, like `e-mail`. `@Json.name("...")` in front of a field gives its key in JSON. It counts for reading and for writing, and in error messages.

`@` marks an annotation: something said about a field or a function, which does not change what it does.

With `use Json.name as json;` at the top, it can be written `@json("user_name")`.
