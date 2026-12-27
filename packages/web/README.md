# potion_web

JSON APIs and HTML pages for [Potion](../../README.md): requests and replies as Potion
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
`@Http.delete`. Each `${name}` of the path is a segment, given to the
parameter of that name, a `string` or an `int`:

```potion
use Web;

struct Items(store: server<Store>) {
    @Http.get("/items/${id}")
    export function show(c: Items, id: int, req: Request): Http.Reply -> Http.text("item ${id}");

    @Http.delete("/items/${id}/parts/${part}")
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
a route is exported; the compiler checks that it fits the route: each
parameter is in the path once, and it takes a `Request` last and gives an
`Http.Reply`. A parameter is a whole segment: `Router.of` raises for
`"/files/${name}.json"`. Constants work too:
`"${Paths.API}/items/${id}"`.

The compiler reads the routes, so it has to know the controllers: write them
in the call, or in a `const` list before it. For a list that depends on
something, `Router.list` gives the routes of controllers, which can be put
together while the program runs, and `Router.handler` answers with them:

```potion
module Api {
    export function handler(store: server<Store>, debug: bool): Http.Handler {
        const items = Router.list([Items(store)]);
        return Router.handler(debug ? [...items, ...Router.list([Health()])] : items);
    }
}
```

`Router.of` and `Router.list` are `inline`: Erlang and Elixir call a function
of yours, such as `Api.handler`.

## Types

- `Request(method, path, query, headers, body)`: the method in capitals,
  the path's segments (`["orders", "12"]`), the query string's values by
  name (`map<string, string>`, the last of a repeated name), the headers by
  their names in lower case (repeated ones joined with `", "`), and the body,
  read whole before the handler.
- `Response(status, body, headers, cookies: [], socket: #none)`: see
  [cookies](#cookies) and [WebSockets](#websockets).
- `Form(fields, errors)`: see [pages and forms](#pages-and-forms).
- `HttpError(status, message)`: sent as its status with `{"error":
  message}`.
- `Http.Reply = Response | (#error, HttpError)`: what a handler gives. A
  `Result<T, HttpError>` fits it, so `?` on one returns its error.
- `Http.Handler = Fn<Request, Http.Reply>`: a router, or any function.
- `Route(method, path)`: what `@Http.get(path)` and the others give;
  `annotations<Route, Fn<..., Request, Http.Reply>>(controller)` reads a
  controller's routes, as `Router.of` does, in an `inline` function.

## Helpers

- `Http.body<T>(req)`: the body as JSON of type `T`, or a 422 saying why
  not (`"quantity: expected int, found string"`).
- `Http.json(value, status: 201)`, `Http.text("ok")`, `Http.html(page)`,
  `Http.redirect("/orders")`, `Http.socket<In, Out>(start)` (a
  [WebSocket](#websockets)).
- `Http.not_found("no order 12")`, `Http.error(409, "closed")`: errors, as a
  reply or as a `Result`'s error.
- `Http.header(req, "Authorization")`: a header by its name in any case.
- `Http.cookie(req, "theme")`: a [cookie](#cookies) the browser sent.
- `Http.response(reply)`: the response a reply makes.

## Middleware

Middleware takes a handler and gives one, so it is piped on:
`handler |> Http.logged() |> Http.cors("https://shop.example")`.

- `Http.logged(handler)` logs each request's method, path, status and time.
- `Http.cors(handler, origin)` puts the `access-control-allow-*` headers on
  every reply and answers a browser's `OPTIONS` with a 204.

Your own middleware changes a response with `{...r, headers: {...r.headers,
"x-robots-tag": "noindex"}}`, which keeps the rest of it, cookies included.

Who sends a request comes from a function the program calls, such as
`Auth.user(req)?` in the example: a `Result<User, HttpError>` with a 401.

## Pages and forms

`Http.html(page)` sends a page written with
[`html"..."`](../../docs/html.md), `Http.redirect("/orders")` sends the
browser to another one (303, what a form's `POST` replies when it is done).

`Http.form<T>(req)` reads what an HTML form sent as a struct, with a field
for each input by its name. When something is wrong its error is a `Form`:
the texts as they were typed and a message for each input, to show the form
again:

```potion
use Web;

struct OrderInput(item: string, quantity: int, gift: bool, note: Option<string>);

struct Orders(store: server<Store>) {
    @Http.post("/orders")
    export function create(c: Orders, req: Request): Http.Reply {
        return match (Http.form<OrderInput>(req)) {
            Ok(input) -> {
                c.store.add(input);
                return Http.redirect("/orders");
            },
            Error(form) -> Http.html(Pages.new_order(form), status: 422),
        };
    }
}

module Pages {
    export function new_order(form: Form = Form()): Html -> html"""
        <form method="post" action="/orders">
          <input name="item" value="${form.value("item")}">
          <input name="quantity" value="${form.value("quantity")}">
          ${match (form.error("quantity")) {
              Ok(why) -> html"<p>${why}</p>",
              #none -> #none,
          }}
          <button>Save</button>
        </form>
        """;
}
```

- Each text is converted to its field's type: `string`, `int`, `int64`,
  `float`, `bool`, `Date`, `DateTime` and atom literals (`#small | #large`),
  an `Option` or a list of one. Another type (a struct in a struct) raises
  when a form is read.
- An empty input is `#none` for an `Option`, the default of a field that has
  one, and otherwise `is required`; for a `string` it is `""`. A box that is
  not ticked is not sent, so a missing `bool` is `false`. A name sent more
  than once fills a list; any other field takes the last.
- `form.value(name)` and `form.values(name)` are the texts, `form.error(name)`
  the message. `Form()` is an empty form, for the first time.
- What a type cannot say is checked by the program:
  `Form.of(req).with_error("quantity", "must be at least 1")` is the form
  with that message.
- The form is sent as a browser does by default
  (`application/x-www-form-urlencoded`). For any other body, such as a file
  upload (`multipart/form-data`), `form.error("")` says so.
- Browsers' forms send only `GET` and `POST`: remove an order with
  `@Http.post("/orders/${id}/delete")`.

`handler |> Http.error_pages(Pages.error)` shows errors to people: a browser,
whose `accept` header has `text/html`, gets the page that `Pages.error(e:
HttpError): Html` makes, and any other client the JSON. Put it before
`Http.logged()`. It does not see a `raise` or the 413 of a body that is too
large.

## Cookies

```potion
use Web;

struct Cart(items: list<int> = []);

module Shop {
    function cart(): SealedCookie<Cart> -> SealedCookie<Cart>("cart", [Env.require("COOKIE_SECRET")]);

    export function add(req: Request, item: int): Http.Reply {
        const old = cart().read(req) ?? Cart();
        const theme = Http.cookie(req, "theme") ?? "light";
        return Http.redirect("/cart?theme=${theme}")
            .with_cookie(cart().cookie({...old, items: [item, ...old.items]}))
            .with_cookie(Cookie("seen", "yes", max_age: Ok(Duration(days: 365))));
    }

    export function clear(req: Request): Http.Reply -> Http.redirect("/cart").without_cookie("cart");
}
```

- `Http.cookie(req, name)` is an `Option<string>`. Any text can be a value: it
  is percent-encoded in the header. Whoever uses the browser can read and
  change it, so do not trust it.
- `Cookie(name, value, max_age, path: "/", domain, http_only: true, secure:
  true, same_site: #lax)`: without `max_age` the browser forgets it when it is
  closed. `http_only` hides it from the page's scripts, `secure` sends it over
  HTTPS only, `same_site` (`#lax`, `#strict`, `#none`) says whether it goes
  along from other sites. A cookie that a browser would drop without a word
  raises: a name with a space, more than 4096 bytes, `#none` without `secure`.
- `without_cookie(name)` removes one; give it the `path` and `domain` it was
  set with, if any.
- `SealedCookie<T>(name, secrets, max_age: Duration(days: 14))` keeps a value
  that nobody can read or change in the browser (AES-256-GCM). `.read(req)` is
  `#none` for a cookie that is missing, changed, too old or not a `T`. Make a
  secret with `openssl rand -base64 32`. To change it, put the new one in front
  of the old one in the list, and take the old one out after `max_age`.
- A sealed cookie cannot be taken back before it is too old, even if the
  visitor sends a copy of an older one: do not keep there what may be used
  only once.
- Browsers keep `secure` cookies of `http://localhost`, except Safari: use
  `WebServer(..., secure_cookies: false)` to try a site there, and on any
  other address without HTTPS. Never in production.

## Sessions

What the server remembers of a visitor, in a struct of your own. The browser
gets only a random text in a cookie, so nothing about the visitor leaves the
server, and a session can be ended there.

```potion
use Web;

struct Session(user_id: int, cart: list<int> = []);

supervisor App {
    MemorySessions();
}

module Shop {
    function sessions(): Sessions<Session> -> Sessions<Session>(App.MemorySessions);

    export function login(req: Request, user_id: int): Http.Reply ->
        Http.redirect("/cart").with_cookie(sessions().start(req, Session(user_id)));

    export function add(req: Request, item: int): Http.Reply {
        const Ok(session) = sessions().read(req) else {
            return Http.error(401, "log in first");
        };
        sessions().save(req, {...session, cart: [item, ...session.cart]});
        return Http.redirect("/cart");
    }

    export function logout(req: Request): Http.Reply ->
        Http.redirect("/").with_cookie(sessions().stop(req));

    /// After a new password: logged out on every device.
    export function everywhere(user_id: int): int -> sessions().stop_where(s -> s.user_id == user_id);
}
```

- `Sessions<T>(store, max_age: Duration(days: 14), cookie: "session")`: write
  the type, `Sessions<Session>(...)`. `T` is kept as JSON.
- `read(req)` is `#none` without a session, and for one that ended or whose
  JSON is no longer a `T`: a field added to `T` later needs a default, or the
  sessions from before it are over.
- `start(req, value)` gives a cookie with a new text each time and ends the
  session the visitor had, so call it at a login even if there is one.
- `save(req, value)` changes a session that is there, and gives `false` when
  there is none. The whole value is written: of two requests that save at
  once, the last one counts.
- `stop(req)` ends it, also for whoever has a copy of the cookie, and gives
  the cookie that takes it out of the browser.
- `stop_where(which)` reads every session, so it is for rare moments.
- A session ends `max_age` after its start; using it does not make it longer.

Where they are kept:

- **`MemorySessions()`** is an entry of the supervisor. The sessions are lost
  when the program restarts, and each node has its own.
- **`SqlSessions(App.Db)`** keeps them in a database, for all nodes. Add its
  table to your migrations, as in [sessions.sql](schema/sessions.sql):

  ```sql
  create table sessions (
      key text primary key,
      value text not null,
      ends timestamptz not null
  );
  create index on sessions (ends);
  ```

  Each `start` deletes the rows that ended. In a transaction of `App.Db`, a
  session is part of it.
- **Your own**: a struct or a server that implements `SessionStore` (`add`,
  `get`, `change`, `remove`, `all`). It is given a hash of the cookie's text,
  not the text, so whoever reads the store cannot use a session.

## Passwords and login

A login is a session that knows the user, so the package adds only the
passwords; which users there are is for your program:

```potion
// file: Users.potion
use Web;

struct User(id: int, email: string, password: string);

module Users {
    export function find(id: int): Option<User> -> App.Accounts.find(id);

    /// The user with this email and password.
    export function check(email: string, password: string): Option<User> {
        const user = App.Accounts.by_email(email);
        return Password.matches(password, Option.map(user, u -> u.password)) ? user : #none;
    }
}

// file: Auth.potion
use Web;

struct Session(user_id: int);

module Auth {
    export function sessions(): Sessions<Session> -> Sessions<Session>(App.MemorySessions);

    /// The user who sent the request, or a 401.
    export function user(req: Request): Result<User, HttpError> {
        const Ok(session) = sessions().read(req) else {
            return Http.error(401, "Log in first.");
        };
        const Ok(user) = Users.find(session.user_id) else {
            return Http.error(401, "Log in first.");
        };
        return Ok(user);
    }
}

// file: Account.potion
use Web;

struct Credentials(email: string, password: string);

struct Account(home: string = "/account") {
    @Http.get("/account")
    export function show(c: Account, req: Request): Http.Reply -> Http.text(Auth.user(req)?.email);

    @Http.post("/login")
    export function log_in(c: Account, req: Request): Http.Reply {
        const Ok(form) = Http.form<Credentials>(req) else {
            return Http.error(422, "An email and a password, please.");
        };
        const Ok(user) = Users.check(form.email, form.password) else {
            return Http.error(422, "Wrong email or password.");
        };
        return Http.redirect(c.home).with_cookie(Auth.sessions().start(req, Session(user.id)));
    }

    @Http.post("/logout")
    export function log_out(c: Account, req: Request): Http.Reply ->
        Http.redirect("/").with_cookie(Auth.sessions().stop(req));
}
```

- `Password.hash(text)` gives the text to keep for a password: PBKDF2 with
  SHA-512, 220,000 rounds and a random salt, by OTP's `crypto`. The text says
  how it was made (`$pbkdf2-sha512$i=220000$...`), so older ones still work
  when a later version uses another number.
- `Password.matches(text, stored)` takes an `Option<string>`. Call it for an
  email without an account too, with `#none`: it takes as long and gives
  `false`, so the time of the answer does not say who has an account. A text
  that `hash` did not make gives `false` as well.
- Both take about a tenth of a second of a core, on purpose. Call them in the
  handler, not inside a server that other requests wait for.
- After a new password, end the user's sessions with `stop_where`.
- Not in the package: a limit on the attempts to log in, which a site on the
  internet needs, and a new password by email.

[login](login) is a whole site with it, with its tests: sign up, log in, a
new password and log out. `cd login && potion start`, then open
`http://localhost:4000`.

## API keys

For programs that call yours: they send `authorization: Bearer <key>`.

```potion
use Web;

struct User(id: int, name: string);

module Keys {
    /// A new key for the user, to show once.
    export function create(user: User): string {
        const key = ApiKey.create("shop_");
        App.Users.add_key(ApiKey.hash(key), user.id);
        return key;
    }

    /// The user whose key the request brings, or a 401.
    export function user(req: Request): Result<User, HttpError> {
        const Ok(key) = ApiKey.of(req) else {
            return Http.error(401, "Send your API key.");
        };
        const Ok(user) = App.Users.by_key(ApiKey.hash(key)) else {
            return Http.error(401, "There is no such API key.");
        };
        return Ok(user);
    }
}
```

- `ApiKey.create(prefix: "")` gives 32 random bytes as text after the
  prefix, which says whose key it is when one is found somewhere.
- `ApiKey.hash(key)` is its SHA-256 in hexadecimal. Keep only that, in a table
  of your own with a unique index on it: whoever reads the table has no key.
  To take a key back, delete its row.
- `ApiKey.of(req)` is the key of the request, or `#none`.

## Login with other services

`OAuth` is a login at another service, by OAuth 2 with PKCE. `Google.login` and
`GitHub.login` make one:

```potion
use Web;

struct Session(user_id: int);

module Auth {
    export function sessions(): Sessions<Session> -> Sessions<Session>(App.MemorySessions);

    export function google(): OAuth -> Google.login(Env.require("GOOGLE_ID"), Env.require("GOOGLE_SECRET"),
        back: "https://shop.example/login/google/done");
}

struct Logins(home: string = "/account") {
    @Http.get("/login/google")
    export function google(c: Logins, req: Request): Http.Reply -> Auth.google().start();

    @Http.get("/login/google/done")
    export function google_done(c: Logins, req: Request): Http.Reply {
        const profile = Auth.google().finish(req)?;
        const user_id = App.Users.of_login("google ${profile.id}", profile.name);
        return Http.redirect(c.home).with_cookie(Auth.sessions().start(req, Session(user_id)));
    }
}
```

- `back` is the address of the second route, which the service sends the
  browser to. Set the same one where the service gave you the id and the
  secret. Each service needs a `back` of its own.
- `finish(req)` gives an `OAuth.Profile(id, name, email, tokens)`. Know the
  user by the service and `id`: a name or an email can change. `email` is
  there only when the service has verified it.
- Its errors are a 400 for a login that was not started in this browser or
  took more than ten minutes, a 401 when it was cancelled or refused, and a
  502 when the service does not answer, or refuses the program's own id or
  secret.
- Between the two routes a cookie named `oauth` holds the login's secret
  texts, so nothing is kept on the server.

Another service is an `OAuth` of your own, with a function that asks it who
logged in:

```potion
use Web;

struct AcmeUser(id: int, name: string);

module Acme {
    export function login(): OAuth -> OAuth(Env.require("ACME_ID"), Env.require("ACME_SECRET"),
        back: "https://shop.example/login/acme/done",
        authorize: "https://acme.example/oauth/authorize",
        token: "https://acme.example/oauth/token",
        scope: "profile notes",
        profile: token -> who(token));

    function who(token: string): Result<OAuth.Profile, HttpError> {
        const user = OAuth.get<AcmeUser>("https://acme.example/api/me", token)?;
        return Ok(OAuth.Profile("${user.id}", user.name));
    }
}
```

### Calling the service for the user

A login also gives tokens, with which the program calls the service's API in
the user's name. Ask for what you need with `scopes`, and for a refresh token
with `offline: true`, so that it goes on when the user is away:

```potion
use Web;

struct User(id: int);

struct Repo(name: string, private: bool = false);

supervisor App {
    MemoryTokens();
}

module Repos {
    function github(): OAuth -> GitHub.login(Env.require("GITHUB_ID"), Env.require("GITHUB_SECRET"),
        back: "https://shop.example/login/github/done", scopes: ["repo"], offline: true);

    export function account(user: User): OAuth.Account -> github().account(App.MemoryTokens, "github ${user.id}");

    export function all(user: User): Result<list<Repo>, HttpError> ->
        account(user).get<list<Repo>>("https://api.github.com/user/repos");

    export function add(user: User, name: string): Result<Repo, HttpError> ->
        account(user).post<Repo, Repo>("https://api.github.com/user/repos", Repo(name));
}
```

- After `finish`, `account(user).keep(profile)` keeps the tokens under the
  account's key. `forget()` throws them away.
- `get<T>(url)`, `post<T, B>(url, body)` and `put<T, B>(url, body)` give the
  JSON of the answer as a `T` (an empty answer is `null`), and `delete(url)`
  gives `Ok(#ok)`. `token()` is an access token that works now, for any other
  call.
- An access token that ends within a minute is replaced first. For one account
  this happens once at a time on all nodes, however many requests wait for it,
  since many services take a refresh token only once.
- A 401 means that the user has to log in at the service again: there are no
  tokens, or the service no longer takes them. Any other error of the service
  comes with the service's status (a 404, a 422), and no answer or no `T` is
  a 502. When the service is down, the tokens are kept.

The services' certificates are always checked, against the machine's list of
authorities. A small image such as `erlang:29-slim` has none: install the
package `ca-certificates` there (`apt-get install -y ca-certificates`). Without
it every login and call is a 502, and the log says why.

Where the tokens are kept:

- **`MemoryTokens()`** is an entry of the supervisor. They are lost when the
  program restarts, and each node has its own.
- **`SqlTokens(App.Db)`** keeps them in a database, for all nodes. Add its table
  to your migrations, as in [tokens.sql](schema/tokens.sql):

  ```sql
  create table oauth_tokens (
      key text primary key,
      value text not null
  );
  ```

- **Your own**: a struct or a server that implements `TokenStore` (`get`,
  `put`, `remove`).

The tokens are kept as they are, not encrypted: whoever reads the table can
call the service as your users. Protect it, and its backups, as you do
passwords.

[oauth](oauth) is a whole site with all of this, with its tests: login, calls to
the service and API keys. The service is in it too, so it runs without an
account anywhere: `cd oauth && potion start`, then open
`http://localhost:4000`. Logins at Google and GitHub themselves have not been
tried yet with real accounts.

## WebSockets

```potion
use Web;

struct Say(text: string);                  // what the page sends
struct Said(user: string, text: string);   // what it gets

server ChatSocket(client: Client<Said>, room: string, user: User, chat: Topic<string, Said>): Socket<Say> {
    function init(state: ChatSocket): ChatSocket {
        state.chat.join(state.room, self());
        return state;
    }

    // The page sent a message.
    export cast received(state: ChatSocket, message: Say): ChatSocket {
        state.chat.publish(state.room, Said(state.user.name, message.text));
        return state;
    }

    // The room has a message.
    receive(state: ChatSocket, message: Said): ChatSocket {
        state.client.send(message);
        return state;
    }
}

struct Rooms(chat: Topic<string, Said>) {
    @Http.get("/chat/${room}")
    export function join(c: Rooms, room: string, req: Request): Http.Reply {
        const user = Auth.user(req)?;      // a 401: nothing opens
        return Http.socket<Say, Said>(client -> ChatSocket.start(client, room: room, user: user, chat: c.chat));
    }
}
```

- `Http.socket<In, Out>(start)` is the reply of an ordinary `GET` route. For
  each connection it calls `start`, which starts a server with `.start(...)`
  and gives it. The type arguments are always written.
- The server implements `Socket<In>`: `cast received(message: In)`. It ends
  with the connection (its `terminate` runs), and the connection with it.
  Several types of messages may have a definition each: `received(state,
  message: Say)`, then `received(state, message: Typing)`.
- `Client<Out>` is the other end: `client.send(message)`, and
  `client.close()` or `client.close(4000, "too late")`. The code is 1000 or
  one from 3000 to 4999 (4000 and up are free for programs). `send` does not
  wait, and a message to a connection that has closed is lost.
- Messages are JSON. Several types in one direction are told apart by a tag:
  `struct Say(text: string): Json.Tagged<#say>;` and `Http.socket<Say |
  Typing, Said>`.
- `Text(text)` and `Binary(data)` go as they are: `Http.socket<Text, Text>`
  for plain texts, `Http.socket<Binary, Binary>` for a client with a binary
  format of its own, taken apart with `bytes[1, u32(n)]`, and `Http.socket<Say |
  Binary, Said>` for JSON and binary messages. With `Text` in `In` every text
  is a `Text`, so there is no JSON beside it.
- Who the visitor is, is read once, when the connection opens: logging out
  does not close it. A program that wants that has a `Topic<int,
  #logged_out>` by the user's id: the server joins it in `init` and closes
  when the message comes, and the route that logs out publishes it.

| What happens | The connection |
| --- | --- |
| a message that is no `In` | closes with 1007 and the reason |
| a binary message without `Binary` in `In`, or a text with only `Binary` | closes with 1003 |
| a message over 1 MB (1,000,000 bytes) | closes with 1009 |
| the server crashes, or does not start | closes with 1011; other connections go on |
| the server stops by itself | closes with 1000 |
| the program stops | closes with 1001 |
| a page of another site, not in `origins` | is not opened: 403 |
| a request that asks for no WebSocket | 426 |
| 100 messages wait for the server | nothing more is read until it catches up |
| the other end is silent | gets a ping every 30 seconds, and closes after 60 without a sign of life |

A test needs no connection: with `Client<Said>(self())` the server sends to
the test, which receives `(#text, json)`, `(#binary, data)` or `(#close, code,
why)`. [chat](chat) is a whole site with rooms: `cd chat && potion start`, then
open `http://localhost:4000` in two windows. WebSockets are for HTTP/1.1, which
browsers use for them on their own.

## Requests from other sites

A page of another site can have a visitor's browser send a form to yours. The
server answers it with a 403 before the handler runs: any request but `GET`,
`HEAD` and `OPTIONS` that brings cookies or is of a type that forms send, and
whose `Sec-Fetch-Site` or `Origin` header names another site. There is nothing
to add to the forms.

- `GET` is let through, so a `GET` must not change anything.
- Another subdomain is another site.
- `WebServer(..., origins: ["https://pay.example"])` lets a site send them.
- A request without these headers passes: it is from a program, not from a
  page in a browser.
- JSON without cookies, as with a token in `authorization`, is not refused;
  what scripts of other sites may read is for `Http.cors`.
- `error_pages` and `cors` do not see this 403.
- A page of another site cannot open a [WebSocket](#websockets) either, though
  that is a `GET`; `origins` holds for it too.

## The example site

The whole site, with its tests, is in [site](site): `cd site && potion
start`, then open `http://localhost:4000/orders`. It marks a visitor's own
orders, which it remembers in a session.

## The server

`WebServer(port: int = 4000, handler: Http.Handler, origins: list<string> =
[], secure_cookies: bool = true)` is an extern server:
Bandit's process is the supervisor's child, registered under its path
(`App.Web`), and started again on its port when it ends. On its own,
`WebServer.start(port: 0, handler: h)` starts one linked to the caller,
which suits a test; `.port()` gives the port it listens on, the one the
system chose for port `0`.

- A body over 8 MB (8,000,000 bytes) is a 413.
- A `raise` in a handler is a 500, which Bandit logs.
- Not yet: static files, streaming bodies, an `Allow` header on a
  405. The 413 is sent before the handler runs, so middleware such as `cors`
  does not mark it.

## Tests

`potion test` here starts servers on port 0 and sends real HTTP requests
with OTP's `httpc` (`test/`). [db_tests](db_tests) tries `SqlSessions` and `SqlTokens` on a
real Postgres: `db_tests/run.sh postgres://postgres:secret@localhost:5432/potion_test`
(it drops and makes again the tables `sessions` and `oauth_tokens` there).
