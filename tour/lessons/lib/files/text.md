# Files

`File` reads and writes files. What can go wrong comes back as a value: an `Error` with an atom such as `#not_found`, so `?` and `match` work as with every `Result`.

`Path` joins and takes apart paths. It only works on the text and never looks at the disk.

On the tour's server, a program has an empty folder of its own, which is gone after the run.
