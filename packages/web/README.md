# potion_web

JSON APIs for [Potion](../../README.md): requests and replies as Potion
types, routes to controllers, middleware as plain functions, and a web
server on [Bandit](https://hex.pm/packages/bandit). Plug stays inside: no
`Plug.Conn`, macros or untyped assigns in a program.

Needs OTP 29 or later (Potion's structs are native records) and Elixir's
Mix, which fetches Bandit.

```toml
[dependencies]
potion_web = { path = "../web" }
```

## A controller per name

```potion
use Web;

struct Orders(store: server<Store>): Controller {
    export function index(c: Orders, req: Request): Http.Reply {
        Auth.user(req)?;
        return Http.json(c.store.all());
    }

    export function create(c: Orders, req: Request): Http.Reply {
        Auth.user(req)?;
        const input = Http.body<OrderInput>(req)?;
        return Http.json(c.store.add(input), status: 201);
    }
}

module Api {
    export function handler(store: server<Store>): Http.Handler {
        return Router.routes({"orders": Orders(store), "health": Health()})
            |> Http.logged()
            |> Http.cors("*");
    }
}

supervisor App {
    Store();
    WebServer(port: 4000, handler: Api.handler(Store)) as Web;
}
```

The whole program, with its tests, is in [example](example):
`cd example && potion start`, then
`curl -s localhost:4000/orders -H 'authorization: Bearer ada'`.

## Routes

`Router.routes(map)` gives a handler that sends each request to the
controller of its path's first segment:

| Request | Function |
| --- | --- |
| `GET /orders` | `index(c, req)` |
| `GET /orders/12` | `show(c, "12", req)` |
| `POST /orders` | `create(c, req)` |
| `PUT /orders/12` | `update(c, "12", req)` |
| `DELETE /orders/12` | `delete(c, "12", req)` |
| anything longer, `GET /orders/12/lines` | `other(c, ["12", "lines"], req)` |

Every function of `Controller` has a default body: a function a controller
does not write is a 405, and so is another method on `/orders` or
`/orders/12` (`PATCH`). `other` is a 404 unless written. A name with no
controller, and `/`, are 404s. A controller is any struct that implements
`Controller`; its fields carry what it needs (a server, a database).

## Routes from annotations

`Router.of(list)` routes by the annotations of the controllers' functions
instead: `@Http.get(path)`, `@Http.post`, `@Http.put`, `@Http.patch` and
`@Http.delete`. Each `{name}` of the path is a segment, given to the
parameter of that name, a `string` or an `int`:

```potion
use Web;

struct Items(store: server<Store>) {
    @Http.get("/items/{id}")
    export function show(c: Items, id: int, req: Request): Http.Reply -> Http.text("item ${id}");

    @Http.delete("/items/{id}/parts/{part}")
    export function remove_part(c: Items, id: int, part: string, req: Request): Http.Reply -> Http.text("${part} of ${id} removed");
}

module Api {
    export function handler(store: server<Store>): Http.Handler -> Router.of([Items(store), Health()]);
}
```

A request goes to the first route it fits, in the order of the list and of
each controller's functions. A path of a route with another method is a
405; a segment that is not a number for an `int`, and a path of no route,
are 404s. The controllers need not implement `Controller`. A function with
a route is exported; the compiler checks that it fits the route: its
`{name}`s are its parameters, and it takes a `Request` last and gives an
`Http.Reply`.

## Types

- `Request(method, path, query, headers, body)`: the method in capitals,
  the path's segments (`["orders", "12"]`), the query string's values by
  name (`map<string, string>`, the last of a repeated name), the headers by
  their names in lower case (repeated ones joined with `", "`), and the body,
  read whole before the handler.
- `Response(status, body, headers)`.
- `HttpError(status, message)`: sent as its status with `{"error":
  message}`.
- `Http.Reply = Response | (#error, HttpError)`: what a handler gives. A
  `Result<T, HttpError>` fits it, so `?` on one returns its error.
- `Http.Handler = (Request) => Http.Reply`: a router, or any function.
- `Route(method, path)`: what `@Http.get(path)` and the others give;
  `annotations<Route, (..., Request) => Http.Reply>(controller)` reads a
  controller's routes, as `Router.of` does.

## Helpers

- `Http.body<T>(req)`: the body as JSON of type `T`, or a 422 saying why
  not (`"quantity: expected int, found string"`).
- `Http.json(value, status: 201)`, `Http.text("ok")`.
- `Http.not_found("no order 12")`, `Http.error(409, "closed")`: errors, as a
  reply or as a `Result`'s error.
- `Http.header(req, "Authorization")`: a header by its name in any case.
- `Http.response(reply)`: the response a reply makes.

## Middleware

Middleware takes a handler and gives one, so it is piped on:
`handler |> Http.logged() |> Http.cors("https://shop.example")`.

- `Http.logged(handler)` logs each request's method, path, status and time.
- `Http.cors(handler, origin)` puts the `access-control-allow-*` headers on
  every reply and answers a browser's `OPTIONS` with a 204.

Who sends a request comes from a function the program calls, such as
`Auth.user(req)?` in the example: a `Result<User, HttpError>` with a 401.

## The server

`WebServer(port: int = 4000, handler: Http.Handler)` is an extern server:
Bandit's process is the supervisor's child, registered under its path
(`App.Web`), and started again on its port when it ends. On its own,
`WebServer.start(port: 0, handler: h)` starts one linked to the caller,
which suits a test; `.port()` gives the port it listens on, the one the
system chose for port `0`.

- A body over 8 MB (8,000,000 bytes) is a 413.
- A `raise` in a handler is a 500, which Bandit logs.
- Not yet: WebSockets, HTML pages, streaming bodies, an `Allow` header on
  a 405. The 413 is sent before the handler runs, so middleware such as
  `cors` does not mark it.

## Tests

`potion test` here starts servers on port 0 and sends real HTTP requests
with OTP's `httpc` (`test/`).
