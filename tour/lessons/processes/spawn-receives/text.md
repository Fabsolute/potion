# spawn receives

A block can take messages too. `spawn receives Message { ... }` says which, and gives a `pid<Message>`.

Inside the block, `self()` is the new process. To let it answer, take your own pid before you spawn.
