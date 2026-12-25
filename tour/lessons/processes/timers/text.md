# Timers: send_after

`send_after` sends a message later. A server can send one to itself, and takes it in its `receive`, next to its calls and casts.

`init` runs in the server before `start` returns. Here it asks for the first tick, and each tick asks for the next.
