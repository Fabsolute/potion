//! `provide { ... }`, `= provided` and what is marked `provide`: run through
//! the `potion` command, and the compile errors.
//! The running parts are skipped (with a message) without Erlang/OTP.

use std::path::{Path, PathBuf};
use std::process::Command;

fn have_erlang() -> bool {
    Command::new("erl").args(["-noshell", "-eval", "halt()."]).output().is_ok()
}

/// A project of its own in a temporary folder, removed at the end.
struct Project(PathBuf);

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Project {
    fn new(name: &str, files: &[(&str, &str)]) -> Project {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("provide_{name}"));
        let _ = std::fs::remove_dir_all(&root);
        let p = Project(root);
        p.write("potion.toml", "[project]\nname = \"app\"\nversion = \"0.1.0\"\n");
        files.iter().for_each(|(f, text)| p.write(f, text));
        p
    }

    fn write(&self, file: &str, text: &str) {
        let path = self.0.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn potion_in(&self, dir: &str, args: &[&str]) -> (bool, String, String) {
        let o = Command::new(env!("CARGO_BIN_EXE_potion")).args(args).current_dir(self.0.join(dir)).stdin(std::process::Stdio::null()).output().unwrap();
        (o.status.success(), String::from_utf8_lossy(&o.stdout).to_string(), String::from_utf8_lossy(&o.stderr).to_string())
    }

    fn run(&self) -> String {
        let (ok, out, err) = self.potion_in("", &["run", "Main", "main"]);
        assert!(ok, "{out}{err}");
        out.trim().trim_end_matches("ok").trim().to_string()
    }

    fn check_fails(&self) -> String {
        let (ok, out, err) = self.potion_in("", &["check"]);
        assert!(!ok, "expected an error: {out}");
        err
    }
}

const STORES: &str = r#"
interface Store for S {
    function get(s: S, key: string): string;
}
interface Mail for M {
    function send(m: M, to: string): string;
}
interface Tenant for T {
    function name(t: T): string;
}
interface Clock for C {
    function hour(c: C): int;
}
server Memory(says: string = "memory"): Store {
    export call get(s: Memory, key: string): string -> "${s.says} ${key}";
}
struct Smtp(host: string, store: Store = provided): Mail {
    export function send(m: Smtp, to: string): string -> "${m.host} to ${m.store.get(to)}";
}
struct Shop(id: string): Tenant {
    export function name(t: Shop): string -> t.id;
}
struct Noon(): Clock {
    export function hour(c: Noon): int -> 12;
}
struct Settings(name: string);
struct User(name: string);
"#;

#[test]
fn values_from_the_program() {
    if !have_erlang() {
        return eprintln!("skipping: erl not found");
    }
    let p = Project::new(
        "values",
        &[
            ("src/Stores.potion", STORES),
            (
                "src/Main.potion",
                r#"
interface Repo<T> for R {
    function all(r: R): list<T>;
}
struct Users(names: list<string>): Repo<User> {
    export function all(r: Users): list<User> -> [n in r.names -> User(n)];
}
provide {
    Store: App.Memory,
    Store as Backup: App.Other,
    Mail: 1 + 1 == 2 ? Smtp("a") : Smtp("b"),
    Settings: once Main.load(),
    list<Mail>: [Smtp("x"), Smtp("y")],
    Repo<User>: Users(["ada", "bo"]),
    server<Memory>: App.Other,
}
supervisor App {
    Memory();
    Memory("other") as Other;
}
struct Account(key: string, store: Store = provided) {
    export function token(a: Account): string -> a.store.get(a.key);
}
server Greeter(store: Store = provided Backup) {
    export call who(g: Greeter): string -> g.store.get("who");
}
module Main {
    export function load(): Settings {
        IO.println("loading");
        return Settings("shop");
    }
    function backup(s: Store = provided Backup): string -> s.get("k");
    function title(s: Settings = provided): string -> s.name;
    function users(r: Repo<User> = provided): int -> List.length(r.all());
    function mails(all: list<Mail> = provided): string -> String.join([m in all -> m.send("z")], ", ");
    function memory(m: server<Memory> = provided): string -> m.get("m");
    export function send(to: string, mail: Mail = provided): string -> mail.send(to);
    function hour(clock: Clock = provided ?? Noon()): int -> clock.hour();
    export function main() {
        App.start();
        IO.println(Account("k").token());
        IO.println(Account("k", App.Other).token());
        IO.println(backup());
        IO.println(send("ada"));
        IO.println(send("ada", mail: Smtp("mine", store: App.Other)));
        IO.println("${title()} ${title()} ${users()} ${hour()}");
        IO.println(mails());
        IO.println(memory());
        IO.println(Greeter.start().who());
    }
}
"#,
            ),
        ],
    );
    assert_eq!(
        p.run(),
        "memory k\nother k\nother k\na to memory ada\nmine to other ada\nloading\nshop shop 2 12\nx to memory z, y to memory z\nother m\nother who"
    );
    // A function with a `provided` parameter keeps its shorter form for
    // Erlang; a plain value goes through nothing else.
    let forms = std::fs::read_to_string(p.0.join("_build/Potion.Provide@.abstr")).unwrap_or_default();
    assert!(!forms.contains("provided_test"), "{forms}");
}

