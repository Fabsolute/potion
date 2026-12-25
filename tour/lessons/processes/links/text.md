# Links: spawn_link

A monitor only watches. A link ties two processes together: when one of them crashes, the other ends too. That is what you want when one is useless without the other.

`spawn_link` starts a process that is linked from its first moment. A process that ends normally does not take the other with it. `link` and `unlink` do the same to one that runs already.

A server's `start` links it to the caller too; `start_detached` does not.

Below, the kitchen and its oven are linked, and `main` watches the kitchen. The oven crashes, and the kitchen goes with it.
