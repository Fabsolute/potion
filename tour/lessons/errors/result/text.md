# Result

A function that can fail returns a `Result<T, E>`: `Ok(value)`, or `Error(reason)`. The failure is a part of the type, so callers cannot miss it.

The reason can be any type. Atoms work well when the caller has to choose what to do, strings when a person will read them.
