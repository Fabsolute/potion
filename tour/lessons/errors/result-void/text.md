# Ok() and Result<void, E>

Some work can fail, but has nothing to give when it goes well: saving a file, or checking an order. Its type is `Result<void, E>`, and it returns `Ok()` or `Error(reason)`.

`File.write`, `File.delete` and the others of the lib give one as well.

`Ok()` is a short name for the atom `#ok`, and that is how it is shown below.
