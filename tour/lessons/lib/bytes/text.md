# Bytes

`bytes` is binary data: a network packet, an image, a file. `bytes[...]` builds it piece by piece: `u8` and `u16` are unsigned numbers of 8 and 16 bits, `...` adds other bytes.

The same notation takes it apart in a pattern. `bytes(body, size)` reads as many bytes as the `size` before it says.