#[test]
fn values_for_a_while() {
    if !have_erlang() {
        return eprintln!("skipping: erl not found");
    }
    let p = Project::new(
        "scoped",
        &[
            ("src/Stores.potion", STORES),
            (
                "src/Main.potion",
                r#"
provide {
    Tenant: scoped Shop("nobody"),
    Mail: scoped Smtp("mail"),
    Store: App.Memory,
}
supervisor App { Memory(); }
module Main {
    function tenant(t: Tenant = provided): string -> t.name();
    function request(id: string): string {
        provide { Tenant: Shop(id) }
        const task = Task.start(() -> tenant());
        return "${tenant()} ${Task.await(task)}";
    }
    function nested(): string {
        provide { Tenant: Shop("outer") }
        const inner = request("inner");
        if (inner != "") {
            provide { Tenant: Shop("block") }
            IO.println(tenant());
        }
        return "${inner} ${tenant()}";
    }
    function fails(): int {
        provide { Tenant: Shop("raised") }
        raise "no";
    }
    export function main() {
        IO.println(tenant());
        IO.println(nested());
        IO.println(String.join(Task.map(["a", "b"], id -> request(id)), ", "));
        provide { Tenant: Shop("all") }
        IO.println(String.join(Task.map([1, 2], n -> "${n} ${tenant()}"), ", "));
        const failed = try fails();
        IO.println("${failed == Ok(1)} ${tenant()}");
    }
}
"#,
            ),
        ],
    );
    assert_eq!(p.run(), "nobody\nblock\ninner inner outer\na a, b b\n1 all, 2 all\nfalse all");
}

