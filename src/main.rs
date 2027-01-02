use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const USAGE: &str = "\
Potion compiler v0.1 — compiles .potion files to BEAM modules

USAGE:
    potion build [<file.potion>...] [-o <dir>] [-I <dir>] [--emit-erl] [--keep-abstr] [--no-nif] [--beam-fallback] [--clean]
    potion check [<file.potion>...] [-I <dir>]
    potion doc   [<file.potion>...] [-o <dir>]
                              write HTML pages of the exported declarations and
                              their `///` documentation (default: doc/)
    potion run   <file.potion | Module> <function> [erlang-term-args...] [-o <dir>] [-I <dir>] [--name <node>]
    potion test  [<file.potion>[:<line>]...] [--require-tests]
                              build the tests into <output>/test and run them
                              (a file: its tests, or its test file's; `:12`:
                              the test at line 12);
                              --require-tests: fail when there is no test to run
    potion start [--watch] [--name <node>]
                              build an [application] project and run it until stopped;
                              --name shop@10.0.0.5 makes it a node other nodes reach
                              (--watch: load each saved change into it, keeping
                              the servers' states)
    potion release [--target linux-x64|linux-arm64]
                              package the project to run without Potion
                              (<output>/release/<name>-<version>.tar.gz)
    potion repl  [<file.potion>...] [--no-start]
                              the interactive prompt: in a project it builds it and
                              starts its [application] (not with --no-start);
                              outside one, the lib and the given files
    potion package [--lib] [-o <dir>]
                              write the project's Hex package (sources, generated
                              Erlang, .app.src, rebar.config) to
                              <output>/package/<name>-<version>; --lib: the
                              potion_lib package of this compiler
    potion publish [--lib] [--dry-run]
                              build the package as `potion package` does, show it,
                              and after a yes upload it and its documentation to
                              Hex with Mix (which asks for the Hex login);
                              --dry-run: build the Hex tarball, send nothing
    potion migrate            apply the [sql] schema's files that the database has
                              not had yet, through the supervisor's database
                              entry (only that entry is started)
    potion deps  [update | --locked]
                              fetch and compile the project's Hex dependencies
                              (update: also lets the next build move Rust crates)
                              (`update`: move to the newest allowed versions)
    potion --version          the compiler's version and commit, the system it was
                              built for, and the Erlang it runs

In a project (a potion.toml in the current directory or above it), `build` and
`check` without files take every .potion file of the project's source
directories, modules are found by the name they declare, and `run` takes a
module name. The output directory, beam_fallback and no_nif come from potion.toml
unless given here. Its [dependencies] are Hex packages (`jason = \"~> 1.4\"`),
fetched and compiled with Elixir's Mix; exact versions and checksums are kept
in potion.lock. `build` and `run` fetch missing ones first. With
`[application] supervisor = \"App\"` the project is an OTP application: `run`
starts it (its dependencies, then `App`) before calling the function, and
`start` starts it and keeps running.

`run` passes what follows the function's name to it, except the options below;
after `--` it passes everything (`potion run Main f -- 1 2`).

Without a potion.toml, modules called as `Other.f()` are found as Other.potion
(System.Math as System/Math.potion or Math.potion) next to the calling file,
in the root of its namespace's directories or in a -I directory, and are
compiled too.

OPTIONS:
    -o <dir>      Output directory (default: _build, or the project's build.output)
    -I <dir>      Extra directory to search for modules (repeatable)
    --emit-erl    Also write the generated code as readable Erlang (Potion.<Module>.erl)
    --keep-abstr  Keep the Erlang abstract format file (Potion.<Module>.abstr) erlc compiled
    --clean       Delete what earlier builds made and compile everything anew
                  (`build`, `test`, `release`; Hex packages stay)
    --locked      Stop with an error where potion.lock would change, for CI
                  (`deps`, `build`, `test`, `release`)
    --no-nif      Do not build the Rust NIF for pure functions (BEAM code only;
                  implies --beam-fallback)
    --beam-fallback
                  Also compile pure functions to BEAM code, used when the native
                  code cannot produce a result (default: Rust only)

ENVIRONMENT:
    ERLC          Path to erlc (default: erlc on PATH)
    ERL           Path to erl, used by `run` (default: erl on PATH)
    CARGO         Path to cargo, used for pure functions (default: cargo on PATH)
    MIX           Path to mix, used for Hex dependencies (default: mix on PATH)
    ELIXIRC       Path to elixirc, used for a project's .ex files (default: elixirc on PATH)
    ELIXIR        Path to elixir, used to find Elixir's libraries (default: elixir on PATH)
";

#[derive(Clone)]
struct Opts {
    files: Vec<PathBuf>,
    search: Vec<PathBuf>,
    out_dir: Option<PathBuf>,
    emit_erl: bool,
    keep_abstr: bool,
    no_nif: bool,
    beam_fallback: bool,
    target: Option<String>,
    watch: bool,
    /// `--require-tests` (`test`): no test to run is an error.
    require_tests: bool,
    /// `--lib` (`package`, `publish`): the package is `potion_lib`.
    lib: bool,
    /// `--dry-run` (`publish`).
    dry_run: bool,
    /// `--no-start` (`repl`).
    no_start: bool,
    /// `--clean`: nothing of earlier builds is used.
    clean: bool,
    /// `--locked`: an error where `potion.lock` would change.
    locked: bool,
    /// `--name shop@10.0.0.5` (`start`, `run`): a node of that name.
    name: Option<String>,
    rest: Vec<String>,
    /// `file.potion:12` (`potion test`): the line, for each of `files`.
    lines: Vec<Option<usize>>,
}

/// The VM's arguments for `--name shop@10.0.0.5`: long names when the host
/// has a dot (or is an address), short names (`shop@laptop`) otherwise;
/// the two cannot connect. With an IPv4 address, distribution listens on
/// that address only.
fn dist_args(name: &str) -> Result<Vec<String>, String> {
    let bad = || format!("error: `--name {name}`: a node's name is `name@host`, as in `shop@10.0.0.5` (letters, digits, `_` and `-` before the `@`)\n");
    let (n, host) = name.split_once('@').ok_or_else(bad)?;
    if n.is_empty() || host.is_empty() || host.contains('@') || !n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return Err(bad());
    }
    let long = host.contains('.') || host.contains(':');
    let mut args = vec![if long { "-name" } else { "-sname" }.to_string(), name.to_string()];
    if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
        args.extend(["-kernel".to_string(), "inet_dist_use_interface".to_string(), format!("{{{}}}", ip.octets().map(|o| o.to_string()).join(","))]);
    }
    Ok(args)
}

const COMMANDS: &[&str] = &["build", "check", "doc", "run", "test", "start", "release", "repl", "package", "publish", "migrate", "deps"];

