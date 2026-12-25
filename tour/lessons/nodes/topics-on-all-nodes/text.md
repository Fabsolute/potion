# Topics on all nodes

A topic reaches the processes of its own node. With `all_nodes: true` it reaches those of every connected node: somebody writes in a chat on one machine, and the readers on all the others see it.

Nothing else changes. `join` and `publish` look as before, and the program works the same with one node, as here, or with ten.

A node that connects later gets the messages from then on. One that is gone gets none, and the others do not wait for it.