#[test]
fn values_marked_provide() {
    if !have_erlang() {
        return eprintln!("skipping: erl not found");
    }
    // No `provide` block at all.
    let source = r#"
interface Check for C {
    function name(c: C): string;
}
provide struct DiskCheck(): Check {
    export function name(c: DiskCheck): string -> "disk";
}
provide struct StoreCheck(store: Store = provided): Check {
    export function name(c: StoreCheck): string -> c.store.get("check");
}
provide struct Local(): Mail {
    export function send(m: Local, to: string): string -> "local ${to}";
}
supervisor Data {
    provide Memory();
}
supervisor App {
    Data();
    provide Topic<string, int>() as Numbers;
}
module Main {
    function all(checks: list<Check> = provided): string -> String.join([c in checks -> c.name()], ", ");
    export function send(mail: Mail = provided, local: Local = provided): string -> "${mail.send("a")} ${local.send("b")}";
    function memory(m: server<Memory> = provided): string -> m.get("m");
    function members(t: Topic<string, int> = provided): int -> List.length(t.members("x"));
    export function main() {
        App.start();
        IO.println(all());
        IO.println(send());
        IO.println("${memory()} ${members()}");
    }
}
"#;
    let p = Project::new("marks", &[("src/Stores.potion", STORES), ("src/Main.potion", source)]);
    assert_eq!(p.run(), "disk, memory check\nlocal a local b\nmemory m 0");
    // The block wins over a mark.
    p.write("src/provide.potion", "provide {\n    Mail: Smtp(\"block\"),\n}\n");
    assert_eq!(p.run(), "disk, memory check\nblock to memory a local b\nmemory m 0");
    // Two marked ones: only an error where a single one is wanted.
    p.write("src/provide.potion", "provide struct Other(): Mail {\n    export function send(m: Other, to: string): string -> to;\n}\n");
    let err = p.check_fails();
    assert!(err.contains("`Local` and `Other` are all marked `provide` as the `Mail`: say which one it is in the program's `provide { ... }` block"), "{err}");
    p.write("src/provide.potion", "provide struct Bad(host: string): Mail {\n    export function send(m: Bad, to: string): string -> to;\n}\n");
    let err = p.check_fails();
    assert!(err.contains("a struct marked `provide` is built without values, so each of its fields has a default: `host` has none"), "{err}");
    p.write("src/provide.potion", "provide server Bad() { export call get(s: Bad): int -> 1; }\n");
    let err = p.check_fails();
    assert!(err.contains("a server runs under a supervisor"), "{err}");
    std::fs::remove_file(p.0.join("src/provide.potion")).unwrap();
    // What only a marked struct needs, and is not there.
    p.write("src/Main.potion", &source.replace("provide Memory();", "Memory();").replace("IO.println(\"${memory()} ${members()}\");", "").replace("function memory(m: server<Memory> = provided): string -> m.get(\"m\");", ""));
    let err = p.check_fails();
    assert!(err.contains("nothing provides `Store`") && err.contains("which field `store` of `StoreCheck` needs") && err.contains("Main.potion:8:"), "{err}");
}

#[test]
fn values_of_tests() {
    if !have_erlang() {
        return eprintln!("skipping: erl not found");
    }
    let p = Project::new(
        "tests",
        &[
            ("src/Stores.potion", STORES),
            (
                "src/Main.potion",
                r#"
provide {
    Mail: Smtp("real"),
    Store: App.Memory,
    Settings: once Settings("real"),
    Tenant: scoped Shop("nobody"),
}
supervisor App { Memory(); }
server Worker() {
    export call work(w: Worker): string -> Main.send("worker");
}
module Main {
    export function send(to: string, mail: Mail = provided): string -> mail.send(to);
    export function title(s: Settings = provided): string -> s.name;
    export function tenant(t: Tenant = provided): string -> t.name();
    export function request(): string {
        provide { Tenant: Shop("request") }
        return tenant();
    }
}
"#,
            ),
            (
                "test/Fake.potion",
                r#"
struct Fake(answer: string): Mail {
    export function send(m: Fake, to: string): string -> "${m.answer} ${to}";
}
"#,
            ),
            (
                "test/main.test.potion",
                r#"
module MainTest {
    test "a fake reaches every process" {
        provide { Mail: Fake("fake") }
        assert Main.send("a") == "fake a";
        assert Worker.start().work() == "fake worker";
        if (true) {
            provide { Mail: Fake("inner") }
            assert Main.send("a") == "inner a";
        }
        assert Main.send("a") == "fake a";
    }
    test "the program's own again" {
        App.start();
        assert Main.send("a") == "real to memory a";
        assert Main.title() == "real";
    }
    test "once and scoped" {
        provide { Settings: Settings("fake"), Tenant: Shop("test") }
        assert Main.title() == "fake";
        assert Main.tenant() == "test";
        assert Main.request() == "request";
        assert Main.tenant() == "test";
    }
    test "a server of the test's own" {
        provide { Store: Memory.start("mine") }
        assert Smtp("h").send("a") == "h to mine a";
    }
}
"#,
            ),
        ],
    );
    let (ok, out, err) = p.potion_in("", &["test"]);
    assert!(ok && out.contains("4 tests, all passed"), "{out}{err}");
    // A block in the `test/` folder: for a package, whose program provides,
    // and over the program's own.
    p.write("test/provide.potion", "provide {\n    Mail: Fake(\"block\"),\n    Clock: Noon(),\n}\n");
    p.write(
        "test/main.test.potion",
        "module MainTest {\n    function hour(c: Clock = provided): int -> c.hour();\n    test \"the folder's block\" {\n        assert Main.send(\"a\") == \"block a\";\n        assert hour() == 12;\n        assert Main.title() == \"real\";\n    }\n}\n",
    );
    let (ok, out, err) = p.potion_in("", &["test"]);
    assert!(ok && out.contains("1 test, passed") || out.contains("all passed"), "{out}{err}");
    let (ok, _, err) = p.potion_in("", &["build"]);
    assert!(ok, "{err}");
}

