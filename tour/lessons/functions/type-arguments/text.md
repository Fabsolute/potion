# Type arguments

Mostly the compiler finds out what `T` is. Where nothing tells it, or you want another type, write it at the call: `largest<float>(1, 2)`.

A `type` can take parameters too, and a parameter can have a default: `Reply<int>` below is `Reply<int, string>`.
