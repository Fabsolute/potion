# Streams

A `stream<T>` makes its elements one at a time, when somebody asks. It can be endless, and it does no work that is not needed.

`Stream.map` and `Stream.filter` only describe the work. `Stream.to_list`, `Stream.find` or a `for` make it happen.
