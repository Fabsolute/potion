# Atoms and text

`Atom.to_string` gives the name of an atom. The way back has a trap: the BEAM never forgets an atom, and stops when there are about a million.

So text from outside, such as a request, goes through `Atom.to_existing_atom`. It gives `#none` when the program has no such atom. For a fixed set of words, a clause for each is clearer still.
