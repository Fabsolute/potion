//! Starts the real server and sends it programs, friendly and not.
//!
//! Needs Erlang and a filled `target/ebin` (`cargo run -- prepare`). What
//! the kernel enforces per user is only there when the tests run as root,
//! as in the Docker image.

use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};

struct Server {
    /// The file with which the webhook asks for an update.
    request: std::path::PathBuf,
    child: Child,
    address: String,
    /// One server at a time: two would share the slots' users, and each
    /// kills what a slot's user still runs.
    _alone: std::sync::MutexGuard<'static, ()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    fn start(slots: u32) -> Server {
        static ALONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join(format!("tour-test-{}-{slots}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        // As /tmp: every slot's user makes its folder here.
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o1777)).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_potion-tour"))
            .arg("serve")
            .env("TOUR_ADDRESS", "127.0.0.1:0")
            .env("TOUR_SLOTS", slots.to_string())
            .env("TOUR_IP_HEADER", "X-Real-IP")
            .env("TMPDIR", &tmp)
            .env("TOUR_WEBHOOK_SECRET", "It's a Secret to Everybody")
            .env("TOUR_BRANCH", "tour")
            .env("TOUR_UPDATE_REQUEST", tmp.join("requested"))
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
        let address = line.trim().rsplit('/').next().unwrap().to_string();
        assert!(address.contains(':'), "the server did not start: {line}");
        Server { request: tmp.join("requested"), child, address, _alone: alone }
    }

    fn request(&self, text: &str) -> (u16, String) {
        let mut s = TcpStream::connect(&self.address).unwrap();
        s.write_all(text.as_bytes()).unwrap();
        let mut out = Vec::new();
        let _ = s.read_to_end(&mut out);
        let out = String::from_utf8_lossy(&out).to_string();
        let (head, body) = out.split_once("\r\n\r\n").unwrap_or((&out, ""));
        (head.split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0), body.to_string())
    }

    fn get(&self, path: &str) -> (u16, String) {
        self.request(&format!("GET {path} HTTP/1.1\r\nHost: tour\r\nConnection: close\r\n\r\n"))
    }

    fn post(&self, ip: &str, program: &str) -> (u16, String) {
        self.post_to("/run", ip, program)
    }

    fn post_to(&self, path: &str, ip: &str, program: &str) -> (u16, String) {
        self.request(&format!(
            "POST {path} HTTP/1.1\r\nHost: tour\r\nX-Tour: 1\r\nX-Real-IP: {ip}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{program}",
            program.len()
        ))
    }

    fn run(&self, program: &str) -> Value {
        // (An address of its own: the limit on runs is tested apart.)
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (status, body) = self.post(&format!("10.0.0.{n}"), program);
        assert_eq!(status, 200, "{body}");
        serde_json::from_str(&body).unwrap()
    }

    /// The value of a `main` with this body and return type.
    fn value(&self, externs: &str, ret: &str, body: &str) -> Value {
        self.run(&format!("{externs}\nmodule Main {{\n    export function main(): {ret} {{\n{body}\n    }}\n}}\n"))
    }
}

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

#[test]
fn runs_programs() {
    let s = Server::start(2);
    let v = s.value("", "int", "IO.print(\"çay ☕\"); return 6 * 7;");
    assert_eq!((text(&v["output"]), text(&v["value"])), ("çay ☕", "42"));

    let v = s.run("module Main {\n    export function main(): int -> \"a\";\n}\n");
    assert_eq!(v["compile_error"]["line"], 2);
    assert!(v.get("value").is_none());

    let v = s.run("module Main {\n    function f(n: int): int {\n        return 1 / n;\n    }\n    export function main(): int -> f(0);\n}\n");
    assert_eq!((text(&v["error"]), &v["line"]), ("badarith", &Value::from(3)));

    let v = s.run("module Other { }\n");
    assert!(text(&v["compile_error"]["message"]).contains("export function main()"));
    // A program's own module comes before the lib's of that name.
    let v = s.run("module Math {\n    export function pi(): int -> 3;\n    export function main(): int -> pi();\n}\n");
    assert_eq!(text(&v["value"]), "3");
}