/// Every option, with what its value is (if it takes one) and the commands
/// that take it. Any other use is an error: an option passed over in silence
/// (`potion check --nonsense`) would look like it was obeyed.
const OPTIONS: &[(&str, Option<&str>, &[&str])] = &[
    ("-o", Some("<dir>"), &["build", "check", "doc", "run", "test", "start", "release", "repl", "package", "migrate"]),
    ("-I", Some("<dir>"), &["build", "check", "doc", "run", "test", "repl"]),
    ("--emit-erl", None, &["build", "run", "test", "start", "release", "repl", "migrate"]),
    ("--keep-abstr", None, &["build", "run", "test", "start", "release", "repl", "migrate"]),
    // (`check` and `doc`: whether a Rust function needs a Potion body.)
    ("--no-nif", None, &["build", "check", "doc", "run", "test", "start", "release", "repl", "migrate"]),
    ("--beam-fallback", None, &["build", "check", "doc", "run", "test", "start", "release", "repl", "migrate"]),
    ("--clean", None, &["build", "test", "release"]),
    ("--locked", None, &["deps", "build", "test", "release"]),
    ("--require-tests", None, &["test"]),
    ("--name", Some("<node>"), &["run", "start"]),
    ("--watch", None, &["start"]),
    ("--target", Some("<target>"), &["release"]),
    ("--no-start", None, &["repl"]),
    ("--lib", None, &["package", "publish"]),
    ("--dry-run", None, &["publish"]),
];

/// `a`, `b` and `c`.
fn listed(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// Why `cmd` does not take the option `given`.
fn no_such_option(cmd: &str, given: &str) -> String {
    if let Some((name, _, commands)) = OPTIONS.iter().find(|(name, ..)| *name == given) {
        let of: Vec<String> = commands.iter().map(|c| format!("`potion {c}`")).collect();
        return format!("`{name}` is an option of {}; `potion {cmd}` does not take it", listed(&of));
    }
    let takes: Vec<String> = OPTIONS
        .iter()
        .filter(|(_, _, commands)| commands.contains(&cmd))
        .map(|(name, value, _)| value.map_or_else(|| format!("`{name}`"), |v| format!("`{name} {v}`")))
        .collect();
    if takes.is_empty() {
        return format!("`{cmd}` takes no options, not `{given}`");
    }
    format!("`{cmd}` takes {}, not `{given}`", listed(&takes))
}

fn parse_opts(cmd: &str, args: &[String]) -> Result<Opts, String> {
    let mut o = Opts {
        files: Vec::new(),
        search: Vec::new(),
        out_dir: None,
        emit_erl: false,
        keep_abstr: false,
        no_nif: false,
        beam_fallback: false,
        target: None,
        watch: false,
        require_tests: false,
        lib: false,
        dry_run: false,
        no_start: false,
        clean: false,
        locked: false,
        name: None,
        rest: Vec::new(),
        lines: Vec::new(),
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        // `run Main f -5`: once the function is named, `-5` is an argument
        // for it. No Erlang term starts with `--`.
        let arguments = cmd == "run" && o.files.len() + o.rest.len() >= 2;
        if cmd == "run" && a == "--" {
            o.rest.extend(it.cloned());
            break;
        }
        if matches!(a.as_str(), "--emit-core" | "--keep-core") {
            return Err(format!(
                "`{a}` was removed: Potion now generates Erlang abstract format, not Core Erlang \
                 (use `--emit-erl` for a readable .erl, `--keep-abstr` to keep the .abstr file)"
            ));
        }
        let known = OPTIONS.iter().find(|(name, ..)| name == a);
        if a.starts_with("--") || known.is_some() || (a.starts_with('-') && !arguments) {
            let Some((name, value, _)) = known.filter(|(_, _, commands)| commands.contains(&cmd)) else {
                return Err(no_such_option(cmd, a));
            };
            let value = match value {
                None => String::new(),
                // (`-o --clean`: the value was forgotten.)
                Some(_) => match it.next().filter(|v| !v.starts_with('-')) {
                    Some(v) => v.clone(),
                    None => {
                        return Err(match *name {
                            "--target" => "--target needs a target (linux-x64, linux-arm64)".into(),
                            "--name" => "--name needs the node's name, as in `--name shop@10.0.0.5`".into(),
                            _ => format!("{name} needs a directory"),
                        })
                    }
                },
            };
            match *name {
                "-o" => o.out_dir = Some(PathBuf::from(value)),
                "-I" => o.search.push(PathBuf::from(value)),
                "--emit-erl" => o.emit_erl = true,
                "--keep-abstr" => o.keep_abstr = true,
                "--no-nif" => o.no_nif = true,
                "--beam-fallback" => o.beam_fallback = true,
                "--clean" => o.clean = true,
                "--locked" => o.locked = true,
                "--require-tests" => o.require_tests = true,
                "--name" => o.name = Some(value),
                "--watch" => o.watch = true,
                "--target" => o.target = Some(value),
                "--no-start" => o.no_start = true,
                "--lib" => o.lib = true,
                "--dry-run" => o.dry_run = true,
                other => unreachable!("the option {other}"),
            }
            continue;
        }
        match a.rsplit_once(':') {
            _ if a.ends_with(".potion") => {
                o.files.push(PathBuf::from(a));
                o.lines.push(None);
            }
            // `src/bank.test.potion:12`
            Some((f, n)) if f.ends_with(".potion") && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => {
                o.files.push(PathBuf::from(f));
                o.lines.push(Some(n.parse().map_err(|_| format!("`{a}`: the line is too big"))?));
            }
            _ => o.rest.push(a.clone()),
        }
    }
    // What is left are `run`'s names and arguments, and `deps update`.
    let extra = match cmd {
        "run" => None,
        "deps" => o.rest.get(1),
        _ => o.rest.first(),
    };
    if let Some(extra) = extra {
        return Err(match cmd {
            "build" | "check" | "doc" | "test" | "repl" => format!("`{cmd}` takes .potion files, not `{extra}`"),
            _ => format!("`{cmd}` does not take `{extra}`"),
        });
    }
    if let (Some(f), "package" | "publish" | "deps") = (o.files.first(), cmd) {
        return Err(format!("`{cmd}` is for a whole project: it takes no file, not `{}`", f.display()));
    }
    Ok(o)
}

/// `potion --version`: enough to find the same compiler again.
fn version() -> String {
    let sources = env!("POTION_SOURCES");
    let built_from = match (env!("POTION_COMMIT"), env!("POTION_CHANGED")) {
        ("", _) => format!("commit unknown, sources {sources}"),
        (commit, "") => commit.to_string(),
        (commit, _) => format!("{commit} with local changes, sources {sources}"),
    };
    format!(
        "potion {} ({built_from})\ntarget: {}\nErlang/OTP: {}",
        potion::project::POTION_VERSION,
        env!("POTION_TARGET"),
        potion::otp_version().unwrap_or_else(|| "not found".into())
    )
}

fn main() -> ExitCode {
    // Each statement is compiled inside the one before it (`FnGen::seq`): a
    // function of thousands needs more stack than the main thread has.
    let command = std::thread::Builder::new().stack_size(256 << 20).spawn(command).expect("a thread");
    command.join().unwrap_or(ExitCode::from(101))
}

fn command() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first() else {
        eprint!("{USAGE}");
        return ExitCode::FAILURE;
    };
    if matches!(cmd.as_str(), "-h" | "--help" | "help") {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    if matches!(cmd.as_str(), "-V" | "--version") {
        if let Some(extra) = args.get(1) {
            eprintln!("error: `{cmd}` stands alone: it does not take `{extra}`");
            return ExitCode::FAILURE;
        }
        println!("{}", version());
        return ExitCode::SUCCESS;
    }
    if !COMMANDS.contains(&cmd.as_str()) {
        eprint!("error: unknown command `{cmd}`\n\n{USAGE}");
        return ExitCode::FAILURE;
    }
    // `potion check --help` (after a `--`, it is an argument of `run`'s).
    if args[1..].iter().take_while(|a| *a != "--").any(|a| matches!(a.as_str(), "-h" | "--help")) {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let opts = match parse_opts(cmd, &args[1..]) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("error: {e}\n(`potion help` shows the commands and their options)");
            return ExitCode::FAILURE;
        }
    };
    match run(cmd, &opts) {
        Ok(()) => ExitCode::SUCCESS,
        // Said already (`potion migrate`'s VM gave the reason).
        Err(e) if e.is_empty() => ExitCode::FAILURE,
        Err(e) => {
            eprint!("{e}");
            if !e.ends_with('\n') {
                eprintln!();
            }
            ExitCode::FAILURE
        }
    }
}

