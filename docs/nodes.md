# Nodes

A program can run on several Erlang systems, *nodes*, on one machine or
many, and reach the servers of the others as it reaches its own. A node is
a program started with a name:

```bash
potion start --name shop@10.0.0.5            # a project with [application]
potion run --name office@10.0.0.6 Office report '<<"shop@10.0.0.5">>'
bin/shop start --name shop@10.0.0.5          # a release (`potion release`)
```

Without `--name`, a program is no node: nothing can reach it, and it
reaches no other.

**Run nodes on a private network only.** Nodes trust each other fully: a
node that knows the cookie can run any code on the others, and what they
send each other is not encrypted. Keep the nodes' ports closed to anything
outside the network of the machines that run them.

## Names and cookies

- A node's name is `name@host`. A host with a dot, or an address
  (`shop@10.0.0.5`, `shop@shop.internal`), gives long names; a host
  without one (`shop@laptop`) short names, for machines that know each
  other by short host names. Nodes of the two kinds cannot connect.
- With an IPv4 address as its host, a node listens on that address only.
  `127.0.0.1` keeps the nodes on one machine.
- Nodes connect when they share a cookie, a secret word in
  `~/.erlang.cookie` (mode 400) of the user that runs them: the same file
  on every machine. Potion never takes it from potion.toml or a command
  line. `potion start` and `potion run` let Erlang make the file when
  there is none (for nodes on one machine); a release says so and stops,
  since a cookie Erlang made up would differ on each machine.
- Every node must run the same build of the program. The types of what
  they send each other are checked when it is built, against this build's
  servers: another build's server may hold other fields or take other
  calls. A call that the other node's server does not know raises in the
  caller (`{unknown_call, ...}`), and a cast it does not know is logged
  there and dropped; the server goes on.

## `node` and `Node`

`node` is the type of a node, whose value is its name. lib/Node.potion
has:

| | |
|---|---|
| `Node.connect(name: string): Result<node, #unreachable>` | connects to `"shop@10.0.0.5"` and gives it; `#unreachable` when it does not answer (a machine that does not answer at all takes about 7 seconds), has another cookie or the other kind of names. Raises in a program started without `--name`. |
| `Node.self(): node` | this node (`nonode@nohost` without `--name`) |
| `Node.list(): list<node>` | the nodes this one is connected to |
| `Node.name(at: node): string` | the node's name |

`node` is `atom<#node>`, a [tagged atom](language.md#tagged-atoms): it
goes where an `atom` is taken, but an `atom` is no `node`.

## Servers of another node

```potion
// file: App.potion
server Orders(count: int = 0) {
    export call count(s: Orders): int -> s.count;
    export cast take(s: Orders): Orders -> {...s, count: s.count + 1};
}

supervisor App {
    Orders() as Orders;
}
```

```potion
// file: Office.potion
module Office {
    export function orders_at(shop: string): Result<int, string> {
        const Ok(there) = Node.connect(shop) else {
            return Error("${shop} does not answer");
        };
        const orders = App.on(there).Orders;
        orders.take();
        return match (try orders.count()) {
            Ok(n) -> Ok(n),
            Error((_, why)) -> Error(why),
        };
    }
}
```

- `App.on(there).Orders` is the server `App.Orders` of node `there`: a
  `server<Orders>`, called, cast to, sent to, watched and linked as any
  other. Nested paths work too: `App.on(there).Payments.Ledger`.
- `App.Orders` as a value is this node's server: passed to another node
  (in a call, a message, a state) it still means this node's
  `App.Orders`, not that node's. In Erlang it is `{'Potion.App.Orders',
  Node}` (see [interop](interop.md)). A call written `App.Orders.take()`
  goes to this node's server by its name.
- A server opened per key works the same way: `App.on(there).Cart(42)`
  opens that node's `App.Cart(42)` if it is not running, and
  `App.on(there).Cart.find(42)`, `.keys()`, `.start(42)` and `.stop(42)`
  ask that node. The handle names its node, so it can be passed around as
  any other. Each call asks the node for the server's process and then
  sends to it directly: one caller's calls and casts arrive in order. That
  is about twice as long as a call to a server by its name.
- Not through `App.on`: a topic (see below), and an extern server (a
  library's process); each is an error that says so.

## Topics on all nodes

A topic reaches the processes of its own node. Listed with `all_nodes:
true`, it reaches those of every node:

```potion
// file: Chat.potion
supervisor Site(strategy: #rest_for_one) {
    Topic<string, string>(all_nodes: true) as Chat;
}

module Talk {
    export function say(room: string, text: string) {
        Site.Chat.publish(room, text);   // the members of "room" on every node
    }
}
```

- Each node runs the topic, as each runs the program's supervisor.
  `publish` sends to this node's members itself, and one message to the
  topic of each connected node, which sends it to that node's members.
  Messages from one sender arrive in the order sent, at every member.
- A node that connects later is reached by the next `publish`; one that
  is gone is not. A node that runs a build without that topic drops the
  message.
- `members` gives this node's members, then those of each connected node
  that answers within 5 seconds: a node that does not answer adds none.
- A process is a member through the topic of its own node: `join` and
  `leave` with a process of another node are done by that node's topic.
  `join` raises when that node cannot be reached or has no such topic;
  `leave` does nothing then. A member whose node is lost is no longer
  reached; it is still a member there, for when the nodes connect again.
- Without `all_nodes` (or with `all_nodes: false`), a topic stays on its
  node, as before: a member of another node joined to it is kept on this
  node and sent to from here.

## When a connection is lost

- A `call` raises (the reason names `nodedown` and the node); `try`
  catches it.
- A `cast` and a `send` are lost, as to a server that is not running.
- For a server opened per key, opening it (`App.on(there).Cart(42)`),
  `find`, `keys`, `start` and `stop` raise too: each needs an answer from
  the node, and a lost node gives none (the reason names `nodedown`).
- `monitor` gives `Down` with `#noproc`, also when the node cannot be
  reached at all.
- A `link` across nodes ends both sides when the connection is lost, as
  when the other process ends.
- `send_after` to another node's server keeps its timer on this node, and
  sends when it runs out: a timer of a node that stops is lost.
  `cancel_timer` works as for any timer.

## Releases

```bash
bin/shop start --name shop@10.0.0.5 --port 9100
bin/shop update shop-0.2.0.tar.gz
```

- `--name` takes an IPv4 address as its host: the node, and the epmd it
  starts (Erlang's name server, which nodes ask for each other's ports),
  listen on that address only.
- `--port 9100` fixes the port of the node, for a firewall: open it and
  epmd's 4369 between the nodes. Without it, the port is any free one.
- The cookie is `~/.erlang.cookie` of the user that runs it; a missing
  one is an error.
- An epmd that already runs on loopback only (from an earlier start
  without `--name`) would hide the node from the others: `start` says so
  and stops. Stop it (`epmd -kill`) and start again.
- Without `--name` a release runs as before: a node on loopback only,
  with a cookie of its own in `var/`, for `update`. The name a node was
  started with is kept in `var/`, so `update` finds it.

The [nodes example](../examples/nodes) runs on two nodes of one machine.
