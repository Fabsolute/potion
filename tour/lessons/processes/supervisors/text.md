# Supervisors

What happens when a server crashes? Its supervisor starts it again, from its first state. That is how BEAM systems keep running: they do not try to foresee every error.

A `supervisor` lists its children. After `App.start()`, each is reached by name: `App.Counter`.

Here the counter is made to divide by zero. A moment later it is back, with its first count.