/// `// file:` and `// version` lines (src/parts.rs).
#[test]
fn runs_files_and_versions() {
    let s = Server::start(2);
    // New code in a running system: the server keeps its state.
    let v = s.run(
        "module Main {\n    export function main(): int { App.start(); App.Till.add(250); return App.Till.total(); }\n}\n\
        // file: App.potion\nsupervisor App { Till(); }\n\
        // file: Till.potion\nserver Till(cents: int = 0) {\n    export cast add(t: Till, n: int): Till -> {...t, cents: t.cents + n};\n    export call total(t: Till): int -> t.cents;\n}\n\
        // version 0.2\nmodule Main {\n    export function main(): float -> App.Till.total();\n}\n\
        // file: Till.potion\nserver Till(euros: float = 0.0) {\n    migrate 0.1 to 0.2 { upgrade euros(cents: int): float { return cents / 100.0; } }\n    export call total(t: Till): float -> t.euros;\n}\n",
    );
    assert_eq!(text(&v["value"]), "2.5", "{v}");
    assert!(text(&v["output"]).starts_with("0.1 => 250\n-- version 0.2 --\nTill: state kept"), "{v}");

    // Tests, and the line of an error in another file.
    let v = s.run(
        "module Main {\n    function two(): int -> 2;\n    export function main() { }\n}\n\
        // file: main.test.potion\npartial module Main {\n    test \"good\" { assert two() == 2; }\n    test \"bad\" { assert two() == 3; }\n}\n",
    );
    let output = text(&v["output"]);
    assert!(output.contains("PASS  Main: good") && output.contains("main.test.potion, line 3: left is 2, right is 3") && output.contains("2 tests, 1 failed"), "{v}");
    let v = s.run("module Main {\n    export function main() { Other.f(0); }\n}\n// file: Other.potion\nmodule Other {\n    export function f(n: int): int -> 1 / n;\n}\n");
    assert_eq!((text(&v["error"]), text(&v["file"]), &v["line"]), ("badarith", "Other.potion", &Value::from(2)));
    let v = s.run("module Main {\n    export function main(): int -> 1;\n}\n// version 0.2\nmodule Main {\n    export function main(): int -> \"a\";\n}\n");
    let e = &v["compile_error"];
    assert_eq!((text(&e["file"]), text(&e["version"]), &e["line"]), ("main.potion", "0.2", &Value::from(2)));

    // A schema checks the queries.
    let sql = |column: &str| s.run(&format!("module Main {{\n    export function main(): string -> Sql.text(sql\"select {column} from users\");\n}}\n// file: schema.sql\ncreate table users (id bigint primary key);\n"));
    assert_eq!(text(&sql("id")["value"]), "\"select id from users\"");
    assert_eq!(sql("ids")["compile_error"]["line"], 2);

    // Files stay in the run's folder.
    for name in ["../a.potion", "/tmp/a.potion", "a/../../b.potion"] {
        let v = s.run(&format!("module Main {{\n    export function main() {{ }}\n}}\n// file: {name}\nmodule A {{ }}\n"));
        assert!(v.get("compile_error").is_some(), "{v}");
    }
}

/// `prepare` compiles every run-time module a program can need.
#[test]
fn has_every_runtime_module() {
    let here = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let has = |module: &str| assert!(here.join(format!("target/ebin/{module}.beam")).is_file(), "{module} is not there: run `prepare`");
    // Written in Erlang, and in Potion.
    for file in std::fs::read_dir(here.join("../src/runtime")).unwrap() {
        let file = file.unwrap().path();
        if file.extension().is_some_and(|e| e == "forms") {
            has(&format!("Potion.{}@", file.file_stem().unwrap().to_str().unwrap()));
        }
    }
    for file in std::fs::read_dir(here.join("../lib")).unwrap() {
        let Ok(text) = std::fs::read_to_string(file.unwrap().path()) else { continue };
        text.lines().filter_map(|l| l.strip_prefix("module \"")?.split('"').next()).for_each(has);
    }
}

