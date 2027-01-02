//! `provide { ... }`, `= provided` and what is marked `provide`: run through
//! the `potion` command, and the compile errors.
//! The running parts are skipped (with a message) without Erlang/OTP, unless
//! `POTION_TEST_NO_SKIP=1` (see `common/mod.rs`).

#[allow(dead_code)]
mod common;

use common::have_erlang;
use std::path::{Path, PathBuf};
use std::process::Command;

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
            // Not the program's: only for what the program leaves out.
            ("kit/src/own.potion", "namespace Kit;\nstruct Own(): Store {\n    export function get(s: Own, key: string): string -> \"package\";\n}\nprovide {\n    Store: Own(),\n}\n"),
            ("app/potion.toml", "[project]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nkit = { path = \"../kit\" }\n"),
            ("app/src/Main.potion", main),
        ],
    );
    let (ok, out, err) = p.potion_in("app", &["run", "Main", "main"]);
    assert!(ok && out.starts_with("s program id"), "{out}{err}");
    p.write("app/src/Main.potion", &main.replace("provide {\n    Store: Fixed(\"program\"),\n}\n", ""));
    let (ok, out, err) = p.potion_in("app", &["run", "Main", "main"]);
    assert!(ok && out.starts_with("s package"), "{out}{err}");
    // Nothing provided: an error in the program, not in the package.
    std::fs::remove_file(p.0.join("kit/src/own.potion")).unwrap();
    let (ok, _, err) = p.potion_in("app", &["check"]);
    assert!(!ok && err.contains("nothing provides `Kit.Store`") && err.contains("Main.potion:8:"), "{err}");
    // Its fields keep what they get.
    p.write("app/src/Main.potion", &main.replace("Store: Fixed", "Store: scoped Fixed"));
    let (ok, _, err) = p.potion_in("app", &["check"]);
    assert!(!ok && err.contains("field `store` of `Sessions`, in a package, would keep the one") && err.contains("Main.potion:7:"), "{err}");
}

const KARGO: &str = r#"
namespace Kargo;
interface Rates for R {
    function price(r: R, kg: int): int;
}
interface Zone for Z {
    function name(z: Z): string;
}
struct Flat(ten: int = 10): Rates {
    export function price(r: Flat, kg: int): int -> kg * r.ten;
}
provide struct North(): Zone {
    export function name(z: North): string -> "north";
}
struct Seen(at: string);
provide {
    Rates: scoped Flat(),
    Seen: once Shipping.seen(),
}
module Shipping {
    export function cost(kg: int, rates: Rates = provided): int -> rates.price(kg);
    export function box(): int -> cost(5);
    export function zone(z: Zone = provided): string -> z.name();
    export function free_box(): int {
        provide { Rates: Flat(0) }
        return box();
    }
    export function seen(): Seen -> Seen("kargo");
    export function at(s: Seen = provided): string -> s.at;
}
"#;

const SHOP: &str = r#"
namespace Shop;
use Kargo;
struct Express(times: int = 30): Rates {
    export function price(r: Express, kg: int): int -> kg * r.times;
}
provide {
    Rates: scoped Express(),
    Seen: once Seen("shop"),
}
module Cart {
    export function own(): int -> Shipping.cost(5);
    export function kargos(): int -> Shipping.box();
    export function zone(): string -> Shipping.zone();
    export function at(): string -> Shipping.at();
    export function half(): string {
        provide { Rates: Express(15) }
        return "${own()} ${kargos()}";
    }
    export function all(): string -> "${own()} ${kargos()} ${zone()} ${at()} ${half()} ${own()}";
}
"#;

const PACKAGE_MAIN: &str = r#"
use Kargo;
use Shop;
module Main {
    export function main() {
        IO.println("${Cart.all()} | ${Shipping.cost(5)} ${Shipping.box()} ${Shipping.free_box()} ${Shipping.zone()} ${Shipping.at()}");
    }
}
"#;

