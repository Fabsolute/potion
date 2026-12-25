# export and unchecked in extern

A function in an `extern` block belongs to its file. With `export` it can be called from every file, so a project declares each library once.

What comes back is checked against the type you wrote, which takes time for a long list. `unchecked` leaves the check out. It is needed for a `pid` or a `ref`, where nobody can check which messages the process takes.

A wrong `unchecked` type goes unnoticed: `wrong` below holds a number.