#[test]
fn shows_compiled_code() {
    let s = Server::start(2);
    let compile = |ip: &str, program: &str| -> Value {
        let (status, body) = s.post_to("/compile", ip, program);
        assert_eq!(status, 200, "{body}");
        serde_json::from_str(&body).unwrap()
    };
    let v = compile("10.2.0.1", "module Main {\n    export function main(): string -> \"çay\";\n}\n");
    assert!(text(&v["erlang"]).contains("-module('Potion.Main').\n") && text(&v["erlang"]).contains("<<\"çay\"/utf8>>"), "{v}");
    assert!(v.get("rust").is_none(), "{v}");
    // Only what comes from the program, with its own atoms.
    let v = compile("10.2.0.2", "module Shapes {\n    export pure function side(n: float): atom {\n        return n > 0.0 ? #right : #left;\n    }\n}\n");
    let rust = text(&v["rust"]);
    assert!(rust.contains("fn p_Shapes__side(") && rust.contains("\"right\"") && !rust.contains("struct Cx"), "{rust}");
    let v = compile("10.2.0.3", "module Main {\n    export function main(): int -> \"a\";\n}\n");
    assert_eq!(v["compile_error"]["line"], 2);
    // Nothing runs, and the limit on runs counts these too.
    let v = compile("10.2.0.4", "module Main {\n    export function main() { while (true) { } }\n}\n");
    assert!(v.get("error").is_none() && v.get("erlang").is_some(), "{v}");
    let codes: Vec<u16> = (0..40).map(|_| s.post_to("/compile", "10.2.0.5", "x").0).collect();
    assert!(codes.contains(&429), "{codes:?}");
}

#[test]
fn serves_pages_and_limits_requests() {
    let s = Server::start(1);
    for path in ["/", "/basics/hello-world", "/contents", "/everything", "/app.js", "/health"] {
        assert_eq!(s.get(path).0, 200, "{path}");
    }
    for path in ["/nope", "/../Cargo.toml", "/lessons", "/web/app.js"] {
        assert_eq!(s.get(path).0, 404, "{path}");
    }
    let (status, _) = s.request("POST /run HTTP/1.1\r\nHost: tour\r\nConnection: close\r\nContent-Length: 1\r\n\r\nx");
    assert_eq!(status, 403);
    assert_eq!(s.post("10.1.0.1", &"x".repeat(40_000)).0, 413);
    let codes: Vec<u16> = (0..40).map(|_| s.post("10.1.0.2", "x").0).collect();
    assert!(codes.contains(&429), "{codes:?}");
    assert_eq!(s.post("10.1.0.3", "x").0, 200);
}

