# Processes: spawn and send

Programs on the BEAM are made of processes: small, isolated, and cheap enough to have hundreds of thousands of them. They share nothing and talk by sending messages.

`spawn { ... }` runs a block in a new process. `send` sends a message to a process, and `receive` waits for one. `self()` is the process that asks.

A function that receives messages says which ones: `receives string`. Sending anything else to it does not compile.
