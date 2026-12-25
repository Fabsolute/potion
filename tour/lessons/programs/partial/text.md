# Splitting a declaration

A struct or a server can outgrow its file. `partial` splits it over several: the main part has the fields, and `Tea.text.potion` next to `Tea.potion` adds more functions.

The compiler puts the parts together again. Private functions are visible in every part, and callers see one `Tea`.