/// Prints a built package's folder and files.
fn show_package(built: &potion::package::Built) {
    println!("package {} {}: {}", built.name, built.version, built.dir.display());
    for f in &built.files {
        println!("  {}", f.display());
    }
}

/// `potion package` and `potion publish`: the package of the project here,
/// or `potion_lib` (`--lib`).
fn build_package(cmd: &str, opts: &Opts) -> Result<potion::package::Built, String> {
    if opts.lib {
        let dir = opts.out_dir.clone().unwrap_or_else(|| PathBuf::from("_build/package").join(format!("{}-{}", potion::deps::POTION_LIB, potion::project::POTION_VERSION)));
        return potion::package::build_lib(&dir).map_err(|e| format!("error: {e}"));
    }
    let project = match potion::project::Project::find(Path::new(".")) {
        Some(p) => p.map_err(|e| format!("error: {e}"))?,
        None => return Err(format!("error: `{cmd}` needs a {} in this directory or above", potion::project::FILE)),
    };
    potion::package::build(&project, opts.out_dir.as_deref()).map_err(|e| if e.starts_with("error") { e } else { format!("error: {e}") })
}

fn run(cmd: &str, opts: &Opts) -> Result<(), String> {
    if cmd == "package" {
        show_package(&build_package(cmd, opts)?);
        return Ok(());
    }
    if cmd == "publish" {
        let built = build_package(cmd, opts)?;
        show_package(&built);
        let meta = &built.meta;
        println!("  description: {}", meta.description);
        println!("  licenses: {}", meta.licenses.join(", "));
        for (k, v) in &meta.links {
            println!("  link: {k} {v}");
        }
        for (n, r) in &meta.deps {
            println!("  depends on: {n} {r}");
        }
        if built.docs.is_some() {
            println!("  documentation: from `potion doc`");
        }
        if opts.dry_run {
            let tar = potion::package::dry_run(&built).map_err(|e| format!("error: {e}"))?;
            println!("dry run: built {}; nothing was sent to Hex", tar.display());
            return Ok(());
        }
        // A yes from the person; anything else, or no input, is a no.
        print!("Publish {} {} to Hex? [y/N] ", built.name, built.version);
        use std::io::Write as _;
        let _ = std::io::stdout().flush();
        let mut answer = String::new();
        let _ = std::io::stdin().read_line(&mut answer);
        if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            println!("\nnothing was published");
            return Ok(());
        }
        potion::package::upload(&built).map_err(|e| format!("error: {e}"))?;
        println!("published {} {}", built.name, built.version);
        return Ok(());
    }
    let locked = if opts.locked { potion::deps::Fetch::Exact } else { potion::deps::Fetch::Locked };
    if cmd == "deps" {
        let project = match potion::project::Project::find(Path::new(".")) {
            Some(p) => p.map_err(|e| format!("error: {e}"))?,
            None => return Err(format!("error: `deps` needs a {} in this directory or above", potion::project::FILE)),
        };
        let fetch = match opts.rest.first().map(String::as_str) {
            None => locked,
            Some("update") if opts.locked => return Err("error: `deps update` changes potion.lock, and `--locked` forbids it".into()),
            Some("update") => potion::deps::Fetch::UpdateAll,
            Some(other) => return Err(format!("error: unknown `deps` command `{other}`")),
        };
        // (Also where nothing is fetched: what the next build would say.)
        let mut lock = potion::lock::Lock::read(&project.root).map_err(|e| format!("error: {e}"))?;
        // Crates: Cargo resolves them again, to the newest versions, at the next build.
        if fetch == potion::deps::Fetch::UpdateAll && !project.rust_dependencies.is_empty() {
            lock.rust.clear();
            lock.write(&project.root).map_err(|e| format!("error: {e}"))?;
            println!("Rust crates: newest versions at the next build");
        }
        // A path package's Hex packages count too.
        if project.all_hex_dependencies().is_empty() {
            if project.rust_dependencies.is_empty() {
                println!("no dependencies in {}", potion::project::FILE);
            }
            return Ok(());
        }
        let paths = potion::deps::ensure(&project, fetch).map_err(|e| format!("error: {e}"))?;
        let names: Vec<String> = paths
            .iter()
            .filter(|p| p.starts_with(potion::deps::dir(&project)))
            .filter_map(|p| p.parent()?.file_name().map(|n| n.to_string_lossy().to_string()))
            .collect();
        println!("dependencies ready: {} (versions in {})", names.join(", "), potion::deps::LOCK_FILE);
        return Ok(());
    }
    if cmd != "test" && opts.lines.iter().any(Option::is_some) {
        return Err("error: `file.potion:<line>` names a test: it is for `potion test`".into());
    }
    // `potion check` and `potion test` take the tests too (and a project's
    // `test/` folder); the other commands leave them out, unread.
    let tests = match cmd {
        "check" => potion::Tests::Check,
        "test" => potion::Tests::Run,
        _ => potion::Tests::Leave,
    };
    // A project: the one the first file belongs to, or the current directory's.
    let start = opts.files.first().cloned().unwrap_or_else(|| PathBuf::from("."));
    let project = match potion::project::Project::find(&start) {
        Some(Ok(p)) if opts.files.iter().all(|f| p.contains(f) || (tests != potion::Tests::Leave && p.in_test_dir(f))) => Some(p),
        Some(Err(e)) => return Err(format!("error: {e}")),
        _ => None,
    };
    let target = match &opts.target {
        Some(t) => Some(potion::release::Target::parse(t).map_err(|e| format!("error: {e}"))?),
        None => None,
    };
    if cmd == "migrate" && (project.as_ref().is_none_or(|p| p.sql.is_none()) || !opts.files.is_empty()) {
        return Err(format!("error: `migrate` applies the schema of a {} with [sql] to its database", potion::project::FILE));
    }
    if cmd == "release" && (project.is_none() || !opts.files.is_empty()) {
        return Err(format!("error: `release` packages a project: run it in a folder with a {}", potion::project::FILE));
    }
    if project.is_none() && opts.files.is_empty() && cmd != "repl" {
        return Err(format!("error: missing input file (or a {} in this directory or above)\n\n{USAGE}", potion::project::FILE));
    }
    // `potion doc` writes its pages to `-o`, or `doc/` (next to potion.toml).
    let doc_dir = opts.out_dir.clone().unwrap_or_else(|| project.as_ref().map(|p| p.root.join("doc")).unwrap_or_else(|| PathBuf::from("doc")));
    let out_dir = opts
        .out_dir
        .clone()
        .or_else(|| project.as_ref().map(|p| p.output.clone()))
        // `potion repl` with only the lib: nothing to keep.
        .unwrap_or_else(|| if cmd == "repl" && opts.files.is_empty() { std::env::temp_dir().join(format!("potion-repl-{}", env!("CARGO_PKG_VERSION"))) } else { PathBuf::from("_build") });
    // Tests are built apart from the program.
    let out_dir = if cmd == "test" { out_dir.join("test") } else { out_dir };
    let no_nif = opts.no_nif || project.as_ref().is_some_and(|p| p.no_nif);
    let given_out = opts.out_dir.is_some();
    let opts = &Opts { out_dir: Some(out_dir), no_nif, ..opts.clone() };
    let out_dir = opts.out_dir.as_ref().unwrap();
    if opts.clean {
        // Everything in a project's own output directory is a build's; where
        // `-o` says, or next to the project's files, may be other files.
        let own = !given_out && project.as_ref().is_some_and(|p| !p.root.starts_with(&p.output));
        potion::kept::clean(out_dir, own)?;
    }
    let mut kept = potion::kept::Kept::read(out_dir);
    potion::regex::trust(kept.regexes());

    // Without the NIF, pure functions only exist as BEAM code.
    let fallback = opts.beam_fallback || project.as_ref().is_some_and(|p| p.beam_fallback);
    let rust = match &project {
        Some(p) => p.rust_setup().map_err(|e| format!("error: {e}"))?,
        None => potion::RustSetup::default(),
    };
    // Checks and code of unchanged modules, where the code goes to `out_dir`.
    let cache = kept.erlang().filter(|_| matches!(cmd, "build" | "run" | "start" | "test" | "release")).map(|erlang| potion::cache::Setup {
        file: out_dir.join(potion::cache::FILE),
        mode: potion::cache::Mode::Last,
        also: erlang.to_string(),
    });
    let options = potion::Options { beam_fallback: fallback || opts.no_nif, no_nif: opts.no_nif, rust, tests, keep_ast: cmd == "doc", all_lib: cmd == "repl", cache, ..Default::default() };
    // Hex packages: fetched (if needed) and compiled first: Potion packages
    // among them are compiled from their sources with the program.
    let dep_paths = match (&project, cmd) {
        (Some(p), "build" | "run" | "start" | "release" | "test" | "repl" | "migrate") => potion::deps::ensure(p, locked).map_err(|e| format!("error: {e}"))?,
        _ => Vec::new(),
    };
    let mut outputs = match &project {
        Some(p) => potion::compile_project(p, &options).map_err(|e| e.render())?,
        None if opts.files.is_empty() => potion::compile_sources_with(Vec::new(), &opts.search, &options).map_err(|e| e.render())?,
        None => potion::compile_files_with(&opts.files, &opts.search, &options).map_err(|e| e.render())?,
    };
    kept.add_regexes(potion::regex::valid());
    let mut run_module = None;
    if cmd == "start" && project.as_ref().is_none_or(|p| p.application.is_none()) {
        return Err(format!("error: `start` needs a {} with `[application] supervisor = \"App\"`", potion::project::FILE));
    }
    // `[application] supervisor = "App"` names a supervisor of the project.
    if let Some((p, sup)) = project.as_ref().and_then(|p| Some((p, p.application.as_ref()?))) {
        if !outputs.iter().any(|o| !o.extern_only && &o.module == sup && o.kind == "supervisor") {
            let what = match outputs.iter().find(|o| &o.module == sup) {
                Some(o) => format!("`{sup}` is a {}", o.kind),
                None => format!("project `{}` has no `{sup}`", p.name),
            };
            return Err(format!("error: {}: [application] `supervisor = \"{sup}\"` names no supervisor: {what}", potion::project::FILE));
        }
    }
    // `potion test`: the tests to run, found before anything is built.
    let selected = if cmd == "test" { Some(select_tests(&outputs, opts)?) } else { None };
    if selected.as_ref().is_some_and(|s| s.is_empty()) {
        for out in &outputs {
            for w in out.render_warnings() {
                eprint!("{w}");
            }
        }
        let none = format!("no tests found{}", if opts.files.is_empty() { "" } else { " in the given files" });
        if opts.require_tests {
            return Err(format!("error: {none}"));
        }
        println!("{none}");
        return Ok(());
    }
    if let Some(p) = project.as_ref().filter(|_| cmd != "test") {
        // In a project `run` names a module (or a file); listed files narrow the outputs.
        if cmd == "run" && opts.files.is_empty() {
            let (module, rest) = opts.rest.split_first().ok_or("error: `run` needs a module name and a function name")?;
            if !outputs.iter().any(|o| !o.extern_only && &o.module == module) {
                return Err(format!("error: no module `{module}` in project `{}`", p.name));
            }
            run_module = Some((module.clone(), rest.to_vec()));
        } else if !opts.files.is_empty() {
            let wanted: Vec<_> = opts.files.iter().filter_map(|f| f.canonicalize().ok()).collect();
            if cmd == "check" {
                outputs.retain(|o| o.path.canonicalize().is_ok_and(|p| wanted.contains(&p)));
            } else {
                // `run file.potion` runs that file's module; everything is still built.
                let first = outputs.iter().find(|o| o.path.canonicalize().is_ok_and(|p| p == wanted[0]));
                run_module = first.map(|o| (o.module.clone(), opts.rest.clone()));
            }
        }
    }

    for out in &outputs {
        for w in out.render_warnings() {
            eprint!("{w}");
        }
    }
    // .erl / .ex files of the project.
    let foreign = project.as_ref().map(potion::foreign::sources).unwrap_or_default();
    if let Some(p) = &project {
        for w in potion::foreign::ignored_warnings(p, &foreign) {
            eprintln!("{w}");
        }
        let modules: Vec<(String, PathBuf)> =
            outputs.iter().filter(|o| !o.extern_only).map(|o| (o.module.clone(), o.path.clone())).collect();
        let enabled = potion::foreign::Sources { erl: if p.erlang { foreign.erl.clone() } else { Vec::new() }, ..Default::default() };
        potion::foreign::check_names(&enabled, &modules).map_err(|e| format!("error: {e}"))?;
        if p.elixir {
            potion::foreign::check_bridges(&foreign, &modules).map_err(|e| format!("error: {e}"))?;
        }
    }

    if cmd == "doc" {
        let pages = potion::doc::pages(&outputs);
        let readme_dir = project.as_ref().map(|p| p.root.clone()).unwrap_or_else(|| PathBuf::from("."));
        let readme = std::fs::read_to_string(readme_dir.join("README.md")).ok();
        let title = project.as_ref().map(|p| p.name.clone()).unwrap_or_else(|| "Documentation".into());
        potion::doc::write(&title, readme.as_deref(), &pages, &doc_dir).map_err(|e| format!("error: {}: {e}", doc_dir.display()))?;
        println!("wrote {} ({} declarations)", doc_dir.join("index.html").display(), pages.len());
        return Ok(());
    }
    if cmd == "check" {
        kept.write();
        for out in outputs.iter().filter(|o| o.kind != "runtime" && o.kind != "native" && o.package.is_none() && !o.lib && o.module != potion::config::MODULE) {
            if out.extern_only {
                println!("ok: extern declarations {}", out.path.display());
            } else if potion::provide::is_block(&out.module) {
                println!("ok: provide block {}", out.path.display());
            } else {
                println!("ok: {} {}", out.kind, out.module);
            }
        }
        return Ok(());
    }

    let fetched = project.as_ref().filter(|_| opts.locked).map(potion::deps::dir);
    let mut linux_nifs = Vec::new();
    let mut loaded: Vec<(String, String)> = Vec::new();
    // Every module's code, then all of them compiled at once.
    let mut written: Vec<PathBuf> = Vec::new();
    let mut stale: Vec<PathBuf> = Vec::new();
    let mut new: Vec<(String, &str)> = Vec::new();
    for out in outputs.iter().filter(|o| !o.extern_only) {
        if let Some(t) = target {
            let dir = out_dir.join("release").join("native-out");
            std::fs::create_dir_all(&dir).map_err(|e| format!("error: {}: {e}", dir.display()))?;
            if !opts.no_nif {
                linux_nifs.extend(potion::build_nif_linux(out, out_dir, t.platform(), &dir)?);
            }
        }
        // A module whose code did not change is not compiled again.
        let same = kept.is_built(&out.beam(), &out.forms);
        let forms_path = if same && !opts.keep_abstr && !opts.emit_erl {
            out_dir.join(format!("{}.abstr", out.beam()))
        } else {
            potion::write_forms(out, out_dir).map_err(|e| format!("error: {e}"))?
        };
        if !same {
            stale.push(forms_path.clone());
            new.push((out.beam(), &out.forms));
        }
        written.push(forms_path);
    }
    let unchanged = written.len() - stale.len();
    potion::erlc_all(&stale, out_dir)?;
    new.iter().for_each(|(name, forms)| kept.built(name, forms));
    for (out, forms_path) in outputs.iter().filter(|o| !o.extern_only).zip(written) {
        let beam = potion::beam_path(&forms_path, out_dir);
        let erl = if opts.emit_erl { Some(potion::write_erl(&forms_path, out_dir)?) } else { None };
        if !opts.keep_abstr {
            let _ = std::fs::remove_file(&forms_path);
        }
        let nif = if opts.no_nif { None } else { potion::build_nif_with(out, out_dir, None, fetched.as_deref())? };
        if cmd == "build" {
            if stale.contains(&forms_path) {
                println!("wrote {}", beam.display());
            }
            if let Some(erl) = erl {
                println!("wrote {} (readable Erlang version)", erl.display());
            }
            if let Some(nif) = nif {
                println!("wrote {} (native code for pure functions)", nif.display());
                loaded.push((out.module.clone(), nif.file_stem().unwrap_or_default().to_string_lossy().to_string()));
            }
        }
    }
    // Once every module is written (the native functions' module too).
    for (module, native) in &loaded {
        if kept.loads(native) {
            continue;
        }
        if potion::nif_loaded(module, out_dir)? {
            kept.loaded(native);
        } else {
            if options.beam_fallback {
                eprintln!("warning: the NIF library of {module} did not load; its pure functions will run as BEAM code");
            } else {
                eprintln!("warning: the NIF library of {module} did not load; calls to its pure functions will fail");
            }
        }
    }
    // With `no_nif`, the Rust functions that run as their Potion bodies.
    let bodies: Vec<&String> = outputs.iter().flat_map(|o| o.bodies.iter()).collect();
    if cmd == "build" && opts.no_nif && !bodies.is_empty() {
        let mut names: Vec<&str> = bodies.iter().map(|b| b.as_str()).collect();
        names.sort();
        names.dedup();
        println!("no_nif: these Rust functions run as their Potion bodies: {}", names.join(", "));
    }
    // Erlang and Elixir files, after the Potion modules they may use.
    if let Some(p) = &project {
        potion::foreign::write_bridges(p, &outputs, &mut kept).map_err(|e| format!("error: {e}"))?;
        let built = potion::foreign::compile(p, &foreign, &dep_paths).map_err(|e| format!("error: {e}"))?;
        if cmd == "build" {
            for f in built {
                println!("compiled {}", f.display());
            }
        }
    }
    kept.write();
    if cmd == "build" && unchanged > 0 {
        println!("unchanged: {unchanged} module{}", if unchanged == 1 { "" } else { "s" });
    }
    // The Hex packages' own application names, from their `.app` files.
    let mut apps: Vec<String> = Vec::new();
    if let Some(p) = &project {
        for dir in dep_paths.iter().filter(|d| d.starts_with(potion::deps::dir(p))) {
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|e| e == "app") {
                    if let Some(stem) = path.file_stem() {
                        apps.push(stem.to_string_lossy().to_string());
                    }
                }
            }
        }
        apps.sort();
    }
    // An application: its `.app` file, next to the modules.
    let app = project.as_ref().and_then(|p| Some((p, p.application.as_ref()?)));
    if let Some((p, sup)) = app {
        let modules: Vec<String> = outputs.iter().filter(|o| !o.extern_only).map(|o| potion::codegen::beam_module(&o.module)).collect();
        let file = out_dir.join(format!("{}.app", p.name));
        std::fs::write(&file, p.app_file(sup, &modules, &apps)).map_err(|e| format!("error: cannot write {}: {e}", file.display()))?;
        if cmd == "build" {
            println!("wrote {} (application `{}`, started with supervisor `{sup}`)", file.display(), p.name);
        }
    }
    if cmd == "build" {
        return Ok(());
    }
    let mut dep_paths = dep_paths;
    if project.as_ref().is_some_and(|p| p.elixir) && dep_paths.is_empty() {
        dep_paths = potion::deps::elixir_paths();
    }
    if cmd == "release" {
        let p = project.as_ref().unwrap();
        let file = potion::release::make(&potion::release::Inputs {
            project: p,
            out_dir,
            nifs: target.map(|_| linux_nifs),
            dep_paths: &dep_paths,
            dep_apps: &apps,
            target,
        })
        .map_err(|e| format!("error: {e}"))?;
        println!("wrote {}", file.display());
        return Ok(());
    }
    if let Some(p) = &project {
        dep_paths.extend(potion::deps::link_priv(p).map_err(|e| format!("error: {e}"))?);
    }
    // `[application]`: started first (`run`), or only (`start`); not for
    // tests, which start what they need.
    let app = app.filter(|_| cmd != "test");
    // The `[application] config` function runs first, before anything starts,
    // then the log starts.
    let config = potion::config_call(&outputs);
    let only_app = app.map(|(p, _)| {
        format!(
            "case application:ensure_all_started({}) of {{ok, _}} -> ok; {{error, Why}} -> io:format(standard_error, \"error: application `~s` did not start: ~tp~n\", [{}, Why]), halt(1) end, ",
            potion::codegen::atom(&p.name),
            potion::codegen::atom(&p.name)
        )
    });
    // Where the application is not started, its settings in sys.config are
    // not there before it is loaded.
    let own_settings = match &project {
        Some(p) if p.sys_config.is_some() => potion::load_app(&p.name),
        _ => String::new(),
    };
    let start_app = Some(format!("{config}{}", only_app.clone().unwrap_or_else(|| own_settings.clone())));
    // `[application] sys_config`: read as the VM boots.
    let mut boot: Vec<String> = match project.as_ref().and_then(|p| p.sys_config.as_ref()) {
        Some(f) if !f.is_file() => return Err(format!("error: {} (`sys_config` in {}) is not there", f.display(), potion::project::FILE)),
        Some(f) => vec!["-config".into(), f.to_string_lossy().into_owned()],
        None => Vec::new(),
    };
    // `--name`: a node (distribution on), with the cookie of
    // ~/.erlang.cookie.
    if let Some(name) = &opts.name {
        boot.extend(dist_args(name)?);
    }
    // `[env]`: the `.env` files, as the VM's own environment variables (the
    // machine's own values win).
    let mut env_vars = match project.as_ref() {
        Some(p) if !p.env_files.is_empty() => {
            let (vars, warning) = potion::dotenv::load(&p.env_files, &|n| std::env::var_os(n).is_some()).map_err(|e| format!("error: {e}"))?;
            if let Some(w) = warning {
                eprintln!("warning: {w}");
            }
            vars
        }
        _ => Vec::new(),
    };
    // A node named with an address: the epmd its VM starts, when none runs,
    // listens there too (and on loopback), not on every interface.
    if let Some(ip) = opts.name.as_ref().and_then(|n| n.split_once('@')).and_then(|(_, h)| h.parse::<std::net::Ipv4Addr>().ok()) {
        if std::env::var_os("ERL_EPMD_ADDRESS").is_none() {
            env_vars.push(("ERL_EPMD_ADDRESS".into(), ip.to_string()));
        }
    }
    let erl = std::env::var("ERL").unwrap_or_else(|_| "erl".to_string());
    if cmd == "repl" {
        let search: Vec<PathBuf> = if project.is_some() { Vec::new() } else { opts.search.clone() };
        // The prompt's own files, apart from those of another prompt.
        let own = out_dir.join(".repl").join(std::process::id().to_string());
        let mut session = potion::repl::Session::new(project.clone(), &opts.files, &search, &own.join("work")).map_err(|e| format!("error: {e}"))?;
        session.native = (options.no_nif, options.beam_fallback);
        let start = if opts.no_start { format!("{config}{own_settings}") } else { start_app.unwrap_or_default() };
        let result = potion::repl::run(potion::repl::Setup { erl, out_dir: out_dir.clone(), own: own.clone(), dep_paths: dep_paths.clone(), env_vars, boot, start, options, session });
        let _ = std::fs::remove_dir_all(&own);
        return result;
    }
    if cmd == "migrate" {
        // The `config` function and the Hex packages' applications, as for
        // tests; then only the database entry, which applies the schema.
        let call = format!("{config}{own_settings}{}{}", potion::start_apps(&apps), potion::MIGRATE_CALL);
        let status = Command::new(&erl)
            .args(["-noshell", "+pc", "unicode", "-kernel", "standard_io_encoding", "unicode", "-pa"])
            .arg(out_dir)
            .args(dep_paths.iter().flat_map(|p| [std::ffi::OsStr::new("-pa"), p.as_os_str()]))
            .args(&boot)
            .args(["-eval", &call])
            .envs(env_vars.iter().map(|(k, v)| (k, v)))
            .stdin(std::process::Stdio::null())
            .status()
            .map_err(|e| format!("error: could not run `{erl}`: {e}"))?;
        // Exit status 1: the VM said why.
        return match status.code() {
            Some(0) => Ok(()),
            Some(1) => Err(String::new()),
            _ => Err("error: the Erlang VM exited with an error; the schema may be partly applied (each file is applied whole or not at all)".into()),
        };
    }
    if let Some(selected) = selected {
        return run_tests(&erl, out_dir, &dep_paths, &env_vars, &boot, &format!("{config}{own_settings}"), &apps, &selected);
    }
    if cmd == "start" && opts.watch {
        let p = project.as_ref().unwrap();
        return watch(p, &options, out_dir, &dep_paths, &env_vars, &boot, &outputs, &only_app.unwrap_or_default(), &apps);
    }
    if cmd == "start" {
        let p = project.as_ref().unwrap();
        let call = format!("{}io:format(\"started ~s (stop with Ctrl-C)~n\", [{}]).", start_app.unwrap_or_default(), potion::codegen::atom(&p.name));
        let status = Command::new(&erl)
            .args(["-noshell", "+pc", "unicode", "-kernel", "standard_io_encoding", "unicode", "-pa"])
            .arg(out_dir)
            .args(dep_paths.iter().flat_map(|p| [std::ffi::OsStr::new("-pa"), p.as_os_str()]))
            .args(&boot)
            .args(["-eval", &call])
            .envs(env_vars.iter().map(|(k, v)| (k, v)))
            .status()
            .map_err(|e| format!("error: could not run `{erl}`: {e}"))?;
        return if status.success() { Ok(()) } else { Err("error: the Erlang VM exited with an error".into()) };
    }
    let (module, rest) = match run_module {
        Some(m) => m,
        None => {
            let out = outputs
                .iter()
                .find(|o| !o.extern_only)
                .ok_or("error: this file only declares extern modules; there is nothing to run")?;
            (out.module.clone(), opts.rest.clone())
        }
    };

    // run: call Module:Function(Args...) in a fresh VM and print the result.
    let (func, fargs) = rest.split_first().ok_or("error: `run` needs a function name")?;
    let call = format!(
        "{}io:format(\"~tp~n\", [{}:{}({})]), {}halt().",
        start_app.unwrap_or_default(),
        potion::codegen::atom(&potion::codegen::beam_module(&module)),
        potion::codegen::atom(func),
        fargs.join(", "),
        potion::LOG_WRITTEN
    );
    let status = Command::new(&erl)
        // `+pc unicode`: print UTF-8 binaries (strings) as text. Text goes
        // out as UTF-8 whatever the locale, as Elixir does: with a C locale the
        // BEAM would write `ç` as one latin1 byte and `☕` as `\x{2615}`.
        .args(["-noshell", "+pc", "unicode", "-kernel", "standard_io_encoding", "unicode", "-pa"])
        .arg(out_dir)
        .args(dep_paths.iter().flat_map(|p| [std::ffi::OsStr::new("-pa"), p.as_os_str()]))
        .args(&boot)
        .args(["-eval", &call])
        .envs(env_vars.iter().map(|(k, v)| (k, v)))
        .status()
        .map_err(|e| format!("error: could not run `{erl}`: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("error: the Erlang VM exited with an error".into())
    }
}

