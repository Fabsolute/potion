# The Potion language tour

A website that teaches Potion one short lesson at a time. Each lesson has a
program that the reader can change and run. The server compiles the program and
runs it on the BEAM, in a sandbox.

The code is a Rust crate of its own (`potion-tour`), which uses the compiler
as a library. The website needs no JavaScript packages.

`main.erl` and `main.rs`, at the bottom of the page, show the program as `potion build` compiles it.
The tour itself runs pure functions on the BEAM, so the server needs no Rust.

## Try it

With Docker, on any system. From the repository's root:

```bash
docker build -f tour/Dockerfile -t potion-tour .
docker run --rm -p 8080:8080 potion-tour
```

Then open http://localhost:8080. (On a public server use compose.yaml, which
limits the container further.)

Without Docker it needs Linux, because the sandbox does, and Erlang/OTP 29 or
newer. In this folder:

```bash
cargo run --release -- prepare   # compiles the built-in library, once per change to it
cargo run --release -- serve
```

## Lessons

`tour.toml` lists the chapters and lessons in order. A lesson is a folder,
`lessons/<chapter>/<lesson>/`, with three files:

- `text.md`: the text. Its first line is the title (`# Servers`).
- `code.potion`: the program. The tour runs `main` of the module that has one,
  then its tests.
- `output.txt`: what the program prints and returns. `check --write` makes it.

```bash
cargo run --release -- check           # does every lesson still give its output.txt?
cargo run --release -- check --write   # write the outputs anew, then read the diff
```

A program can have more than one file, and more than one version. Lines of
their own start them:

```text
// file: Shop/Prices.potion     (or schema.sql, Prices.test.potion)
// version 0.2
```

The page shows each file in a tab of its own, with a row of tabs for each
version. (Such a line typed into a file starts a new tab at the next run.)

The program begins in `main.potion`. The tour runs `main` of the first version,
loads the next one into the running system as `potion start --watch` does, and
runs its `main`. A version keeps the files it does not write again. A `.sql`
file is the schema that queries are checked against, and `use Web;` brings
in [the web package](../packages/web). `src/parts.rs` has the rules.

Run `prepare` and `check` after a change to the language, the built-in library
or the compiler's messages. The Docker build runs both too, and fails if a
lesson does not give its output. Pages are made when the server starts, so
restart it to see a change.

`cargo test --release` starts real servers and tries to break out of the
sandbox. Run it as root too: only then does each run get a user of its own.

## Put it on a server

It needs:

- Linux with kernel 5.13 or newer (6.7 or newer is better: Landlock then
  covers TCP as well) on x86-64 or ARM64, with systemd
- Docker with Compose (the script installs it on Ubuntu)
- 2 CPU cores, and 2 GB of memory for the tour and its builds
- a domain that points to it, and ports 80 and 443 open

On the server:

```bash
curl -fsSL https://raw.githubusercontent.com/Fabsolute/potion/main/tour/server.sh -o potion-tour.sh
sudo bash potion-tour.sh tour.example.com
```

[server.sh](server.sh) gets Potion into `/opt/potion-tour`, builds the tour,
puts it online with HTTPS, and shows the webhook to add on GitHub. Run it again
to update, to change the domain or after a change to the machine's other
sites; `--help` lists the rest. It keeps its settings in
`/opt/potion-tour/tour/.env`. There you can also set the variables of
[compose.yaml](compose.yaml), such as `TOUR_SLOTS` and `TOUR_MEMORY`.

### Next to other sites

The script looks at who has ports 80 and 443:

- **Nobody**: the tour gets a Caddy of its own.
- **A Caddy in Docker**, such as another project's: the tour's site
  ([proxy/site.caddy](proxy/site.caddy)) is added to the configuration that
  runs there, wherever it came from ([src/front.rs](src/front.rs)). Its other
  sites and its files do not change. It forgets the tour when it restarts or
  loads its file again, so the service `potion-tour-proxy` looks after each
  start of a container and every five minutes. Loading the site for the first
  time can close the other sites' open WebSocket connections once.
- **Something else**: the tour listens on `127.0.0.1:8095`, and the script
  shows what that web server needs. It must overwrite `X-Real-IP`, or a reader
  can get around the limit on runs.

The tour gives way to the machine's other services when the CPU is busy, and a
build leaves them a core. It does not start with too little free memory.

### Updates after a push

GitHub's webhook goes to `/hooks/github`. The server checks its signature
(`TOUR_WEBHOOK_SECRET`) and leaves an empty file in a volume. That is all the
container can do: on the machine, `potion-tour-update.path` sees the file and
starts `potion-tour-update.service`, which gets the branch from GitHub, builds
it and replaces the container.

The old version runs during the build. It stays when the build fails, which it
does when a lesson does not give its `output.txt`, and it comes back when the
new version does not start. See what happened with
`journalctl -u potion-tour-update`; try again with GitHub's "Redeliver", or by
running the script.

### By hand

Without the script, from the repository's root:

```bash
TOUR_DOMAIN=tour.example.com docker compose -f tour/compose.yaml up -d --build
```

`/health` answers `ok` while programs can be run.

| Variable | Meaning |
| --- | --- |
| `TOUR_ADDRESS` | where to listen (`127.0.0.1:8080`) |
| `TOUR_SLOTS` | how many programs run at once (the number of cores) |
| `TOUR_IP_HEADER` | the header with the reader's address, behind a web server |
| `TOUR_WEBHOOK_SECRET` | the secret of GitHub's webhook (none: no webhook) |
| `TOUR_BRANCH` | the branch whose pushes ask for an update (`main`) |
| `TOUR_UPDATE_REQUEST` | the file that asks for it (`/updates/requested`) |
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
- limits: 10 seconds, 256 MB of memory for all of its processes together, 128 KB of output

The server gives each address 20 runs and then one every two seconds, and lets
it use half of the slots at the same time.
Compose adds a second wall: the container has a read-only file system, no way
out to the network, only the two rights it needs to change users, and limits on
its memory, processes and CPU. Nothing a reader writes is kept.

`src/sandbox.rs` has the details.
