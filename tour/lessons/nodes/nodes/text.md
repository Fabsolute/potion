# Nodes

A program can run on several machines and use the servers of the others as it uses its own. Each running program is a node, and gets a name when it starts. In two terminals:

```sh
potion start --name shop@127.0.0.1
potion run --name office@127.0.0.1 Office visit '<<"shop@127.0.0.1">>'
```

`Node.connect` gives the other node, or an `Error` when it does not answer. `App.on(there).Orders` is the server `App.Orders` of that node, with the same calls and the same types.

The tour's server allows no network, so there is no second node here. `Node.self()` is this one, and the code for another node is the same. On your machine, the second command prints:

```text
<<"shop@127.0.0.1 has 2 orders">>
```

On two machines, use their addresses in the names. Nodes trust each other fully, so run them on a private network only.