/// A test to run: the module it is in (its Potion name) and the test.
struct Selected {
    module: String,
    test: potion::TestInfo,
}

/// The tests `potion test` runs: all of them, or those of the given files
/// (a test file's, or the test file next to a source file), at a line if
/// one is given (the test that starts there or last before it).
fn select_tests(outputs: &[potion::CompileOutput], opts: &Opts) -> Result<Vec<Selected>, String> {
    let same = |a: &Path, b: &Path| a.canonicalize().ok().zip(b.canonicalize().ok()).is_some_and(|(a, b)| a == b);
    let all: Vec<Selected> = outputs
        .iter()
        .filter(|o| !o.extern_only && o.kind != "runtime" && o.kind != "native")
        .flat_map(|o| o.tests.iter().map(|t| Selected { module: o.module.clone(), test: t.clone() }))
        .collect();
    if opts.files.is_empty() {
        return Ok(all);
    }
    let mut out: Vec<Selected> = Vec::new();
    for (file, line) in opts.files.iter().zip(&opts.lines) {
        let tests_file = if potion::partial::is_test_file(file) { file.clone() } else { potion::partial::test_file_of(file) };
        let mut here: Vec<&Selected> = all.iter().filter(|s| same(&s.test.path, &tests_file)).collect();
        if let Some(n) = line {
            let at = here.iter().filter(|s| s.test.line <= *n).max_by_key(|s| s.test.line).copied();
            here = match at {
                Some(s) => vec![s],
                None => return Err(format!("error: {} has no test at line {n} (or before it)", file.display())),
            };
        }
        for s in here {
            if !out.iter().any(|o| o.module == s.module && o.test.function == s.test.function) {
                out.push(Selected { module: s.module.clone(), test: s.test.clone() });
            }
        }
    }
    Ok(out)
}

