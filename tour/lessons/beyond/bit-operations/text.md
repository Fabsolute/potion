# Bit operations

`&`, `|`, `^` and `~` are and, or, exclusive or and not on the bits of an `int`. `<<` and `>>` shift them. `0b101` and `0xFF` write a number in binary and in hexadecimal.

They bind tighter than comparisons, so `mode & 0b100 != 0` tests a bit without parentheses. `|=` and the others work on a `let` variable.

`Int.to_string` and `Int.parse` take a `base` for text in other number systems.
