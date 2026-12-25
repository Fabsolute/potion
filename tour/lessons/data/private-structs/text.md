# Private structs

A struct next to a module can be used everywhere. One declared inside a module belongs to that module: nobody else can build one or look into it.

So the module can change it freely. An exported function cannot give it away either: make `main` return `lines` to see the message.
