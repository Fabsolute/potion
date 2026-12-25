# A web API

The package `potion_web` answers HTTP requests. A `Controller` is a struct with a function for each kind of request: `show` for `GET /orders/7`, `create` for `POST /orders`. `Router.routes` sends each path to its controller.

`Http.body<Order>(req)?` reads the body as an `Order`. If it does not fit, the `?` returns, and the client gets a 422 that says what is wrong.

A router is only a function from a request to a reply, so you can call it without a server, as here and in tests. In a project, a supervisor runs it:

```potion
supervisor App {
    WebServer(port: 4000, handler: Api.handler()) as Web;
}
```