fn packages(name: &str) -> Project {
    let toml = |name: &str, deps: &str| format!("[project]\nname = \"{name}\"\nversion = \"0.1.0\"\n\n[package]\ndescription = \"x\"\nlicenses = [\"MIT\"]\n{deps}");
    Project::new(
        name,
        &[
            ("kargo/potion.toml", &toml("kargo", "")),
            ("kargo/src/Kargo.potion", KARGO),
            ("shop/potion.toml", &toml("shop", "\n[dependencies]\nkargo = { path = \"../kargo\" }\n")),
            ("shop/src/Shop.potion", SHOP),
            ("app/potion.toml", "[project]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nkargo = { path = \"../kargo\" }\nshop = { path = \"../shop\" }\n"),
            ("app/src/Main.potion", PACKAGE_MAIN),
        ],
    )
}

#[test]
fn packages_provide_for_their_own_calls() {
    if !have_erlang() {
        return eprintln!("skipping: erl not found");
    }
    let p = packages("own_calls");
    // What a package leaves out is its own, then the declaring package's.
    let (ok, out, err) = p.potion_in("app", &["run", "Main", "main"]);
    assert!(ok && out.starts_with("150 50 north shop 75 50 150 | 50 50 0 north kargo"), "{out}{err}");
    // The same where the package is compiled itself.
    let (ok, out, err) = p.potion_in("shop", &["run", "Shop.Cart", "all"]);
    assert!(ok && out.contains("150 50 north shop 75 50 150"), "{out}{err}");
    // The program's entry is for all code, and must allow what they change.
    let own = |entry: &str| format!("{PACKAGE_MAIN}struct Mine(n: int = 1): Rates {{\n    export function price(r: Mine, kg: int): int -> r.n;\n}}\nprovide {{\n    {entry}\n}}\n");
    p.write("app/src/Main.potion", &own("Rates: scoped Mine(),"));
    let (ok, out, err) = p.potion_in("app", &["run", "Main", "main"]);
    assert!(ok && out.starts_with("1 1 north shop 75 75 1 | 1 1 0 north kargo"), "{out}{err}");
    p.write("app/src/Main.potion", &own("Rates: Mine(),"));
    let (ok, _, err) = p.potion_in("app", &["check"]);
    assert!(!ok && err.contains("changes `Kargo.Rates` while the program runs, so mark it here: `Kargo.Rates: scoped ...`") && err.contains("Main.potion:13:"), "{err}");
    // The program's own calls may be changed only by what it provides.
    p.write("app/src/Main.potion", &PACKAGE_MAIN.replace("        IO", "        provide { Zone: North() }\n        IO"));
    let (ok, _, err) = p.potion_in("app", &["check"]);
    assert!(!ok && err.contains("the program's `provide` block has no `Kargo.Zone`"), "{err}");
}

#[test]
fn a_published_package_has_its_provide_block() {
    if !have_erlang() {
        return eprintln!("skipping: erl not found");
    }
    let p = packages("published");
    let erl = |dir: &str, module: &str| std::fs::read_to_string(p.0.join(format!("{dir}/_build/package/{dir}-0.1.0/src/{module}.erl")));
    // (A second package with a block of its own, beside it.)
    p.write("post/potion.toml", &std::fs::read_to_string(p.0.join("kargo/potion.toml")).unwrap().replace("kargo", "post"));
    p.write("post/src/Post.potion", &KARGO.replace("Kargo", "Post").replace("kargo", "post").replace("ten: int = 10", "ten: int = 20"));
    for dir in ["kargo", "post"] {
        let (ok, out, err) = p.potion_in(dir, &["package"]);
        assert!(ok, "{out}{err}");
        assert!(!out.contains("src/Potion.Provide@.erl") && !out.contains("Elixir.Potion.Kargo.Provide@"), "{out}");
    }
    let shipping = erl("kargo", "Potion.Kargo.Shipping").unwrap();
    assert!(shipping.contains("'Potion.Kargo.Provide@':'Kargo.Rates'()"), "{shipping}");
    // Both together, as an Erlang project has them.
    let ebin = p.0.join("ebin");
    std::fs::create_dir_all(&ebin).unwrap();
    let (ok, out, err) = p.potion_in("", &["package", "--lib", "-o", "lib"]);
    assert!(ok, "{out}{err}");
    let mut files: Vec<PathBuf> = Vec::new();
    for dir in ["lib/src", "kargo/_build/package/kargo-0.1.0/src", "post/_build/package/post-0.1.0/src"] {
        files.extend(std::fs::read_dir(p.0.join(dir)).unwrap().map(|e| e.unwrap().path()).filter(|f| f.extension().is_some_and(|x| x == "erl")));
    }
    let o = Command::new("erlc").arg("-o").arg(&ebin).args(&files).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    let call = "[io:format(\"~p ~p ~p ~ts ~ts \", [M:cost(5), M:box(), M:free_box(), M:zone(), M:at()]) || M <- ['Potion.Kargo.Shipping', 'Potion.Post.Shipping', 'Potion.Kargo.Shipping']], halt().";
    let o = Command::new("erl").args(["-noshell", "-pa"]).arg(&ebin).args(["-eval", call]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&o.stdout), "50 50 0 north kargo 100 100 0 north post 50 50 0 north kargo ", "{}", String::from_utf8_lossy(&o.stderr));
    // A package that uses another one calls its own block and the other's.
    let (ok, out, err) = p.potion_in("shop", &["build", "--emit-erl"]);
    assert!(ok, "{out}{err}");
    let cart = std::fs::read_to_string(p.0.join("shop/_build/Potion.Shop.Cart.erl")).unwrap();
    assert!(cart.contains("'Potion.Shop.Provide@':'Kargo.Rates'()") && cart.contains("'Potion.Kargo.Provide@':'Kargo.Zone'()"), "{cart}");
}