#[test]
fn values_for_a_package() {
    if !have_erlang() {
        return eprintln!("skipping: erl not found");
    }
    let lib = "namespace Kit;\ninterface Store for S {\n    function get(s: S, key: string): string;\n}\nstruct Sessions(name: string, store: Store = provided) {\n    export function open(s: Sessions): string -> \"${s.name} ${s.store.get(\"id\")}\";\n}\n";
    let main = r#"
use Kit;
struct Fixed(text: string): Store {
    export function get(s: Fixed, key: string): string -> "${s.text} ${key}";
}
provide {
    Store: Fixed("program"),
}
module Main {
    export function main() {
        IO.println(Sessions("s").open());
    }
}
"#;
    let p = Project::new(
        "package",
        &[
            ("kit/potion.toml", "[project]\nname = \"kit\"\nversion = \"0.1.0\"\n\n[package]\ndescription = \"A kit\"\nlicenses = [\"MIT\"]\n"),
            ("kit/src/Sessions.potion", lib),
            // Not the program's.
            ("kit/src/own.potion", "namespace Kit;\nstruct Own(): Store {\n    export function get(s: Own, key: string): string -> \"package\";\n}\nprovide {\n    Store: Own(),\n}\n"),
            ("app/potion.toml", "[project]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nkit = { path = \"../kit\" }\n"),
            ("app/src/Main.potion", main),
        ],
    );
    let (ok, out, err) = p.potion_in("app", &["run", "Main", "main"]);
    assert!(ok && out.starts_with("s program id"), "{out}{err}");
    // Nothing provided: an error in the program, not in the package.
    p.write("app/src/Main.potion", &main.replace("provide {\n    Store: Fixed(\"program\"),\n}\n", ""));
    let (ok, _, err) = p.potion_in("app", &["check"]);
    assert!(!ok && err.contains("nothing provides `Kit.Store`") && err.contains("Main.potion:8:"), "{err}");
    // Its fields keep what they get.
    p.write("app/src/Main.potion", &main.replace("Store: Fixed", "Store: scoped Fixed"));
    let (ok, _, err) = p.potion_in("app", &["check"]);
    assert!(!ok && err.contains("field `store` of `Sessions`, in a package, would keep the one") && err.contains("Main.potion:7:"), "{err}");
}

#[test]
fn once_is_built_again_after_an_update() {
    if !have_erlang() {
        return eprintln!("skipping: erl not found");
    }
    use std::io::BufRead;
    let main = |text: &str| {
        format!(
            r#"
provide {{ Settings: once Main.load() }}
server Ticker() {{
    function init(t: Ticker): Ticker {{
        send_after(self(), #tick, 100);
        return t;
    }}
    receive(t: Ticker, message: #tick): Ticker {{
        send_after(self(), #tick, 100);
        IO.println(Main.title());
        return t;
    }}
}}
supervisor App {{ Ticker(); }}
module Main {{
    export function load(): Settings {{
        IO.println("loading");
        return Settings("{text}");
    }}
    export function title(s: Settings = provided): string -> s.name;
}}
"#
        )
    };
    let p = Project::new("watch", &[("src/Stores.potion", STORES), ("src/Main.potion", &main("one"))]);
    p.write("potion.toml", "[project]\nname = \"app\"\nversion = \"0.1.0\"\n\n[application]\nsupervisor = \"App\"\n");
    let mut child = Command::new(env!("CARGO_BIN_EXE_potion"))
        .args(["start", "--watch"])
        .current_dir(&p.0)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let out = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
            let _ = tx.send(line);
        }
    });
    let mut loads = 0;
    let mut wait = |text: &str| {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(90);
        while let Ok(line) = rx.recv_timeout(end.saturating_duration_since(std::time::Instant::now())) {
            loads += usize::from(line == "loading");
            if line == text {
                return Some(loads);
            }
        }
        None
    };
    let first = wait("one");
    let _ = wait("one");
    p.write("src/Main.potion", &main("two"));
    let second = wait("two");
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!((first, second), (Some(1), Some(2)));
}

