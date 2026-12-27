# Routes: @Http.get

Instead of a fixed set of functions, a controller can say above each function which requests it answers: `@Http.get("/orders/${id}")`, and `post`, `put`, `patch` and `delete` in the same way. `Router.of` reads the routes from the controllers in its list.

`${id}` becomes the parameter `id`. It is an `int` here, so `/orders/tea` finds nothing and the client gets a 404. A path that exists, asked for with another method, is a 405. A constant can stand in the path too: `"${Paths.API}/orders/${id}"`.

The compiler compares the two: rename the parameter `id` and see.