/// Runs the tests in a fresh VM, one after another (see
/// src/runtime/test.erl), and shows what failed.
#[allow(clippy::too_many_arguments)]
fn run_tests(erl: &str, out_dir: &Path, dep_paths: &[PathBuf], env_vars: &[(String, String)], boot: &[String], config: &str, apps: &[String], tests: &[Selected]) -> Result<(), String> {
    use std::io::{BufRead, Write};
    // The runner names a test by its place in this list.
    let list: Vec<String> = tests
        .iter()
        .map(|s| format!("{{{}, {}}}", potion::codegen::atom(&potion::codegen::beam_module(&s.module)), potion::codegen::atom(&s.test.function)))
        .collect();
    // The Hex packages' applications, as `potion run` has them.
    let started = potion::start_apps(apps);
    let call = format!("{config}{started}'Potion.test@':main([{}]).", list.join(", "));
    let mut child = Command::new(erl)
        .args(["-noshell", "+pc", "unicode", "-kernel", "standard_io_encoding", "unicode", "-pa"])
        .arg(out_dir)
        .args(dep_paths.iter().flat_map(|p| [std::ffi::OsStr::new("-pa"), p.as_os_str()]))
        .args(boot)
        .args(["-eval", &call])
        .envs(env_vars.iter().map(|(k, v)| (k, v)))
        .stdout(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("error: could not run `{erl}`: {e}"))?;
    let stdout = child.stdout.take().unwrap();
    let (mut ran, mut failed) = (0usize, 0usize);
    let mut out = std::io::stdout();
    for line in std::io::BufReader::new(stdout).lines() {
        let line = line.map_err(|e| format!("error: {e}"))?;
        // A result starts with a 31 byte, maybe after what a test printed
        // without a line break.
        let Some((printed, json)) = line.split_once('\u{1f}') else {
            // What the tests print.
            let _ = writeln!(out, "{line}");
            continue;
        };
        if !printed.is_empty() {
            let _ = writeln!(out, "{printed}");
        }
        let result: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("error: the test runner wrote `{json}`: {e}"))?;
        let Some(test) = result.get("index").and_then(|v| v.as_u64()).and_then(|i| tests.get((i as usize).wrapping_sub(1))) else {
            return Err(format!("error: the test runner wrote `{json}`"));
        };
        ran += 1;
        let text = |k: &str| result.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_string();
        let title = format!("{}: {}", test.module, test.test.name);
        if text("result") == "pass" {
            let _ = writeln!(out, "PASS  {title}");
            continue;
        }
        failed += 1;
        let _ = write!(out, "{}", show_failure(&title, &result, Some(&test.test)));
    }
    let status = child.wait().map_err(|e| format!("error: {e}"))?;
    if !status.success() || ran < tests.len() {
        return Err(format!("error: the Erlang VM running the tests stopped after {ran} of {} tests", tests.len()));
    }
    let noun = if ran == 1 { "test" } else { "tests" };
    if failed == 0 {
        println!("\n{ran} {noun}, all passed");
        Ok(())
    } else {
        // The failures are shown: only the exit code is left.
        println!("\n{ran} {noun}, {failed} failed");
        std::process::exit(1);
    }
}

