# Generic interfaces

An interface can take type parameters of its own. Each struct says what they are: `Drawer` below is a `Box<string>`, and `Dice` a `Box<int>`.

A function can then ask for a box of anything, `Box<A>`, or for a box of one kind.

A type parameter may have a default: with `interface Box<Item = string> for T`, a plain `Box` is a `Box<string>`.
