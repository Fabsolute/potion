# Handlers by type

A server's `receive`, `call` and `cast` can be written several times, once for each type they take. The definitions stand one below the other, as in "Typed clauses".

Here `receive` has a definition for `Said` and one for `Typing`, so the server takes `Said | Typing` messages.

`line(0)` and `line("tea")` run different definitions, and each has a reply type of its own.

Send the room an `int` to see what the compiler says about a message that no definition takes.