/// A failed test, as `potion test` shows it: where, the line, and why.
fn show_failure(title: &str, result: &serde_json::Value, test: Option<&potion::TestInfo>) -> String {
    let text = |k: &str| result.get(k).and_then(|v| v.as_str()).map(str::to_string);
    let num = |k: &str| result.get(k).and_then(|v| v.as_u64()).map(|n| n as usize);
    // Where: the `assert`, the error's line, or the test.
    let (file, line, col) = match (text("file"), num("line")) {
        (Some(f), Some(l)) => (PathBuf::from(f), l, num("col")),
        _ => match test {
            Some(t) => (t.path.clone(), t.line, Some(t.col)),
            None => (PathBuf::new(), 0, None),
        },
    };
    let shown = std::env::current_dir().ok().and_then(|d| file.strip_prefix(&d).ok().map(Path::to_path_buf)).unwrap_or_else(|| file.clone());
    let mut s = format!("\nFAIL  {title}\n");
    if line > 0 {
        let gutter = line.to_string();
        let pad = " ".repeat(gutter.len());
        let at = match col {
            Some(c) => format!("{}:{line}:{c}", shown.display()),
            None => format!("{}:{line}", shown.display()),
        };
        let source = std::fs::read_to_string(&file).unwrap_or_default();
        let code = source.lines().nth(line - 1).unwrap_or("");
        s.push_str(&format!("{pad}--> {at}\n{pad} |\n{gutter} | {code}\n{pad} |\n"));
    }
    match (text("result").as_deref(), text("kind").as_deref()) {
        (Some("assert"), Some("compare")) => {
            s.push_str(&format!("  left:  {}\n  right: {}\n", text("left").unwrap_or_default(), text("right").unwrap_or_default()));
        }
        (Some("assert"), Some("no_match")) => {
            s.push_str(&format!("  the pattern does not match: {}\n", text("value").unwrap_or_default()));
        }
        (Some("assert"), _) => s.push_str("  the value is false\n"),
        (Some("error"), _) => s.push_str(&format!("  error: {}\n", text("reason").unwrap_or_default())),
        (Some("linked"), _) => s.push_str(&format!("  a linked process ended: {}\n", text("reason").unwrap_or_default())),
        (Some("timeout"), _) => {
            let ms = num("ms").unwrap_or(60_000);
            let limit = if ms % 1000 == 0 { format!("{} s", ms / 1000) } else { format!("{ms} ms") };
            s.push_str(&format!("  still running after {limit}: stopped\n"));
        }
        _ => s.push_str(&format!("  {result}\n")),
    }
    s
}