#[test]
fn a_packages_servers_do_not_run_in_a_program() {
    let p = packages("servers");
    p.write(
        "kargo/src/Kargo.potion",
        "namespace Kargo;\ninterface Store for S {\n    function get(s: S): string;\n}\nserver Memory(): Store {\n    export call get(s: Memory): string -> \"m\";\n}\nsupervisor App {\n    Memory();\n}\nprovide {\n    Store: App.Memory,\n}\nmodule Shipping {\n    export function read(s: Store = provided): string -> s.get();\n}\n",
    );
    p.write("app/potion.toml", "[project]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nkargo = { path = \"../kargo\" }\n");
    p.write("app/src/Main.potion", "use Kargo;\nmodule Main {\n    export function main(): string -> Shipping.read();\n}\n");
    let (ok, out, err) = p.potion_in("kargo", &["check"]);
    assert!(ok, "{out}{err}");
    let (ok, _, err) = p.potion_in("app", &["check"]);
    assert!(!ok && err.contains("nothing provides `Kargo.Store`") && err.contains("the program's `provide { ... }` block"), "{err}");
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

/// A changed struct whose `provided` field nothing provides, then a new
/// `provided` field: the server keeps its state, and what is provided is
/// asked for only when a value needs it.
#[test]
fn provided_fields_in_an_update() {
    if !have_erlang() {
        return eprintln!("skipping: erl not found");
    }
    use std::io::BufRead;
    let main = |orders: &str, text: &str| {
        format!(
            r#"
provide {{ Settings: once Main.load() }}
struct Letters(mail: Mail = provided) {{ export function name(l: Letters): string -> "{}"; }}
struct Orders({orders}) {{ export function text(o: Orders): string -> {text}; }}
server Ticker(orders: Orders = Orders("tea"), left: int = 1000) {{
    function init(t: Ticker): Ticker {{
        send_after(self(), #tick, 50);
        return {{...t, left: t.left - 1}};
    }}
    receive(t: Ticker, message: #tick): Ticker {{
        send_after(self(), #tick, 50);
        IO.println("${{t.left}} ${{t.orders.text()}}");
        return t;
    }}
}}
supervisor App {{ Ticker(left: 8); }}
module Main {{
    export function load(): Settings {{
        IO.println("loading");
        return Settings("shop");
    }}
}}
"#,
            text.len()
        )
    };
    let p = Project::new("fields_watch", &[("src/Stores.potion", STORES), ("src/Main.potion", &main("name: string", "\"one\""))]);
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
    let mut said = Vec::new();
    let mut wait = |text: &str| {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(90);
        while let Ok(line) = rx.recv_timeout(end.saturating_duration_since(std::time::Instant::now())) {
            said.push(line.clone());
            if line == text {
                return Some(said.iter().filter(|l| *l == "loading").count());
            }
        }
        None
    };
    let first = wait("7 one");
    p.write("src/Main.potion", &main("name: string", "\"two\""));
    let second = wait("7 two");
    p.write("src/Main.potion", &main("name: string, settings: Settings = provided", "\"${o.name} ${o.settings.name}\""));
    let third = wait("7 tea shop");
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!((first, second, third), (Some(0), Some(0), Some(1)), "{said:?}");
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
    // A package's block and the one in `test/` are others.
    let p = packages("editor_blocks");
    let file = p.0.join("app/src/Main.potion");
    p.write("app/test/values.potion", "use Kargo;\nprovide {\n    Rates: Flat(2),\n}\n");
    let text = "use Kargo;\nmodule Main { export function f(): int -> Shipping.box(); }\nprovide { Rates: scoped Flat(1) }\n";
    p.write("app/src/Main.potion", text);
    potion::check_file(&file, text, &[]).map(|_| ()).map_err(|e| e.message).unwrap();
    p.write("app/src/Other.potion", "use Kargo;\nprovide { Rates: Flat(1) }\n");
    assert!(potion::check_file(&file, text, &[]).is_err_and(|e| e.message.contains("a project has one `provide` block")));
}

/// A tagged type is shown by a name that depends on the module; what a value
/// is provided by does not.
#[test]
fn provided_by_a_tagged_type() {
    let files = [
        ("src/Names.potion", "module Names {\n    export type Table = atom<#table>;\n    export inline function f(b: Box<Table> = provided): int -> b.n;\n}\n"),
        ("src/Box.potion", "struct Box<T>(n: int);\n"),
        ("src/Main.potion", "module Main {\n    export function main(): int -> Names.f();\n}\n\nprovide {\n    Box<Names.Table>: Box<Names.Table>(7)\n}\n"),
    ];
    let p = Project::new("tagged", &files);
    let (ok, _, err) = p.potion_in(".", &["check"]);
    assert!(ok, "{err}");
}

/// Two entries of one generic server are provided as different types; its
/// parts and `migrate` blocks know its type parameters.
#[test]
fn generic_servers_marked_provide() {
    if !have_erlang() {
        return eprintln!("skipping: erl not found");
    }
    let main = r#"supervisor App { provide Cache<int, string>() as Names; provide Cache<string, int>() as Counts; }
module Main {
    function a(s: Store<int, string> = provided): Option<string> { s.put(1, "a"); return s.get(1); }
    function b(s: server<Cache<string, int>> = provided): Option<int> { s.put("x", 1); return s.get("x"); }
    export function main() { App.start(); IO.println("${a() == Ok("a")} ${b() == Ok(1)}"); }
}
"#;
    let p = Project::new(
        "generic",
        &[
            ("src/Cache.potion", r#"interface Store<K, V> for server { call get(key: K): Option<V>; cast put(key: K, value: V); }
partial server Cache<K, V>(items: map<K, V> = {}, count: int = 0): Store<K, V> {
    migrate 0.1 to 0.2 { upgrade items(values: list<(K, V)>): map<K, V> { return {(k, v) in values -> [k]: v}; } }
    export call get(state: Cache<K, V>, key: K): Option<V> -> found(state, key);
}
"#),
            ("src/Cache.put.potion", r#"partial server Cache {
    export cast put(state: Cache<K, V>, key: K, value: V): Cache<K, V> -> {...state, items: {...state.items, [key]: value}};
    function found(state: Cache<K, V>, key: K): Option<V> -> Map.get(state.items, key);
}
"#),
            ("src/Main.potion", main),
        ],
    );
    p.write("potion.toml", "[project]\nname = \"app\"\nversion = \"0.2.0\"\n");
    assert_eq!(p.run(), "true true");
    p.write("src/Main.potion", &main.replace("Cache<string, int>() as Counts", "Cache<int, string>() as Counts"));
    let err = p.check_fails();
    assert!(err.contains("`App.Counts` and `App.Names` are all marked `provide` as the `Store<int, string>`"), "{err}");
}
