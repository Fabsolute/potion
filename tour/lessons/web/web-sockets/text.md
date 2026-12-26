# WebSockets

A WebSocket stays open, so the server can send to the page at any time. Each connection gets a `server` of its own, which implements `Socket<In>`: `received` is called with each message of the page, and `state.client.send` sends one back.

`Http.socket<Say, Said>` opens it from an ordinary route. `Say` is what comes in and `Said` what goes out, as JSON. A visitor who is not logged in gets the 401, and nothing opens.

`Text` and `Binary` go as they are, without JSON: `Http.socket<Say | Binary, Said>`.

There is no browser here, so `main` plays the page: it gives the server a `Client` of its own process and receives what a browser would get.
