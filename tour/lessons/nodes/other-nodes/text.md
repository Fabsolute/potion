# Servers of another node

Servers that are opened per key work across nodes too: `App.on(there).Cart("ada")` opens Ada's cart on that node, and `keys()` asks that node which carts are open.

The result is an ordinary `server<Cart>`. You can pass it on, watch it with `monitor`, or keep it in a state, and it always means the cart on that node.

A machine can disappear at any moment. A `call` to it raises then, and `try` catches it. A `cast` is lost without a word, so use a `call` for what must arrive.

Here `there` is this node, because the tour's server has only one.