/// The message of the error, for `body` in place of `BODY`.
fn error_of(extra: &str) -> String {
    let sources = vec![(PathBuf::from("Main.potion"), format!("{STORES}\n{extra}"))];
    match potion::compile_sources_with(sources, &[], &potion::Options::default()) {
        Ok(_) => panic!("expected an error: {extra}"),
        Err(e) => e.error.message,
    }
}

#[test]
fn errors() {
    let all = |checks: &[(&str, &str)]| {
        for (source, expected) in checks {
            let message = error_of(source);
            assert!(message.contains(expected), "{source}\n  gave: {message}\n  not: {expected}");
        }
    };
    all(&[
        // Left out, and nothing there.
        ("module Main { function f(m: Mail = provided): int -> 1; export function g(): int -> f(); }", "nothing provides `Mail`: give it here, or add `Mail: ...` to the program's `provide { ... }` block"),
        ("provide { Store: Memory.start(\"x\") } module Main { }", "this would start another `Memory` each time a `Store` is left out"),
        ("provide { Mail: Noon() } module Main { }", "Noon"),
        ("provide { Clock: Noon(), Clock: Noon() } module Main { }", "`Clock` is provided twice (first on line"),
        ("provide { Clock as Noon: Noon(), Clock as Noon: Noon() } module Main { }", "`Clock as Noon` is provided twice"),
        ("module Main { function f(c: Clock = provided Late): int -> 1; export function g(): int -> f(); } provide { Clock: Noon() }", "nothing provides `Clock as Late`"),
        ("provide { int: 1 } module Main { }", "`int` cannot be provided"),
        ("module Main { export function f(n: string = provided): int -> 1; }", "a `string` cannot be `provided`"),
        ("module Main { export pure function f(n: Settings = provided): int -> 1; }", "of a pure function cannot be `provided`"),
        ("struct Box<T>(value: list<T> = provided); module Main { }", "cannot be `provided`"),
        ("module Main { export function f<T>(xs: list<T> = provided): int -> 1; }", "cannot"),
        // Values that wait for each other, also through a function.
        ("struct Kept(clock: Clock = provided): Store { export function get(s: Kept, key: string): string -> key; } struct Slow(store: Store = provided): Clock { export function hour(c: Slow): int -> 1; } provide { Store: Kept(), Clock: Slow() } module Main { }", "`Clock` waits for itself: it takes `Store`, which takes `Clock`"),
        ("provide { Settings: once Main.load() } module Main { export function load(): Settings -> Settings(title()); function title(s: Settings = provided): string -> s.name; }", "`Settings` waits for itself: it takes `Settings`"),
        // `once` and `scoped`.
        ("provide { Tenant: scoped Shop(\"\"), Settings: once Main.load() } module Main { export function load(t: Tenant = provided): Settings -> Settings(t.name()); }", "`Settings` is built `once`, and `Tenant`, which it takes, is `scoped`"),
        ("provide { Tenant: scoped Shop(\"\"), Settings: Main.load() } module Main { export function load(t: Tenant = provided): Settings -> Settings(t.name()); }", "write `Settings: scoped ...`"),
        ("provide { Tenant: once scoped Shop(\"\") } module Main { }", "`once` or `scoped`, not both"),
        ("provide { Tenant: scoped Shop(\"\") } struct Order(tenant: Tenant = provided); module Main { }", "field `tenant` would keep the one from when `Order` was built. Take it as a function's parameter (`tenant: Tenant = provided`)"),
        ("provide { Tenant: Shop(\"\") } module Main { export function f() { provide { Tenant: Shop(\"a\") } IO.println(\"\"); } }", "mark it in the program's `provide` block, `Tenant: scoped ...`"),
        ("module Main { export function f() { provide { Tenant: Shop(\"a\") } IO.println(\"\"); } }", "the program's `provide` block has no `Tenant`"),
        ("provide { Tenant: scoped Shop(\"\") } module Main { export function f() { provide { Tenant: once Shop(\"a\") } IO.println(\"\"); } }", "`once` is for the program's own `provide` block"),
        ("provide { Tenant: scoped Shop(\"\") } module Main { export function f() { provide { Tenant: Noon() } IO.println(\"\"); } }", "Noon"),
        // Marks.
        ("provide module Main { }", "`provide` goes before a `struct`"),
        ("supervisor App { provide Memory(says: _); } module Main { }", "opened per key"),
        ("supervisor Data { Memory(); } supervisor App { provide Data(); } module Main { }", "is a supervisor: put `provide` before a server in it"),
        ("supervisor App { provide Memory(); provide Memory(\"b\") as B; } module Main { function f(s: Store = provided): int -> 1; export function g(): int -> f(); }", "`App.B` and `App.Memory` are all marked `provide` as the `Store`"),
        // After `??`.
        ("module Main { function f(c: Clock = provided ?? Shop(\"\")): int -> 1; }", "Shop"),
        ("module Main { function n(): Noon -> Noon(); function f(c: Clock = provided ?? n()): int -> 1; }", "constant"),
        ("provide { Clock: Noon() } provide { Mail: Smtp(\"\") } module Main { }", "a file has one `provide` block"),
    ]);
    // A function named `start` that is no server's is a function like others.
    let fine = "provide { Settings: Settings.start() } partial struct Settings { export function start(): Settings -> Settings(\"\"); } module Main { }";
    let sources = vec![(PathBuf::from("Main.potion"), format!("{}\n{}", STORES.replace("struct Settings(name: string);", "struct Settings(name: string) { export function start(): Settings -> Settings(\"\"); }"), fine.split(" partial").next().unwrap().to_string() + " module Main { }"))];
    potion::compile_sources_with(sources, &[], &potion::Options::default()).map_err(|e| e.error.message).unwrap();
}

