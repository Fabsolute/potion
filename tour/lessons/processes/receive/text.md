# A process that keeps going

A process ends when its function does. To stay alive, the function calls itself after each message, and its parameters are its memory.

`spawn counter(0)` gives a `pid<Message>`, which only takes that process's messages. To get an answer back, send your own pid along.

`after` gives up when no message came for that many milliseconds.
