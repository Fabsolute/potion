# Partial

A module, a struct or a server can outgrow its file. `partial` splits it over several: `partial module`, `partial struct`, `partial server`.

The main part of a struct or server has the fields, and `Tea.text.potion` next to `Tea.potion` adds more functions.

The compiler puts the parts together again. Private functions are visible in every part, and callers see one `Tea`.