#[test]
fn the_last_provide_of_a_block_is_a_warning() {
    let source = format!("{STORES}\nprovide {{ Tenant: scoped Shop(\"\") }} module Main {{ export function f() {{ provide {{ Tenant: Shop(\"a\") }} }} }}");
    let out = potion::compile_sources_with(vec![(PathBuf::from("Main.potion"), source)], &[], &potion::Options::default()).map_err(|e| e.error.message).unwrap();
    let warnings: Vec<String> = out.iter().flat_map(|o| o.warnings.iter().map(|w| w.message.clone())).collect();
    assert!(warnings.iter().any(|w| w.contains("this `provide` is the last statement of its block")), "{warnings:?}");
    assert!(!warnings.iter().any(|w| w.contains("defer")), "{warnings:?}");
}

#[test]
fn one_file_in_an_editor() {
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/Provide.potion");
    let source = std::fs::read_to_string(&example).unwrap();
    let module = potion::check_file(&example, &source, &[]).unwrap_or_else(|e| panic!("{}", e.message));
    let mut all = vec![&module];
    all.extend(&module.structs);
    for m in &all {
        let others: Vec<&potion::ast::Module> = all.iter().filter(|o| o.name != m.name).copied().collect();
        let warnings: Vec<String> = potion::typecheck::file_warnings(m, &others).into_iter().map(|w| format!("{}: {}", w.span.line, w.message)).collect();
        assert!(warnings.is_empty(), "{}: {warnings:?}", m.name);
    }
    // The program's block may be in another file; a wrong value is an error.
    let p = Project::new("editor", &[("src/Stores.potion", STORES)]);
    let file = p.0.join("src/Main.potion");
    let check = |text: &str| potion::check_file(&file, text, &[]).map(|_| ()).map_err(|e| e.message);
    check("module Main { function f(m: Mail = provided): string -> m.send(\"\"); export function g(): string -> f(); }").unwrap();
    check("module Main { export function g() { provide { Tenant: Shop(\"a\") } IO.println(\"\"); } }").unwrap();
    assert!(check("module Main { export function g() { provide { Tenant: Shop(1) } IO.println(\"\"); } }").is_err());
    assert!(check("module Main { } provide { Tenant: Shop(1) }").is_err());
    assert!(check("module Main { } provide { Tenant: Noon() }").is_err());
}