/// `potion start --watch`: runs the application, and loads each saved
/// change into it (see `potion::watch`). A change that does not build
/// leaves the running code as it is. A changed `config` function, or
/// sys.config, starts the program again in a new VM.
#[allow(clippy::too_many_arguments)]
fn watch(
    project: &potion::project::Project,
    options: &potion::Options,
    out_dir: &Path,
    dep_paths: &[PathBuf],
    env_vars: &[(String, String)],
    boot: &[String],
    first: &[potion::CompileOutput],
    start_app: &str,
    apps: &[String],
) -> Result<(), String> {
    use std::io::Write;
    let helper = out_dir.join(".watch");
    std::fs::create_dir_all(&helper).map_err(|e| format!("error: {}: {e}", helper.display()))?;
    // The watcher, and the run time it converts states with: a project
    // with no server or struct state does not build that one.
    potion::write_runtime_modules(&["migrate@"], &[(potion::watch::MODULE, potion::watch::FORMS)], &helper, &helper)?;
    let erl = std::env::var("ERL").unwrap_or_else(|_| "erl".to_string());
    let start = |config: &str, env_vars: &[(String, String)], boot: &[String]| -> Result<(std::process::Child, std::process::ChildStdin), String> {
        let call = format!(
            "{config}{start_app}'Potion.watch@':start(), io:format(\"started ~s, watching for changes (stop with Ctrl-C)~n\", [{}]).",
            potion::codegen::atom(&project.name)
        );
        let mut child = Command::new(&erl)
            // `+Bd`: Ctrl-C stops the system (no break menu).
            .args(["-noshell", "+pc", "unicode", "-kernel", "standard_io_encoding", "unicode", "+Bd", "-pa"])
            .arg(out_dir)
            .arg("-pa")
            .arg(&helper)
            .args(dep_paths.iter().flat_map(|p| [std::ffi::OsStr::new("-pa"), p.as_os_str()]))
            .args(boot)
            .args(["-eval", &call])
            .envs(env_vars.iter().map(|(k, v)| (k, v)))
            .stdin(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| format!("error: could not run `{erl}`: {e}"))?;
        let stdin = child.stdin.take().unwrap();
        Ok((child, stdin))
    };
    // What a restart is for: the `config` function, and sys.config's name and text.
    let settings = |p: &potion::project::Project, outputs: &[potion::CompileOutput]| {
        (potion::config_text(outputs), p.sys_config.clone(), p.sys_config.as_ref().and_then(|f| std::fs::read(f).ok()))
    };
    let mut running = Some(start(&potion::config_call(first), env_vars, boot)?);
    let mut now_settings = settings(project, first);
    // Set when the program was started again: if that start fails, the
    // next save tries again.
    let mut restarted = false;
    let snapshot = |p: &potion::project::Project| {
        let mut snap = potion::watch::snapshot(p);
        // sys.config, and the `.env` files (for a start that failed).
        for f in p.sys_config.iter().chain(&p.env_files) {
            snap.insert(f.clone(), std::fs::metadata(f).and_then(|m| m.modified()).ok());
        }
        snap
    };
    let mut seen = snapshot(project);
    let mut version = potion::watch::version(project);
    let stage = out_dir.join(".watch").join("stage");
    let target_dir = out_dir.join("native").join("target");
    loop {
        std::thread::sleep(std::time::Duration::from_millis(300));
        if let Some((child, _)) = running.as_mut() {
            if let Some(status) = child.try_wait().map_err(|e| format!("error: {e}"))? {
                if !restarted {
                    return if status.success() { Ok(()) } else { Err("error: the Erlang VM exited with an error".into()) };
                }
                running = None;
                eprintln!("the program stopped: it starts again at the next save");
            }
        }
        let now = match potion::project::Project::find(&project.root) {
            Some(Ok(p)) => p,
            Some(Err(e)) => {
                let snap = snapshot(project);
                if snap != seen {
                    seen = snap;
                    eprintln!("error: {e}\nthe running code is unchanged");
                }
                continue;
            }
            None => continue,
        };
        let snap = snapshot(&now);
        if snap == seen {
            continue;
        }
        seen = snap;
        if let Some(what) = potion::watch::needs_restart(project, &now) {
            eprintln!("{} changed {what}: stop and run `potion start --watch` again to use it", potion::project::FILE);
            continue;
        }
        let outputs = match potion::compile_project(&now, options) {
            Ok(o) => o,
            Err(e) => {
                eprint!("{}", e.render());
                eprintln!("{}", if running.is_some() { "the running code is unchanged" } else { "the program starts again at the next save that builds" });
                continue;
            }
        };
        for out in &outputs {
            for w in out.render_warnings() {
                eprint!("{w}");
            }
        }
        if let Err(e) = potion::watch::build_stage(&outputs, &stage, &target_dir, options.no_nif) {
            eprintln!("{e}\nthe running code is unchanged");
            continue;
        }
        let changed = potion::watch::install(&stage, out_dir, &outputs).map_err(|e| format!("error: {e}"))?;
        if let Some(sup) = &now.application {
            let modules: Vec<String> = outputs.iter().filter(|o| !o.extern_only).map(|o| o.beam()).collect();
            let _ = std::fs::write(out_dir.join(format!("{}.app", now.name)), now.app_file(sup, &modules, apps));
        }
        let new_version = potion::watch::version(&now);
        let new_settings = settings(&now, &outputs);
        if new_settings != now_settings || running.is_none() {
            // Settings are read as the program starts: it starts again.
            let why = if running.is_none() {
                "starting the program again"
            } else if new_settings.0 != now_settings.0 {
                "the `config` function changed: starting the program again (the servers' state is lost)"
            } else {
                "sys.config changed: starting the program again (the servers' state is lost)"
            };
            eprintln!("{why}");
            if let Some((mut child, stdin)) = running.take() {
                drop(stdin);
                let _ = child.kill();
                let _ = child.wait();
            }
            let env_now = match potion::dotenv::load(&now.env_files, &|n| std::env::var_os(n).is_some()) {
                Ok((vars, _)) if !now.env_files.is_empty() => vars,
                _ => env_vars.to_vec(),
            };
            let mut boot_now: Vec<String> = match &now.sys_config {
                Some(f) => vec!["-config".into(), f.to_string_lossy().into_owned()],
                None => Vec::new(),
            };
            // The node's name stays.
            boot_now.extend(boot.iter().skip(if boot.first().is_some_and(|a| a == "-config") { 2 } else { 0 }).cloned());
            running = Some(start(&potion::config_call(&outputs), &env_now, &boot_now)?);
            now_settings = new_settings;
            restarted = true;
            version = new_version;
            continue;
        }
        if changed.is_empty() {
            continue;
        }
        let line = potion::watch::request(&changed, &version, &new_version);
        let Some((_, stdin)) = running.as_mut() else { continue };
        if stdin.write_all(line.as_bytes()).and_then(|_| stdin.flush()).is_err() {
            continue;
        }
        version = new_version;
    }
}

