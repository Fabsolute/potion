# const ... else

`const pattern = value else { ... };` takes a value apart, and runs the block when the pattern does not fit. The block has to leave, with `return` for example, so after it the names are always there.

Use it when a failure needs an answer of its own. `?` passes the failure on as it is.
