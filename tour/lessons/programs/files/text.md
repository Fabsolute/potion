# Files and namespaces

A larger program has a file for each module, struct or server. The compiler finds them; there is nothing to import.

A `namespace` keeps names apart: `module Prices` in `namespace Shop` is `Shop.Prices`. After `use Shop;` the short name is enough.

The tour's editor has only one box, so a line `// file: Shop/Prices.potion` starts the next file. In your own project they are real files.
