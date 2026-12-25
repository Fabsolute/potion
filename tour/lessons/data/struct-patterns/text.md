# Struct patterns

A pattern takes a struct apart the way it is built: `User(name, active: false)` gives you `name`, and fits only users that are not active. Fields you leave out are not looked at.

It works in `match`, in clauses, in `const` and in parameters. `d: Dog` picks a struct from a union and keeps it whole.
