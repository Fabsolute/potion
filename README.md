<img src="docs/potion.svg" alt="The Potion icon: a tilted bottle with a cat for a liquid" width="128">

# Potion

Potion is a statically typed language that compiles to the BEAM, the
Erlang and Elixir virtual machine. The compiler is written in Rust. Pure
functions can also be compiled to native code (Rust NIFs), and Potion code
calls, and is called by, Erlang and Elixir.

Try it in the browser, with nothing to install: [the language tour](https://tour.potion-lang.org).
The website, with this documentation as pages and a search: [potion-lang.org](https://potion-lang.org).

```potion
module Greeter {
    export function add(x: int, y: int): int {
        return x + y;
    }

    export function describe(n: int): string {
        if (n < 0) {
            return "negative";
        }
        return "not negative";
    }
}
```

## Install

You need Rust (cargo) and Erlang/OTP 29 or newer (`erlc`, `erl`): struct values are
native records, which came with OTP 29. Elixir is optional: it
is needed for Hex dependencies and for `.ex` files in a project. On macOS:

```bash
brew install rust erlang elixir
git clone https://github.com/potion-lang/potion
cd potion
cargo install --path .
```

This puts the compiler, `potion`, into `~/.cargo/bin`, which Rust's installer
adds to your `PATH`. (With Homebrew's Rust, add it yourself.)

### A web program, from an empty folder

Potion and its packages have no releases yet and the packages are not on Hex,
so a commit says which version is meant. These were tested together on
2 January 2027:

| | Version | Commit |
|---|---|---|
| Erlang/OTP | 29 | |
| Elixir | 1.20 | |
| Potion | 0.1.0 | `c3df3c0` |
| [potion_web](https://github.com/potion-lang/web) | 0.1.0 | `a8eae8e` |
| [potion_postgres](https://github.com/potion-lang/postgres) | 0.1.0 | `61c8613` |

With Rust, Erlang and Elixir installed, this makes a program in the folder
`start-here/hello` and starts it:

```bash
mkdir start-here && cd start-here
git clone https://github.com/potion-lang/web
git -C web checkout a8eae8e357841415948503a9d7d50f239c5d8fee

# The compiler that this version of the package was tested with.
cargo install --locked --git https://github.com/potion-lang/potion --rev "$(cat web/potion-commit)" potion

mkdir -p hello/src
cat >hello/potion.toml <<'END'
[project]
name = "hello"
version = "0.1.0"

[application]
supervisor = "App"

[dependencies]
potion_web = { path = "../web" }
END
cat >hello/src/App.potion <<'END'
use Web;

struct Hello(): Controller {
    export function show(c: Hello, name: string, req: Request): Http.Reply -> Http.text("Hello ${name}\n");
}

supervisor App {
    WebServer(port: 4000, handler: Router.routes({"hello": Hello()})) as Web;
}
END
cd hello && potion start
```

In another terminal, `curl localhost:4000/hello/Ada` prints `Hello Ada`.

The first start downloads the Hex packages and writes their exact versions to
`hello/potion.lock`. Keep that file in the project's repository, and note the
commits of `web` and of the compiler there too.

For a database, clone `postgres` beside `web` in the same way, at
`61c86139ea096e268acd2b6ac6abdc6fda8f4377`, and go on with
[its README](https://github.com/potion-lang/postgres#install). Use packages
whose `potion-commit` files name the same compiler. For newer versions, take
the newest commit of each package and install the compiler its `potion-commit`
names.

## Quick start

```bash
potion run examples/Math.potion fact 5       # compile and call: prints 120
potion build examples/Math.potion            # writes _build/Potion.Math.beam
potion check examples/Shapes.potion          # type-check only
```

From Erlang:

```erlang
1> code:add_path("_build").
2> 'Potion.Math':fact(5).
120
```

A project with a `potion.toml`:

```bash
cd examples/shop
potion build
potion run ShoppingCart total 3 9.99         # prints 35.96
cd ../testing && potion test                 # runs the tests: 6 tests, all passed
cd ../application && potion repl             # the prompt, with the application running
```

## Documentation

- [The language](docs/language.md): types, tuples and maps, structs, functions, modules, namespaces, conversions
- [Pure functions and native code](docs/pure-functions.md)
- [Erlang and Elixir interop](docs/interop.md): `extern`, calling Potion from Erlang and Elixir
- [HTML](docs/html.md): `html"..."` with tags checked when the program is built, `${...}` escaped for its place (text, attributes, URLs), parts, lists and conditions, `Html.raw`
- [SQL queries](docs/sql.md): `sql"..."` with parameters, merging queries, the `[sql]` schema, each query checked against it, `extern sql` functions and types, running queries on a database (`App.Db.all<User>(sql"...")`, `one`, `run`, `transaction`, `SqlDatabase`)
- [potion_postgres](https://github.com/potion-lang/postgres): the Postgres package, a pool of connections for these queries
- [Nodes](docs/nodes.md): one program on several Erlang nodes, `--name`, `Node.connect`, `App.on(node).Orders`
- [Projects](docs/projects.md): `potion.toml`, Hex dependencies, `.erl` and `.ex` files
- [Command line](docs/cli.md)
- [How the compiler works](docs/internals.md)
- [Known limitations](docs/limitations.md)
- [Editor support](editors/README.md): the formatter and the language server; for Zed, [zed-potion](https://github.com/potion-lang/zed-potion)
- [The language tour](https://tour.potion-lang.org): lessons in the browser, with programs that can be changed and run
- [lib/](lib): the built-in modules (`Core` types, `List`, `Map`, `String`, `Int`, `Float`, `Atom`, `Option`), Potion source compiled into `potion`

## Other repositories

Clone the ones you work on next to this one, in one folder: they find it as `../potion`.

| Repository | What it is |
|---|---|
| [web](https://github.com/potion-lang/web) | the package `potion_web`: JSON APIs, HTML pages, forms, logins, WebSockets |
| [postgres](https://github.com/potion-lang/postgres) | the package `potion_postgres`: a Postgres database for `sql"..."` queries |
| [tour](https://github.com/potion-lang/tour) | the language tour, a website |
| [website](https://github.com/potion-lang/website) | potion-lang.org; its workflow "Publish" puts changes to this documentation online, within three hours or [at once](https://github.com/potion-lang/website#publishing), and its `check.sh` runs the front page's programs |
| [tree-sitter-potion](https://github.com/potion-lang/tree-sitter-potion) | the grammar, for editors |
| [zed-potion](https://github.com/potion-lang/zed-potion) | the extensions for the Zed editor |

After a change to the language or `lib/`, run the tests of `web` and `postgres` and the tour's
`check` too. Their `potion-commit` files (in `tour`, its `Dockerfile`) name the commit of this
repository that they were last tested with.

## Examples

| Example | Shows |
|---|---|
| [examples/Shapes.potion](examples/Shapes.potion), [Geometry.potion](examples/Geometry.potion) | calls between modules |
| [examples/Big.potion](examples/Big.potion) | `int` and `int64` |
| [examples/Constants.potion](examples/Constants.potion) | `const READ = 0b100;` in a module and a struct: made of other constants, with a type, in patterns, guards, ranges, `after`, defaults and a pure function; a struct, a map and a regular expression as constants |
| [examples/Bits.potion](examples/Bits.potion) | bit operations: `&`, `\|`, `^`, `~`, `<<`, `>>`, `0b1010` literals, `\|=` and `&= ~flag`, colors packed in one number, flags tested in guards, a masked 32-bit hash in a pure function, `int64` `<<` raising `int_overflow`, `Int.to_string(n, base: 16)` |
| [examples/Pure.potion](examples/Pure.potion), [Crypto.potion](examples/Crypto.potion) | pure functions compiled to Rust |
| [examples/PureGenerics.potion](examples/PureGenerics.potion) | Generic pure functions: `count_if<T>`, `compose<A, B, C>` and a sorted `Tree<T>`, with a Rust copy for each set of types |
| [examples/PureStreams.potion](examples/PureStreams.potion) | Streams in pure functions: an endless `Stream.iterate`, `filter`, `take`, `chunk`, a `for` that stops at `return`, and a struct with a pure `iterate` |
| [examples/PureInt.potion](examples/PureInt.potion) | `int` in pure functions: 64-bit in Rust, the BEAM copy where a number does not fit (resuming a self tail call), 128-bit `a * b % m` |
| [examples/PureLambdas.potion](examples/PureLambdas.potion) | Lambdas and functions as values in pure functions: `List.map` and others in Rust, functions that take and return functions, functions in a struct |
| [examples/PureLoops.potion](examples/PureLoops.potion) | Loops and `match` in pure functions: `while`, `for`, `break`/`continue` with labels, `portable` lib functions, going on from a loop's round past 64 bits |
| [examples/PureData.potion](examples/PureData.potion) | Tuples, atoms, unions, structs, `Option` and `Result` in pure functions, with `?`, `let ... else`, `raise "text"` and the `portable` `Option.unwrap_or` |
| [examples/PureLists.potion](examples/PureLists.potion) | Lists and recursive types in pure functions: `for` over a list, `[x in xs -> ...]`, list patterns, a tree type, `portable` List functions, going on from a list loop past 64 bits |
| [examples/PureText.potion](examples/PureText.potion) | Strings and bytes in pure functions: `String.split`, `Float.parse`, string patterns, `raise` with a computed text, building `bytes[...]`, `"${...}"` with the text kept when the BEAM copy goes on past 64 bits |
| [examples/PureJson.potion](examples/PureJson.potion) | JSON in pure functions: `Json.decode<list<Order>>` with defaults, `Option` and `null`, error texts with the place, `Json.encode`, a recursive type, a number past 64 bits left to the BEAM copy |
| [examples/Links.potion](examples/Links.potion) | links: `spawn_link`, a linked block, `link` and `unlink`; a crash ends both processes, a normal end neither |
| [examples/Tasks.potion](examples/Tasks.potion) | tasks: `Task.start`, `await`, `await_within`, `done_within`, `stop`, `map`, `map_limit`; an error in the work is raised where it is awaited |
| [examples/Provide.potion](examples/Provide.potion) | values the program provides: a `provide { }` block, `= provided` fields and parameters, `once`, names, `scoped` with `provide { }` in a function, `provide struct` |
| [examples/Streams.potion](examples/Streams.potion) | lazy streams: `Stream.iterate`, `unfold`, `range`, `zip`, `chunk`, `filter`, `take`, `reduce`, `first`; a `for` over a stream stops asking at `break` |
| [examples/Inventory.potion](examples/Inventory.potion) | tuples and maps |
| [examples/Results.potion](examples/Results.potion) | union types, `match`, `?` and `let ... else` |
| [examples/Generics.potion](examples/Generics.potion) | generic functions and types, `Result` and `Option`; a generic struct holding a function (`Handler<T>`, whose `T` does not widen) |
| [examples/Patterns.potion](examples/Patterns.potion) | `==id` and `as` patterns, alternatives (`#sat \| #sun`), `if (const ...)` |
| [examples/NamedPatterns.potion](examples/NamedPatterns.potion) | named patterns: `pattern Circle(r: float) -> (#circle, r);` as a value (named arguments, `\|>`, a function value), in `match`, `let ... else`, `for` and clauses, and as a type; a recursive type through one; `Core`'s `Ok(x)`, `Ok()` and `Error(e)`, and `Result<void, string>` (and `Down(key, reason)` and `Crash(why)`, in examples/Monitors.potion) |
| [examples/Processes.potion](examples/Processes.potion) | `spawn` (a function or a block), `send`, `receive` and `after` |
| [examples/Assign.potion](examples/Assign.potion) | `let` and `const`, assignment through `if`/`for`, `break`/`continue`/`return`/`?` in loops, labels, `n as const` |
| [examples/While.potion](examples/While.potion) | `while (...)`, `while (const ...)`, `while (true)` with `return`, a labelled `break` |
| [examples/Idle.potion](examples/Idle.potion) | `idle_timeout` on servers opened per key, `terminate`, a kept handle opening the server again |
| [examples/Try.potion](examples/Try.potion) | `raise` and `try`, `try ...?`, a failed server call caught |
| [examples/Bytes.potion](examples/Bytes.potion) | `bytes[...]`: building and reading packets, sizes from earlier segments (computed too), `while (const ...)` over a stream, file kinds by their first bytes, `u4`/`u32le`/`f32` |
| [examples/Interpolation.potion](examples/Interpolation.potion) | `"Hello ${name}"`: numbers, atoms, `?` and calls inside, a struct's own `to_string`, `??` first, `\${` |
| [examples/Recursive.potion](examples/Recursive.potion) | Recursive types: a JSON value, a generic tree, `pid<Msg>` inside `Msg`, a folder of items |
| [examples/Arguments.potion](examples/Arguments.potion) | default parameter values (`greeting: string = "Hello"`) and named arguments (`greet("Ada", punctuation: "?")`), in pipes, as function values, on structs and servers |
| [examples/ReturnTypes.potion](examples/ReturnTypes.potion) | functions without a return type: what they return tells it, also for `export`ed, recursive, generic and pure ones |
| [examples/SameNames.potion](examples/SameNames.potion) | functions of one name, told apart by their number of arguments: `factorial(n)` and a private `factorial(n, acc)`, in structs, servers, pure functions and extern blocks |
| [examples/Clauses.potion](examples/Clauses.potion) | functions as clauses: a signature `function classify(n: int): atom;` then `function classify(0) -> #zero;`, guards, in structs and servers; typed clauses (`double(n: int): int` and `double(x: float): float`); `-> value;` bodies |
| [examples/Dates.potion](examples/Dates.potion) | `Date`, `DateTime` and `Duration`: parsing, adding days and durations, offsets, comparing |
| [examples/Operators.potion](examples/Operators.potion) | operators of structs: `@Operator.add`, `@Operator.multiply(commutative: true)`, `@Operator.compare`, for `a + b`, `2.0 * v`, `a < b` |
| [examples/Casts.potion](examples/Casts.potion) | casts of structs: `@Operator.cast` for `(Fahrenheit) today`, and `implicit: true` for `"${tag}"` and an `int` where a `Decimal` is expected |
| [examples/Decimals.potion](examples/Decimals.potion) | `Decimal`: exact numbers for money, `3 * price`, `price < 10`, `divide(3, 2)`, `round`, `format(2)`; `JsonValue<string>`: a struct that gives its own JSON |
| [examples/Interfaces.potion](examples/Interfaces.potion) | Interfaces: `interface Shape for T { ... }`, structs that implement them (`struct Circle(...): Shape`), default bodies, `list<Shape>`, `Shape.describe` as a value, `match` on struct types, generic `Bag<Item>` |
| [examples/Fields.potion](examples/Fields.potion) | `fields<T>()`: an interface that writes a schema, a row and a text from the fields of any struct, and builds the struct back |
| [examples/Iterables.potion](examples/Iterables.potion) | `Iterable<Item>`: `for`, `[x in page -> v]` and `{x in page -> k: v}` over structs that implement it (`iterate` gives a stream), an endless one with `break`, `xs: Iterable<int>` taking lists, streams and structs, `<T: Iterable<int>>`, a map's pairs |
| [examples/Constraints.potion](examples/Constraints.potion) | Constraints on type parameters: `<T: number>` arithmetic and casts, `<T: Money>` with `T.empty()` and `m.add(x)`, `<T: Money & Named>` |
| [examples/ServerInterfaces.potion](examples/ServerInterfaces.potion) | Interfaces and servers: `interface Store for server { call ...; cast ...; }`, a server implementing an ordinary interface, `list<Describe>` of structs and servers |
| [examples/GenericServers.potion](examples/GenericServers.potion) | Servers with type parameters: `server Cache<K, V>(...)`, `Cache<int, User>() as Users;` in a supervisor, a `Queue<T>` that lets callers wait, and a struct whose functions know its `T` |
| [examples/Timeouts.potion](examples/Timeouts.potion) | A `call` that timed out may still have changed the state: two tries that add twice, and two tries with one request id that add once and give the same answer |
| [examples/DelayedReplies.potion](examples/DelayedReplies.potion) | A server's `call` that answers later: `call enter(state: Gate, caller: Caller<int>): Gate`, callers waiting in line, `caller.reply(n)` |
| [examples/JsonData.potion](examples/JsonData.potion) | JSON: `Json.decode<list<Customer>>(text)` with errors naming the place, `Json.encode(value)`, free-form `Json`; explicit type arguments `f<T>(...)` |
| [examples/JsonNames.potion](examples/JsonNames.potion) | JSON keys other than the field names: `@Json.name("full_name")` on a field (or `@name(...)` after `use Json.name;`), read in a pure function, written back, and an error naming `address.zip_code` |
| [examples/JsonChecks.potion](examples/JsonChecks.potion) | checks on struct fields made by `Json.decode` (`@Json.min`, `@Json.max`, `@Json.min_length`, `@Json.max_length`), native in pure functions |
| [examples/NumberUnions.potion](examples/NumberUnions.potion) | `number`, which is `int \| float`: `+ - * /`, `-x`, comparisons, casts and `"${x}"` on a number that is either, each value staying what it is; `List.sum` of a `list<number>` |
| [examples/ValidatedAnnotations.potion](examples/ValidatedAnnotations.potion) | annotations the compiler checks: `@annotation<Field>(unique: true)`, a function marked `@validates(hours, every)` that looks at their arguments while compiling, a JSON key of one's own with `Json.Key` |
| [examples/JsonOwnChecks.potion](examples/JsonOwnChecks.potion) | a program's own checks on struct fields: annotations that give a `Json.Check<T>`, `@JsonOwnChecks.even`, `@JsonOwnChecks.filled("please write your name")`, a generic `one_of([...])`; native in pure functions, a message for each field of a form |
| [examples/Embedded.potion](examples/Embedded.potion) | files read while compiling: `@embed("embed/welcome.txt") const WELCOME: string;`, `bytes`, and a `list<Plan>` from a `.json` file |
| [examples/JsonTagged.potion](examples/JsonTagged.potion) | Several structs in JSON: `struct Say(text: string): Json.Tagged<#say>;` is `{"type":"say",...}`, a union `Say \| Typing \| Quit` read by the tag (in a pure function too), another key with `Json.Tagged<#leaf, #kind>`, a tree of two structs, the error for a wrong tag |
| [examples/JsonOrBytes.potion](examples/JsonOrBytes.potion) | `<T: json | Packet>`: a type parameter that has a JSON form or is a struct given as it is, and `Unknown.to<T>` in a generic function |
| [examples/JsonBodies.potion](examples/JsonBodies.potion) | `<T: json>`: one `body<T>` reads a request's body as any type with a JSON form, `json<T>` writes one with a default status, `T` passed on, `Page<T>` and `Option<T>` of it |
| [examples/nodes](examples/nodes) | One program on two nodes: `potion start --name shop@127.0.0.1`, then from a second node `Node.connect`, `App.on(node).Orders` (a call, casts and a `send_after` to the other node's server), `Node.name`, `Node.self()`, servers opened per key on the other node (`App.on(node).Basket("ada")`, `.keys()`, `.find(...)`), a topic on all nodes (`Topic<string, string>(all_nodes: true)`, heard from the other node), `try` around a call to a node that may be gone (`src/Office.potion`) |
| [examples/sql](examples/sql) | SQL queries: `sql"..."` over several lines, `${...}` parameters (an `Option` as NULL, an enum, an array), parts merged in with `?:` and `match`, text from a user that stays a value; `[sql]` in potion.toml with the tables in `migrations/`, each query checked against them (a left join whose columns can be NULL); an extension's `similarity` and Postgres's `inet` declared in `extern sql` (`src/Sql.potion`); an `Email` struct stored as its text with `SqlValue<string>`; pgvector's `vector(3)` and a domain whose columns take structs, `type vector(3) as Taste;` and `type email_address as Email;` (`src/Profiles.potion`); `Sql.text`; running queries on a database, a stand-in for a package's extern server that implements `SqlDatabase`: `App.Db.all<Customer>(sql"...")` with its columns checked against the struct, `one<Option<int>>`, `run`, a `transaction` that rolls back on a `SqlError`, and a struct that takes any database, `Audit(db: SqlDatabase)` (`src/Accounts.potion`); `potion migrate` applying `migrations/` through that stand-in, a file per transaction in its `migration_transaction`; `Sql.declared_types()` |
| [web/examples/site](https://github.com/potion-lang/web/tree/main/examples/site) | a site on the `potion_web` package: a visitor's own orders remembered in a session (`Sessions<Visitor>` with `MemorySessions`), pages with `html"..."` and a layout, `Http.html`, `Http.redirect`, a form read as a struct (`Http.form<OrderInput>(req)`) and shown again with what was typed and what is wrong (`Form`), error pages for browsers (`Http.error_pages`), a cookie (`Http.cookie`, `with_cookie`), its tests |
| [web/examples/login](https://github.com/potion-lang/web/tree/main/examples/login) | accounts on the `potion_web` package: sign up, log in, a new password and log out, with `Password.hash` and `Password.matches`, the user in a session (`Auth.user(req)?`, a 401 for others), `stop_where` to log out everywhere, its tests |
| [web/examples/oauth](https://github.com/potion-lang/web/tree/main/examples/oauth) | login at another service on the `potion_web` package: `OAuth` with `start()` and `finish(req)?`, `GitHub.login`, the service's API called in the user's name (`account.get<list<string>>(url)`, `post`, `delete`, tokens in `MemoryTokens`), API keys for programs (`ApiKey.create`, `hash`, `of`), and the service itself, a small one, its tests |
| [web/examples/chat](https://github.com/potion-lang/web/tree/main/examples/chat) | chat rooms over WebSockets on the `potion_web` package: `Http.socket<Say | Typing, Said | Typist>` from a route behind `Auth.user(req)?`, one `server` per connection that implements `Socket<Say | Typing>`, `Client<Said | Typist>`, a `Topic` for the rooms, the page's script, its tests |
| [web/examples/orders](https://github.com/potion-lang/web/tree/main/examples/orders) | JSON APIs on the `potion_web` package ([web](https://github.com/potion-lang/web)): a `Controller` struct per path name (`index`, `show`, `create`, `update`, `delete`, the others a 405), `Router.routes({"orders": Orders(store), ...})`, `Http.body<OrderInput>(req)?` (a 422 on bad JSON), `Http.json(order, status: 201)`, the user from `Auth.user(req)?`, middleware piped on (`|> Http.logged() |> Http.cors("*")`), `WebServer(port: ..., handler: ...) as Web` on Bandit under the supervisor; a test over real HTTP requests (`test/api.test.potion`) |
| [examples/TextBlocks.potion](examples/TextBlocks.potion) | `"""..."""`: text of several lines, `"` inside, the closing line's indentation taken off, `${...}` over several lines |
| [examples/Pages.potion](examples/Pages.potion) | HTML: `html"""..."""`, a layout, lists and conditions, attributes (`disabled=${closed}`), URLs, escaping, `Html.raw`, `Html.to_string` |
| [examples/Addresses.potion](examples/Addresses.potion) | `URI` and `MIME`: texts in a web address, its query, and the type of a file by its name |
| [examples/ServerPid.potion](examples/ServerPid.potion) | `Process.pid(App.Cache)`: the pid that runs a server now, for an Erlang function that wants one (`process_info`) |
| [examples/InterfaceParents.potion](examples/InterfaceParents.potion) | An interface made from others (`interface Card for T: Named, Html.Renderable`) |
| [examples/Renderable.potion](examples/Renderable.potion) | `Html.Renderable`: structs with a `render`, written in `html"..."` as they are (`${Euro(450)}`), in lists and as one case of several |
| [examples/Regexes.potion](examples/Regexes.potion) | regular expressions: `r"(\d+)"` literals checked at build time, flags (`r"^tea"i`), `Regex.find_all` / `captures` / `replace` / `split`, `Regex.parse` |
| [examples/Printing.potion](examples/Printing.potion) | `IO`: `print` and `println`, `inspect` for any value in the middle of a pipe, `read_line` and `print_error` |
| [examples/MigrateBlocks.potion](examples/MigrateBlocks.potion) | what a `migrate` block may call, and `@no_side_effects` on an `extern` function |
| [examples/Sets.potion](examples/Sets.potion) | `Set<T>`: `Set.from`, `add`, `contains`, `union`, `intersection`, `difference`, `==`, a `for` over a set |
| [examples/WordCount.potion](examples/WordCount.potion) | everyday functions of `String`, `List` and `Map`: `split_once`, `replace`, `pad_end`, `frequencies`, `group_by`, `partition`, `chunk`, `max_by`, `sort_with`, `merge_with` |
| [examples/Warnings.potion](examples/Warnings.potion) | `@Allow`: silencing a warning at a statement, a function and a `use` line, and `@Allow.unused_result(in_callers: true)` for a function's callers |
| [examples/Files.potion](examples/Files.potion) | `File` and `Path`: reading, changing and writing a file back through a temporary file removed by `defer`, a folder of its own with `Folder`, listing a folder, `FileError` values |
| [examples/FileStreams.potion](examples/FileStreams.potion) | Files as streams: `File.lines`, `File.write_lines`, `File.chunks`, and `Stream.resource` for a stream that has to be closed |
| [examples/Commands.potion](examples/Commands.potion) | `Command.run`: other programs, their exit status and output, `input`, `dir`, `env`, `timeout`, `CommandError` values |
| [examples/Sockets.potion](examples/Sockets.potion) | `Tcp`, `Unix` and `Udp`: `Tcp.Server` with a process for each connection, lines and frames, a chat room with a server for each connection, `SocketError` values |
| [examples/Logging.potion](examples/Logging.potion) | `Log`: `info`, `warning`, `error` and `debug` lines with fields, `Log.context` for all lines of a process |
| [examples/MarkdownPages.potion](examples/MarkdownPages.potion) | `Markdown.to_html`: a user's Markdown in a page, with lists, a table and code; HTML and unsafe links in it do nothing |
| [examples/Defer.potion](examples/Defer.potion) | `defer`: cleanup when a block ends (`return`, `?`, `break`/`continue`, errors), every round of a loop, reverse order, `as const` |
| [examples/Updates.potion](examples/Updates.potion) | assigning fields and keys (`user.age += 1`, `order.user.age = 37`, `prices["tea"] = 3`), copies left unchanged, server state |
| [examples/Counting.potion](examples/Counting.potion) | `for (let i = 0; i < n; i++)`, `for (let x in xs)`, `while (let ...)` and `if (let ...)` with assignable names, `+=`/`-=`/`*=`/`/=`/`++`/`--`, `continue` running the step |
| [examples/For.potion](examples/For.potion) | comprehensions (`[x in xs -> v]`, `{x in xs -> k: v}`) and `for (const ...)`: lists, maps and ranges, filters, patterns, several sources; a range in a `for` statement makes no list |
| [examples/Timers.potion](examples/Timers.potion) | `send_after` gives a `ref<#timer>`; `cancel_timer`, before and after it fires |
| [examples/Tables.potion](examples/Tables.potion) | tagged atoms: `type Table = atom<#table>;`, so that only what `ets.new` gave goes to `ets.insert`, and still an `atom` where one is taken |
| [examples/Ports.potion](examples/Ports.potion) | tagged types: `type Handle = tagged<#port, #cat>;`, a port of its own type, and `tagged<#port>` for any port |
| [examples/Unknowns.potion](examples/Unknowns.potion) | `unknown`, a value of any type: a process that `receives unknown` and takes messages apart with `match`, an Erlang function that gives `unknown`, `Unknown.to<list<int>>` and `Unknown.to<Tagged<float>>` checking values all the way down |
| [examples/Topics.potion](examples/Topics.potion) | `Topic<K, M>`: `join`, `publish`, `leave`, `members` for many processes |
| [examples/Monitors.potion](examples/Monitors.potion) | `monitor` and `demonitor`: `Down<K>` messages taken with `Core`'s `Down(key, reason)` pattern, `ExitReason` with `Crash(why)` |
| [examples/Lambdas.potion](examples/Lambdas.potion) | lambdas (`(a, b) -> a + b`, `p -> p > 100`), function types (`Fn<int, int>`, a named arrow type for four parameters), closures, `List.map` / `filter` / `reduce` |
| [examples/With.potion](examples/With.potion) | `with`: a function with all its parameters but the first given (`Counter.add.with(15)`, `List.take.with(2)`) |
| [examples/RestTypes.potion](examples/RestTypes.potion) | function types with `...`: `Fn<..., string, string>` holds functions with different parameters, called by Erlang (`erlang.apply`) |
| [examples/Annotations.potion](examples/Annotations.potion) | annotations: `@annotation<Fn<..., Request, Reply>>` and `@annotation<Field>` functions, written as `@Shop.get("/orders/${id}")` on a struct's functions (a `Template` that names the parameter `id`) and `@Shop.column("created_at")` on a field; `@deprecated("...")`; read back with `annotations<Route, Fn<..., Request, Reply>>(controller)`, each route's `r.value` and `r.call({"id": "7"}, req)` |
| [examples/Pipes.potion](examples/Pipes.potion) | the pipe `\|>` and its `_` placeholder |
| [examples/Conditional.potion](examples/Conditional.potion) | the conditional `c ? a : b`: chains, `raise` on a side, `?` in the condition, in lambdas, `${...}` and pure functions |
| [examples/Fallbacks.potion](examples/Fallbacks.potion) | `a ?? b`: a default for `#none` or an `Error`, chains, `raise` on the right, `try f() ?? 0`, in a pure function |
| [examples/MapKeys.potion](examples/MapKeys.potion) | map reads: `m[key]` after `Map.has_key` or an assignment, `unchecked m[key]`, `let {tea} = unchecked m;` |
| [examples/Narrowing.potion](examples/Narrowing.potion) | narrowing: after `if (port == #none) { ... }` `port` is an `int`; fields, `match` arms, comprehensions, `port ??= 80;` |
| [examples/Inline.potion](examples/Inline.potion) | `inline` functions |
| [examples/TypedHandlers.potion](examples/TypedHandlers.potion) | a server's `receive`, `call` and `cast` written as several definitions, one for each type they take: `receive(state: Room, message: Said): Room` and `receive(state: Room, message: Typing): Room` |
| [examples/Servers.potion](examples/Servers.potion) | servers (`gen_server`): `call`, `cast`, `receive`, `init`, `timeout`, `start`, `server<T>` as a `pid` |
| [examples/TypesOfOneName.potion](examples/TypesOfOneName.potion) | several `type`s of one name, told apart by their number of type arguments: `Page<T>` and `Page<T, Cursor>` |
| [examples/Defaults.potion](examples/Defaults.potion) | default type arguments: `type Response<T, E = string>`, `struct Page<T, Meta = string>` |
| [examples/Supervisors.potion](examples/Supervisors.potion) | supervisors: children, copies with `as`, paths (`App.PaymentsEu.Ledger`), siblings, strategies, restarts |
| [examples/Carts.potion](examples/Carts.potion) | servers a supervisor opens per key: `Cart(user_id: _)`, `App.Cart(42)`, `find`, `keys`, `start`, `stop`, `manual` |
| [examples/ExternServer.potion](examples/ExternServer.potion) | `extern server`: a library's process (here OTP's `pg`) as a supervisor's child, reached by its name (`App.Rooms.join(...)`, a sibling's `server<Rooms>`), and `Rooms.start()` on its own |
| [examples/upgrade](examples/upgrade) | `migrate 0.1 to 0.2 { upgrade ...; downgrade ... }`: how a running server's state becomes the new version's, and back (the blocks in a part of their own, `cart.migrate.potion`); `potion start --watch` loads each saved change into the running application, `bin/upgrade update` a new release |
| [examples/geo_tools](examples/geo_tools) | a package (`[package]`, `namespace GeoTools;`) with `///` documentation; `potion doc` writes HTML pages with search, `potion package` its Hex package, `potion publish --dry-run` the tarball |
| [examples/KeywordLists.potion](examples/KeywordLists.potion) | keyword lists: `[port: 4000, #inet]` values and `[port: int, #inet]` types, string and computed keys, spreads, `[port: p, ...rest]` patterns, passed to Erlang's `proplists` |
| [examples/KeyTypes.potion](examples/KeyTypes.potion) | `E[K]`, the type a key has in a list's type, and `K: atom` |
| [examples/repl/session.txt](examples/repl/session.txt) | inputs for the prompt, `potion repl`: values with their types, a declaration, a `let` declared again that reads the old value, `/type` |
| [examples/geo_app](examples/geo_app) | a project that uses the `geo_tools` package from a folder (`{ path = "../geo_tools" }`), with no `extern`, and provides another `Unit` than the package does; a file in `priv/`, read with `Application.priv` |
| [examples/testing](examples/testing) | tests: `test` blocks and `assert` in `bank.test.potion` next to `bank.potion`, tests of a server, a `test/` folder; `potion test` |
| [examples/partial](examples/partial) | one declaration over several files: `partial struct User` in `user.potion` and `user.text.potion`, a `partial server` |
| [examples/application](examples/application) | an OTP application: `[application] supervisor = "App"` in potion.toml, `potion start` |
| [examples/settings](examples/settings) | settings from environment variables (`Env.get`, `Env.require` in a supervisor entry) and `.env` files (`[env]` in potion.toml); `potion release` packages it with `bin/settings start` |
| [examples/config](examples/config) | settings of applications: a function named in potion.toml (`[application] config`), run as the program starts (after `.env`, before the dependencies), and a sys.config file (`[application] sys_config`); `potion start --watch` starts it again when the function changes |
| [examples/Structs.potion](examples/Structs.potion) | structs: named arguments, `value.f()`, `ada.with_title` as a function value, struct patterns and unions |
| [examples/RustBodies.potion](examples/RustBodies.potion) | `extern rust` functions with Potion bodies, for `--no-nif`, a Rust module that is not found, and the BEAM copy |
| [examples/Atoms.potion](examples/Atoms.potion) | atoms written `#ok`, `#"two words"`, `#module`, in types (`int \| #none`), map keys and access (`{#tea: 3}`, `m[#tea]`); lib `Atom` helpers: `Atom.to_string`, `Atom.to_atom`, and `Atom.to_existing_atom` for text from outside |
| [examples/Collections.potion](examples/Collections.potion) | lib helpers: `List.sort` / `flat_map` / `drop`, `Map.map` / `filter`, `Option` and `Result` |
| [examples/numbers/Numbers.potion](examples/numbers/Numbers.potion) | numbers: `List.sum` / `min` / `max`, `Float.round` / `floor` / `ceil`, `Math` (`sqrt`, `pow`, `log10`, `atan2`, `pi`, ...) in a pure function too, and `sleep` keeping the messages that come meanwhile (in a folder of its own: next to examples/Math.potion, `Math` would mean that file's module) |
| [examples/Interop.potion](examples/Interop.potion) | calling Erlang and Elixir with `extern`; checked results (a `Box<int>` by its tag and `value`) and `unchecked` |
| [examples/Charlists.potion](examples/Charlists.potion) | Erlang's own strings, lists of characters: `String.to_charlist` and `String.from_charlist` with Erlang's `inet` |
| [examples/lists.potion](examples/lists.potion) | a file of shared extern declarations |
| [examples/shop](examples/shop) | a project: modules found by content, shared externs |
| [examples/hex_json](examples/hex_json) | Hex packages (`jason`, `jsx`) |
| [examples/mixed](examples/mixed) | Potion, Erlang, Elixir and Rust files in one project; Elixir builds a Potion struct (`Potion.Item.new`, `update`, `to_map`) |
| [examples/elixir_structs](examples/elixir_structs) | structs of Elixir modules in `extern elixir module` blocks: Elixir's `URI` (for one file) and `Date` / `Date.Range` (shared with `export struct`), field reads, changes, patterns, checked results and `unchecked` |
| [examples/namespaces](examples/namespaces) | `namespace` and `use`; `use` of a function (`use System.Text.Format.label;`, `use System.Math.cube as third_power;`) and other names for a namespace or module (`use Legacy as Old;`) in `src/Names.potion` |
| [examples/native_off](examples/native_off) | `no_nif = true` |
| [examples/rust](examples/rust) | pure functions calling Rust: std, a crate, the project's `.rs` files |

Each project's `potion.toml` names the command that runs it.

## Tests

```bash
cargo test
```

This runs unit tests, end-to-end tests that build `.beam` files and run them
with `erl`, and a test that compiles every code sample in this README and in
`docs/`. The Elixir parts are skipped when Elixir is not installed.

## License

What each part says today. Where no license is stated, none is given yet.

| Part | License |
|---|---|
| [lib/](lib): the built-in modules, and the package `potion_lib` on Hex | Apache-2.0, [lib/LICENSE](lib/LICENSE) |
| `src/runtime/erlang.erl`, the run-time module that `potion_lib` holds | Apache-2.0, [src/runtime/LICENSE](src/runtime/LICENSE) |
| the rest of this repository: the compiler (`src/`), the formatter and the language server (`editors/`), `docs/`, `examples/` and the tests | none stated |
| [web](https://github.com/potion-lang/web), [postgres](https://github.com/potion-lang/postgres) | Apache-2.0, `LICENSE` in each |
| [tree-sitter-potion](https://github.com/potion-lang/tree-sitter-potion) | MIT in its `package.json` and `tree-sitter.json`, no license file |
| [zed-potion](https://github.com/potion-lang/zed-potion) | none stated; its `potion/languages/sql` comes from Zed's SQL extension, MIT |
| [tour](https://github.com/potion-lang/tour) | none stated |
| [website](https://github.com/potion-lang/website) | none stated; the typeface Fredoka in it is under the SIL Open Font License |

A compiled program carries some of these parts with it:

- the modules of `lib/` and the run-time modules that it uses (Apache-2.0);
- with pure functions in Rust: the crate `rustler` (MIT or Apache-2.0), the
  crates it needs, and those of `[rust-dependencies]`, each under its own
  license;
- in a package of `potion release`, also: the start script `bin/<name>`, the
  modules `potion_env` and `potion_update` (from `src/release/`) and
  `Potion.watch@` (from `src/runtime/`), for which no license is stated;
  Erlang/OTP, Elixir when the program needs it (both Apache-2.0), and the
  Hex packages of the program, each under its own license.
