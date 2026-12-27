# Router.list and Router.handler

The compiler reads the routes, so `Router.of` wants the controllers written in the call: `Router.of([Orders(), Health()])`. That is enough for most programs.

When the controllers come from several places, or depend on something, `Router.list` gives the routes of some of them. The result is an ordinary list, so you can join it with others while the program runs. `Router.handler` answers with the routes in it, the first that fits.

Here the shop has its routes, and `Debug` is only there when it is asked for.