/// Programs that try to use up the machine: each is stopped, and the server
/// goes on.
#[test]
fn stops_what_uses_too_much() {
    let s = Server::start(4);
    let erlang = "extern module erlang { unchecked function halt(): void; unchecked function whereis(name: atom): pid<#stop>; function process_flag(f: atom, v: bool): bool; }
extern module io { function put_chars(text: string): #ok; }
extern module binary { function copy(b: string, n: int): string; }";
    std::thread::scope(|t| {
        t.spawn(|| {
            let v = s.value("", "int", "while (true) { }");
            assert!(text(&v["error"]).contains("stopped"), "{v}");
        });
        t.spawn(|| {
            let v = s.value(erlang, "int", "let all: list<string> = []; while (true) { all = [binary.copy(\"x\", 1_000_000), ...all]; }");
            assert!(text(&v["error"]).contains("memory"), "{v}");
        });
        t.spawn(|| {
            let v = s.value(erlang, "int", "while (true) { io.put_chars(\"spam spam spam spam spam spam\\n\"); }");
            assert!(text(&v["error"]).contains("printed too much"), "{v}");
            assert!(text(&v["output"]).len() <= 128 * 1024);
        });
        t.spawn(|| {
            let v = s.run("module Main {\n    function more() { while (true) { spawn { more(); } } }\n    export function main() { more(); }\n}\n");
            assert!(v.get("value").is_none() && v.get("error").is_some(), "{v}");
        });
        t.spawn(|| {
            let v = s.value(erlang, "int", "erlang.halt(); return 1;");
            assert!(text(&v["error"]).contains("stopped"), "{v}");
        });
        // Many atoms; more nesting than the compiler takes.
        t.spawn(|| {
            let v = s.value("", "int", "let n = 0; while (true) { Atom.to_atom(\"a${n}\"); n++; }");
            assert!(v.get("error").is_some(), "{v}");
        });
        t.spawn(|| {
            let v = s.run(&format!("module Main {{ export function main(): int -> {}1{}; }}", "(".repeat(15_000), ")".repeat(15_000)));
            assert!(text(&v["compile_error"]["message"]).contains("nested more than"), "{v}");
        });
    });
    // Every slot still works.
    std::thread::scope(|t| {
        for _ in 0..8 {
            t.spawn(|| assert_eq!(text(&s.value("", "int", "return 1;")["value"]), "1"));
        }
    });
}

/// Programs that look for a way out.
#[test]
fn keeps_programs_in() {
    let s = Server::start(3);
    // Files: only its own folder, which is empty and new for each run.
    let read = |path: &str| s.value("", "Result<string, FileError>", &format!("return File.read(\"{path}\");"));
    for path in ["/etc/passwd", "/proc/self/environ", "/proc/1/cmdline", concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")] {
        assert_eq!(text(&read(path)["value"]), "(#error, #no_access)", "{path}");
    }
    let v = s.value("", "(#ok | Error(FileError), Result<list<string>, FileError>)", "return (File.write(\"a.txt\", \"a\"), File.list(\".\"));");
    assert_eq!(text(&v["value"]), "(#ok, (#ok, [\"a.txt\"]))");
    for _ in 0..6 {
        let v = s.value("", "Result<list<string>, FileError>", "return File.list(\".\");");
        assert_eq!(text(&v["value"]), "(#ok, [])", "left by an earlier run");
    }
    let v = s.value("", "#ok | Error(FileError)", "return File.write(\"/tmp/x\", \"x\");");
    assert_eq!(text(&v["value"]), "(#error, #no_access)");

    // The network, Erlang's own and through its helpers.
    let net = "extern module gen_tcp { unchecked function connect(h: (int, int, int, int), p: int, o: list<atom>, t: int): Ok(ref<#socket>) | Error(atom); }
extern module gen_udp { unchecked function open(p: int): Ok(ref<#socket>) | Error(atom); }";
    let v = s.value(net, "bool", "return match (gen_tcp.connect((127, 0, 0, 1), 80, [], 500)) { Error(#econnrefused | #timeout) -> false, Error(_) -> true, Ok(_) -> false };");
    assert_eq!(text(&v["value"]), "true", "{v}");
    let v = s.value(net, "bool", "return match (gen_udp.open(0)) { Ok(_) -> true, Error(_) -> false };");
    assert_eq!(text(&v["value"]), "false", "{v}");

    // Other programs, a shell among them.
    let os = "extern module os { unchecked function cmd(c: list<int>): list<int>; }
extern module erlang { unchecked function binary_to_list(s: string): list<int>; }";
    for command in ["id", "/bin/sh -c id", "/bin/ls /"] {
        let v = s.value(os, "int", &format!("return List.length(os.cmd(erlang.binary_to_list(\"{command}\")));"));
        assert_ne!(v["value"].as_str().is_some_and(|n| n != "0"), true, "{command}: {v}");
    }

    // No program sees the server's environment.
    let v = s.value("", "Option<string>", "return Env.get(\"TOUR_IP_HEADER\");");
    assert_eq!(text(&v["value"]), "#none");
}

#[test]
fn webhook_asks_for_an_update() {
    use hmac::Mac;
    let s = Server::start(1);
    let _ = std::fs::remove_file(&s.request);
    let sign = |body: &str| {
        let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(b"It's a Secret to Everybody").unwrap();
        mac.update(body.as_bytes());
        mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect::<String>()
    };
    // The example in GitHub's documentation.
    assert_eq!(sign("Hello, World!"), "757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17");
    let send = |event: &str, signature: &str, body: &str| {
        s.request(&format!(
            "POST /hooks/github HTTP/1.1\r\nHost: tour\r\nX-GitHub-Event: {event}\r\nX-Hub-Signature-256: sha256={signature}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        ))
        .0
    };
    let push = |repository: &str, branch: &str, more: &str| format!(r#"{{"ref":"refs/heads/{branch}","repository":{{"full_name":"{repository}"}}{more}}}"#);
    let good = push("Fabsolute/potion", "tour", "");
    for (event, body) in [
        ("ping", good.clone()),
        ("push", push("Fabsolute/potion", "main", "")),
        ("push", push("someone/potion", "tour", "")),
        ("push", push("potion-language/web", "tour", "")),
        ("push", push("Fabsolute/potion", "tour", r#","deleted":true"#)),
    ] {
        assert_eq!(send(event, &sign(&body), &body), 204, "{event} {body}");
    }
    assert_eq!(send("push", &sign("{"), "{"), 400);
    for bad in ["", "00", &"0".repeat(64), &"é".repeat(32), &sign("other")] {
        assert_eq!(send("push", bad, &good), 403, "{bad}");
    }
    assert!(!s.request.exists());
    // Longer than a program may be; and a second push before the update.
    let long = push("Fabsolute/potion", "tour", &format!(r#","commits":"{}""#, "x".repeat(1_000_000)));
    assert_eq!(send("push", &sign(&long), &long), 202);
    assert_eq!(send("push", &sign(&good), &good), 202);
    assert!(s.request.exists());
    // The addresses it is moving to.
    for repository in ["potion-language/potion", "potion-language/tour"] {
        std::fs::remove_file(&s.request).unwrap();
        let moved = push(repository, "tour", "");
        assert_eq!(send("push", &sign(&moved), &moved), 202, "{repository}");
        assert!(s.request.exists(), "{repository}");
    }
}

#[test]
fn leaves_slots_to_others() {
    let s = Server::start(4);
    let endless = "module Main {\n    export function main() { while (true) { } }\n}\n";
    std::thread::scope(|t| {
        for _ in 0..2 {
            t.spawn(|| assert_eq!(s.post("10.3.0.1", endless).0, 200));
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
        assert_eq!(s.post("10.3.0.1", endless).0, 429);
        assert_eq!(s.post("10.3.0.2", "module Main {\n    export function main(): int -> 1;\n}\n").0, 200);
        // Leaving does not end a run, so it still counts.
        for _ in 0..2 {
            let mut gone = TcpStream::connect(&s.address).unwrap();
            let request = format!("POST /run HTTP/1.1\r\nHost: tour\r\nX-Tour: 1\r\nX-Real-IP: 10.3.0.3\r\nContent-Length: {}\r\n\r\n{endless}", endless.len());
            gone.write_all(request.as_bytes()).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        assert_eq!(s.post("10.3.0.3", endless).0, 429);
    });
    assert_eq!(s.post("10.3.0.1", "module Main {\n    export function main(): int -> 1;\n}\n").0, 200);
}

/// A run can start Erlang again: the memory of all its processes counts.
#[test]
fn counts_the_memory_of_children() {
    let s = Server::start(2);
    let v = s.run(
        r#"extern module os {
    unchecked function getenv(name: list<int>): string;
}

extern module unicode {
    function characters_to_binary(text: unknown): string;
    unchecked function characters_to_list(text: string): list<int>;
}

extern module erlang {
    unchecked function open_port(what: (#spawn_executable, string), options: [args: list<string>]): unknown;
}

module Main {
    export function main() {
        const bin = unicode.characters_to_binary(os.getenv(unicode.characters_to_list("BINDIR")));
        const hog = "X = [binary:copy(<<1>>, 50000000) || _ <- lists:seq(1, 4)], timer:sleep(9000), X.";
        for (const _ in 1..2) {
            erlang.open_port((#spawn_executable, "${bin}/erlexec"), [args: ["-noinput", "+S", "1:1", "+SDcpu", "1:1", "+SDio", "1", "+A", "1", "+JMsingle", "true", "-eval", hog]]);
        }
        sleep(8000);
        IO.println("still here");
    }
}
"#,
    );
    // (As one user for all runs, only the main process is known.)
    if unsafe { libc::geteuid() } == 0 {
        assert_eq!(text(&v["error"]), "stopped: it used more than 256 MB of memory", "{v}");
    }
}
