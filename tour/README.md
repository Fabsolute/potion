# The Potion language tour

A website that teaches Potion one short lesson at a time. Each lesson has a
program that the reader can change and run. The server compiles the program and
runs it on the BEAM, in a sandbox.

The code is a Rust crate of its own (`potion-tour`), which uses the compiler
as a library. The website needs no JavaScript packages.

The tabs `main.erl` and `main.rs` show the program as `potion build` compiles it.
The tour itself runs pure functions on the BEAM, so the server needs no Rust.

## Try it

With Docker, on any system. From the repository's root:

```bash
docker build -f tour/Dockerfile -t potion-tour .
docker run --rm -p 8080:8080 potion-tour
```

Then open http://localhost:8080.

Without Docker it needs Linux, because the sandbox does, and Erlang/OTP 27 or
newer. In this folder:

```bash
cargo run --release -- prepare   # compiles the built-in library, once per change to it
cargo run --release -- serve
```

## Lessons

`tour.toml` lists the chapters and lessons in order. A lesson is a folder,
`lessons/<chapter>/<lesson>/`, with three files:

- `text.md`: the text. Its first line is the title (`# Servers`).
- `code.potion`: the program. The tour runs `main` of the module that has one.
- `output.txt`: what the program prints and returns. `check --write` makes it.

```bash
cargo run --release -- check           # does every lesson still give its output.txt?
cargo run --release -- check --write   # write the outputs anew, then read the diff
```

Run `prepare` and `check` after a change to the language, the built-in library
or the compiler's messages. The Docker build runs both too, and fails if a
lesson does not give its output. Pages are made when the server starts, so
restart it to see a change.

`cargo test --release` starts real servers and tries to break out of the
sandbox. Run it as root too: only then does each run get a user of its own.

## Put it on a server

It needs:

- Linux with kernel 5.13 or newer (6.7 or newer is better: Landlock then
  covers TCP as well) on x86-64 or ARM64
- Docker with Compose
- 2 CPU cores and 2 GB of memory
- a domain that points to it, and ports 80 and 443 open

From the repository's root:

```bash
TOUR_DOMAIN=tour.example.com docker compose -f tour/compose.yaml up -d --build
```

Caddy gets the HTTPS certificate by itself. Run the same command after a
`git pull` to update. `/health` answers `ok` while programs can be run.

Behind another web server, leave out the `web` service and set
`TOUR_IP_HEADER` to the header in which that server puts the reader's address.
That server must overwrite the header, or a reader can get around the limit on
runs.

| Variable | Meaning |
| --- | --- |
| `TOUR_ADDRESS` | where to listen (`127.0.0.1:8080`) |
| `TOUR_SLOTS` | how many programs run at once (the number of cores) |
| `TOUR_IP_HEADER` | the header with the reader's address, behind a web server |
| `TOUR_CONTENT` | the folder with `tour.toml` (`.`) |
| `TOUR_EBIN` | the folder that `prepare` fills (`target/ebin`) |

## The sandbox

A reader's program may call any Erlang function, so it is treated as hostile.
Every run is a new process that gives up its rights before it reads the
program:

- a user of its own, and an empty folder that is deleted afterwards
- Landlock: it can read Erlang and the system's libraries, and write only in
  its folder
- seccomp: no sockets, no namespaces, no tracing of other processes
- limits: 10 seconds, 256 MB of memory, 128 KB of output

The server gives each address 20 runs at once and then one every two seconds.
Compose adds a second wall: the container has a read-only file system, no way
out to the network, only the two rights it needs to change users, and limits on
its memory, processes and CPU. Nothing a reader writes is kept.

`src/sandbox.rs` has the details.
