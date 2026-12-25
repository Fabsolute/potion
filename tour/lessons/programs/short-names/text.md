# Shorter names

`use` can also name one function: after `use Json.decode;`, `decode<Tea>(text)` is enough. The function can be piped into and passed as a value, like one of the file's own.

`as` gives it another name, for when yours reads better or the short one is taken. A namespace or a module can get another name too: `use Shop.Prices as P;`.

These names count in this file only. A `use` that nothing needs gets a warning: add `use Json.encode;` and run.
