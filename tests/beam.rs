//! End-to-end: compile the examples to .beam with erlc and call them from Erlang.
//! Skipped (with a message) when Erlang/OTP is not installed.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Tests share one cargo target dir (so rustler is compiled once), and the same module
/// built in two tests lands on the same library file there: build NIFs one at a time.
static NIF_BUILD: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn build_nif(out: &potion::CompileOutput, dir: &Path) {
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("nif-target");
    let _guard = NIF_BUILD.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(lib) = potion::build_nif(out, dir, Some(&target)).unwrap_or_else(|e| panic!("{e}")) {
        assert!(lib.exists());
    }
}

/// A program a test started, stopped when the test ends, also when it
/// fails (a `potion start --watch` stops its VM once its pipe closes).
struct Running(std::process::Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl std::ops::Deref for Running {
    type Target = std::process::Child;
    fn deref(&self) -> &std::process::Child {
        &self.0
    }
}

impl std::ops::DerefMut for Running {
    fn deref_mut(&mut self) -> &mut std::process::Child {
        &mut self.0
    }
}

fn have_erlang() -> bool {
    Command::new("erl").args(["-noshell", "-eval", "halt()."]).output().is_ok()
}

fn build(example: &str, out_dir: &Path) {
    let src_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples").join(example);
    build_source(example, &std::fs::read_to_string(&src_path).unwrap(), out_dir);
}

fn build_source(example: &str, source: &str, out_dir: &Path) {
    build_with(example, source, out_dir, Mode::Native);
}

/// How pure functions are built.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    /// The default: Rust NIF only, no BEAM copy.
    Native,
    /// NIF plus the BEAM copy (`--beam-fallback`).
    NativeWithFallback,
    /// No NIF, BEAM copy only (`--no-nif`).
    BeamOnly,
}

const ALL_MODES: [Mode; 3] = [Mode::Native, Mode::NativeWithFallback, Mode::BeamOnly];

impl Mode {
    fn native(self) -> bool {
        self != Mode::BeamOnly
    }
    fn probe(self, module: &str) -> String {
        let p = format!("'Potion.{module}':'$potion_native'()");
        if self.native() { p } else { format!("not {p}") }
    }
}

/// Compiles to .beam and, unless `BeamOnly`, builds the NIF for pure functions.
fn build_with(example: &str, source: &str, out_dir: &Path, mode: Mode) {
    let options = potion::Options { beam_fallback: mode != Mode::Native, ..Default::default() };
    let outs = potion::compile_sources_with(vec![(PathBuf::from(example), source.to_string())], &[], &options)
        .unwrap_or_else(|e| panic!("{}", e.render()));
    // The module, and the module of its native functions.
    for out in &outs {
        let forms = potion::write_forms(out, out_dir).unwrap();
        let beam = potion::erlc(&forms, out_dir).unwrap();
        assert!(beam.exists());
    }
    if mode.native() {
        build_nif(&outs[0], out_dir);
    }
}

fn read_example(example: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("examples").join(example)).unwrap()
}

/// An Erlang expression that loads every module in `dir`: a check can
/// write a struct value, `#'Potion.Pt':'Pt'{x = 1, y = 2}`, only once the
/// module of its record is loaded.
fn load_modules(dir: &Path) -> String {
    let dir = dir.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"");
    format!("[code:ensure_loaded(list_to_atom(filename:rootname(F))) || F <- filelib:wildcard(\"*.beam\", \"{dir}\")]")
}

/// The remote calls in abstract forms, as (module, function): the atoms of
/// each `{remote,L,{atom,L,Module},{atom,L,Function}}`.
fn remote_calls(forms: &str) -> Vec<(String, String)> {
    // `{atom,L,Name}` at the start of `r`: the name, and the length.
    let atom = |r: &str| -> Option<(String, usize)> {
        let after = r.strip_prefix("{atom,")?;
        let comma = after.find(',')?;
        let name = &after[comma + 1..];
        let end = name.find('}')?;
        Some((name[..end].to_string(), "{atom,".len() + comma + 1 + end + 1))
    };
    forms
        .split("{remote,")
        .skip(1)
        .filter_map(|r| {
            let r = &r[r.find(',')? + 1..];
            let (module, n) = atom(r)?;
            let (function, _) = atom(r[n..].strip_prefix(',')?)?;
            Some((module, function))
        })
        .collect()
}

/// Each check is an Erlang expression that must evaluate to `true`.
fn assert_erlang(out_dir: &Path, checks: &[&str]) {
    let body = checks
        .iter()
        .map(|c| format!("true = ({c})"))
        .collect::<Vec<_>>()
        .join(", ");
    let script = format!("{}, {body}, halt(0).", load_modules(out_dir));
    let output = Command::new("erl")
        .args(["-noshell", "-pa"])
        .arg(out_dir)
        .args(["-eval", &script])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "erl failed for `{script}`:\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn out_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("potion-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

#[test]
fn smallest_module_runs_on_beam() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("add");
    build_source("Add.potion", "module Add { export function add(x: int, y: int): int { return x + y; } }", &dir);
    assert_erlang(
        &dir,
        &[
            "'Potion.Add':add(1, 2) =:= 3",
            "'Potion.Add':add(-5, 5) =:= 0",
            // int has no size limit
            "'Potion.Add':add(1 bsl 100, 1) =:= (1 bsl 100) + 1",
            "lists:member({add, 2}, 'Potion.Add':module_info(exports))",
        ],
    );
}

#[test]
fn math_example_runs_on_beam() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("math");
    build("Math.potion", &dir);
    assert_erlang(
        &dir,
        &[
            "'Potion.Math':fact(10) =:= 3628800",
            "'Potion.Math':fib(30) =:= 832040",
            "'Potion.Math':average(1.0, 2.0) =:= 1.5",
            "'Potion.Math':between(5, 1, 10)",
            "not 'Potion.Math':between(11, 1, 10)",
            "'Potion.Math':check(-1) =:= ok",
            "'Potion.Math':check(5) =:= ok",
            // private functions are not exported
            "not erlang:function_exported('Potion.Math', fib_loop, 3)",
        ],
    );
}

#[test]
fn if_fallthrough_respects_block_scope() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let src = r#"
module Scope {
    export function f(x: int): int {
        let y = 1;
        if (x > 0) {
            let y = 10;
            if (y > x) { return y; }
        }
        f2(x);
        return y + x;
    }
    function f2(x: int): bool { return !(x == 0) || false; }
}
"#;
    let dir = out_dir("scope");
    build_source("Scope", src, &dir);
    assert_erlang(&dir, &["'Potion.Scope':f(3) =:= 10", "'Potion.Scope':f(20) =:= 21", "'Potion.Scope':f(-4) =:= -3"]);
}

/// Results that must be identical in every mode, including the cases the
/// native code cannot compute itself.
const PURE_CHECKS: &[&str] = &[
    "'Potion.Pure':add(1, 2) =:= 3",
    // int64: results or arguments outside i64 raise int_overflow in every mode
    "try 'Potion.Pure':add(1 bsl 100, 1) of _ -> false catch error:int_overflow -> true end",
    "try 'Potion.Pure':add(9223372036854775807, 1) of _ -> false catch error:int_overflow -> true end",
    "'Potion.Pure':fact(20) =:= 2432902008176640000",
    "try 'Potion.Pure':fact(21) of _ -> false catch error:int_overflow -> true end",
    "'Potion.Pure':sum_to(100) =:= 5050",
    // a million iterations: a tail call, so a loop natively (past the fuel limit)
    "'Potion.Pure':sum_to(1000000) =:= 500000500000",
    // non-tail recursion deeper than the normal native limit of 1000
    "'Potion.Pure':depth(50000) =:= 50000",
    "'Potion.Pure':hypot2(3.0, 4.0) =:= 25.0",
    "'Potion.Pure':divide(-7, 2) =:= -3",
    "try 'Potion.Pure':divide(-9223372036854775808, -1) of _ -> false catch error:int_overflow -> true end",
    // BEAM errors are preserved
    "try 'Potion.Pure':divide(7, 0) of _ -> false catch error:badarith -> true end",
    "try 'Potion.Pure':hypot2(1.0e200, 1.0e200) of _ -> false catch error:badarith -> true end",
    "'Potion.Pure':is_even(-4)",
    "'Potion.Pure':nothing(3) =:= ok",
    "'Potion.Pure':twice_fact(5) =:= 240",
    "not erlang:function_exported('Potion.Pure', sum_loop, 2)",
];

#[test]
fn pure_functions_in_every_mode() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    for mode in ALL_MODES {
        let dir = out_dir(&format!("pure-{mode:?}"));
        build_with("Pure.potion", &read_example("Pure.potion"), &dir, mode);
        let probe = mode.probe("Pure");
        let mut checks = vec![probe.as_str()];
        checks.extend_from_slice(PURE_CHECKS);
        if mode == Mode::Native {
            // No BEAM copy: a wrong argument type is badarg, and there is no `$beam` code.
            checks.push("try 'Potion.Pure':add(1.5, 2) of _ -> false catch error:badarg -> true end");
            checks.push("not lists:keymember('add$beam', 1, 'Potion.Pure':module_info(functions))");
            // non-tail recursion beyond the dirty-scheduler limit of 100000
            checks.push("try 'Potion.Pure':depth(200000) of _ -> false catch error:recursion_limit -> true end");
        } else {
            // The BEAM copy runs whatever the native code cannot.
            checks.push("'Potion.Pure':add(1.5, 2) =:= 3.5");
            checks.push("'Potion.Pure':depth(200000) =:= 200000");
        }
        assert_erlang(&dir, &checks);
    }
}

#[test]
fn pure_module_runs_as_nif() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("geometry");
    build("Geometry.potion", &dir);
    assert_erlang(
        &dir,
        &["'Potion.Geometry':'$potion_native'()", "'Potion.Geometry':square_area(3.0) =:= 9.0", "'Potion.Geometry':area(2.0, 0.5) =:= 1.0"],
    );
}

#[test]
fn private_pure_helpers_load_correctly() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // `helper` is reached only through a private non-pure function; `unused` is dead
    // code that erlc removes. The NIF must still load.
    let src = r#"
module Helpers {
    export function run(x: int64): int { return middle(x); }
    function middle(x: int64): int { return helper(x) + 1; }
    pure function helper(x: int64): int64 { return inner(x) * 2; }
    pure function inner(x: int64): int64 { return x; }
    function dead(): int { return unused(); }
    pure function unused(): int64 { return 0; }
}
"#;
    for mode in ALL_MODES {
        let dir = out_dir(&format!("helpers-{mode:?}"));
        build_with("Helpers", src, &dir, mode);
        assert_erlang(&dir, &[&mode.probe("Helpers"), "'Potion.Helpers':run(5) =:= 11"]);
    }
}

#[test]
fn stale_nif_is_not_loaded_by_new_beam() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("stale");
    build_with("Stale", "module Stale { export pure function f(x: int64, y: int64): int64 { return x + y; } }", &dir, Mode::Native);
    assert_erlang(&dir, &["'Potion.Stale':'$potion_native'()", "'Potion.Stale':f(1, 2) =:= 3"]);
    // Same names and arities, new body, rebuilt without the NIF into the same directory.
    build_with("Stale", "module Stale { export pure function f(x: int64, y: int64): int64 { return x - y; } }", &dir, Mode::BeamOnly);
    assert_erlang(&dir, &["not 'Potion.Stale':'$potion_native'()", "'Potion.Stale':f(1, 2) =:= -1"]);
}

#[test]
fn cross_module_calls() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("shapes");
    let entry = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples").join("Shapes.potion");
    // Geometry, Pure and Math are discovered next to Shapes.potion.
    let outputs = potion::compile_files(&[entry], &[]).unwrap_or_else(|e| panic!("{}", e.render()));
    let names: Vec<&str> = outputs.iter().filter(|o| o.kind != "native").map(|o| o.module.as_str()).collect();
    assert_eq!(names, ["Shapes", "Geometry", "Pure", "Math"]);
    for out in &outputs {
        let forms = potion::write_forms(out, &dir).unwrap();
        potion::erlc(&forms, &dir).unwrap();
        build_nif(out, &dir);
    }
    assert_erlang(
        &dir,
        &[
            "'Potion.Shapes':room_area(3.0, 4.0) =:= 12.0",
            "'Potion.Shapes':two_rooms(3.0, 4.0) =:= 21.0",
            "'Potion.Shapes':total(2, 3) =:= 10",
            "'Potion.Shapes':'$potion_native'()",
        ],
    );
}

const CRYPTO_CHECKS: &[&str] = &[
    "'Potion.Crypto':rsa_roundtrip(123456789) =:= 123456789",
    "'Potion.Crypto':is_prime(2305843009213693951)",
    "not 'Potion.Crypto':is_prime(2305843009213693953)",
    "'Potion.Crypto':next_prime(1000000000000) =:= 1000000000039",
    "'Potion.Crypto':dh_agree(3, 123456789012345, 987654321098765)",
    "'Potion.Crypto':mulmod(2305843009213693950, 2305843009213693950, 2305843009213693951) =:= 1",
    "'Potion.Crypto':modinv(65537, 1152921489459609384) * 65537 rem 1152921489459609384 =:= 1",
    // Past 2^62: `int` where `int64` raised int_overflow.
    "'Potion.Crypto':is_prime(9223372036854775783)",
    "not 'Potion.Crypto':is_prime(9223372036854775781)",
    // Past 64 bits: the BEAM copy.
    "'Potion.Crypto':is_prime(18446744073709551629)",
    "'Potion.Crypto':mulmod(18446744073709551628, 18446744073709551628, 18446744073709551629) =:= 1",
];

/// `int` in pure functions: the same results and errors with the NIF, with
/// `beam_fallback` and without the NIF.
#[test]
fn pure_text_native_and_beam_agree() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let extra = r#"module Text2 {
    export pure function show(n: int, x: float, b: bool, t: #on | #off, s: string): string {
        return "${n}/${x}/${b}/${t}/${s}";
    }

    export pure function texts(s: string, sep: string): (list<string>, string, bool, bytes) {
        const parts = String.split(s, sep);
        return (parts, String.join(parts, "|"), String.contains(s, sep), String.to_bytes(s));
    }

    export pure function nums(s: string): (Option<int>, Option<float>, string, string) {
        const n = Int.parse(s);
        return (n, Float.parse(s), Int.to_string(Option.unwrap_or(n, -1)), Float.to_string(Option.unwrap_or(Float.parse(s), 0.5)));
    }

    export pure function bytes_lib(b: bytes, from: int, n: int, hex: string): (int, bytes, bytes, string, Option<bytes>, Option<string>) {
        return (Bytes.size(b), Bytes.slice(b, from, n), Bytes.concat([b, b]), Bytes.to_hex(b), Bytes.from_hex(hex), Bytes.to_string(b));
    }

    export pure function build(a: int, b: int, x: float, body: bytes, n: int): bytes {
        return bytes[0x89, "PNG", u8(a), i16(b), u24le(a), u64(a), i64le(b), f32(x), f64le(x), bytes(body, n), ...body];
    }

    export pure function sorted(xs: list<string>): (list<string>, list<string>, bool) {
        return (List.sort(xs), List.unique(xs), List.contains(xs, "b"));
    }

    export pure function route(s: string): (atom, string) {
        return match (s) {
            "" -> raise "empty request",
            "GET " + path -> (#get, path),
            "GET" -> (#get, "/"),
            "PUT " + path if path != "/" -> (#put, path),
            "POST " + path | "PATCH " + path -> (#write, path),
            "DELETE " + _ as whole -> (#delete, whole),
            other -> raise "bad request: ${other}",
        };
    }

    export pure function size(s: string): int {
        return Bytes.size(String.to_bytes(s));
    }

    // No loop, but work that grows with the text: a big one moves to a
    // dirty scheduler.
    export pure function wrap(s: string, b: bytes): (string, bytes) {
        return ("<${s}>", bytes[1, ...b]);
    }

    type Tree = (#node, Tree, string, Tree) | #leaf;

    export pure function walk(t: Tree, o: Option<string>): string {
        const first = match (o) {
            (#ok, "GET " + rest) -> rest,
            (#ok, s) -> s,
            #none -> "",
        };
        return match (t) {
            #leaf -> first,
            (#node, l, s, r) -> "${walk(l, #none)}${s}${walk(r, o)}",
        };
    }

    export pure function floats(xs: list<float>): list<string> {
        return [x in xs -> Float.to_string(x)];
    }

    export function safe(s: string): Result<(atom, string), Failure> {
        return try route(s);
    }
}
"#;
    let checks = [
        "'Potion.PureText':demo() =:= {[{<<\"name\">>, <<\"ada\">>}, {<<\"age\">>, <<\"36\">>}], 6.5, <<\"read /users\">>, <<\"0100026869\">>, <<\"1-2-6-24-120-720-5040-40320-362880-3628800-39916800-479001600-6227020800-87178291200-1307674368000-20922789888000-355687428096000-6402373705728000-121645100408832000-2432902008176640000-51090942171709440000-1124000727777607680000\">>}",
        "element(1, element(2, catch 'Potion.PureText':command(<<\"DEL x\">>))) =:= <<\"unknown command: DEL x\">>",
        "'Potion.Text2':show(-7, 0.1, true, on, <<\"é\"/utf8>>) =:= <<\"-7/0.1/true/on/é\"/utf8>>",
        "[ 'Potion.Text2':show(0, X, false, off, <<>>) || X <- [1.0e10, 123456.0, 1000.0, 0.0001, 1.0e-5, -0.0, 9007199254740992.0, 1.0e22] ] =:= [<<\"0/1.0e10/false/off/\">>, <<\"0/123456.0/false/off/\">>, <<\"0/1.0e3/false/off/\">>, <<\"0/0.0001/false/off/\">>, <<\"0/1.0e-5/false/off/\">>, <<\"0/-0.0/false/off/\">>, <<\"0/9.007199254740992e15/false/off/\">>, <<\"0/1.0e22/false/off/\">>]",
        "'Potion.Text2':texts(<<\"a,,b,\">>, <<\",\">>) =:= {[<<\"a\">>, <<>>, <<\"b\">>, <<>>], <<\"a||b|\">>, true, <<\"a,,b,\">>}",
        "'Potion.Text2':texts(<<>>, <<\",\">>) =:= {[<<>>], <<>>, false, <<>>}",
        "'Potion.Text2':texts(<<\"ab\">>, <<>>) =:= {[<<\"ab\">>], <<\"ab\">>, true, <<\"ab\">>}",
        // Not UTF-8, and a separator found byte by byte.
        "'Potion.Text2':texts(<<255, \",\", 254>>, <<\",\">>) =:= {[<<255>>, <<254>>], <<255, \"|\", 254>>, true, <<255, \",\", 254>>}",
        "'Potion.Text2':texts(<<\"a\\r\\nb\">>, <<\"\\n\">>) =:= {[<<\"a\\r\">>, <<\"b\">>], <<\"a\\r|b\">>, true, <<\"a\\r\\nb\">>}",
        "'Potion.Text2':nums(<<\"-42\">>) =:= {{ok, -42}, {ok, -42.0}, <<\"-42\">>, <<\"-42.0\">>}",
        "'Potion.Text2':nums(<<\"1,5\">>) =:= {none, {ok, 1.5}, <<\"-1\">>, <<\"1.5\">>}",
        "'Potion.Text2':nums(<<\" 1\">>) =:= {none, none, <<\"-1\">>, <<\"0.5\">>}",
        "'Potion.Text2':nums(<<\"-9223372036854775808\">>) =:= {{ok, -9223372036854775808}, {ok, -9.223372036854776e18}, <<\"-9223372036854775808\">>, <<\"-9.223372036854776e18\">>}",
        // Past 64 bits: the BEAM copy.
        "'Potion.Text2':nums(<<\"123456789012345678901234567890\">>) =:= {{ok, 123456789012345678901234567890}, {ok, 1.2345678901234568e29}, <<\"123456789012345678901234567890\">>, <<\"1.2345678901234568e29\">>}",
        "'Potion.Text2':nums(<<\"1.0e400\">>) =:= {none, none, <<\"-1\">>, <<\"0.5\">>}",
        "'Potion.Text2':bytes_lib(<<1, 2, 255>>, 1, 5, <<\"CAfe\">>) =:= {3, <<2, 255>>, <<1, 2, 255, 1, 2, 255>>, <<\"0102ff\">>, {ok, <<202, 254>>}, none}",
        "'Potion.Text2':bytes_lib(<<\"h\", 195>>, -1, 1, <<\"abc\">>) =:= {2, <<>>, <<\"h\", 195, \"h\", 195>>, <<\"68c3\">>, none, none}",
        "'Potion.Text2':bytes_lib(<<\"hé\"/utf8>>, 0, 1, <<>>) =:= {3, <<\"h\">>, <<\"héhé\"/utf8>>, <<\"68c3a9\">>, {ok, <<>>}, {ok, <<\"hé\"/utf8>>}}",
        "'Potion.Text2':build(1, -2, 1.5, <<7, 8>>, 2) =:= <<16#89, \"PNG\", 1, -2:16/signed, 1:24/little, 1:64, -2:64/little-signed, 1.5:32/float, 1.5:64/little-float, 7, 8, 7, 8>>",
        "element(1, element(2, catch 'Potion.Text2':build(300, 0, 0.0, <<>>, 0))) =:= <<\"300 does not fit in u8\">>",
        "element(1, element(2, catch 'Potion.Text2':build(1, 40000, 0.0, <<>>, 0))) =:= <<\"40000 does not fit in i16\">>",
        "element(1, element(2, catch 'Potion.Text2':build(1, 2, 0.0, <<1>>, 3))) =:= <<\"bytes(x, 3): x has 1 bytes\">>",
        "'Potion.Text2':build(1, 2, 1.0e300, <<>>, 0) =:= <<16#89, \"PNG\", 1, 2:16, 1:24/little, 1:64, 2:64/little, 16#7F800000:32, 1.0e300:64/little-float>>",
        "'Potion.Text2':sorted([<<\"b\">>, <<\"a\">>, <<\"ab\">>, <<\"b\">>, <<>>, <<255>>]) =:= {[<<>>, <<\"a\">>, <<\"ab\">>, <<\"b\">>, <<\"b\">>, <<255>>], [<<\"b\">>, <<\"a\">>, <<\"ab\">>, <<>>, <<255>>], true}",
        "{'Potion.Text2':route(<<\"GET /a\">>), 'Potion.Text2':route(<<\"GET\">>), 'Potion.Text2':route(<<\"PUT /b\">>)} =:= {{get, <<\"/a\">>}, {get, <<\"/\">>}, {put, <<\"/b\">>}}",
        "'Potion.Text2':safe(<<\"PUT /\">>) =:= {error, {error, <<\"bad request: PUT /\">>}}",
        "{'Potion.Text2':route(<<\"POST /c\">>), 'Potion.Text2':route(<<\"PATCH /d\">>), 'Potion.Text2':route(<<\"DELETE /e\">>)} =:= {{write, <<\"/c\">>}, {write, <<\"/d\">>}, {delete, <<\"DELETE /e\">>}}",
        "'Potion.Text2':safe(<<\"POSTX\">>) =:= {error, {error, <<\"bad request: POSTX\">>}}",
        "'Potion.Text2':safe(<<>>) =:= {error, {error, <<\"empty request\">>}}",
        "begin {W, B} = 'Potion.Text2':wrap(binary:copy(<<\"ab\">>, 1000000), binary:copy(<<7>>, 2000000)), {byte_size(W), byte_size(B)} end =:= {2000002, 2000001}",
        "'Potion.Text2':walk({node, {node, leaf, <<\"a\">>, leaf}, <<\"b\">>, leaf}, {ok, <<\"GET /c\">>}) =:= <<\"ab/c\">>",
        // Byte by byte: `e` is found before a combining accent.
        "element(3, 'Potion.Text2':texts(<<\"e\", 16#CC, 16#81>>, <<\"e\">>)) =:= true",
        // Floats written exactly as the BEAM writes them.
        "begin rand:seed(exsss, {7, 8, 9}), Fs = [begin <<F:64/float>> = <<(rand:uniform(1 bsl 62) + (rand:uniform(2) - 1) * (1 bsl 63)):64>>, F end || _ <- lists:seq(1, 3000)] ++ [float(rand:uniform(1 bsl 60)) / 1000 || _ <- lists:seq(1, 3000)] ++ [math:pow(10, E) || E <- lists:seq(-30, 30)], 'Potion.Text2':floats(Fs) =:= [float_to_binary(F, [short]) || F <- Fs] end",
        // A string of a few megabytes.
        "'Potion.Text2':size(binary:copy(<<\"abcd\">>, 1000000)) =:= 4000000",
        "element(3, 'Potion.Text2':texts(<<(binary:copy(<<\"ab\">>, 2000000))/binary, \"!\">>, <<\"b!\">>)) =:= true",
    ];
    for mode in ALL_MODES {
        let dir = out_dir(&format!("pure-text-{mode:?}"));
        let options = potion::Options { beam_fallback: mode != Mode::Native, ..Default::default() };
        let sources = vec![(PathBuf::from("PureText.potion"), read_example("PureText.potion")), (PathBuf::from("Text2.potion"), extra.to_string())];
        let outs = potion::compile_sources_with(sources, &[], &options).unwrap_or_else(|e| panic!("{}", e.render()));
        for out in &outs {
            let forms = potion::write_forms(out, &dir).unwrap();
            potion::erlc(&forms, &dir).unwrap();
            if out.module.ends_with("PureText") && mode.native() {
                // The text so far goes to the BEAM copy.
                assert!(out.forms.contains("'factorials$beam@1'"), "{}", out.forms);
            }
        }
        if mode.native() {
            for out in outs.iter().filter(|o| o.rust.is_some()) {
                build_nif(out, &dir);
            }
        }
        let mut all = vec![mode.probe("PureText"), mode.probe("Text2")];
        all.extend(checks.iter().map(|c| c.to_string()));
        assert_erlang(&dir, &all.iter().map(String::as_str).collect::<Vec<_>>());
    }
}

#[test]
fn pure_json_native_and_beam_agree() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let extra = r#"struct Point(x: float, y: float = 0.0, label: Option<string>) {}

struct Row(id: int64, kind: #a | #b = #a, size: int, tags: list<string> = [], at: Option<Point>) {}

struct Pick(x: string | Json2.Mix, y: Option<Json2.Mix>, z: list<Json2.Mix> = []) {}

module Json2 {
    // A union member that is the type being defined: `Mix` in `Pick`.
    export type Mix = int | list<Mix> | Pick;

    export pure function mix(text: string): string {
        return match (Json.decode<Mix>(text)) {
            (#ok, m) -> Json.encode(m),
            (#error, e) -> e,
        };
    }

    type Tree = int | string | list<Tree>;

    export pure function rows(text: string): Result<list<Row>, string> {
        return Json.decode<list<Row>>(text);
    }

    export pure function tree(text: string): Result<Tree, string> {
        return Json.decode<Tree>(text);
    }

    export pure function values(text: string): Result<list<int | float | string | bool | #null>, string> {
        return Json.decode<list<int | float | string | bool | #null>>(text);
    }

    export pure function floats(text: string): Result<list<float>, string> {
        return Json.decode<list<float>>(text);
    }

    export pure function write(rows: list<Row>): string {
        return Json.encode(rows);
    }

    export pure function write_tree(t: Tree): string {
        return Json.encode(t);
    }

    export pure function write_texts(xs: list<string>): string {
        return Json.encode(xs);
    }

    export pure function write_floats(xs: list<float>): string {
        return Json.encode(xs);
    }
}
"#;
    let mixes = [
        (r#"[1,{"x":5},{"x":"s"},{"x":[2,{"x":{"x":3}}]}]"#, r#"[1,{"x":5,"y":null,"z":[]},{"x":"s","y":null,"z":[]},{"x":[2,{"x":{"x":3,"y":null,"z":[]},"y":null,"z":[]}],"y":null,"z":[]}]"#),
        (r#"{"x":true}"#, "x: expected object or int or array or string, found bool"),
        (r#"[{"x":null}]"#, "[0].x: expected object or int or array or string, found null"),
        (r#"{"y":1}"#, "x: expected object or int or array or string, found nothing (the field is missing)"),
        // The type being defined, inside an `Option` and a list.
        (r#"{"x":1,"y":true}"#, "y: expected object or int or array or null, found bool"),
        (r#"{"x":1,"z":[true]}"#, "z[0]: expected object or int or array, found bool"),
        (r#"{"x":1,"y":{"x":2},"z":[[3]]}"#, r#"{"x":1,"y":{"x":2,"y":null,"z":[]},"z":[[3]]}"#),
    ];
    let row = |fields: &str| format!("#'Potion.Row':'Row'{{{fields}}}");
    let checks = vec![
        "'Potion.PureJson':demo() =:= {{ok, <<\"[{\\\"id\\\":1,\\\"total\\\":7.0,\\\"count\\\":1,\\\"paid\\\":true,\\\"note\\\":null},{\\\"id\\\":2,\\\"total\\\":8.0,\\\"count\\\":1,\\\"paid\\\":false,\\\"note\\\":\\\"gift\\\"}]\">>}, {error, <<\"[0].items[0].price: expected float, found string\">>}, {error, <<\"invalid JSON: unexpected `]`\">>}, {ok, 15}, {ok, 100000000000000000000}}".to_string(),
        // Defaults, `Option` and `null`, keys it does not know.
        format!(
            "'Potion.Json2':rows(<<\"[{{\\\"id\\\": 1, \\\"size\\\": 2, \\\"at\\\": {{\\\"x\\\": 1, \\\"label\\\": \\\"p\\\"}}}}, {{\\\"id\\\": 2, \\\"kind\\\": \\\"b\\\", \\\"size\\\": 3, \\\"tags\\\": [\\\"t\\\"], \\\"at\\\": null, \\\"extra\\\": [1]}}]\">>) =:= {{ok, [{}, {}]}}",
            row("id = 1, kind = a, size = 2, tags = [], at = {ok, #'Potion.Point':'Point'{x = 1.0, y = 0.0, label = {ok, <<\"p\">>}}}"),
            row("id = 2, kind = b, size = 3, tags = [<<\"t\">>], at = none")
        ),
        // A key given twice: the last one.
        format!("'Potion.Json2':rows(<<\"[{{\\\"id\\\": 1, \\\"size\\\": 1, \\\"size\\\": 7}}]\">>) =:= {{ok, [{}]}}", row("id = 1, kind = a, size = 7, tags = [], at = none")),
        // Past 64 bits: the BEAM copy reads it as `int`; `int64` says no.
        format!("'Potion.Json2':rows(<<\"[{{\\\"id\\\": 1, \\\"size\\\": 99999999999999999999}}]\">>) =:= {{ok, [{}]}}", row("id = 1, kind = a, size = 99999999999999999999, tags = [], at = none")),
    ];
    let errors = [
        (r#"[{"id": 1, "size": 2}, {"id": 2, "size": "3"}]"#, "[1].size: expected int, found string"),
        (r#"[{"id": 1}]"#, "[0].size: expected int, found nothing (the field is missing)"),
        (r#"[{"id": 1, "size": 1, "kind": "c"}]"#, r#"[0].kind: expected \"a\" or \"b\", found \"c\""#),
        (r#"[{"id": 1, "size": 1, "at": 5}]"#, "[0].at: expected object or null, found int"),
        (r#"[{"id": 1, "size": 1, "at": {"y": 2}}]"#, "[0].at.x: expected float, found nothing (the field is missing)"),
        (r#"[{"id": 99999999999999999999, "size": 1}]"#, "[0].id: expected int64, found a number out of its range"),
        (r#"[{"id": 1, "size": 1}"#, "invalid JSON: the text ends before the value does"),
        (r#"[{"id": 1, "size": 1}] x"#, "invalid JSON: text after the value"),
        (r#"[{"id": 1, "size": 1},]"#, "invalid JSON: unexpected `]`"),
        (r#"["\ud800"]"#, "invalid JSON: the text ends before the value does"),
        (r#"["\ud800\u0041"]"#, r#"invalid JSON: unexpected `\\ud800\\u0041`"#),
        (r#"[1e999]"#, "invalid JSON: unexpected `1.0e999`"),
        (r#"tru"#, "invalid JSON: the text ends before the value does"),
        (r#"trUe "#, "invalid JSON: unexpected `r`"),
    ];
    let mut checks = checks;
    for (text, out) in mixes {
        let esc = |t: &str| t.replace('\\', "\\\\").replace('"', "\\\"");
        checks.push(format!("'Potion.Json2':mix(<<\"{}\">>) =:= <<\"{}\">>", esc(text), esc(out)));
    }
    for (text, message) in errors {
        let text = text.replace('\\', "\\\\").replace('"', "\\\"");
        checks.push(format!("'Potion.Json2':rows(<<\"{text}\">>) =:= {{error, <<\"{message}\">>}}"));
    }
    checks.extend(
        [
            "'Potion.Json2':rows(<<\"[\\\"\", 255, \"\\\"]\">>) =:= {error, <<\"invalid JSON: unexpected byte 255\">>}",
            "'Potion.Json2':values(<<\"[1, 1.5, -0, 2e3, \\\"s\\\\u00e9\\\\n\\\", true, null]\">>) =:= {ok, [1, 1.5, 0, 2.0e3, <<\"sé\\n\"/utf8>>, true, null]}",
            "'Potion.Json2':values(<<\"[{}]\">>) =:= {error, <<\"[0]: expected null or bool or float or int or string, found object\">>}",
            // An integer past 2^53 read as a float: the BEAM copy.
            "'Potion.Json2':floats(<<\"[1, 9007199254740993, 1e2, 0.1]\">>) =:= {ok, [1.0, 9.007199254740992e15, 100.0, 0.1]}",
            "'Potion.Json2':tree(<<\"[1, [\\\"a\\\", [2, []]]]\">>) =:= {ok, [1, [<<\"a\">>, [2, []]]]}",
            // Nested deep: a dirty scheduler, then the BEAM copy.
            "begin N = fun(K, In) -> iolist_to_binary([lists:duplicate(K, $[), In, lists:duplicate(K, $])]) end, W = fun(K) -> lists:foldl(fun(_, A) -> [A] end, 1, lists:seq(1, K)) end, {'Potion.Json2':tree(N(300, \"1\")), 'Potion.Json2':tree(N(5000, \"1\"))} =:= {{ok, W(300)}, {ok, W(5000)}} end",
            "begin {error, E} = 'Potion.Json2':tree(iolist_to_binary([lists:duplicate(5000, $[), \"true\", lists:duplicate(5000, $])])), E =:= iolist_to_binary([lists:duplicate(5000, \"[0]\"), \": expected int or array or string, found bool\"]) end",
            "'Potion.Json2':write([#'Potion.Row':'Row'{id = 1, kind = b, size = 2, tags = [<<\"q\\\"\\\\\\n\\x01é\"/utf8>>], at = {ok, #'Potion.Point':'Point'{x = 0.1, y = -0.0, label = none}}}]) =:= <<\"[{\\\"id\\\":1,\\\"kind\\\":\\\"b\\\",\\\"size\\\":2,\\\"tags\\\":[\\\"q\\\\\\\"\\\\\\\\\\\\n\\\\u0001é\\\"],\\\"at\\\":{\\\"x\\\":0.1,\\\"y\\\":-0.0,\\\"label\\\":null}}]\"/utf8>>",
            "'Potion.Json2':write_tree([1, [<<\"a\">>, []]]) =:= <<\"[1,[\\\"a\\\",[]]]\">>",
            // Not UTF-8: the BEAM raises, as `json:encode` does.
            "element(1, element(2, catch 'Potion.Json2':write_texts([<<255>>]))) =:= {invalid_byte, 255}",
            "'Potion.Json2':write_floats([1.0, 1.0e22, 123456.789, 5.0e-324]) =:= <<\"[1.0,1.0e22,123456.789,5.0e-324]\">>",
            // Long texts and lists: a dirty scheduler.
            "byte_size('Potion.Json2':write_floats(lists:duplicate(300000, 0.5))) =:= 1200001",
            "length(element(2, 'Potion.Json2':floats(iolist_to_binary([\"[\", lists:join(\",\", lists:duplicate(300000, \"2.5\")), \"]\"])))) =:= 300000",
            // Floats written exactly as the BEAM writes them.
            "begin rand:seed(exsss, {1, 2, 3}), Fs = [begin <<F:64/float>> = <<(rand:uniform(16#7FEFFFFFFFFFFFFF)):64>>, F end || _ <- lists:seq(1, 3000)] ++ [(rand:uniform(100000000) + 0.25) * math:pow(2, rand:uniform(40)) || _ <- lists:seq(1, 3000)], 'Potion.Json2':write_floats(Fs) =:= iolist_to_binary(json:encode(Fs)) end",
        ]
        .map(String::from),
    );
    // Types native code cannot read or write yet.
    let errors: &[(&str, &str)] = &[
        ("module U { export pure function f(t: string): int64 { const m = Json.decode<map<string, int>>(t); return 1; } }", "cannot use a `map` in a pure function yet"),
        ("module U { export pure function f(t: string): int64 { const j = Json.decode<Json>(t); return 1; } }", "cannot use the type `Json` in a pure function yet"),
        ("struct Visit(day: Date) {}\nmodule U { export pure function f(v: Visit): string -> Json.encode(v); }", "cannot use `Date` in JSON in a pure function yet"),
        ("struct Stamp(at: DateTime) {}\nmodule U { export pure function f(t: string): int64 { const s = Json.decode<Stamp>(t); return 1; } }", "cannot use `DateTime` in JSON in a pure function yet"),
        ("struct Node(v: int, next: Option<Node>) {}\nmodule U { export pure function f(t: string): int64 { const n = Json.decode<Node>(t); return 1; } }", "cannot use the struct `Node` in a pure function yet: it holds itself"),
    ];
    for (src, expected) in errors {
        let message = compile_error(&[("U.potion", src)], &potion::Options::default());
        assert!(message.contains(expected), "{src}: {message}");
    }
    // A struct inside itself through a recursive type is fine (the type is
    // the box), and so is a type of one's own named `Json`.
    let fine = "struct Link(v: int, more: U.Chain) {}\nmodule U { export type Chain = #end | (Link, Chain); type Json = int | list<Json>; export pure function f(c: Chain): int -> 0; export pure function g(t: string): Result<Json, string> -> Json.decode<Json>(t); }";
    potion::compile_sources_with(vec![(PathBuf::from("U.potion"), fine.to_string())], &[], &potion::Options::default()).unwrap_or_else(|e| panic!("{}", e.render()));
    for mode in ALL_MODES {
        let dir = out_dir(&format!("pure-json-{mode:?}"));
        let options = potion::Options { beam_fallback: mode != Mode::Native, ..Default::default() };
        let sources = vec![(PathBuf::from("PureJson.potion"), read_example("PureJson.potion")), (PathBuf::from("Json2.potion"), extra.to_string())];
        let outs = potion::compile_sources_with(sources, &[], &options).unwrap_or_else(|e| panic!("{}", e.render()));
        for out in &outs {
            let forms = potion::write_forms(out, &dir).unwrap();
            potion::erlc(&forms, &dir).unwrap();
        }
        if mode.native() {
            for out in outs.iter().filter(|o| o.rust.is_some()) {
                build_nif(out, &dir);
            }
        }
        let mut all = vec![mode.probe("PureJson"), mode.probe("Json2")];
        all.extend(checks.iter().cloned());
        assert_erlang(&dir, &all.iter().map(String::as_str).collect::<Vec<_>>());
    }
}

#[test]
fn pure_lists_native_and_beam_agree() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let extra = r#"module Lists2 {
    // Reading `{{A, times, 1}, times, 1}` looks at each member's tag
    // first: no value is read twice.
    type Ex = int64 | (Ex, #plus, Ex) | (Ex, #times, Ex);

    export pure function eval(e: Ex): int64 {
        return match (e) {
            n: int64 -> n,
            (a, #plus, b) -> eval(a) + eval(b),
            (a, #times, b) -> eval(a) * eval(b),
        };
    }

    // The members differ inside a nested tuple (looked at first) or only
    // inside a recursive value (reading stops after a budget, and the BEAM
    // copy computes): no part is read again and again.
    type E2 = int64 | (E2, (#a, int64)) | (E2, (#b, int64));
    type G = #x | (#g, G);
    type H = #y | (#h, H);
    type F = int64 | (F, G) | (F, H);

    export pure function sum2(e: E2): int64 {
        return match (e) {
            n: int64 -> n,
            (x, (#a, k)) -> sum2(x) + k,
            (x, (#b, k)) -> sum2(x) - k,
        };
    }

    export pure function count(f: F): int64 {
        return match (f) {
            n: int64 -> n,
            (x, _) -> count(x) + 1,
        };
    }

    export pure function empty(): list<int64> {
        return List.reverse([]);
    }

    export pure function sum(xs: list<int64>): int64 {
        let total: int64 = 0;
        for (const x in xs) {
            total += x;
        }
        return total;
    }

    export pure function pairs(n: int): list<(int, int)> {
        return [a in 1..n, b in a..n -> (a, b)];
    }

    export pure function second(xs: list<int64>): int64 {
        const [_, b, ...rest] = xs else {
            return -1;
        };
        return b + (int64)List.length(rest);
    }

    export pure function libs(xs: list<int64>): (int, list<int64>, bool, list<int64>, list<int64>, list<int64>) {
        return (List.length(xs), List.reverse(xs), List.contains(xs, 3), List.sort(xs), List.unique(xs), List.take(xs, 2));
    }

    export pure function libs2(xs: list<int64>): (Option<int64>, Option<int64>, Option<int64>, Option<int64>, list<int64>, list<(int64, float)>) {
        return (List.first(xs), List.last(xs), List.nth(xs, 2), List.nth(xs, -1), List.drop(xs, 3), List.zip(xs, [0.5, 1.5]));
    }

    export pure function sorts(xs: list<Option<float>>, ys: list<(int64, float)>, zs: list<list<int64>>): (list<Option<float>>, list<(int64, float)>, list<list<int64>>) {
        return (List.sort(xs), List.sort(ys), List.sort(zs));
    }

    export pure function eq(xs: list<Option<float>>, ys: list<Option<float>>): (bool, bool, list<atom>) {
        return (xs == ys, List.contains(xs, #none), List.unique([#a, #b, #a]));
    }

    export pure function nested(xs: list<list<int64>>): list<int64> {
        return [...[x in xs -> (int64)List.length(x)], ...[0]];
    }

    // The loop's state holds a list: the BEAM copy goes on with the rest.
    export pure function weave(xs: list<int>): (int, list<int>) {
        let total = 0;
        let seen: list<int> = [];
        for (const x in xs) {
            total = total * 3 + x;
            seen = [x, ...seen];
        }
        return (total, seen);
    }
}
"#;
    let checks = [
        "'Potion.PureLists':demo() =:= {[4, 16], falling, [1, 3, 4, 5, 8], 1000000002000000003000000004, {5, {ok, 1}, [1, 2, 4], [1, 9, 4, 2], [{4, a}, {2, b}]}}",
        "'Potion.PureLists':describe([]) =:= empty",
        "length('Potion.PureLists':tree_sort(lists:seq(1500, 1, -1))) =:= 1500",
        "length('Potion.PureLists':in_order(lists:foldl(fun(X, T) -> {node, T, X, leaf} end, leaf, lists:seq(1, 1500)))) =:= 1500",
        "{'Potion.Lists2':sum([1, 2, 3]), 'Potion.Lists2':sum([])} =:= {6, 0}",
        "'Potion.Lists2':eval(lists:foldl(fun(_, A) -> {A, times, 2} end, 1, lists:seq(1, 40))) =:= 1099511627776",
        "'Potion.Lists2':eval(lists:foldl(fun(_, A) -> {A, plus, 1} end, 1, lists:seq(1, 2000))) =:= 2001",
        "'Potion.Lists2':empty() =:= []",
        "'Potion.Lists2':sum2(lists:foldl(fun(_, A) -> {A, {b, 1}} end, 100, lists:seq(1, 80))) =:= 20",
        "'Potion.Lists2':count(lists:foldl(fun(_, A) -> {A, {h, {h, y}}} end, 0, lists:seq(1, 200))) =:= 200",
        "'Potion.Lists2':count(lists:foldl(fun(_, A) -> {A, {g, x}} end, 0, lists:seq(1, 200))) =:= 200",
        "'Potion.Lists2':sum(lists:seq(1, 300000)) =:= 45000150000",
        "'Potion.Lists2':pairs(3) =:= [{1,1},{1,2},{1,3},{2,2},{2,3},{3,3}]",
        "{'Potion.Lists2':second([1, 2, 3, 4]), 'Potion.Lists2':second([1])} =:= {4, -1}",
        "'Potion.Lists2':libs([3, 1, 2, 3, 1]) =:= {5, [1, 3, 2, 1, 3], true, [1, 1, 2, 3, 3], [3, 1, 2], [3, 1]}",
        "'Potion.Lists2':libs2([1, 2, 3, 4, 5]) =:= {{ok, 1}, {ok, 5}, {ok, 3}, none, [4, 5], [{1, 0.5}, {2, 1.5}]}",
        "'Potion.Lists2':libs2([]) =:= {none, none, none, none, [], []}",
        "'Potion.Lists2':sorts([{ok, 1.5}, none, {ok, -0.5}], [{2, 1.0}, {1, 3.0}, {1, 2.0}], [[2], [1, 5], [], [1]]) =:= {[none, {ok, -0.5}, {ok, 1.5}], [{1, 2.0}, {1, 3.0}, {2, 1.0}], [[], [1], [1, 5], [2]]}",
        "'Potion.Lists2':eq([{ok, 0.0}, none], [{ok, -0.0}, none]) =:= {false, true, [a, b]}",
        "'Potion.Lists2':eq([{ok, 1.0}], [{ok, 1.0}]) =:= {true, false, [a, b]}",
        "'Potion.Lists2':nested([[1, 2], [], [3]]) =:= [2, 0, 1, 0]",
        "'Potion.Lists2':weave(lists:seq(1, 60)) =:= {31793368706412152635720824870, lists:seq(60, 1, -1)}",
        "'Potion.Lists2':weave([1, 100000000000000000000000, 2]) =:= {300000000000000000000011, [2, 100000000000000000000000, 1]}",
        "'Potion.Lists2':libs([5 | lists:seq(1, 300000)]) =:= {300001, lists:reverse([5 | lists:seq(1, 300000)]), true, [1, 2, 3, 4, 5, 5 | lists:seq(6, 300000)], [5 | lists:seq(1, 4) ++ lists:seq(6, 300000)], [5, 1]}",
    ];
    for mode in ALL_MODES {
        let dir = out_dir(&format!("pure-lists-{mode:?}"));
        let options = potion::Options { beam_fallback: mode != Mode::Native, ..Default::default() };
        let sources = vec![(PathBuf::from("PureLists.potion"), read_example("PureLists.potion")), (PathBuf::from("Lists2.potion"), extra.to_string())];
        let outs = potion::compile_sources_with(sources, &[], &options).unwrap_or_else(|e| panic!("{}", e.render()));
        for out in &outs {
            let forms = potion::write_forms(out, &dir).unwrap();
            potion::erlc(&forms, &dir).unwrap();
            if out.module.ends_with("Lists2") && mode.native() {
                // The list loop's round keeps the rest of the list.
                assert!(out.forms.contains("'weave$beam@1'"), "{}", out.forms);
            }
        }
        if mode.native() {
            for out in outs.iter().filter(|o| o.rust.is_some()) {
                build_nif(out, &dir);
            }
        }
        let mut all = vec![mode.probe("PureLists"), mode.probe("Lists2")];
        all.extend(checks.iter().map(|c| c.to_string()));
        assert_erlang(&dir, &all.iter().map(String::as_str).collect::<Vec<_>>());
    }
}

#[test]
fn pure_data_native_and_beam_agree() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let extra = r#"pure module Data2 {
    type Shape = (#circle, float) | (#rect, float, float) | #empty;

    export function area(s: Shape): float {
        return match (s) {
            (#circle, r) -> 3.0 * r * r,
            (#rect, w, h) -> w * h,
            #empty -> 0.0,
        };
    }

    export function swap(t: (int, float)): (float, int) {
        const (a, b) = t;
        return (b, a);
    }

    export function safe_div(a: int64, b: int64): Result<int64, atom> {
        if (b == 0) {
            return (#error, #zero);
        }
        return (#ok, a / b);
    }

    export function sum3(a: int64, b: int64, c: int64): Result<int64, atom> {
        const x = safe_div(a, b)?;
        const y = safe_div(x, c)?;
        return (#ok, x + y);
    }

    export function first_ok(o: Option<int>): int {
        const (#ok, v) = o else {
            return -1;
        };
        return v;
    }

    export function moved(p: Pt, dx: float): Pt {
        let q = p;
        q.x += dx;
        return q;
    }

    export function norm1(p: Pt): float {
        return Float.abs(p.x) + Float.abs(p.y);
    }

    export function make(x: float): Pt {
        return Pt(x, y: x * 2.0);
    }

    export function checked(n: int64): int64 {
        if (n < 0) {
            raise "negative";
        }
        return n > 100 ? raise "too big" : n * 2;
    }

    export function kind(a: atom): int {
        return match (a) {
            #ok -> 1,
            #error -> 2,
            _ -> 3,
        };
    }

    export function same(a: atom, b: atom): bool {
        return a == b && a != #none;
    }

    export function get(o: Option<int>, d: int): int {
        return Option.unwrap_or(o, d);
    }

    export function getr(r: Result<float, atom>): float {
        return Result.unwrap_or(r, 0.5);
    }

    export function wrap(n: int): Option<int> {
        return n > 0 ? (#ok, n * 1_000_000_000_000) : #none;
    }

    export function which(p: Pt): int {
        return match (p) {
            Pt(x: 0.0, y: _) -> 0,
            Pt(x, y) if x > y -> 1,
            _ -> 2,
        };
    }

    export function either(v: (#a, int) | (#b, int) | #c): int {
        return match (v) {
            (_, n) -> n,
            #c -> 0,
        };
    }

    // A bignum inside a tuple: the BEAM copy.
    export function inc(t: (#ok, int)): int {
        const (#ok, n) = t;
        return n + 1;
    }

    // A loop whose state holds a union; it leaves 64 bits on the way.
    export function grow(n: int): Option<int> {
        let best: Option<int> = #none;
        let x = 1;
        for (const i in 1..n) {
            x *= 3;
            best = x % 2 == 1 ? (#ok, x) : best;
        }
        return best;
    }

    // `==` on compound values tells 0.0 and -0.0 apart, as `=:=` does.
    export function eqt(a: float, b: float): bool {
        return (a, 1) == (b, 1) && Pt(a, y: 1.0) == Pt(b, y: 1.0);
    }

    export function later(t: (int, int), n: int): int {
        const (a, b) = t;
        let x = a;
        for (const i in 1..n) {
            x *= 3;
        }
        return x + b;
    }
}
struct Pt(x: float, y: float) {
    export pure function norm(p: Pt): float {
        return Float.abs(p.x) + Float.abs(p.y);
    }
}
"#;
    let checks = [
        "'Potion.PureData':demo() =:= {6.0, {ok, 30}, {error, division_by_zero}, 7, 3, #'Potion.Vec2':'Vec2'{x = 1.5, y = 0.0}, first, 0}",
        "try 'Potion.PureData':percent(-1) of _ -> false catch error:<<\"negative\">> -> true end",
        "try 'Potion.PureData':percent(200) of _ -> false catch error:<<\"over 100\">> -> true end",
        "'Potion.PureData':quadrant(#'Potion.Vec2':'Vec2'{x = 0.0, y = 5.0}) =:= axis",
        "'Potion.PureData':ratio(10, 1, 0) =:= {error, division_by_zero}",
        "[ 'Potion.Data2':area(S) || S <- [{circle, 1.0}, {rect, 2.0, 3.0}, empty] ] =:= [3.0, 6.0, 0.0]",
        "'Potion.Data2':swap({1, 2.5}) =:= {2.5, 1}",
        "'Potion.Data2':sum3(100, 5, 2) =:= {ok, 30}",
        "'Potion.Data2':moved(#'Potion.Pt':'Pt'{x = 3.0, y = -4.0}, 1.0) =:= #'Potion.Pt':'Pt'{x = 4.0, y = -4.0}",
        "'Potion.Data2':make(1.5) =:= #'Potion.Pt':'Pt'{x = 1.5, y = 3.0}",
        "[ 'Potion.Data2':kind(A) || A <- [ok, error, other] ] =:= [1, 2, 3]",
        "{'Potion.Data2':same(x, x), 'Potion.Data2':same(none, none)} =:= {true, false}",
        "{'Potion.Data2':get({ok, 3}, 9), 'Potion.Data2':get(none, 9), 'Potion.Data2':getr({ok, 1.5}), 'Potion.Data2':getr({error, x})} =:= {3, 9, 1.5, 0.5}",
        "{'Potion.Data2':wrap(5), 'Potion.Data2':wrap(-1), 'Potion.Data2':wrap(10000000)} =:= {{ok, 5000000000000}, none, {ok, 10000000000000000000}}",
        "[ 'Potion.Data2':either(V) || V <- [{a, 4}, {b, 5}, c] ] =:= [4, 5, 0]",
        "'Potion.Data2':inc({ok, 1180591620717411303424}) =:= 1180591620717411303425",
        "'Potion.Data2':grow(3) =:= {ok, 27}",
        "'Potion.Data2':grow(60) =:= {ok, 42391158275216203514294433201}",
        "{'Potion.Data2':eqt(0.0, -0.0), 'Potion.Data2':eqt(1.5, 1.5)} =:= {false, true}",
        "{'Potion.Data2':later({1, 7}, 50), 'Potion.Data2':later({2, 7}, 3)} =:= {717897987691852588770256, 61}",
        "'Potion.Pt':norm(#'Potion.Pt':'Pt'{x = -3.0, y = 4.0}) =:= 7.0",
    ];
    for mode in ALL_MODES {
        let dir = out_dir(&format!("pure-data-{mode:?}"));
        let options = potion::Options { beam_fallback: mode != Mode::Native, ..Default::default() };
        let sources = vec![(PathBuf::from("PureData.potion"), read_example("PureData.potion")), (PathBuf::from("Data2.potion"), extra.to_string())];
        let outs = potion::compile_sources_with(sources, &[], &options).unwrap_or_else(|e| panic!("{}", e.render()));
        for out in &outs {
            let forms = potion::write_forms(out, &dir).unwrap();
            potion::erlc(&forms, &dir).unwrap();
        }
        if mode.native() {
            for out in outs.iter().filter(|o| o.rust.is_some()) {
                build_nif(out, &dir);
            }
        }
        let mut all = vec![mode.probe("PureData"), mode.probe("Data2"), mode.probe("Pt")];
        all.extend(checks.iter().map(|c| c.to_string()));
        assert_erlang(&dir, &all.iter().map(String::as_str).collect::<Vec<_>>());
    }
}

#[test]
fn pure_loops_native_and_beam_agree() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let extra = r#"
pure module Rounds {
    // Nested loops: an overflow in the inner loop runs the outer round again.
    export function grid(n: int): int {
        let total = 0;
        outer: for (const i in 1..n, j in 1..n) {
            if (j > i) {
                continue outer;
            }
            total += i * j * 1_000_000_000_000_000;
        }
        let k = 0;
        while (k < 3) {
            total += 1;
            k += 1;
        }
        return total;
    }

    export function tri(n: int): int {
        let acc = 0;
        for (let i = 1; i <= n; i++) {
            acc += i * 1_000_000_000_000;
        }
        return acc;
    }

    export function bits(b: bool, x: int64): int64 {
        let n: int64 = 0;
        while (const 1..1000 = x - n) {
            n += (int64) (b ? 2 : 1);
            if (n > 500) {
                break;
            }
        }
        return match (b) {
            true -> n,
            false -> -n,
        };
    }

    export function clamp(x: int, lo: int, hi: int): int {
        return Int.max(lo, Int.min(x, hi));
    }

    export function dist(a: int64, b: int64): int64 {
        return (int64) Int.abs(a - b);
    }

    export function scaled(x: float, by: float = 2.0, plus: float = 0.0): float {
        return x * by + plus;
    }

    export function defaults(x: float): float {
        return scaled(x) + scaled(x, plus: 1.0) + scaled(x, by: 3.0, plus: x > 1.0 ? 1.0 : 0.0);
    }

    // More variables than a Rust tuple can default.
    export function many(n: int): int {
        let a = 1; let b = 2; let c = 3; let d = 4; let e = 5; let f = 6;
        let g = 7; let h = 8; let k = 9; let l = 10; let m = 11;
        for (const i in 1..n) {
            a += i * 1_000_000_000_000_000_000 / 1000;
        }
        return a + b + c + d + e + f + g + h + k + l + m;
    }

    // Two loops with the same counter; the first leaves 64 bits.
    export function twice(n: int): int {
        let t = 0;
        for (let i = 1; i <= n; i++) {
            t += i * 1_000_000_000_000_000;
        }
        for (let i = 1; i <= n; i++) {
            t += i;
        }
        return t;
    }

    export function spin(n: int64): int64 {
        let x: int64 = n;
        while (x >= 0) {
            x = (x + 1) % 1000;
        }
        return x;
    }
}
"#;
    let checks = [
        "'Potion.PureLoops':demo() =:= {5050, 862, 25, 409, -1, 100, 5.0, 358948993845926294385124}",
        "'Potion.PureLoops':sum_to(0) =:= 0",
        "'Potion.PureLoops':sum_to(3000000) =:= 4500001500000",
        "[ 'Potion.PureLoops':size(X) || X <- [0, 5, 9, 10, -4] ] =:= [0, 1, 1, 2, -1]",
        "[ 'Potion.PureLoops':describe(X) || X <- [0.0, -0.0, -2.5, 3.5] ] =:= [0, 0, -1, 3]",
        "'Potion.PureLoops':collatz(27) =:= 111",
        "'Potion.Rounds':grid(10) =:= 1705000000000000003",
        "'Potion.Rounds':grid(40) =:= lists:sum([I * J * 1000000000000000 || I <- lists:seq(1, 40), J <- lists:seq(1, I)]) + 3",
        "'Potion.Rounds':tri(10000000) =:= 50000005000000000000000000",
        "'Potion.Rounds':bits(true, 10) =:= 10",
        "'Potion.Rounds':bits(false, 700) =:= -501",
        "'Potion.Rounds':clamp(50, 0, 10) =:= 10",
        "'Potion.Rounds':clamp(-5, 0, 10) =:= 0",
        "'Potion.Rounds':dist(3, 10) =:= 7",
        "try 'Potion.Rounds':dist(-9223372036854775808, 0) of _ -> false catch error:int_overflow -> true end",
        "'Potion.Rounds':defaults(2.0) =:= 16.0",
        "'Potion.Rounds':many(200) =:= 20100000000000000066",
        "'Potion.Rounds':twice(200) =:= 20100000000000020100",
    ];
    for mode in ALL_MODES {
        let dir = out_dir(&format!("pure-loops-{mode:?}"));
        let options = potion::Options { beam_fallback: mode != Mode::Native, ..Default::default() };
        let sources = vec![(PathBuf::from("PureLoops.potion"), read_example("PureLoops.potion")), (PathBuf::from("Rounds.potion"), extra.to_string())];
        let outs = potion::compile_sources_with(sources, &[], &options).unwrap_or_else(|e| panic!("{}", e.render()));
        // The loops go on from their round, not from the start.
        let rounds = outs.iter().find(|o| o.module.ends_with("Rounds")).unwrap();
        assert!(rounds.forms.contains("'tri$beam@1'"), "{}", rounds.forms);
        if mode.native() {
            let rust = rounds.rust.as_deref().unwrap_or_default();
            assert!(rust.contains("st.at = 1;"), "{rust}");
        }
        for out in &outs {
            let forms = potion::write_forms(out, &dir).unwrap();
            potion::erlc(&forms, &dir).unwrap();
        }
        if mode.native() {
            for out in outs.iter().filter(|o| o.rust.is_some()) {
                build_nif(out, &dir);
            }
        }
        let mut all = vec![mode.probe("PureLoops"), mode.probe("Rounds")];
        all.extend(checks.iter().map(|c| c.to_string()));
        if mode.native() {
            // A loop that never ends stops when its caller is killed.
            all.push(
                "begin P = spawn(fun() -> 'Potion.Rounds':spin(1) end), timer:sleep(200), exit(P, kill), timer:sleep(200), \
                 {T0, _} = erlang:statistics(runtime), timer:sleep(500), {T1, _} = erlang:statistics(runtime), T1 - T0 < 200 end"
                    .to_string(),
            );
        }
        assert_erlang(&dir, &all.iter().map(String::as_str).collect::<Vec<_>>());
    }
}

#[test]
fn pure_int_native_and_beam_agree() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let extra = r#"
extern rust module std::cmp as Cmp {
    pure function max(a: int64, b: int64): int64 {
        return a > b ? a : b;
    }
}

module Edges {
    export pure function div(a: int, b: int): int {
        return a / b;
    }

    export pure function rem(a: int, b: int): int {
        return a % b;
    }

    export pure function neg(a: int): int {
        return -a;
    }

    // Overflow in a callee: the caller's BEAM copy calls `fact` through its NIF.
    export pure function plus_fact(a: int, n: int): int {
        return a + PureInt.fact(n);
    }

    // A Rust function in a BEAM copy.
    export pure function capped(x: int): int {
        return x * x + (int) Cmp.max((int64) (x % 100), 7);
    }

    export pure function between(a: int, b: int, m: int): bool {
        return a * b > m;
    }

    export pure function count_up(n: int, steps: int, acc: int): int {
        if (steps == 0) {
            return acc;
        }
        return count_up(n * 3, steps - 1, acc + n);
    }

    export pure function back64(x: int): int64 {
        return (int64) (x * 2);
    }

    export pure function truncate(x: float): int {
        return (int) x;
    }

    export pure function widen(n: int): float {
        return (float) n;
    }

    // A literal past 64 bits: the BEAM copy.
    export pure function plus_big(x: int): int {
        return 99999999999999999999 + x;
    }

    export pure function times_big(x: int, m: int): int {
        return x * 99999999999999999999 % m;
    }
}
"#;
    let checks = [
        "'Potion.PureInt':demo() =:= {111, 862, 15511210043330985984000000, 2436153495176484763, 9223372036854775807, {error, {error, <<\"int_overflow\">>}}}",
        // A bignum argument and result.
        "'Potion.PureInt':fact(30) =:= 265252859812191058636308480000000",
        "'Potion.PureInt':collatz(100000000000000000000000) =:= 454",
        "'Potion.PureInt':average(-9223372036854775808, -9223372036854775808) =:= -9223372036854775808",
        "'Potion.Edges':'div'(-9223372036854775808, -1) =:= 9223372036854775808",
        "'Potion.Edges':'div'(-7, 2) =:= -3",
        "'Potion.Edges':'rem'(-7, 2) =:= -1",
        "'Potion.Edges':'rem'(-9223372036854775808, -1) =:= 0",
        "'Potion.Edges':neg(-9223372036854775808) =:= 9223372036854775808",
        "try 'Potion.Edges':'div'(1, 0) of _ -> false catch error:badarith -> true end",
        "try 'Potion.Edges':'rem'(100000000000000000000, 0) of _ -> false catch error:badarith -> true end",
        "'Potion.Edges':plus_fact(1, 25) =:= 15511210043330985984000001",
        "'Potion.Edges':capped(10000000000) =:= 100000000000000000007",
        "'Potion.Edges':between(9223372036854775807, 2, 9223372036854775807)",
        "not 'Potion.Edges':between(-9223372036854775807, 2, 0)",
        // Overflow in round 40 of a tail loop.
        "'Potion.Edges':count_up(1, 50, 0) =:= 358948993845926294385124",
        "'Potion.Edges':back64(4611686018427387903) =:= 9223372036854775806",
        "try 'Potion.Edges':back64(4611686018427387904) of _ -> false catch error:int_overflow -> true end",
        "try 'Potion.PureInt':square64(4000000000) of _ -> false catch error:int_overflow -> true end",
        "'Potion.Edges':truncate(-2.7) =:= -2",
        "'Potion.Edges':truncate(1.0e30) =:= 1000000000000000019884624838656",
        "'Potion.Edges':widen(100000000000000000000) =:= 1.0e20",
        "'Potion.Edges':plus_big(1) =:= 100000000000000000000",
        "'Potion.Edges':times_big(3, 1000007) =:= 897104",
    ];
    for mode in ALL_MODES {
        let dir = out_dir(&format!("pure-int-{mode:?}"));
        let options = potion::Options { beam_fallback: mode != Mode::Native, ..Default::default() };
        let sources = vec![(PathBuf::from("PureInt.potion"), read_example("PureInt.potion")), (PathBuf::from("Edges.potion"), extra.to_string())];
        let outs = potion::compile_sources_with(sources, &[], &options).unwrap_or_else(|e| panic!("{}", e.render()));
        for out in &outs {
            let forms = potion::write_forms(out, &dir).unwrap();
            potion::erlc(&forms, &dir).unwrap();
        }
        if mode.native() {
            for out in outs.iter().filter(|o| o.rust.is_some()) {
                build_nif(out, &dir);
            }
        }
        let mut all = vec![mode.probe("PureInt"), mode.probe("Edges")];
        all.extend(checks.iter().map(|c| c.to_string()));
        assert_erlang(&dir, &all.iter().map(String::as_str).collect::<Vec<_>>());
    }
}

#[test]
fn crypto_example_native_and_beam_agree() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    for mode in ALL_MODES {
        let dir = out_dir(&format!("crypto-{mode:?}"));
        build_with("Crypto.potion", &read_example("Crypto.potion"), &dir, mode);
        let probe = mode.probe("Crypto");
        let mut checks = vec![probe.as_str()];
        checks.extend_from_slice(CRYPTO_CHECKS);
        assert_erlang(&dir, &checks);
    }
}

#[test]
fn int_to_float_conversion_runs() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let src = r#"
module Convert {
    export function area(x: int): float { return Geometry.area(3, x); }
    export function half(x: int): float { return x / 2.0; }
    export pure function native_half(x: int64): float { return x / 2.0 + Geometry.area(x, 1); }
    export function same(x: int): bool { let f: float = x; return f == x; }
}
"#;
    let dir = out_dir("convert");
    let geometry = read_example("Geometry.potion");
    let outputs = potion::compile_sources(
        vec![("Convert.potion".into(), src.into()), ("Geometry.potion".into(), geometry)],
        &[],
    )
    .unwrap_or_else(|e| panic!("{}", e.render()));
    for out in &outputs {
        let forms = potion::write_forms(out, &dir).unwrap();
        potion::erlc(&forms, &dir).unwrap();
        build_nif(out, &dir);
    }
    assert_erlang(
        &dir,
        &[
            "'Potion.Convert':area(4) =:= 12.0",
            "'Potion.Convert':half(3) =:= 1.5",
            "'Potion.Convert':'$potion_native'()",
            "'Potion.Convert':native_half(3) =:= 4.5",
            "'Potion.Convert':same(7)",
        ],
    );
}

#[test]
fn casts_run_natively_and_on_beam() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let src = r#"
module Casts {
    export pure function to_int(x: float): int64 { return (int64) x; }
    export function to_int_beam(x: float): int64 { return (int64) x; }
    export function to_bigint(x: float): int { return (int) x; }
    export pure function avg(a: int64, b: int64): int64 { return (int64) ((float) (a + b) / 2); }
}
"#;
    let checks = [
        "'Potion.Casts':to_int(2.7) =:= 2",
        "'Potion.Casts':to_int(-2.7) =:= -2",
        "'Potion.Casts':to_int_beam(-2.7) =:= -2",
        // beyond i64: int_overflow on both paths
        "try 'Potion.Casts':to_int(1.0e30) of _ -> false catch error:int_overflow -> true end",
        "try 'Potion.Casts':to_int_beam(1.0e30) of _ -> false catch error:int_overflow -> true end",
        "'Potion.Casts':to_bigint(1.0e30) =:= trunc(1.0e30)",
        "'Potion.Casts':avg(3, 4) =:= 3",
    ];
    for mode in ALL_MODES {
        let dir = out_dir(&format!("casts-{mode:?}"));
        build_with("Casts", src, &dir, mode);
        let probe = mode.probe("Casts");
        let mut all = vec![probe.as_str()];
        all.extend_from_slice(&checks);
        assert_erlang(&dir, &all);
    }
}

#[test]
fn int_and_int64_example_runs_on_beam() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("big");
    build("Big.potion", &dir);
    assert_erlang(
        &dir,
        &[
            "'Potion.Big':fact(30) =:= 265252859812191058636308480000000",
            "'Potion.Big':fib(100) =:= 354224848179261915075",
            "'Potion.Big':pow2(100) =:= 1 bsl 100",
            "'Potion.Big':small_fact(20) =:= 2432902008176640000",
            "try 'Potion.Big':small_fact(21) of _ -> false catch error:int_overflow -> true end",
            "'Potion.Big':int64_double(1 bsl 61) =:= 1 bsl 62",
            "try 'Potion.Big':int64_double(1 bsl 62) of _ -> false catch error:int_overflow -> true end",
            "'Potion.Big':googol_digits() =:= 101",
        ],
    );
}

#[test]
fn missing_nif_raises_clear_error() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // Default mode has no BEAM copy: without the .so the call fails loudly.
    let src = "module NoSo { export pure function f(x: int64): int64 { return x + 1; } }";
    let outs = potion::compile_sources(vec![(PathBuf::from("NoSo.potion"), src.into())], &[]).unwrap_or_else(|e| panic!("{}", e.render()));
    let dir = out_dir("noso");
    for out in &outs {
        let forms = potion::write_forms(out, &dir).unwrap();
        potion::erlc(&forms, &dir).unwrap();
    }
    assert_erlang(
        &dir,
        &[
            "not 'Potion.NoSo':'$potion_native'()",
            "try 'Potion.NoSo':f(1) of _ -> false catch error:{potion_nif_not_loaded, 'Potion.NoSo'} -> true end",
        ],
    );
}

/// Runs `setup` (Erlang expressions), then each of `exprs`, and gives what
/// each one answered, as `~w` prints it: its value, or `{error, Reason}`.
fn erlang_answers(out_dir: &Path, setup: &str, exprs: &[&str]) -> Vec<String> {
    let prints: Vec<String> = exprs
        .iter()
        .enumerate()
        .map(|(i, e)| format!("io:format(\"~w~n\", [case catch ({e}) of {{'EXIT', {{Reason{i}, _}}}} -> {{error, Reason{i}}}; Value{i} -> Value{i} end])"))
        .collect();
    let script = format!("{}, {setup}, {}, halt(0).", load_modules(out_dir), prints.join(", "));
    let output = Command::new("erl").args(["-noshell", "-pa"]).arg(out_dir).args(["-eval", &script]).output().unwrap();
    assert!(
        output.status.success(),
        "erl failed for `{script}`:\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let answers: Vec<String> = String::from_utf8_lossy(&output.stdout).lines().map(str::to_string).collect();
    assert_eq!(answers.len(), exprs.len(), "{answers:?}");
    answers
}

/// Structs in what pure functions take and give: the NIF reads them as
/// tuples of their fields, and a union that holds one with the number of
/// its member, which the Erlang wrapper converts to and from. A loop's
/// round that goes on in the BEAM copy is converted too. A wrong value
/// does what it did before: `badarg` from the NIF, or the BEAM copy runs.
#[test]
fn structs_cross_into_rust() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let src = r#"struct Pt(x: int64, y: int64);
struct Circle(r: float);
struct Square(side: float);
struct Box<T>(value: T);
struct Big(n: int, at: Pt);

module Cross {
    type Shape = Circle | Square;
    type Chain = #end | (Pt, Chain);
    type Mixed = Pt | (atom, int64, int64);

    export pure function area(s: Shape): float {
        return match (s) {
            Circle(r) -> 3.0 * r * r,
            Square(side) -> side * side,
        };
    }

    export pure function areas(ss: list<Shape>): list<float> {
        return [s in ss -> area(s)];
    }

    export pure function largest(ss: list<Shape>): Option<Shape> {
        let best: Option<Shape> = #none;
        let most = -1.0;
        for (const s in ss) {
            const a = area(s);
            if (a > most) {
                most = a;
                best = Ok(s);
            }
        }
        return best;
    }

    export pure function find(ps: list<Pt>, x: int64): Option<Pt> {
        for (const p in ps) {
            if (p.x == x) {
                return Ok(p);
            }
        }
        return #none;
    }

    export pure function chain(n: int64): Chain {
        let c: Chain = #end;
        let i: int64 = 1;
        while (i <= n) {
            c = (Pt(i, y: i * 10), c);
            i += 1;
        }
        return c;
    }

    export pure function total(c: Chain): int64 {
        return match (c) {
            #end -> 0,
            (p, rest) -> p.x + p.y + total(rest),
        };
    }

    export pure function mixed(m: Mixed): int64 {
        return match (m) {
            Pt(x, y) -> x + y,
            (_, b, c) -> b * c,
        };
    }

    export pure function boxed(b: Box<int64>): Box<int64> {
        return Box(b.value + 1);
    }

    export pure function swap(t: (Pt, Option<Pt>)): (Option<Pt>, Pt) {
        const (a, b) = t;
        return (b, a);
    }

    // A self tail call: the round holds a struct when a number leaves 64 bits.
    export pure function walk(b: Big, n: int): Big {
        if (n == 0) {
            return b;
        }
        return walk(Big(b.n * 3, at: Pt(b.at.x + 1, y: 0)), n - 1);
    }

    // A loop: its round holds a struct.
    export pure function grow(n: int): Big {
        let b = Big(1, at: Pt(0, y: 0));
        for (const i in 1..n) {
            b = Big(b.n * 3, at: Pt(b.at.x + 1, y: 0));
        }
        return b;
    }
}
"#;
    // How BEAM code holds the structs.
    let setup = "begin \
        Pt = fun(X, Y) -> #'Potion.Pt':'Pt'{x = X, y = Y} end, \
        Circle = fun(R) -> #'Potion.Circle':'Circle'{r = R} end, \
        Square = fun(S) -> #'Potion.Square':'Square'{side = S} end, \
        Box = fun(V) -> #'Potion.Box':'Box'{value = V} end, \
        Big = fun(N, At) -> #'Potion.Big':'Big'{n = N, at = At} end, \
        true end";
    let checks = [
        "'Potion.Cross':area(Circle(1.0)) =:= 3.0 andalso 'Potion.Cross':area(Square(2.0)) =:= 4.0",
        "'Potion.Cross':areas([Circle(1.0), Square(2.0)]) =:= [3.0, 4.0]",
        "'Potion.Cross':largest([Circle(1.0), Square(2.0)]) =:= {ok, Square(2.0)}",
        "'Potion.Cross':largest([]) =:= none",
        "'Potion.Cross':find([Pt(1, 2), Pt(3, 4)], 3) =:= {ok, Pt(3, 4)}",
        "'Potion.Cross':find([Pt(1, 2)], 9) =:= none",
        "'Potion.Cross':chain(3) =:= {Pt(3, 30), {Pt(2, 20), {Pt(1, 10), 'end'}}}",
        "'Potion.Cross':total('Potion.Cross':chain(3)) =:= 66",
        "'Potion.Cross':mixed(Pt(1, 2)) =:= 3",
        // A tuple member that looks like a struct's tuple is that member.
        "'Potion.Cross':mixed({'Potion.Pt', 2, 5}) =:= 10",
        "'Potion.Cross':mixed({other, 3, 4}) =:= 12",
        "'Potion.Cross':boxed(Box(41)) =:= Box(42)",
        "'Potion.Cross':swap({Pt(1, 2), {ok, Pt(3, 4)}}) =:= {{ok, Pt(3, 4)}, Pt(1, 2)}",
        "'Potion.Cross':swap({Pt(1, 2), none}) =:= {none, Pt(1, 2)}",
        "'Potion.Cross':walk(Big(1, Pt(0, 0)), 3) =:= Big(27, Pt(3, 0))",
        "'Potion.Cross':walk(Big(1, Pt(0, 0)), 50) =:= Big(717897987691852588770249, Pt(50, 0))",
        "'Potion.Cross':grow(3) =:= Big(27, Pt(3, 0))",
        "'Potion.Cross':grow(50) =:= Big(717897987691852588770249, Pt(50, 0))",
    ];
    // Wrong values: the NIF answers `badarg`, except where a number of
    // `int` inside could be too big for it (`walk`), or a value too deep
    // (`total`): the BEAM copy runs.
    let wrong = [
        "'Potion.Cross':area(Pt(1, 2))",
        "'Potion.Cross':area({1.0})",
        "'Potion.Cross':areas([Circle(1.0) | Square(2.0)])",
        "'Potion.Cross':find([Pt(1, 2), {1, 2}], 1)",
        // The fields of a `Box` in a map are not a `Box`.
        "'Potion.Cross':boxed(#{value => 41})",
        "'Potion.Cross':swap({{1, 2}, none})",
        "'Potion.Cross':mixed({1, 2})",
    ];
    // (A recursive type has a BEAM copy for values too deep for the NIF.)
    let copied = ["'Potion.Cross':walk(Pt(1, 2), 3)", "'Potion.Cross':walk(Big(1, {0, 0}), 3)", "'Potion.Cross':total({Pt(1, 2), stop})"];
    let all_wrong: Vec<&str> = wrong.iter().chain(&copied).copied().collect();
    let mut beam_answers = Vec::new();
    for mode in [Mode::BeamOnly, Mode::NativeWithFallback, Mode::Native] {
        let dir = out_dir(&format!("cross-{mode:?}"));
        build_with("Cross.potion", src, &dir, mode);
        let mut all = vec![mode.probe("Cross"), setup.to_string()];
        all.extend(checks.iter().map(|c| c.to_string()));
        assert_erlang(&dir, &all.iter().map(String::as_str).collect::<Vec<_>>());
        let answers = erlang_answers(&dir, setup, &all_wrong);
        match mode {
            Mode::BeamOnly => beam_answers = answers,
            Mode::NativeWithFallback => assert_eq!(answers, beam_answers, "{all_wrong:?}"),
            Mode::Native => {
                for (i, call) in all_wrong.iter().enumerate() {
                    let expected = if copied.contains(call) { beam_answers[i].as_str() } else { "{error,badarg}" };
                    assert_eq!(answers[i], expected, "{call}");
                }
            }
        }
    }
}

/// Matching, testing and reading struct values needs no struct module
/// loaded: a `Circle | Square` match given a `Square` leaves `Circle`
/// unloaded. (Every other check loads all modules first.)
#[test]
fn struct_matches_load_no_other_module() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let src = r#"struct Circle(r: float);
struct Square(side: float);

module Shapes {
    export function area(s: Circle | Square): float {
        return match (s) {
            Circle(r) -> 3.0 * r * r,
            Square(side) -> side * side,
        };
    }

    export function radius(s: Circle | Square): float {
        if (let Circle(r) = s) {
            return r;
        }
        return -1.0;
    }

    export function side(s: Square): float -> s.side;
}
"#;
    let dir = out_dir("struct-loading");
    build_files(&[("Shapes.potion", src)], &potion::Options::default(), &dir);
    let script = "S = 'Potion.Square':'$potion_new'(2.0), \
                  io:format(\"~p~n\", [{'Potion.Shapes':area(S), 'Potion.Shapes':radius(S), 'Potion.Shapes':side(S), code:is_loaded('Potion.Circle')}]), \
                  halt().";
    let out = Command::new("erl").args(["-noshell", "-pa"]).arg(&dir).args(["-eval", script]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "{4.0,-1.0,2.0,false}", "{}", String::from_utf8_lossy(&out.stderr));
}

/// Struct values sort as records do on the BEAM, in Rust too: by module,
/// then by record name, then by their fields in the order the struct lists
/// them (`Pair` by `z` first); after tuples, before lists.
#[test]
fn structs_sort_alike_in_rust_and_on_the_beam() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let src = r#"struct Circle(r: float);
struct Square(side: float);
struct Pair(z: int64, a: string);

module Order {
    export pure function shapes(xs: list<Circle | Square>): list<Circle | Square> -> List.sort(xs);
    export pure function pairs(xs: list<Pair>): list<Pair> -> List.sort(xs);
    export pure function mixed(xs: list<Pair | (int64, int64) | list<int64>>): list<Pair | (int64, int64) | list<int64>> -> List.sort(xs);
    export pure function largest(xs: list<Pair>): Option<Pair> -> List.last(List.sort(xs));
    export pure function unique(xs: list<Circle | Square>): list<Circle | Square> -> List.unique(List.sort(xs));
}
"#;
    let setup = "begin \
        C = fun(R) -> #'Potion.Circle':'Circle'{r = R} end, \
        S = fun(X) -> #'Potion.Square':'Square'{side = X} end, \
        P = fun(Z, A) -> #'Potion.Pair':'Pair'{z = Z, a = A} end, \
        true end";
    let checks = [
        "begin Xs = [S(2.0), C(3.0), S(1.0), C(0.5)], 'Potion.Order':shapes(Xs) =:= [C(0.5), C(3.0), S(1.0), S(2.0)] andalso lists:sort(Xs) =:= 'Potion.Order':shapes(Xs) end",
        "begin Ps = [P(2, <<\"a\">>), P(1, <<\"z\">>), P(1, <<\"b\">>)], 'Potion.Order':pairs(Ps) =:= [P(1, <<\"b\">>), P(1, <<\"z\">>), P(2, <<\"a\">>)] andalso lists:sort(Ps) =:= 'Potion.Order':pairs(Ps) end",
        "begin Ms = [[1], P(1, <<\"a\">>), {2, 1}, [], {1, 5}], 'Potion.Order':mixed(Ms) =:= [{1, 5}, {2, 1}, P(1, <<\"a\">>), [], [1]] andalso lists:sort(Ms) =:= 'Potion.Order':mixed(Ms) end",
        "'Potion.Order':largest([P(1, <<\"z\">>), P(2, <<\"a\">>), P(1, <<\"b\">>)]) =:= {ok, P(2, <<\"a\">>)}",
        "'Potion.Order':unique([S(1.0), C(1.0), S(1.0), C(1.0)]) =:= [C(1.0), S(1.0)]",
    ];
    for mode in ALL_MODES {
        let dir = out_dir(&format!("struct-order-{mode:?}"));
        build_with("Order.potion", src, &dir, mode);
        let mut all = vec![mode.probe("Order"), setup.to_string()];
        all.extend(checks.iter().map(|c| c.to_string()));
        assert_erlang(&dir, &all.iter().map(String::as_str).collect::<Vec<_>>());
    }
}

/// The running OTP's major version.
fn otp_release() -> u32 {
    let out = Command::new("erl").args(["-noshell", "-eval", "io:put_chars(erlang:system_info(otp_release)), halt()."]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap_or(0)
}

/// A native record of OTP 29 (made by an Erlang module) given to a pure
/// function is a wrong argument: the NIF answers `badarg` (or the BEAM copy
/// runs, as it does for the BEAM build) and the VM goes on. (The NIF never
/// asks `enif_term_type` about a term, which stops the VM on a record.)
#[test]
fn native_records_given_to_pure_functions() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    if otp_release() < 29 {
        eprintln!("skipping: native records need OTP 29");
        return;
    }
    let src = r#"struct P(x: int64, y: int64);

module Rec {
    type Tree = int64 | list<Tree>;

    export pure function u(x: int64 | string): int64 {
        return match (x) {
            n: int64 -> n,
            _ -> 0,
        };
    }

    export pure function big(x: int): int {
        return x + 1;
    }

    export pure function l(xs: list<int64>): int64 {
        let s: int64 = 0;
        for (const x in xs) {
            s += x;
        }
        return s;
    }

    export pure function t(x: Tree): int64 {
        return match (x) {
            n: int64 -> n,
            _ -> 0,
        };
    }

    export pure function p(v: P): int64 {
        return v.x + v.y;
    }

    export pure function tp(v: (int64, P)): int64 {
        const (a, q) = v;
        return a + q.x;
    }

    export pure function o(v: Option<P>): int64 {
        const Ok(q) = v else {
            return 0;
        };
        return q.y;
    }

    export pure function j(text: string): int64 {
        const Ok(v) = Json.decode<P>(text) else {
            return 0;
        };
        return v.x;
    }

    export pure function loop(n: int): int {
        let x = 1;
        for (const i in 1..n) {
            x *= 3;
        }
        return x;
    }
}
"#;
    // An Erlang module with a native record, and a value of it.
    let make = "begin \
        Forms = [{attribute,1,module,rec_maker},\
                 {attribute,1,native_record,{'R',[{record_field,1,{atom,1,a}}]}},\
                 {attribute,1,export_record,['R']},\
                 {attribute,1,export,[{mk,0}]},\
                 {function,1,mk,0,[{clause,1,[],[],[{record,1,'R',[{record_field,1,{atom,1,a},{integer,1,1}}]}]}]}],\
        {ok, M, B} = compile:forms(Forms), {module, M} = code:load_binary(M, \"rec_maker.erl\", B), \
        R = rec_maker:mk(), not is_map(R) andalso not is_tuple(R) end";
    let calls = [
        "'Potion.Rec':u(R)",
        "'Potion.Rec':big(R)",
        "'Potion.Rec':l(R)",
        "'Potion.Rec':l([1, R, 3])",
        "'Potion.Rec':p(R)",
        "'Potion.Rec':tp({1, R})",
        "'Potion.Rec':tp(R)",
        "'Potion.Rec':o({ok, R})",
        "'Potion.Rec':o(R)",
        "'Potion.Rec':j(R)",
        "'Potion.Rec':loop(R)",
    ];
    // A recursive type has a BEAM copy for values the NIF does not take
    // (too deep ones), which takes these too.
    let copied = ["'Potion.Rec':t(R)", "'Potion.Rec':t([1, [R]])"];
    let all: Vec<&str> = calls.iter().chain(&copied).copied().collect();
    let mut beam_answers = Vec::new();
    for mode in [Mode::BeamOnly, Mode::NativeWithFallback, Mode::Native] {
        let dir = out_dir(&format!("native-records-{mode:?}"));
        build_with("Rec.potion", src, &dir, mode);
        assert_erlang(&dir, &[&mode.probe("Rec"), make]);
        // (Then still running, and still native.)
        let mut exprs = all.clone();
        let alive = format!("'Potion.Rec':l([1, 2, 3]) =:= 6 andalso {}", mode.probe("Rec"));
        exprs.push(&alive);
        let mut answers = erlang_answers(&dir, make, &exprs);
        assert_eq!(answers.pop().as_deref(), Some("true"));
        match mode {
            Mode::BeamOnly => beam_answers = answers,
            // The NIF does not take the value: the BEAM copy runs.
            Mode::NativeWithFallback => assert_eq!(answers, beam_answers, "{all:?}"),
            // Only the NIF: a wrong argument.
            Mode::Native => {
                for (i, call) in all.iter().enumerate() {
                    let expected = if copied.contains(call) { beam_answers[i].as_str() } else { "{error,badarg}" };
                    assert_eq!(answers[i], expected, "{call}");
                }
            }
        }
    }
}

#[test]
fn erlang_tooling_sees_potion_source() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let src = "module Tools {\n    export function inc(x: int): int {\n        let y = x + 1;\n        return y / (x - x);\n    }\n}\n";
    let dir = out_dir("tools");
    let mut outs = potion::compile_sources(vec![(PathBuf::from("Tools.potion"), src.into())], &[]).unwrap();
    let out = outs.remove(0);
    let forms = potion::write_forms(&out, &dir).unwrap();
    potion::erlc(&forms, &dir).unwrap();
    let erl = potion::write_erl(&forms, &dir).unwrap();
    let text = std::fs::read_to_string(&erl).unwrap();
    assert!(text.contains("-spec inc(integer()) -> integer()."), "{text}");
    assert!(text.contains("Y = X + 1"), "{text}");
    assert_erlang(
        &dir,
        &[
            // debug_info holds the abstract code, with the spec
            "begin {ok, {_, [{debug_info, {debug_info_v1, erl_abstract_code, {Fs, _}}}]}} = \
             beam_lib:chunks(code:which('Potion.Tools'), [debug_info]), \
             lists:keymember(spec, 3, Fs) end",
            // stack traces point at the Potion file and line
            "try 'Potion.Tools':inc(1) of _ -> false catch error:badarith:St -> \
             lists:any(fun({'Potion.Tools', inc, 1, Loc}) -> Loc =:= [{file, \"Tools.potion\"}, {line, 4}]; (_) -> false end, St) end",
        ],
    );
    // The readable .erl compiles to a working module too.
    let erl_dir = dir.join("from-erl");
    std::fs::create_dir_all(&erl_dir).unwrap();
    let status = Command::new("erlc").arg("-o").arg(&erl_dir).arg(&erl).status().unwrap();
    assert!(status.success());
    assert_erlang(&erl_dir, &["'Potion.Tools':module_info(exports) =/= []"]);
}

#[test]
fn readable_erl_compiles_to_the_same_behaviour() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // With the BEAM copy, the .erl alone (no NIF) must pass the pure checks: it has
    // int64 overflow checks, casts and BIF calls that erl_pp prints unqualified.
    let options = potion::Options { beam_fallback: true, ..Default::default() };
    let mut outs =
        potion::compile_sources_with(vec![(PathBuf::from("Pure.potion"), read_example("Pure.potion"))], &[], &options)
            .unwrap_or_else(|e| panic!("{}", e.render()));
    let out = outs.remove(0);
    let dir = out_dir("erl-roundtrip");
    let forms = potion::write_forms(&out, &dir).unwrap();
    let erl = potion::write_erl(&forms, &dir).unwrap();
    let beam_dir = dir.join("from-erl");
    std::fs::create_dir_all(&beam_dir).unwrap();
    let status = Command::new("erlc").arg("-o").arg(&beam_dir).arg(&erl).status().unwrap();
    assert!(status.success());
    // The module of its native functions, as it is.
    potion::erlc(&potion::write_forms(&outs[0], &beam_dir).unwrap(), &beam_dir).unwrap();
    let mut checks = vec!["not 'Potion.Pure':'$potion_native'()", "'Potion.Pure':add(1.5, 2) =:= 3.5"];
    checks.extend_from_slice(PURE_CHECKS);
    assert_erlang(&beam_dir, &checks);
}

#[test]
fn functions_named_like_bifs_call_the_module() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let src = "module Bifs {
        function abs(x: int): int { return x + 1000; }
        function length(x: int): int { return 7; }
        function min(a: int, b: int): int { return 42; }
        export function run(x: int): int { return abs(x) + length(x) + min(x, x); }
    }";
    let dir = out_dir("bifs");
    build_source("Bifs", src, &dir);
    assert_erlang(&dir, &["'Potion.Bifs':run(-5) =:= 1044"]);
    // The written Erlang keeps `erlang:` on a BIF a function of the module
    // is named like (erl_pp would leave it out, calling the function).
    let src = "extern module erlang { unchecked function abs(x: int): int; unchecked function length(xs: list<int>): int; }
    module Named {
        export function abs(x: int): int { return erlang.abs(x) + 1; }
        export function length(xs: list<int>): int { return erlang.length(xs) * 10; }
    }";
    let outs = potion::compile_sources_with(vec![(PathBuf::from("Named.potion"), src.to_string())], &[], &potion::Options::default())
        .unwrap_or_else(|e| panic!("{}", e.render()));
    let dir = out_dir("bifs-erl");
    let forms = potion::write_forms(&outs[0], &dir).unwrap();
    let erl = potion::write_erl(&forms, &dir).unwrap();
    let text = std::fs::read_to_string(&erl).unwrap();
    assert!(text.contains("erlang:abs(X) + 1") && text.contains("erlang:length(Xs) * 10"), "{text}");
    let beam_dir = dir.join("from-erl");
    std::fs::create_dir_all(&beam_dir).unwrap();
    assert!(Command::new("erlc").arg("-o").arg(&beam_dir).arg(&erl).status().unwrap().success());
    assert_erlang(&beam_dir, &["'Potion.Named':abs(-5) =:= 6", "'Potion.Named':length([1, 2]) =:= 20"]);
}

#[test]
fn extern_calls_to_erlang() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("interop");
    build("Interop.potion", &dir);
    assert_erlang(
        &dir,
        &[
            "'Potion.Interop':hypot(3.0, 4.0) =:= 5.0",
            "'Potion.Interop':reversed() =:= [3, 2, 1]",
            "'Potion.Interop':total(100) =:= 5050",
            "'Potion.Interop':status(true) =:= ok",
            "'Potion.Interop':status(false) =:= 'not ok'",
            "'Potion.Interop':name_size(hello) =:= 5",
            "'Potion.Interop':greeting() =:= <<\"naïve café\"/utf8>>",
            // unchecked: the bytes come back as they are
            "'Potion.Interop':chars(<<\"ab\">>) =:= [97, 98]",
            // checked: a result of the wrong type raises bad_return_type
            "try 'Potion.Interop':broken_max() of _ -> false catch error:{bad_return_type, {lists, max, 1}, <<\"atom\">>, 3} -> true end",
            "try 'Potion.Interop':broken_box() of _ -> false catch error:{bad_return_type, {records, update, 4}, <<\"Box<int>\">>, #'Potion.Box':'Box'{value = <<\"seven\">>}} -> true end",
            "'Potion.Interop':words() =:= [[<<\"a\">>, <<\"b\">>], []]",
        ],
    );
}

#[test]
fn checked_list_results() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // Every element of a checked list<T> result is checked, also nested.
    let src = r#"
extern module lists {
    function seq(a: int, b: int): list<list<int>>;
    function duplicate(n: int, x: list<int64>): list<list<int64>>;
}
module Checks {
    export function bad(): list<list<int>> { return lists.seq(1, 3); }
    export function nested(n: int): list<list<int64>> { return lists.duplicate(n, [1, 2]); }
}
"#;
    let dir = out_dir("checks");
    build_source("Checks", src, &dir);
    assert_erlang(
        &dir,
        &[
            "try 'Potion.Checks':bad() of _ -> false catch error:{bad_return_type, {lists, seq, 2}, <<\"list<list<int>>\">>, [1, 2, 3]} -> true end",
            "'Potion.Checks':nested(2) =:= [[1, 2], [1, 2]]",
        ],
    );
}

/// A generic struct from outside (an extern function's result, a message)
/// is checked for its tag and the fields its type arguments choose.
#[test]
fn checked_struct_results() {
    let structs = "struct Box<T>(value: T, label: string);\n\
                   struct Inbox<T>(to: pid<T>);\n\
                   struct Node<T>(value: T, next: Option<Node<T>>);\n\
                   struct Nest<T>(value: T, inner: Option<Nest<list<T>>>);\n";
    // What a check cannot see into must be `unchecked`, also in a field.
    let cases: &[(&str, &str)] = &[
        (
            "extern module erlang { function get(): Inbox<int>; } module U {}",
            "`get` gives an `Inbox<int>`, which holds a `pid<int>`: at run time only \"is a process\" can be checked, not the messages it takes. Declare it `unchecked function get(...)` to trust it",
        ),
        ("extern module erlang { function some<T>(x: T): Option<Inbox<T>>; } module U {}", "`some` gives an `Inbox<T>`, which holds a `pid<T>`"),
        ("extern module erlang { function boxed(): Box<pid<int>>; } module U {}", "`boxed` gives a `pid<int>`"),
        // A recursive type is looked into too.
        (
            "extern module erlang { function chain(): Wires.Chain; } module Wires { export type Chain = #end | (pid<int>, Chain); }",
            "`chain` gives a `Wires.Chain`, which holds a `pid<int>`",
        ),
        // A struct inside itself with other type arguments is checked for
        // its tag only (more would need checkers without end).
        (
            "extern module erlang { function nest(): Nest<int>; } module U {}",
            "`nest` gives a `Nest<int>`, which holds a `Nest<list<int>>`: at run time only \"is a `Nest`\" can be checked for that one, as it sits inside a `Nest` with other type arguments",
        ),
    ];
    for (src, expected) in cases {
        let message = compile_error(&[("Structs.potion", structs), ("U.potion", src)], &potion::Options::default());
        assert!(message.contains(expected), "{src}: {message}");
    }
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let src = r#"
// Changes fields of a struct value (a native record of the struct's
// module), whatever their types.
extern module records {
    function update(b: Box<int>, of: atom, name: atom, fields: map<atom, string>): Box<int>;
}

extern module records as Nodes {
    function update(n: Node<int>, of: atom, name: atom, fields: map<atom, int>): Node<int>;
}

extern module records as Deep {
    function update(n: Node<int>, of: atom, name: atom, fields: map<atom, (#ok, Node<string>)>): Node<int>;
}

extern module erlang {
    unchecked function get(): Inbox<int>;
    unchecked function nest(): Nest<int>;
    // Sends a `Box<string>` to a process that takes `Box<int>`s.
    function send(to: pid<Box<int>>, message: Box<string>): Box<string>;
}

extern module erlang as Raw {
    unchecked function send(to: pid<Nest<int>>, message: Nest<string>): Nest<string>;
}

module Checked {
    export function wrong(): Box<int> { return records.update(Box(1, "a"), #"Potion.Box", #Box, {value: "x"}); }
    export function right(): int { return Nodes.update(Node(1, Ok(Node(2, #none))), #"Potion.Node", #Node, {value: 5}).value; }
    export function deep(): Node<int> { return Deep.update(Node(1, #none), #"Potion.Node", #Node, {next: Ok(Node("y", #none))}); }

    function adder(me: pid<int>) receives Box<int> {
        receive {
            b -> send(me, b.value + 1),
        }
    }

    // The `Box<string>` is dropped, the `Box<int>` taken.
    export function dropped(): int receives int {
        const me = self();
        const p = spawn adder(me);
        erlang.send(p, Box("x", "a"));
        send(p, Box(1, "b"));
        return receive {
            n -> n,
            after 1000 -> -1,
        };
    }

    function nester(me: pid<int>) receives Nest<int> {
        receive {
            n -> send(me, n.value + 10),
        }
    }

    // A `Nest<int>` holds a `Nest<list<int>>`: checked for the first one's
    // fields, the second one's tag.
    export function nested(): int receives int {
        const me = self();
        const p = spawn nester(me);
        Raw.send(p, Nest("x", #none));
        send(p, Nest(1, Ok(Nest([2], #none))));
        return receive {
            n -> n,
            after 1000 -> -1,
        };
    }
}
"#;
    let dir = out_dir("checked_structs");
    build_files(&[("Structs.potion", structs), ("Checked.potion", src)], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[
            "try 'Potion.Checked':wrong() of _ -> false catch error:{bad_return_type, {records, update, 4}, <<\"Box<int>\">>, #'Potion.Box':'Box'{value = <<\"x\">>}} -> true end",
            "'Potion.Checked':right() =:= 5",
            "try 'Potion.Checked':deep() of _ -> false catch error:{bad_return_type, {records, update, 4}, <<\"Node<int>\">>, _} -> true end",
            "'Potion.Checked':dropped() =:= 2",
            "'Potion.Checked':nested() =:= 11",
        ],
    );
}

#[test]
fn dotted_elixir_names_become_elixir_atoms() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // No Elixir here: check the generated call target. `Calendar.ISO` is called as `ISO`.
    let src = "extern elixir module Date.Range as DateRange { unchecked function size(r: atom): int; }
               extern elixir module Calendar.ISO { unchecked function leap_year(y: int): bool; }
               module Dotted {
                   export function a(): int { return DateRange.size(#x); }
                   export function b(): bool { return ISO.leap_year(2024); }
               }";
    let dir = out_dir("dotted");
    build_source("Dotted", src, &dir);
    assert_erlang(
        &dir,
        &[
            "try 'Potion.Dotted':a() of _ -> false catch error:undef:St1 -> element(1, hd(St1)) =:= 'Elixir.Date.Range' end",
            "try 'Potion.Dotted':b() of _ -> false catch error:undef:St2 -> element(1, hd(St2)) =:= 'Elixir.Calendar.ISO' end",
        ],
    );
}

#[test]
fn shared_extern_files() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("shared-externs");
    let src_dir = dir.join("src");
    let _ = std::fs::remove_dir_all(&src_dir);
    std::fs::create_dir_all(src_dir.join("decls")).unwrap();
    // Declarations anywhere under the project directory, merged by module.
    std::fs::write(src_dir.join("decls/any_name.potion"), read_example("lists.potion")).unwrap();
    std::fs::write(
        src_dir.join("More.potion"),
        "extern module lists { export function last(xs: list<int>): int; }\n\
         module More { export function g(): int { return lists.last([1, 2]); } }",
    )
    .unwrap();
    let main = src_dir.join("Main.potion");
    std::fs::write(&main, "module Main { export function f(): int { return lists.sum(lists.reverse(lists.seq(1, 4))) + lists.max([7, 2]) + lists.last([5]); } }").unwrap();
    let outs = potion::compile_files(&[main.clone()], &[]).unwrap_or_else(|e| panic!("{}", e.render()));
    assert_eq!(outs.iter().map(|o| o.module.as_str()).collect::<Vec<_>>(), ["Main"]);
    let forms = potion::write_forms(&outs[0], &dir).unwrap();
    potion::erlc(&forms, &dir).unwrap();
    assert_erlang(&dir, &["'Potion.Main':f() =:= 22"]);
    // The same function exported twice is a collision, naming both places.
    std::fs::write(src_dir.join("Dup.potion"), "extern module lists { export function sum(xs: list<int>): int; }").unwrap();
    let err = match potion::compile_files(&[main.clone()], &[]) { Err(e) => e, Ok(_) => panic!("no collision") };
    assert!(err.error.message.contains("`lists.sum` is exported twice: here and in"), "{}", err.error.message);
    let both = format!("{} {}", err.path.display(), err.error.message);
    assert!(both.contains("any_name.potion") && both.contains("Dup.potion"), "{both}");
    std::fs::remove_file(src_dir.join("Dup.potion")).unwrap();
    // A broken file does not block the build, but is named when a declaration is missing.
    std::fs::write(src_dir.join("Broken.potion"), "extern module x { export function").unwrap();
    potion::compile_files(&[main.clone()], &[]).unwrap_or_else(|e| panic!("{}", e.render()));
    std::fs::write(&main, "module Main { export function f(): int { return x.y(); } }").unwrap();
    let err = match potion::compile_files(&[main], &[]) { Err(e) => e, Ok(_) => panic!("compiled") };
    assert!(err.error.message.contains("unknown module `x`") && err.error.message.contains("Broken.potion:1"), "{}", err.error.message);
}

#[test]
fn shared_extern_types_and_names() {
    // A shared extern function's types mean what they mean in its file: a
    // struct of the program, by its short or its full name.
    let dir = out_dir("shared-extern-types");
    let root = dir.join("proj");
    write_project(
        &root,
        &[
            ("src/Point.potion", "struct Point(x: int, y: int);"),
            ("src/geo/Box.potion", "namespace Geo; struct Box(w: int, h: int);"),
            (
                "src/externs.potion",
                "extern module records {
                     export function update(p: Point, of: atom, name: atom, fields: map<atom, int>): Point;
                     export function get(k: atom, b: Geo.Box): int;
                 }
                 extern module lists {
                     export unchecked function last(ps: list<Point>): Point;
                 }
                 extern module maps {
                     export function from_list as boxed(kvs: list<(atom, int)>): Geo.Box;
                 }
                 extern module calendar as Date {
                     export function last_day_of_the_month as days(year: int, month: int): int;
                 }",
            ),
            (
                "src/App.potion",
                "module App {
                     export function moved(): int { return records.update(Point(3, 4), #\"Potion.Point\", #Point, {x: 5}).x; }
                     export function listed(): int { return lists.last([Point(1, 2)]).y; }
                     export function width(): int { return records.get(#w, Geo.Box(7, 8)); }
                     export function bad(): int { return maps.boxed([(#w, 1), (#h, 2)]).w; }
                     // The shared block wins over the lib's `Date`, as in its own file; the lib's
                     // `Date` values keep their fields.
                     export function february(): int { return Date.days(2024, 2); }
                     export function this_year(): bool { return DateTime.now().date().year > 2000; }
                 }",
            ),
        ],
    );
    let project = potion::project::Project::find(&root.join("src/App.potion")).unwrap().unwrap();
    let outs = potion::compile_project(&project, &potion::Options::default()).unwrap_or_else(|e| panic!("{}", e.render()));
    let app = root.join("src/App.potion");
    potion::check_file(&app, &std::fs::read_to_string(&app).unwrap(), &[]).unwrap_or_else(|e| panic!("{}", e.message));
    // In its own file too, with a value of the lib's `Date`.
    let own = "extern module calendar as Date { function last_day_of_the_month as days(year: int, month: int): int; }
               module Own { export function f(): int { return Date.days(2023, 2) + DateTime.now().date().month * 0; } }";
    let own_dir = dir.join("own");
    build_source("Own", own, &own_dir);
    let own_file = root.join("src/Own.potion");
    potion::check_file(&own_file, own, &[]).unwrap_or_else(|e| panic!("{}", e.message));
    let strings = "extern elixir module String { function upcase(s: string): string; }
                   module Shout { export function f(): string { return String.upcase(\"a\"); } }";
    potion::check_file(&root.join("src/Shout.potion"), strings, &[]).unwrap_or_else(|e| panic!("{}", e.message));
    // Loose files: the struct a shared function gives is found by its name.
    let loose = dir.join("loose");
    std::fs::create_dir_all(&loose).unwrap();
    std::fs::write(loose.join("Point.potion"), "struct Point(x: int, y: int);").unwrap();
    std::fs::write(loose.join("externs.potion"), "extern module lists { export unchecked function last(ps: list<Point>): Point; }").unwrap();
    let main = loose.join("Main.potion");
    std::fs::write(&main, "module Main { export function f(): int { return lists.last([Point(1, 2)]).x; } }").unwrap();
    let loose_outs = potion::compile_files(&[main.clone()], &[]).unwrap_or_else(|e| panic!("{}", e.render()));
    potion::check_file(&main, &std::fs::read_to_string(&main).unwrap(), &[]).unwrap_or_else(|e| panic!("{}", e.message));
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    for o in outs.iter().chain(&loose_outs).filter(|o| !o.extern_only) {
        let forms = potion::write_forms(o, &project.output).unwrap();
        potion::erlc(&forms, &project.output).unwrap();
    }
    assert_erlang(
        &project.output,
        &[
            "'Potion.App':moved() =:= 5",
            "'Potion.App':listed() =:= 2",
            "'Potion.App':width() =:= 7",
            "(try 'Potion.App':bad() catch error:{bad_return_type, {maps, from_list, 1}, _, _} -> bad end) =:= bad",
            "'Potion.App':february() =:= 29",
            "'Potion.App':this_year()",
            "'Potion.Main':f() =:= 1",
        ],
    );
    assert_erlang(&own_dir, &["'Potion.Own':f() =:= 28"]);
}

#[test]
fn potion_toml_projects() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("project");
    let _ = std::fs::remove_dir_all(dir.join("shop"));
    let root = dir.join("shop");
    std::fs::create_dir_all(root.join("lib/deep")).unwrap();
    std::fs::write(root.join("potion.toml"), "[project]\nname = \"shop\"\n[build]\nsource = [\"lib\"]\noutput = \"out\"\n").unwrap();
    // Modules by content, not file name; externs shared within `source`.
    std::fs::write(root.join("lib/cart.potion"), "module ShoppingCart { export function f(): int { return Pricing.p() + lists.sum([1, 2]); } }").unwrap();
    std::fs::write(root.join("lib/deep/x.potion"), "module Pricing { export function p(): int { return 10; } }").unwrap();
    std::fs::write(root.join("lib/deep/decls.potion"), "extern module lists { export function sum(xs: list<int>): int; }").unwrap();
    // Outside `source`: not part of the project.
    std::fs::write(root.join("Pricing.potion"), "module Pricing { export function p(): int { return 99; } }").unwrap();
    let project = potion::project::Project::find(&root.join("lib/cart.potion")).unwrap().unwrap();
    let outs = potion::compile_project(&project, &potion::Options::default()).unwrap_or_else(|e| panic!("{}", e.render()));
    let mut names: Vec<&str> = outs.iter().filter(|o| !o.extern_only).map(|o| o.module.as_str()).collect();
    names.sort();
    assert_eq!(names, ["Pricing", "ShoppingCart"]);
    for o in outs.iter().filter(|o| !o.extern_only) {
        let forms = potion::write_forms(o, &project.output).unwrap();
        potion::erlc(&forms, &project.output).unwrap();
    }
    assert!(project.output.ends_with("out"));
    assert_erlang(&project.output, &["'Potion.ShoppingCart':f() =:= 13"]);
    // The editor check finds modules the same way.
    let cart = root.join("lib/cart.potion");
    potion::check_file(&cart, &std::fs::read_to_string(&cart).unwrap(), &[]).unwrap_or_else(|e| panic!("{}", e.message));
    let err = potion::check_file(&cart, "module ShoppingCart { export function f(): int { return Nope.p(); } }", &[]).unwrap_err();
    assert!(err.message.contains("no file in the project declares `module Nope`"), "{}", err.message);
    // A module defined twice is an error.
    std::fs::write(root.join("lib/again.potion"), "module Pricing { export function q(): int { return 1; } }").unwrap();
    let err = match potion::compile_project(&project, &potion::Options::default()) { Err(e) => e, Ok(_) => panic!("compiled") };
    assert!(err.error.message.contains("module `Pricing` is also defined in"), "{}", err.error.message);
    let x = root.join("lib/deep/x.potion");
    let err = potion::check_file(&x, &std::fs::read_to_string(&x).unwrap(), &[]).unwrap_err();
    assert!(err.message.contains("module `Pricing` is also defined in"), "{}", err.message);
}

#[test]
fn elixir_extern_calls() {
    let elixir = potion::deps::elixir_paths();
    if !have_erlang() || elixir.is_empty() {
        eprintln!("skipping: erl or elixir not found");
        return;
    }
    let src = "extern elixir module String { function upcase(s: string): string; function length(s: string): int; }
               extern elixir module Calendar.ISO { function days_in_month(y: int, m: int): int; function leap_year? as is_leap(y: int): bool; }
               extern elixir module Integer { function digits(n: int): list<int>; }
               module Ex {
                   export function shout(): string { return String.upcase(\"naïve café\"); }
                   export function len(): int { return String.length(\"café\"); }
                   export function feb(): int { return ISO.days_in_month(2024, 2); }
                   export function leap(): bool { return ISO.is_leap(2024) && !ISO.is_leap(2023); }
                   export function digits(): list<int> { return Integer.digits(2024); }
               }";
    let dir = out_dir("elixir");
    build_source("Ex", src, &dir);
    let script = "true = ('Potion.Ex':shout() =:= <<\"NAÏVE CAFÉ\"/utf8>>), true = ('Potion.Ex':len() =:= 4), \
                  true = ('Potion.Ex':feb() =:= 29), true = 'Potion.Ex':leap(), true = ('Potion.Ex':digits() =:= [2,0,2,4]), halt(0).";
    let mut cmd = Command::new("erl");
    cmd.args(["-noshell", "-pa"]).arg(&dir);
    for p in &elixir {
        cmd.arg("-pa").arg(p);
    }
    let out = cmd.args(["-eval", script]).output().unwrap();
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
}

/// Writes `files` (paths under `root`) and a `potion.toml` naming the project.
fn write_project(root: &Path, files: &[(&str, &str)]) {
    let _ = std::fs::remove_dir_all(root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("potion.toml"), "[project]\nname = \"t\"\n").unwrap();
    for (name, text) in files {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

#[test]
fn elixir_structs() {
    let dir = out_dir("elixir-structs");
    let root = dir.join("proj");
    write_project(
        &root,
        &[
            // Shared with every file of the project: `export struct`.
            (
                "src/elixir.potion",
                "extern elixir module Date as ExDate {
                     export struct Day(year: int, month: int, day: int);
                     export function new! as make(year: int, month: int, day: int): Day;
                     export function add(date: Day, days: int): Day;
                     export function range(first: Day, last: Day): DateRange;
                 }
                 extern elixir module Date.Range {
                     export struct DateRange(first: Day, last: Day, step: int);
                 }
                 extern elixir module Enum {
                     export function to_list as days(range: DateRange): list<Day>;
                     export function at(range: DateRange, index: int): Day | #nil;
                 }",
            ),
            // `URI` only for this file.
            (
                "src/Links.potion",
                "extern elixir module URI {
                     struct URI(scheme: string | #nil, host: string | #nil, port: int | #nil);
                     function parse(text: string): URI;
                     function to_string as text(uri: URI): string;
                 }
                 extern elixir module Map as Maps {
                     function delete as drop(uri: URI, key: atom): URI;
                     function put(uri: URI, key: atom, value: string): URI;
                     unchecked function put as put_unchecked(uri: URI, key: atom, value: string): URI;
                 }
                 extern elixir module DateTime as ExDateTime {
                     function utc_now as now(): Day;
                 }
                 module Links {
                     export function host(text: string): string {
                         return match (URI.parse(text).host) { #nil -> \"none\", h: string -> h };
                     }
                     export function secure(text: string): string {
                         let u = URI.parse(text);
                         u.scheme = \"https\";
                         u = {...u, port: 8443};
                         return URI.text(u);
                     }
                     export function kind(text: string): string {
                         return match (URI.parse(text)) {
                             URI(scheme: \"https\", host: h: string) -> \"secure ${h}\",
                             URI(scheme: #nil) -> \"relative\",
                             _ -> \"other\",
                         };
                     }
                     export function parse(text: string): URI { return URI.parse(text); }
                     export function no_host(): URI { return Maps.drop(URI.parse(\"http://a\"), #host); }
                     export function bad_port(): URI { return Maps.put(URI.parse(\"http://a\"), #port, \"x\"); }
                     export function trusted_port(): URI { return Maps.put_unchecked(URI.parse(\"http://a\"), #port, \"x\"); }
                     export function wrong_struct(): int { return ExDateTime.now().year; }
                 }",
            ),
            // Names `Day`, not `URI`; holds a `URI` and reads its fields.
            (
                "src/App.potion",
                "module App {
                     export function week(): (int, int, int) {
                         const d = ExDate.add(ExDate.make(2026, 12, 25), 7);
                         return (d.year, d.month, d.day);
                     }
                     export function span(): (int, int, int) {
                         const r = ExDate.range(ExDate.make(2024, 2, 27), ExDate.make(2024, 3, 2));
                         const third = match (Enum.at(r, 2)) { #nil -> 0, d: Day -> d.day };
                         return (List.length(Enum.days(r)), r.last.month, third);
                     }
                     export function port(): int | #nil {
                         const u = Links.parse(\"https://hex.pm:8080\");
                         return u.port;
                     }
                 }",
            ),
        ],
    );
    // Without a potion.toml, `export struct` is found next to the file.
    let loose = dir.join("loose");
    std::fs::create_dir_all(&loose).unwrap();
    std::fs::write(
        loose.join("dates.potion"),
        "extern elixir module Date as ExDate { export struct Day(year: int, month: int, day: int); export function new! as make(year: int, month: int, day: int): Day; }",
    )
    .unwrap();
    std::fs::write(loose.join("Main.potion"), "module Main { export function year(): int { const d: Day = ExDate.make(2024, 2, 29); return d.year; } }").unwrap();
    potion::compile_files(&[loose.join("Main.potion")], &[]).unwrap_or_else(|e| panic!("{}", e.render()));
    // A package's struct values in the program, which cannot name them:
    // nested fields read and changed, and the value given back.
    let kit = dir.join("kit");
    write_project(
        &kit,
        &[
            (
                "src/elixir.potion",
                "extern elixir module Date as KitDate {
                     export struct Day(year: int, month: int, day: int);
                     export function new! as make(year: int, month: int, day: int): Day;
                     export function range(first: Day, last: Day): DateRange;
                 }
                 extern elixir module Date.Range { export struct DateRange(first: Day, last: Day); }",
            ),
            (
                "src/cal.potion",
                "namespace Kit;
                 module Cal {
                     export function span(): DateRange { return KitDate.range(KitDate.make(2024, 2, 27), KitDate.make(2024, 3, 2)); }
                     export function last_month(r: DateRange): int { return r.last.month; }
                     export function first_day(r: DateRange): Day { return r.first; }
                 }",
            ),
        ],
    );
    std::fs::write(kit.join("potion.toml"), "[project]\nname = \"kit\"\nversion = \"0.1.0\"\n[package]\ndescription = \"x\"\nlicenses = [\"Apache-2.0\"]\n").unwrap();
    let app = dir.join("app");
    write_project(
        &app,
        &[(
            "src/Main.potion",
            "module Main {
                 export function demo(): (int, int, int, int, int) {
                     const r = Kit.Cal.span();
                     let moved = {...r, first: r.last};
                     moved.last = Kit.Cal.first_day(r);
                     return (r.first.day, r.last.month, moved.first.day, moved.last.day, Kit.Cal.last_month(moved));
                 }
             }",
        )],
    );
    std::fs::write(app.join("potion.toml"), "[project]\nname = \"app\"\n[build]\nelixir = true\n[dependencies]\nkit = { path = \"../kit\" }\n").unwrap();
    let elixir = potion::deps::elixir_paths();
    if !have_erlang() {
        for root in [&root, &app] {
            let project = potion::project::Project::find(root).unwrap().unwrap();
            potion::compile_project(&project, &potion::Options::default()).unwrap_or_else(|e| panic!("{}", e.render()));
        }
        return;
    }
    let out = build_project(&root, potion::Options::default()).unwrap_or_else(|e| panic!("{e}"));
    // The editor check knows them too.
    for f in ["src/Links.potion", "src/App.potion", "src/elixir.potion"] {
        let path = root.join(f);
        potion::check_file(&path, &std::fs::read_to_string(&path).unwrap(), &[]).unwrap_or_else(|e| panic!("{f}: {}", e.message));
    }
    if elixir.is_empty() {
        eprintln!("skipping the run: elixir not found");
        return;
    }
    let raises = |call: &str, mfa: &str, ty: &str| {
        format!("case catch {call} of {{'EXIT', {{{{bad_return_type, {mfa}, <<\"{ty}\">>, _}}, _}}}} -> true; _ -> false end")
    };
    let checks = [
        "'Potion.Links':host(<<\"https://elixir-lang.org/x\">>) =:= <<\"elixir-lang.org\">>".to_string(),
        "'Potion.Links':host(<<\"/x\">>) =:= <<\"none\">>".to_string(),
        // The fields it does not list (path, query) are kept.
        "'Potion.Links':secure(<<\"http://example.com/a?b=1\">>) =:= <<\"https://example.com:8443/a?b=1\">>".to_string(),
        "'Potion.Links':kind(<<\"https://hex.pm\">>) =:= <<\"secure hex.pm\">>".to_string(),
        "'Potion.Links':kind(<<\"/docs\">>) =:= <<\"relative\">>".to_string(),
        "'Potion.Links':kind(<<\"ftp://x\">>) =:= <<\"other\">>".to_string(),
        // A result is checked: its `__struct__` and each listed field.
        raises("'Potion.Links':no_host()", "{'Elixir.Map', delete, 2}", "URI"),
        raises("'Potion.Links':bad_port()", "{'Elixir.Map', put, 3}", "URI"),
        raises("'Potion.Links':wrong_struct()", "{'Elixir.DateTime', utc_now, 0}", "Day"),
        "maps:get(port, 'Potion.Links':trusted_port()) =:= <<\"x\">>".to_string(),
        "'Potion.App':week() =:= {2027, 1, 1}".to_string(),
        "'Potion.App':span() =:= {5, 3, 29}".to_string(),
        "'Potion.App':port() =:= 8080".to_string(),
    ];
    let script = format!("{}, halt(0).", checks.iter().map(|c| format!("true = ({c})")).collect::<Vec<_>>().join(", "));
    let mut cmd = Command::new("erl");
    cmd.args(["-noshell", "-pa"]).arg(&out);
    for p in &elixir {
        cmd.arg("-pa").arg(p);
    }
    let run = cmd.args(["-eval", &script]).output().unwrap();
    assert!(run.status.success(), "{script}\n{}{}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
    let run = Command::new(env!("CARGO_BIN_EXE_potion")).args(["run", "Main", "demo"]).current_dir(&app).output().unwrap();
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(run.status.success(), "{stdout}{}", String::from_utf8_lossy(&run.stderr));
    assert_eq!(stdout.lines().last(), Some("{27,3,2,27,2}"), "{stdout}");
    // The example, as its potion.toml says to run it.
    let example = dir.join("example");
    copy_dir(Path::new("examples/elixir_structs"), &example);
    let run = Command::new(env!("CARGO_BIN_EXE_potion")).args(["run", "App", "demo"]).current_dir(&example).output().unwrap();
    let stdout: String = String::from_utf8_lossy(&run.stdout).split_whitespace().collect();
    assert!(run.status.success(), "{stdout}{}", String::from_utf8_lossy(&run.stderr));
    assert!(
        stdout.ends_with(
            "{2027,1,false,[<<\"2/27\">>,<<\"2/28\">>,<<\"2/29\">>,<<\"3/1\">>,<<\"3/2\">>],29,<<\"elixir-lang.org\">>,\
             <<\"https://example.com:8443/search?q=potion\">>,<<\"relative/docs/start\">>,8443}"
        ),
        "{stdout}"
    );
}

#[test]
fn elixir_struct_errors() {
    let uri = "extern elixir module URI {
                   struct URI(host: string | #nil, port: int | #nil);
                   function parse(text: string): URI;
               }\n";
    let one = |src: &str| compile_error(&[("A.potion", src)], &potion::Options::default());
    let module = "\nmodule A { export function f(): int { return 1; } }";
    let cases: Vec<(String, &str)> = vec![
        (format!("extern module maps {{ struct M(a: int); }}{module}"), "a struct is declared only in an `extern elixir module` block"),
        (format!("extern elixir module URI {{ struct URI(host: string); struct Other(x: int); }}{module}"), "an extern block declares one struct"),
        (format!("extern elixir module URI {{ struct URI<T>(host: T); }}{module}"), "an extern struct takes no type parameters"),
        (format!("extern elixir module URI {{ struct URI(port: int = 80); }}{module}"), "an extern struct's fields have no defaults"),
        (format!("extern elixir module URI {{ struct URI(port: int) {{ }} }}{module}"), "an extern struct has no functions of its own"),
        (format!("extern elixir module URI {{ struct URI(port: int): Show; }}{module}"), "an extern struct cannot implement an interface"),
        (format!("extern elixir module URI {{ unchecked struct URI(port: int); }}{module}"), "`unchecked` is for functions"),
        (format!("extern elixir module URI {{ struct URI(__struct__: atom); }}{module}"), "`__struct__` is the struct's tag"),
        (format!("extern elixir module URI {{ struct URI(port: int, port: int); }}{module}"), "field `port` is declared twice"),
        (format!("extern elixir module URI {{ struct URI(port: void); }}{module}"), "field `port` cannot have type `void`"),
        (format!("extern elixir module Potion.User {{ struct U(name: string); }}{module}"), "`Potion.User` is a module of Potion's"),
        (format!("extern elixir module Date as D {{ struct Date(year: int); }}{module}"), "extern struct `Date` has the name of the lib's `Date`"),
        (format!("{uri}struct URI(x: int);{module}"), "extern struct `URI` has the name of struct `URI`"),
        (format!("{uri}extern elixir module URI as U {{ struct Link(host: string); }}{module}"), "Elixir's `URI` struct is declared twice: as `Link` here and as `URI`"),
        (format!("{uri}module A {{ export function f(): URI {{ return URI(host: \"a\", port: 1); }} }}"), "`URI` is Elixir's `URI` struct, which Potion cannot build"),
        (format!("{uri}module A {{ export function f(): int {{ return URI.parse(\"x\").size(); }} }}"), "`URI` is an extern struct, with no functions of its own"),
        (format!("{uri}module A {{ export function f(): string {{ return URI.parse(\"x\").path; }} }}"), "extern struct `URI` lists no field `path`"),
        (format!("{uri}module A {{ export function f(): URI {{ return {{...URI.parse(\"x\"), path: \"/\"}}; }} }}"), "extern struct `URI` lists no field `path`"),
        (format!("{uri}module A {{ export function f(): URI {{ let u = URI.parse(\"x\"); u.path = \"/\"; return u; }} }}"), "extern struct `URI` lists no field `path`"),
        (format!("{uri}module A {{ export function f(): int {{ return match (URI.parse(\"x\")) {{ URI(path: p) -> 1, _ -> 2 }}; }} }}"), "extern struct `URI` lists no field `path`"),
        (format!("{uri}module A {{ export function f(): URI {{ return {{...URI.parse(\"x\"), port: \"80\"}}; }} }}"), "type mismatch: expected `#nil | int`, found `string`"),
        (format!("{uri}module A {{ export function f(): string {{ return Json.encode(URI.parse(\"x\")); }} }}"), "an extern struct lists only some of its fields"),
        (format!("{uri}module A {{ export function f(): string {{ const u = URI.parse(\"x\"); return \"${{u}}\"; }} }}"), "put in its fields"),
        (format!("{uri}module A {{ export pure function f(u: URI): int {{ return 1; }} }}"), "cannot use the extern struct `URI` in a pure function"),
        (format!("{uri}module A {{ export function f(u: URI<int>): int {{ return 1; }} }}"), "extern struct `URI` takes no type arguments"),
        (
            format!("extern elixir module Plug.Conn as PlugConn {{ struct Conn(status: int); }}\nmodule A {{ export function f(c: PlugConn.Conn): int {{ return c.status; }} }}"),
            "write `Conn`: an extern struct's name is global",
        ),
        (
            format!("extern elixir module Plug.Conn as PlugConn {{ struct Conn(status: int); }}\nmodule A {{ export function f(c: Conn): int {{ return Conn.size(c); }} }}"),
            "`Conn` is an extern struct, with no functions of its own: declare `size` in the extern block of `Plug.Conn`",
        ),
        (
            format!("extern elixir module URI {{ struct URI(host: string); export function parse(t: string): URI; }}{module}"),
            "exported function `parse` uses extern struct `URI`, which only this file sees",
        ),
        (
            format!("extern elixir module Date as D {{ struct Day(year: int); }}\nextern elixir module Date.Range {{ export struct DateRange(first: Day); }}{module}"),
            "exported struct `DateRange` uses extern struct `Day`, which only this file sees",
        ),
    ];
    for (src, want) in &cases {
        let err = one(src);
        assert!(err.contains(want), "{src}\nwant: {want}\ngot: {err}");
    }
    // Across a project's files.
    let dir = out_dir("elixir-struct-errors");
    let project_error = |name: &str, files: &[(&str, &str)]| {
        let root = dir.join(name);
        write_project(&root, files);
        let project = potion::project::Project::find(&root).unwrap().unwrap();
        match potion::compile_project(&project, &potion::Options::default()) {
            Ok(_) => panic!("{name}: compiled"),
            Err(e) => format!("{} {}", e.path.display(), e.error.message),
        }
    };
    let a = ("src/A.potion", "extern elixir module URI { struct URI(host: string | #nil); function parse(t: string): URI; }\nmodule A { export function f(): URI { return URI.parse(\"x\"); } }");
    // Without `export`, only its own file names it.
    let err = project_error("private", &[a, ("src/B.potion", "module B { export function g(u: URI): int { return 1; } }")]);
    assert!(err.contains("B.potion") && err.contains("unknown type `URI`"), "{err}");
    // One declaration of each name, and of each Elixir struct, among the files.
    let err = project_error("twice", &[a, ("src/B.potion", "extern elixir module Date as D { struct URI(year: int); }\nmodule B { export function g(): int { return 1; } }")]);
    assert!(err.contains("extern struct `URI` is declared twice: here and in") && err.contains("A.potion") && err.contains("B.potion"), "{err}");
    let err = project_error("tag", &[a, ("src/B.potion", "extern elixir module URI as U { struct Link(host: string); }\nmodule B { export function g(): int { return 1; } }")]);
    assert!(err.contains("Elixir's `URI` struct is declared twice: as `Link` here and as `URI` in") && err.contains("A.potion"), "{err}");
    let shared = ("src/ext.potion", "extern elixir module URI { export struct Links(host: string | #nil); export function parse(t: string): Links; }");
    let err = project_error("module", &[shared, ("src/Links.potion", "module Links { export function g(): int { return 1; } }")]);
    assert!(err.contains("extern struct `Links` has the name of module `Links` in") && err.contains("Links.potion:1"), "{err}");
    let err = project_error("own-and-shared", &[shared, ("src/B.potion", "extern elixir module URI as U2 { struct Links(port: int); }\nmodule B { export function g(): int { return 1; } }")]);
    assert!(err.contains("extern struct `Links` is declared twice"), "{err}");
    // The editor check sees the shared ones and their clashes.
    let root = dir.join("editor");
    write_project(&root, &[shared, ("src/B.potion", "module B { export function g(t: string): string | #nil { return URI.parse(t).host; } }")]);
    let b = root.join("src/B.potion");
    potion::check_file(&b, &std::fs::read_to_string(&b).unwrap(), &[]).unwrap_or_else(|e| panic!("{}", e.message));
    let err = potion::check_file(&b, "module B { export function g(): Links { return Links(host: #nil); } }", &[]).unwrap_err();
    assert!(err.message.contains("`Links` is Elixir's `URI` struct, which Potion cannot build"), "{}", err.message);
    let err = potion::check_file(&b, "extern elixir module URI as U2 { struct Links(port: int); }\nmodule B { export function g(): int { return 1; } }", &[]).unwrap_err();
    assert!(err.message.contains("extern struct `Links` is declared twice"), "{}", err.message);
    // Those of other files without `export` too, and two in one file.
    std::fs::write(root.join("src/C.potion"), "extern elixir module Date as D { struct Day(year: int); }\nmodule C { export function h(): int { return 1; } }").unwrap();
    let err = potion::check_file(&b, "extern elixir module Date as D2 { struct Day(year: int); }\nmodule B { export function g(): int { return 1; } }", &[]).unwrap_err();
    assert!(err.message.contains("extern struct `Day` is declared twice: here and in") && err.message.contains("C.potion"), "{}", err.message);
    let err = potion::check_file(&b, "extern elixir module Date as D2 { struct Today(year: int); }\nmodule B { export function g(): int { return 1; } }", &[]).unwrap_err();
    assert!(err.message.contains("Elixir's `Date` struct is declared twice: as `Today` here and as `Day`"), "{}", err.message);
    let err = potion::check_file(&b, "extern elixir module Version as V1 { struct Ver(major: int); }\nextern elixir module Version as V2 { struct Ver(major: int); }\nmodule B { export function g(): int { return 1; } }", &[]).unwrap_err();
    assert!(err.message.contains("extern struct `Ver` is declared twice: here and in") && err.message.contains("B.potion:1:"), "{}", err.message);
    // A package and the program: one name, one struct.
    let kit = dir.join("kit");
    write_project(&kit, &[("src/web.potion", "namespace Kit;\nextern elixir module URI as KitURI { struct Conn(host: string | #nil); function parse(t: string): Conn; }\nmodule Web { export function host(t: string): string | #nil { return KitURI.parse(t).host; } }")]);
    std::fs::write(kit.join("potion.toml"), "[project]\nname = \"kit\"\nversion = \"0.1.0\"\n[package]\ndescription = \"x\"\nlicenses = [\"Apache-2.0\"]\n").unwrap();
    let app = dir.join("app");
    let main = "module Main { export function f(): string | #nil { return Kit.Web.host(\"http://a\"); } }";
    write_project(&app, &[("src/Main.potion", &format!("extern elixir module Date as D {{ struct Conn(year: int); }}\n{main}"))]);
    std::fs::write(app.join("potion.toml"), "[project]\nname = \"app\"\n[dependencies]\nkit = { path = \"../kit\" }\n").unwrap();
    let project = potion::project::Project::find(&app).unwrap().unwrap();
    let err = match potion::compile_project(&project, &potion::Options::default()) {
        Ok(_) => panic!("compiled"),
        Err(e) => format!("{} {}", e.path.display(), e.error.message),
    };
    assert!(err.contains("extern struct `Conn` is declared differently in another package") && err.contains("Main.potion:1"), "{err}");
    std::fs::write(app.join("src/Main.potion"), format!("extern elixir module URI {{ struct Conn(host: string | #nil); }}\n{main}")).unwrap();
    potion::compile_project(&project, &potion::Options::default()).unwrap_or_else(|e| panic!("{}", e.render()));
}

#[test]
fn erlang_and_elixir_files_in_projects() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let with_elixir = !potion::deps::elixir_paths().is_empty();
    let dir = out_dir("foreign");
    let root = dir.join("proj");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src/erl")).unwrap();
    std::fs::write(
        root.join("potion.toml"),
        format!("[project]\nname = \"mixed\"\n[build]\nerlang = true\nelixir = {with_elixir}\n"),
    )
    .unwrap();
    std::fs::write(
        root.join("src/shop.potion"),
        "extern module util { function double_price(): int; }\n\
         module Shop { export function price(): int { return 21; } export function twice(): int { return util.double_price(); } export function greet(name: string, greeting: string = \"Hi\"): string { return \"${greeting} ${name}\"; } }",
    )
    .unwrap();
    std::fs::write(root.join("src/erl/util.hrl"), "-define(FACTOR, 2).\n").unwrap();
    std::fs::write(
        root.join("src/erl/util.erl"),
        "-module(util).\n-include(\"util.hrl\").\n-export([double_price/0]).\ndouble_price() -> 'Potion.Shop':price() * ?FACTOR.\n",
    )
    .unwrap();
    if with_elixir {
        std::fs::write(
            root.join("src/greeter.ex"),
            "defmodule Greeter do\n  alias Potion.Shop\n  import Potion.Shop, only: [twice: 0]\n  def hello, do: Shop.price() + twice() + Potion.Shop.price()\n  def hi, do: Shop.greet(\"Ada\") <> \" \" <> Shop.greet(\"Bo\", \"Yo\")\nend\n",
        )
        .unwrap();
    }
    let project = potion::project::Project::find(&root).unwrap().unwrap();
    let outs = potion::compile_project(&project, &potion::Options::default()).unwrap();
    for o in &outs {
        let forms = potion::write_forms(o, &project.output).unwrap();
        potion::erlc(&forms, &project.output).unwrap();
    }
    let src = potion::foreign::sources(&project);
    potion::foreign::write_bridges(&project, &outs).unwrap();
    assert_eq!(project.output.join("Elixir.Potion.Shop.beam").is_file(), with_elixir);
    let built = potion::foreign::compile(&project, &src, &[]).unwrap();
    assert_eq!(built.len(), if with_elixir { 2 } else { 1 });
    // Nothing changed: nothing is compiled again.
    assert!(potion::foreign::compile(&project, &src, &[]).unwrap().is_empty());
    if with_elixir {
        // Elixir code compiled against the bridges of a Potion whose values
        // differ (its stamp had no `potion values` line before struct values
        // were native records) is compiled again, once.
        let stamp = project.output.join(".elixir-stamp");
        let line = format!("potion values: {}\n", potion::release::POTION_ENV_VSN);
        let text = std::fs::read_to_string(&stamp).unwrap();
        assert!(text.contains(&line), "{text}");
        std::fs::write(&stamp, text.replace(&line, "")).unwrap();
        let again = potion::foreign::compile(&project, &src, &[]).unwrap();
        assert!(again.len() == 1 && again[0].ends_with("src/greeter.ex"), "{again:?}");
        assert!(potion::foreign::compile(&project, &src, &[]).unwrap().is_empty());
    }
    let mut checks = vec!["'Potion.Shop':twice() =:= 42"];
    if with_elixir {
        checks.push("'Elixir.Greeter':hello() =:= 84");
        checks.push("lists:sort('Elixir.Potion.Shop':'__info__'(functions)) =:= [{greet,1},{greet,2},{price,0},{twice,0}]");
        checks.push("'Elixir.Greeter':hi() =:= <<\"Hi Ada Yo Bo\">>");
    }
    assert_erlang(&project.output, &checks);
    // Same BEAM name as a Potion module: an error naming both files.
    let clash = potion::foreign::Sources { erl: vec![root.join("src/erl/Potion.Shop.erl")], ..Default::default() };
    let err = potion::foreign::check_names(&clash, &[("Shop".into(), root.join("src/shop.potion"))]).unwrap_err();
    assert!(err.contains("Potion.Shop.erl") && err.contains("shop.potion"), "{err}");
    // A compile error points at the Erlang file and line.
    std::fs::write(root.join("src/erl/util.erl"), "-module(util).\n-export([f/0]).\nf() -> .\n").unwrap();
    let err = potion::foreign::compile(&project, &potion::foreign::sources(&project), &[]).unwrap_err();
    assert!(err.contains("util.erl:3:"), "{err}");
}

#[test]
fn namespaces_without_a_project() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("namespaces");
    let src = dir.join("src");
    let _ = std::fs::remove_dir_all(&src);
    std::fs::create_dir_all(src.join("System")).unwrap();
    std::fs::write(src.join("System/Math.potion"), "namespace System;\nmodule Math { export function sq(x: int): int { return x * x; } }").unwrap();
    // Same namespace, short name, no `use`; found from the namespace's root directory.
    std::fs::write(src.join("System/Calc.potion"), "namespace System;\nmodule Calc { export function f(x: int): int { return Math.sq(x) + 1; } }").unwrap();
    std::fs::write(src.join("Math.potion"), "module Math { export function sq(x: int): int { return -1; } }").unwrap();
    let main = src.join("App.potion");
    std::fs::write(
        &main,
        "use System;\nmodule App { export function f(): int { return System.Calc.f(3) * 100 + Calc.f(1); } }",
    )
    .unwrap();
    let outs = potion::compile_files(&[main.clone()], &[]).unwrap_or_else(|e| panic!("{}", e.render()));
    let mut names: Vec<String> = outs.iter().map(|o| o.beam()).collect();
    names.sort();
    assert_eq!(names, ["Potion.App", "Potion.System.Calc", "Potion.System.Math"]);
    assert!(outs[0].warnings.is_empty(), "{:?}", outs[0].warnings);
    for o in &outs {
        let forms = potion::write_forms(o, &dir).unwrap();
        potion::erlc(&forms, &dir).unwrap();
    }
    assert_erlang(&dir, &["'Potion.App':f() =:= 1002", "'Potion.System.Calc':f(2) =:= 5"]);
    // `use System` makes `Math` ambiguous with the top-level Math.potion next to App.
    std::fs::write(&main, "use System;\nmodule App { export function f(): int { return Math.sq(2); } }").unwrap();
    let err = match potion::compile_files(&[main.clone()], &[]) { Err(e) => e, Ok(_) => panic!("compiled") };
    assert!(err.error.message.contains("`Math` is ambiguous: it can mean module `System.Math` or module `Math`"), "{}", err.error.message);
    // The editor check resolves the same way, and reports an unused `use`.
    let m = potion::check_file(&main, "use System;\nmodule App { export function f(): int { return System.Math.sq(2); } }", &[]).unwrap();
    let w: Vec<String> = potion::typecheck::warnings(&m).into_iter().map(|w| w.message).collect();
    assert_eq!(w, ["`use System` is never used"]);
}

#[test]
fn lib_modules_give_way_to_the_program() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // `use Shop;` with a `Shop.List` and a struct `Shop.Date`: the short names
    // mean the program's, though the lib has a `List` and a `Date`.
    let dir = out_dir("lib-gives-way");
    let src = dir.join("src");
    let _ = std::fs::remove_dir_all(&src);
    std::fs::create_dir_all(src.join("Shop")).unwrap();
    std::fs::write(src.join("Shop/List.potion"), "namespace Shop;\nmodule List { export function first(xs: list<int>): int { return 42; } }").unwrap();
    std::fs::write(src.join("Shop/Date.potion"), "namespace Shop;\nstruct Date(day: int);").unwrap();
    let app = "use Shop;\nmodule App {\n    export function f(): int { return List.first([1, 2]); }\n    \
               export function day(d: Date): int { return d.day; }\n    export function g(): int { return day(Date(day: 5)); }\n}";
    let main = src.join("App.potion");
    std::fs::write(&main, app).unwrap();
    let outs = potion::compile_files(&[main.clone()], &[]).unwrap_or_else(|e| panic!("{}", e.render()));
    let mut names: Vec<String> = outs.iter().map(|o| o.beam()).collect();
    names.sort();
    assert_eq!(names, ["Potion.App", "Potion.Shop.Date", "Potion.Shop.List"]);
    for o in &outs {
        assert!(o.warnings.is_empty(), "{:?}", o.warnings);
        let forms = potion::write_forms(o, &dir).unwrap();
        potion::erlc(&forms, &dir).unwrap();
    }
    assert_erlang(&dir, &["'Potion.App':f() =:= 42", "'Potion.App':g() =:= 5"]);
    // The editor check resolves the same way.
    let m = potion::check_file(&main, app, &[]).unwrap_or_else(|e| panic!("{}", e.message));
    assert!(potion::typecheck::warnings(&m).is_empty());
    // In a project too.
    let root = dir.join("shop");
    let _ = std::fs::remove_dir_all(&root);
    copy_dir(&src, &root.join("src"));
    std::fs::write(root.join("potion.toml"), "[project]\nname = \"shop\"\n[build]\nsource = [\"src\"]\noutput = \"out\"\n").unwrap();
    let out = build_project(&root, potion::Options::default()).unwrap_or_else(|e| panic!("{e}"));
    assert_erlang(&out, &["'Potion.App':f() =:= 42", "'Potion.App':g() =:= 5"]);
    // Two modules of the program stay ambiguous.
    std::fs::write(root.join("src/Stock.potion"), "namespace Stock;\nmodule List { export function first(xs: list<int>): int { return 7; } }").unwrap();
    std::fs::write(root.join("src/App.potion"), app.replace("use Shop;", "use Shop;\nuse Stock;")).unwrap();
    let err = build_project(&root, potion::Options::default()).err().expect("compiled");
    assert!(err.contains("`List` is ambiguous: it can mean module `Shop.List` or module `Stock.List`"), "{err}");
}

#[test]
fn use_lines_count_for_type_names() {
    // A `use` line needed only by a type name (a struct, a module's type) is
    // used; one that nothing needs is not.
    let dir = out_dir("use-types");
    let src = dir.join("src");
    let _ = std::fs::remove_dir_all(&src);
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("Date.potion"), "namespace Shop;\nstruct Date(day: int);").unwrap();
    std::fs::write(src.join("Prices.potion"), "namespace Stock;\nmodule Prices { export type Cents = int; }").unwrap();
    std::fs::write(src.join("Other.potion"), "namespace Other;\nmodule Tools { export function f(): int { return 1; } }").unwrap();
    let app = "use Shop;\nuse Stock;\nuse Other;\nmodule App {\n    export function day(d: Date): int -> d.day;\n    export function cents(c: Prices.Cents): int -> c;\n}";
    let main = src.join("App.potion");
    std::fs::write(&main, app).unwrap();
    let unused = |w: Vec<potion::error::Warning>| -> Vec<String> { w.into_iter().map(|w| w.message).filter(|m| m.contains("is never used")).collect() };
    let m = potion::check_file(&main, app, &[]).unwrap_or_else(|e| panic!("{}", e.message));
    assert_eq!(unused(potion::typecheck::warnings(&m)), ["`use Other` is never used"]);
    let outs = potion::compile_files(&[main.clone()], &[]).unwrap_or_else(|e| panic!("{}", e.render()));
    assert_eq!(unused(outs.iter().flat_map(|o| o.warnings.clone()).collect()), ["`use Other` is never used"]);
    // In a project, also for a struct of the file that needs the line.
    let root = dir.join("proj");
    let _ = std::fs::remove_dir_all(&root);
    copy_dir(&src, &root.join("src"));
    std::fs::write(root.join("src/App.potion"), app.replace("module App {", "struct Stamp(when: Date);\nmodule App {").replace("d: Date", "d: Stamp").replace("d.day", "d.when.day")).unwrap();
    std::fs::write(root.join("potion.toml"), "[project]\nname = \"uses\"\n[build]\nsource = [\"src\"]\noutput = \"out\"\n").unwrap();
    let project = potion::project::Project::find(&root).unwrap().unwrap();
    let outs = potion::compile_project(&project, &potion::Options::default()).unwrap_or_else(|e| panic!("{}", e.render()));
    assert_eq!(unused(outs.iter().flat_map(|o| o.warnings.clone()).collect()), ["`use Other` is never used"]);
}

#[test]
fn tuples_and_maps() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("inventory");
    build("Inventory.potion", &dir);
    assert_erlang(
        &dir,
        &[
            "'Potion.Inventory':stock() =:= #{tea => 12, coffee => 7, cake => 0}",
            "'Potion.Inventory':prices() =:= #{<<\"tea\">> => 3.0, <<\"coffee\">> => 4.5, <<\"cake\">> => 5.0}",
            "'Potion.Inventory':restock(cake, 3) =:= #{tea => 12, coffee => 7, cake => 3}",
            "'Potion.Inventory':tea_and_coffee() =:= 19",
            "'Potion.Inventory':price(<<\"coffee\">>) =:= 4.5",
            "'Potion.Inventory':order(tea, 2) =:= {tea, 2, 6.0}",
            "'Potion.Inventory':order_total(tea, 3) =:= 9.0",
            "'Potion.Inventory':tea_minimum() =:= 5",
            "'Potion.Inventory':same() =:= true",
            "try 'Potion.Inventory':missing() of _ -> false catch error:{badkey, milk} -> true end",
            "'Potion.Inventory':items() =:= [{tea, 12}, {coffee, 7}, {cake, 0}]",
            "'Potion.Inventory':with_specials() =:= #{tea => 12, coffee => 7, cake => 1, muffin => 4}",
            "'Potion.Inventory':counts() =:= {12, 7}",
            "'Potion.Inventory':minimum_for_tea() =:= 5",
            "'Potion.Inventory':total([1, 2, 3, 4]) =:= 10",
            "'Potion.Inventory':total([]) =:= 0",
            "'Potion.Inventory':stock_total() =:= 19",
            "'Potion.Inventory':first_two([5, 6, 7]) =:= {5, 6}",
            "'Potion.Inventory':exactly_two([1, 2]) =:= 3",
            "try 'Potion.Inventory':exactly_two([1, 2, 3]) of _ -> false catch error:{badmatch, [1, 2, 3]} -> true end",
        ],
    );
    // Checked extern results: tuples and maps are checked element by element.
    let src = r#"
extern module erlang {
    function make_tuple(n: int, v: atom): (atom, atom);
    function list_to_tuple(xs: list<int>): (int, int);
}
extern module maps {
    function from_list(xs: list<(atom, int)>): map<atom, float>;
    function put(k: atom, v: int, m: map<atom, int>): map<atom, int>;
}
module Checked {
    export function pair(): (int, int) { return erlang.list_to_tuple([1, 2]); }
    export function too_long(): (atom, atom) { return erlang.make_tuple(3, #x); }
    export function good_map(): map<atom, int> { return maps.put(#b, 2, {a: 1}); }
    export function bad_values(): map<atom, float> { return maps.from_list([(#a, 1)]); }
    export function missing_in_pattern(): int { let {nope} = unchecked good_map(); return nope; }
    export function spreads(xs: list<int>): list<int> { return [0, ...xs, 9, ...xs]; }
    export function computed_key(k: atom): int { let {[k]: v} = unchecked good_map(); return v; }
}
"#;
    build_source("Checked", src, &dir);
    assert_erlang(
        &dir,
        &[
            "'Potion.Checked':pair() =:= {1, 2}",
            "try 'Potion.Checked':too_long() of _ -> false catch error:{bad_return_type, {erlang, make_tuple, 2}, <<\"(atom, atom)\">>, {x, x, x}} -> true end",
            "'Potion.Checked':good_map() =:= #{a => 1, b => 2}",
            "try 'Potion.Checked':missing_in_pattern() of _ -> false catch error:{badkey, nope} -> true end",
            "'Potion.Checked':spreads([1, 2]) =:= [0, 1, 2, 9, 1, 2]",
            "'Potion.Checked':computed_key(b) =:= 2",
            "try 'Potion.Checked':bad_values() of _ -> false catch error:{bad_return_type, {maps, from_list, 1}, <<\"map<atom, float>\">>, #{a := 1}} -> true end",
        ],
    );
}

#[test]
fn unions_and_match() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("results");
    build("Results.potion", &dir);
    let r = |call: &str, want: &str| format!("'Potion.Results':{call} =:= {want}");
    assert_erlang(
        &dir,
        &[
            &r("describe(10, 2)", "<<\"small\">>"),
            &r("describe(1000, 2)", "<<\"big\">>"),
            &r("describe(1, 0)", "<<\"division by zero\">>"),
            &r("describe(0, 5)", "<<\"zero\">>"),
            &r("find([1, 2, 3], 2)", "2"),
            &r("find([1, 2], 5)", "none"),
            &r("or_zero(none)", "0"),
            &r("or_zero(4)", "4"),
            &r("classify(0)", "zero"),
            &r("classify(9)", "digit"),
            &r("classify(-1)", "negative_digit"),
            &r("classify(10)", "other"),
            &r("user_id(<<\"user:42\">>)", "<<\"42\">>"),
            &r("user_id(<<\"x\">>)", "none"),
            &r("halve_even(8)", "4"),
            &r("halve_even(7)", "-1"),
            &r("without_tea(#{tea => 1, cake => 2})", "{1, #{cake => 2}}"),
            &r("without_tea(#{cake => 2})", "{0, #{cake => 2}}"),
            &r("sum_quotients(10, 20, 5)", "{ok, 6}"),
            &r("sum_quotients(1, 2, 0)", "{error, <<\"division by zero\">>}"),
            &r("nested(100, 5, 2)", "{ok, 10}"),
            &r("nested(1, 0, 2)", "{error, <<\"division by zero\">>}"),
            &r("first_ok([{error, <<\"x\">>}])", "-1"),
            &r("first_ok([{ok, 3}, {error, <<\"x\">>}])", "3"),
            &r("area({3, 4})", "12"),
        ],
    );
    // Extern results of union and atom literal types are checked; `binary:match/2`
    // is reachable although `match` is a keyword; computed keys, guards reading
    // maps, `#ok` with `?`, evaluation order around `?`.
    let src = r#"
extern module erlang {
    function binary_to_atom(s: string): #ok | (#error, string);
    function list_to_tuple(xs: list<int>): (#ok, int) | #none;
}
extern module binary {
    function match(subject: string, pattern: string): (int, int) | #nomatch;
}
extern module lists {
    function reverse(xs: list<int>): list<int>;
}
module Checked {
    export function good(): #ok | (#error, string) { return erlang.binary_to_atom("ok"); }
    export function bad(): #ok | (#error, string) { return erlang.binary_to_atom("nope"); }
    export function bad_tuple(): (#ok, int) | #none { return erlang.list_to_tuple([1, 2]); }
    export function find(s: string): int {
        return match (binary.match(s, "b")) {
            (at, _) -> at,
            #nomatch -> -1,
        };
    }
    export function by_key(m: map<string, int>, k: string): int {
        return match (m) {
            {[k]: v} if v > unchecked m["min"] -> v,
            _ -> 0,
        };
    }
    function save(ok: bool): #ok | (#error, string) {
        if (ok) { return #ok; }
        return (#error, "not saved");
    }
    export function save_both(a: bool, b: bool): (#ok, int) | (#error, string) {
        save(a)?;
        save(b)?;
        return (#ok, 2);
    }
    function step(xs: list<int>, x: int): (#ok, list<int>) | (#error, string) { return (#ok, [x, ...xs]); }
    export function order(): (#ok, list<int>) | (#error, string) {
        // The first argument runs before the `?` in the second.
        let [a, b] = [lists.reverse([3, 4]), step(step([], 1)?, 2)?];
        return (#ok, [...a, ...b]);
    }
}
"#;
    build_source("Checked", src, &dir);
    assert_erlang(
        &dir,
        &[
            "'Potion.Checked':good() =:= ok",
            "try 'Potion.Checked':bad() of _ -> false catch error:{bad_return_type, {erlang, binary_to_atom, 1}, <<\"(#error, string) | #ok\">>, nope} -> true end",
            "try 'Potion.Checked':bad_tuple() of _ -> false catch error:{bad_return_type, _, <<\"(#ok, int) | #none\">>, {1, 2}} -> true end",
            "'Potion.Checked':find(<<\"abc\">>) =:= 1",
            "'Potion.Checked':find(<<\"xyz\">>) =:= -1",
            "'Potion.Checked':by_key(#{<<\"a\">> => 5, <<\"min\">> => 1}, <<\"a\">>) =:= 5",
            "'Potion.Checked':by_key(#{<<\"a\">> => 5}, <<\"a\">>) =:= 0",
            "'Potion.Checked':save_both(true, true) =:= {ok, 2}",
            "'Potion.Checked':save_both(true, false) =:= {error, <<\"not saved\">>}",
            "'Potion.Checked':order() =:= {ok, [4, 3, 2, 1]}",
        ],
    );
}

#[test]
fn match_corner_cases() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("match_corners");
    let src = r#"
module Corners {
    type R = (#ok, int) | (#error, string);
    function g(x: int): int { return x * 10; }
    export function rest(m: map<atom, int>): (int, map<atom, int>) {
        let {tea, ...others} = unchecked m;
        return (tea, others);
    }
    export function nested(x: int): int {
        return 1 + g(match (x) { 0 -> 1, _ -> 2 });
    }
    export function statement(x: int): int {
        let base = 100;
        match (x) {
            0 -> g(1),
            1 -> { return -1; }
            _ -> {
                g(2);
            }
        }
        return base + x;
    }
    export function tea_or(m: map<atom, int>): int {
        let {tea} = m else {
            return -1;
        };
        return tea;
    }
    export function kind(v: int | string | R): string {
        return match (v) {
            n: int -> "int",
            "café:" + rest -> rest,
            s: string -> s,
            e: (#error, string) -> "error",
            (#ok, _) -> "ok",
        };
    }
}
"#;
    build_source("Corners", src, &dir);
    assert_erlang(
        &dir,
        &[
            "'Potion.Corners':rest(#{tea => 1, cake => 2}) =:= {1, #{cake => 2}}",
            "try 'Potion.Corners':rest(#{cake => 2}) of _ -> false catch error:{badkey, tea} -> true end",
            "'Potion.Corners':nested(0) =:= 11",
            "'Potion.Corners':nested(5) =:= 21",
            "'Potion.Corners':statement(0) =:= 100",
            "'Potion.Corners':statement(1) =:= -1",
            "'Potion.Corners':statement(7) =:= 107",
            "'Potion.Corners':tea_or(#{tea => 3}) =:= 3",
            "'Potion.Corners':tea_or(#{}) =:= -1",
            "'Potion.Corners':kind(4) =:= <<\"int\">>",
            "'Potion.Corners':kind(<<\"café:crème\"/utf8>>) =:= <<\"crème\"/utf8>>",
            "'Potion.Corners':kind(<<\"plain\">>) =:= <<\"plain\">>",
            "'Potion.Corners':kind({error, <<\"x\">>}) =:= <<\"error\">>",
            "'Potion.Corners':kind({ok, 1}) =:= <<\"ok\">>",
        ],
    );
}

#[test]
fn generics() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("generics");
    build("Generics.potion", &dir);
    let g = |call: &str, want: &str| format!("'Potion.Generics':{call} =:= {want}");
    assert_erlang(
        &dir,
        &[
            &g("demo()", "{<<\"ada\">>, 5}"),
            &g("first([])", "none"),
            &g("first([a, b])", "{ok, a}"),
            &g("get(#{a => 1}, a)", "{ok, 1}"),
            &g("get(#{a => 1}, b)", "none"),
            &g("or_default(none, 1.5)", "1.5"),
            &g("count([<<\"x\">>, <<\"y\">>, <<\"x\">>], <<\"x\">>)", "2"),
            &g("swap({1, a})", "{a, 1}"),
            &g("twice(x)", "{x, x}"),
            &g("first_of_first([[3, 4], [5]])", "{ok, 3}"),
            &g("first_of_first([])", "none"),
            &g("first_of_first([[]])", "none"),
            &g("last([1, 2, 3])", "{ok, 3}"),
            &g("started()", "1"),
        ],
    );
    // Generic functions of another module, and generic extern functions whose
    // results are checked against the type at the call (`T` replaced).
    let src = r#"
extern module lists {
    function reverse<T>(xs: list<T>): list<T>;
    function nth<T>(n: int, xs: list<T>): T;
}
extern module erlang {
    function list_to_tuple<T>(xs: list<T>): (T, T);
}
module UseGenerics {
    export function head(): int {
        return Generics.or_default(Generics.first([7, 8]), 0);
    }
    export function mixed(): float {
        // `T` is `float`: 1 becomes 1.0.
        return Generics.or_default(Generics.first([1, 2.5]), 0);
    }
    export function names(): list<string> { return lists.reverse(["a", "b"]); }
    export function second(): atom { return lists.nth(2, [#x, #y]); }
    export function pair(xs: list<int>): (int, int) { return erlang.list_to_tuple(xs); }
    export function empty(): list<int> {
        let xs: list<int> = lists.reverse([]);
        return xs;
    }
}
"#;
    // Next to examples/Generics.potion, so that `Generics.first` is found.
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples").join("UseGenerics.potion");
    let outs = potion::compile_sources_with(vec![(path, src.to_string())], &[], &potion::Options::default())
        .unwrap_or_else(|e| panic!("{}", e.render()));
    for out in &outs {
        let forms = potion::write_forms(out, &dir).unwrap();
        potion::erlc(&forms, &dir).unwrap();
    }
    assert_erlang(
        &dir,
        &[
            "'Potion.UseGenerics':head() =:= 7",
            "'Potion.UseGenerics':mixed() =:= 1.0",
            "'Potion.UseGenerics':names() =:= [<<\"b\">>, <<\"a\">>]",
            "'Potion.UseGenerics':second() =:= y",
            "'Potion.UseGenerics':pair([1, 2]) =:= {1, 2}",
            "try 'Potion.UseGenerics':pair([1, 2, 3]) of _ -> false catch error:{bad_return_type, {erlang, list_to_tuple, 1}, <<\"(int, int)\">>, {1, 2, 3}} -> true end",
            "'Potion.UseGenerics':empty() =:= []",
        ],
    );
}

/// A type argument that stands where values go in (a function's parameter,
/// a pid's message) must be the same: an `H<int>` holding an `Fn<int, int>`
/// is not an `H<int | string>`, whose function takes strings.
#[test]
fn variance() {
    let structs = "struct Handler<T>(run: Fn<T, int>);\n\
                   struct Wrapped<T>(inner: Handler<T>, n: int);\n\
                   struct Inbox<T>(to: pid<T>);\n\
                   struct Links<T>(chain: Var.Chain<T>);\n\
                   struct Page<T>(items: list<T>, first: Option<T>);\n";
    let module = |body: &str| {
        format!(
            "module Var {{\n    export type Chain<T> = (Fn<T, int>, Chain<T>) | #end;\n\n    \
             function apply<T>(h: Handler<T>, x: T): int {{\n        const run = h.run;\n        return run(x);\n    }}\n\n    \
             function apply_fn<T>(f: Fn<T, int>, x: T): int {{\n        return f(x);\n    }}\n\n    \
             function go(m: #go | #stop): int {{\n        return match (m) {{\n            #go -> 1,\n            #stop -> 2,\n        }};\n    }}\n\n    \
             function worker() receives int {{\n        receive {{\n            n -> {{}}\n        }}\n    }}\n\n{body}}}\n"
        )
    };
    let error_at = |body: &str, word: &str, want: &str| {
        let src = module(body);
        let sources = vec![(PathBuf::from("Structs.potion"), structs.to_string()), (PathBuf::from("Var.potion"), src.clone())];
        match potion::compile_sources_with(sources, &[], &potion::Options::default()) {
            Ok(_) => panic!("expected an error: {src}"),
            Err(e) => {
                assert!(e.error.message.contains(want), "{src}: {}", e.error.message);
                let line = src.lines().position(|l| l.contains(word)).expect("the word is in the source");
                let col = src.lines().nth(line).unwrap().find(word).unwrap() + 1;
                assert_eq!((e.error.span.line, e.error.span.col), (line + 1, col), "{src}: {}", e.error.message);
            }
        }
    };
    let take = |t: &str| format!("    function take(h: {t}<int | string>): int {{ return 0; }}\n\n");
    error_at(
        &format!("{}    export function f(): int {{\n        const h: Handler<int> = Handler((n: int) -> n + 1);\n        return take(h);\n    }}\n", take("Handler")),
        "h);",
        "type mismatch: expected `Handler<int | string>`, found `Handler<int>` (`Handler`'s `T` stands where values go in, as a function's parameter or a pid's message: its type argument must be the same, `int | string` here)",
    );
    // Through another struct, a pid, a recursive type.
    error_at(
        &format!("{}    export function f(): int {{\n        const w: Wrapped<int> = Wrapped(Handler((n: int) -> n), 1);\n        return take(w);\n    }}\n", take("Wrapped")),
        "w);",
        "`Wrapped`'s `T` stands where values go in",
    );
    error_at(
        &format!("{}    export function f(): int {{\n        const p: pid<int> = spawn worker();\n        const i: Inbox<int> = Inbox(p);\n        return take(i);\n    }}\n", take("Inbox")),
        "i);",
        "`Inbox`'s `T` stands where values go in",
    );
    error_at(
        &format!("{}    export function f(): int {{\n        const l: Links<int> = Links(((n: int) -> n, #end));\n        return take(l);\n    }}\n", take("Links")),
        "l);",
        "`Links`'s `T` stands where values go in",
    );
    error_at(
        "    function chain(c: Chain<int | string>): int { return 0; }\n\n    export function f(): int {\n        const c: Chain<int> = ((n: int) -> n, #end);\n        return chain(c);\n    }\n",
        "c);",
        "type mismatch: expected `Var.Chain<int | string>`, found `Var.Chain<int>`",
    );
    // The function's parameter type decides `T`: the string is the error.
    error_at("    export function f(): int {\n        return apply(Handler((n: int) -> n + 1), \"a\");\n    }\n", "\"a\"", "type mismatch: expected `int`, found `string`");
    error_at("    export function f(): int {\n        return apply_fn((n: int) -> n + 1, \"a\");\n    }\n", "\"a\"", "type mismatch: expected `int`, found `string`");
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // A type argument that only gives values widens; `T` is `#go | #stop`
    // (not `atom`), from where it may not widen; `Inbox(p)` takes the pid's
    // message type.
    let src = module(
        "    function count(p: Page<int | string>): int { return List.length(p.items); }\n\n    \
         export function pages(): int { return count(Page([1, 2], Ok(1))); }\n\n    \
         export function handlers(): (int, int) { return (apply(Handler(go), #go), apply_fn(go, #stop)); }\n\n    \
         export function inbox(): bool {\n        const p: pid<int> = spawn worker();\n        const i: Inbox<int> = Inbox(p);\n        send(i.to, 1);\n        return true;\n    }\n",
    );
    let dir = out_dir("variance");
    build_files(&[("Structs.potion", structs), ("Var.potion", &src)], &potion::Options::default(), &dir);
    assert_erlang(&dir, &["'Potion.Var':pages() =:= 2", "'Potion.Var':handlers() =:= {1, 2}", "'Potion.Var':inbox() =:= true"]);
}

/// Compiles in-memory files (name, text) with options; writes every output.
fn build_files(files: &[(&str, &str)], options: &potion::Options, dir: &Path) -> Vec<String> {
    let sources = files.iter().map(|(n, t)| (PathBuf::from(n), t.to_string())).collect();
    let outs = potion::compile_sources_with(sources, &[], options).unwrap_or_else(|e| panic!("{}", e.render()));
    // A file of extern declarations has no module, as in a project's build.
    for out in outs.iter().filter(|o| !o.extern_only) {
        let forms = potion::write_forms(out, dir).unwrap();
        potion::erlc(&forms, dir).unwrap();
    }
    outs.iter().map(|o| o.module.clone()).collect()
}

fn compile_error(files: &[(&str, &str)], options: &potion::Options) -> String {
    let sources = files.iter().map(|(n, t)| (PathBuf::from(n), t.to_string())).collect();
    match potion::compile_sources_with(sources, &[], options) {
        Ok(_) => panic!("expected an error"),
        Err(e) => e.error.message,
    }
}

#[test]
fn exported_types_and_lib() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("lib");
    let shop = r#"
namespace Store;
module Shop {
    export type Price = (#eur, float) | (#usd, float);
    export type Tagged<T> = (string, T);
    type Secret = int;
    export function cheap(): Price { return (#eur, 1); }
}
"#;
    let till = r#"
use Store;
module Till {
    type Line = Shop.Tagged<Shop.Price>;
    export function line(): Line { return ("tea", Shop.cheap()); }
    export function amount(p: Store.Shop.Price): float {
        return match (p) {
            (#eur, a) -> a,
            (#usd, a) -> a * 0.9,
        };
    }
    export function first<T>(xs: list<T>): Core.Option<T> {
        return match (xs) { [] -> #none, [x, ..._] -> (#ok, x) };
    }
    export function twice(): (int, int) { return Twice.twice(4); }
}
"#;
    // A lib module, as if it were in lib/: its functions need no declaration.
    let twice_lib = r#"
module Twice {
    export function twice<T>(x: T): (T, T) { return (x, x); }
}
"#;
    let options = potion::Options { extra_lib: vec![("Twice.potion".into(), twice_lib.into())], ..Default::default() };
    let modules = build_files(&[("Shop.potion", shop), ("Till.potion", till)], &options, &dir);
    assert!(modules.contains(&"Twice".to_string()), "{modules:?}");
    assert!(!modules.contains(&"Core".to_string()), "a lib module of types only is not compiled: {modules:?}");
    assert_erlang(
        &dir,
        &[
            "'Potion.Till':line() =:= {<<\"tea\">>, {eur, 1.0}}",
            "'Potion.Till':amount({usd, 10.0}) =:= 9.0",
            "'Potion.Till':first([]) =:= none",
            "'Potion.Till':twice() =:= {4, 4}",
        ],
    );
    // A lib module nobody calls is left out; a program's module of the same
    // name replaces it.
    let plain = "module Plain { export function f(): int { return 1; } }";
    let modules = build_files(&[("Plain.potion", plain)], &options, &dir);
    assert_eq!(modules, ["Plain"]);
    let own = "module Twice { export function twice(x: int): int { return x * 2; } }";
    let user = "module User { export function f(): int { return Twice.twice(4); } }";
    let modules = build_files(&[("User.potion", user), ("Twice.potion", own)], &options, &dir);
    assert_eq!(modules, ["User", "Twice"]);
    assert_erlang(&dir, &["'Potion.User':f() =:= 8"]);
    // A module of the run time (`module "Potion.hid@"`): built along only
    // when a module that is built calls it, here through an extern block.
    let hidden_lib = r#"
extern module "Potion.hid@" as Hid {
    unchecked function seven(): int;
}
module Calls {
    export function seven(): int -> Hid.seven();
}
module "Potion.hid@" {
    export function seven(): int -> List.sum([3, 4]);
}
"#;
    let options = potion::Options { extra_lib: vec![("Calls.potion".into(), hidden_lib.into())], ..Default::default() };
    let modules = build_files(&[("Plain.potion", plain)], &options, &dir);
    assert_eq!(modules, ["Plain"]);
    let user = "module User { export function f(): int { return Calls.seven(); } }";
    let mut modules = build_files(&[("User.potion", user)], &options, &dir);
    modules.sort();
    // `List.sum` adds through `num@`.
    assert_eq!(modules, ["Calls", "List", "User", "hid@", "num@"]);
    assert_erlang(&dir, &["'Potion.User':f() =:= 7"]);
    for (src, want) in [
        ("module \"Potion.x@\" { }", "a module named by a string (`module \"Potion.num@\"`) is only for the lib's run time"),
        ("module \"x\" { }", "a module of the run time is named `\"Potion.<name>@\"`"),
    ] {
        let message = compile_error(&[("X.potion", src)], &potion::Options::default());
        assert!(message.contains(want), "{src}: {message}");
    }
    // Errors.
    let uses = |body: &str| format!("use Store; module Uses {{ {body} }}");
    for (body, want) in [
        ("function f(x: Shop.Secret) { }", "type `Secret` of module `Store.Shop` is not exported"),
        ("function f(x: Shop.Nope) { }", "module `Store.Shop` has no type `Nope`"),
        ("function f(x: Nowhere.T) { }", "unknown module `Nowhere` in type `Nowhere.T`"),
        ("function f(x: Shop.Tagged) { }", "takes 1 type argument(s)"),
        ("function f(x: Shop.Price): int { return x; }", "expected `int`, found `(#eur, float) | (#usd, float)`"),
        ("function f(x: Price) { }", "unknown type `Price`"),
        ("function f(x: Price) { }", "looked for in `Price.potion` next to this file, or in any file of a `potion.toml` project"),
    ] {
        let err = compile_error(&[("Uses.potion", &uses(body)), ("Shop.potion", shop)], &options);
        assert!(err.contains(want), "{body}: {err}");
    }
}

#[test]
fn lib_functions() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("lib_functions");
    let src = r#"
// The program's own externs for the same Erlang and Elixir modules keep working.
extern module lists {
    function sum(xs: list<int>): int;
}
module UsesLib {
    export function list_first(xs: list<int>): Option<int> { return List.first(xs); }
    export function list_last(xs: list<int>): Option<int> { return List.last(xs); }
    export function list_nth(xs: list<atom>, i: int): Option<atom> { return List.nth(xs, i); }
    export function list_misc(): (int, list<int>, bool, bool, int) {
        return (List.length([1, 2, 3]), List.reverse([1, 2, 3]), List.contains(["a"], "a"), List.contains([1], 2), lists.sum([1, 2]));
    }
    export function map_get(m: map<atom, int>, k: atom): Option<int> { return Map.get(m, k); }
    export function map_misc(): (int, list<atom>, list<int>, map<atom, int>, int, bool, bool) {
        let m = {c: 3, a: 1, b: 2};
        return (Map.get_or(m, #z, 0), Map.keys(m), Map.values(m), Map.remove(m, #a), Map.size(m), Map.has_key(m, #a), Map.has_key(m, #z));
    }
    export function strings(): (int, string, string, string, list<string>, list<string>, string, bool, bool, bool) {
        return (String.length("héllo"), String.upper("abc"), String.lower("ABC"), String.trim(" \t a b \n"),
            String.split("a,,b", ","), String.split("abc", ""), String.join(["a", "b", "c"], ", "),
            String.contains("abc", "bc"), String.contains("abc", "x"), String.upper("é") == "É");
    }
    export function int_parse(s: string): Option<int> { return Int.parse(s); }
    export function float_parse(s: string): Option<float> { return Float.parse(s); }
    export function numbers(): (string, string, int, int, int, float, float, float, string) {
        return (Int.to_string(-42), Float.to_string(0.1), Int.abs(-3), Int.min(2, 5), Int.max(2, 5),
            Float.abs(-2.5), Float.min(1.5, 0.5), Float.max(1.5, 0.5), Float.to_string(1.0e10));
    }
    export function unwrap(s: string): int { return Option.unwrap_or(Int.parse(s), -1); }
    export function more_lists(): (list<int>, list<string>, list<(int, string)>, list<int>, list<int>, list<int>, list<int>, list<int>, list<int>) {
        let words = ["ccc", "a", "bb", "dd"];
        return (List.sort([3, 1, 2, 1]), List.sort_by(words, String.length), List.zip([1, 2, 3], ["a", "b"]),
            List.flat_map([1, 2], (x) -> [x, x]), List.take([1, 2, 3], 2), List.take([1], 5),
            List.drop([1, 2, 3], 2), List.drop([1, 2], -1), List.unique([3, 1, 3, 2, 1]));
    }
    export function more_maps(): (map<atom, int>, map<atom, int>) {
        let m = {tea: 3, cake: 1};
        return (Map.map(m, (n) -> n * 2), Map.filter(m, (k, v) -> k == #cake || v > 5));
    }
    export function options(s: string): (Option<int>, Result<int, string>, Result<int, int>, int) {
        let r: Result<int, string> = match (Int.parse(s)) { (#ok, n) -> (#ok, n), #none -> (#error, s) };
        return (Option.map(Int.parse(s), (n) -> n + 1), Result.map(r, (n) -> n * 10),
            Result.map_error(r, String.length), Result.unwrap_or(r, -1));
    }
}
"#;
    let modules = build_files(&[("UsesLib.potion", src)], &potion::Options::default(), &dir);
    let mut sorted = modules.clone();
    sorted.sort();
    // `num@` for `List.sum`, whose `<T: number>` adds through the run time.
    assert_eq!(sorted, ["Float", "Int", "List", "Map", "Option", "Result", "String", "UsesLib", "num@"]);
    let u = |call: &str, want: &str| format!("'Potion.UsesLib':{call} =:= {want}");
    assert_erlang(
        &dir,
        &[
            &u(
                "more_lists()",
                "{[1, 1, 2, 3], [<<\"a\">>, <<\"bb\">>, <<\"dd\">>, <<\"ccc\">>], [{1, <<\"a\">>}, {2, <<\"b\">>}], [1, 1, 2, 2], [1, 2], [1], [3], [1, 2], [3, 1, 2]}",
            ),
            &u("more_maps()", "{#{tea => 6, cake => 2}, #{cake => 1}}"),
            &u("options(<<\"4\">>)", "{{ok, 5}, {ok, 40}, {ok, 4}, 4}"),
            &u("options(<<\"abc\">>)", "{none, {error, <<\"abc\">>}, {error, 3}, -1}"),
            &u("list_first([])", "none"),
            &u("list_first([4, 5])", "{ok, 4}"),
            &u("list_last([4, 5])", "{ok, 5}"),
            &u("list_last([])", "none"),
            &u("list_nth([a, b, c], 0)", "{ok, a}"),
            &u("list_nth([a, b, c], 2)", "{ok, c}"),
            &u("list_nth([a, b, c], 3)", "none"),
            &u("list_nth([a, b, c], -1)", "none"),
            &u("list_misc()", "{3, [3, 2, 1], true, false, 3}"),
            &u("map_get(#{a => 1}, a)", "{ok, 1}"),
            &u("map_get(#{a => 1}, b)", "none"),
            &u("map_misc()", "{0, [a, b, c], [1, 2, 3], #{b => 2, c => 3}, 3, true, false}"),
            &u(
                "strings()",
                "{5, <<\"ABC\">>, <<\"abc\">>, <<\"a b\">>, [<<\"a\">>, <<>>, <<\"b\">>], [<<\"abc\">>], <<\"a, b, c\">>, true, false, true}",
            ),
            &u("int_parse(<<\"42\">>)", "{ok, 42}"),
            &u("int_parse(<<\"-7\">>)", "{ok, -7}"),
            &u("int_parse(<<\"+7\">>)", "{ok, 7}"),
            &u("int_parse(<<\"12abc\">>)", "none"),
            &u("int_parse(<<\" 12\">>)", "none"),
            &u("int_parse(<<\"\">>)", "none"),
            &u("int_parse(<<\"1.5\">>)", "none"),
            &u("float_parse(<<\"1.5\">>)", "{ok, 1.5}"),
            &u("float_parse(<<\"-2.0e3\">>)", "{ok, -2.0e3}"),
            &u("float_parse(<<\"3\">>)", "{ok, 3.0}"),
            &u("float_parse(<<\"3.\">>)", "none"),
            &u("float_parse(<<\"x\">>)", "none"),
            &u("numbers()", "{<<\"-42\">>, <<\"0.1\">>, 3, 2, 5, 2.5, 0.5, 1.5, <<\"1.0e10\">>}"),
            &u("unwrap(<<\"8\">>)", "8"),
            &u("unwrap(<<\"x\">>)", "-1"),
        ],
    );
}

#[test]
fn lib_io() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("lib_io");
    let src = r#"module Prints {
    function log(text: string) -> IO.println(text);
    export function all() {
        defer log("off");
        IO.print("çay ☕");
        IO.println("");
        ["a", "b"] |> List.each(IO.println);
    }
}
"#;
    // The program's own `IO`, Erlang's or Elixir's, comes before the lib's.
    let own = "extern module io as IO { function put_chars(text: string): #ok; }\nmodule Own { export function f(): #ok { return IO.put_chars(\"own\\n\"); } }";
    std::fs::create_dir_all(&dir).unwrap();
    for (file, text) in [("Prints.potion", src), ("Own.potion", own), ("Printing.potion", &read_example("Printing.potion"))] {
        std::fs::write(dir.join(file), text).unwrap();
    }
    let run_in = |locale: &str, args: [&str; 3]| {
        let out = Command::new(env!("CARGO_BIN_EXE_potion")).args(args).env("LC_ALL", locale).current_dir(&dir).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    };
    let run = |args: [&str; 3]| run_in("C.UTF-8", args);
    // (`potion run` prints the call's value too: `ok`.)
    assert_eq!(run(["run", "Prints.potion", "all"]), "çay ☕\na\nb\noff\nok\n");
    // UTF-8 whatever the locale (the BEAM alone would write `ç` as a latin1
    // byte and `☕` as `\x{2615}`).
    assert_eq!(run_in("C", ["run", "Prints.potion", "all"]), "çay ☕\na\nb\noff\nok\n");
    assert_eq!(run(["run", "Own.potion", "f"]), "own\nok\n");
    assert_eq!(run(["run", "Printing.potion", "receipt"]), "Receipt\n- tea: 30 kr\n- coffee: 45 kr\nTotal: 75 kr\nok\n");
    let elixir = "extern elixir module IO { function puts(text: string): #ok; }\nmodule E { export function f(): #ok { return IO.puts(\"x\"); } }";
    build_files(&[("E.potion", elixir)], &potion::Options::default(), &dir);
    let message = compile_error(&[("U.potion", "module U { export pure function f(): int64 { IO.println(\"x\"); return 1; } }")], &potion::Options::default());
    assert!(message.contains("`IO.println` can never be used in a pure function: it has side effects"), "{message}");
}

#[test]
fn sql_declarations() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let schema = "create extension if not exists postgis;\ncreate table places (id int primary key, name text not null, spot geometry(Point, 4326) not null, ip inet);\n";
    let options = potion::Options {
        sql: Some(potion::sql::Setup { dialect: "postgres".into(), files: vec![(PathBuf::from("schema.sql"), schema.to_string())], database: None }),
        keep_ast: true,
        ..Default::default()
    };
    // The blocks of every file are for every query: a type declared in one
    // file is named in another's declaration.
    let shared = "extern sql {\n    type geometry;\n    type inet as string;\n    function similarity(a: string, b: string): float;\n}\n";
    let places = r#"struct Spot(id: int);

module Places {
    export function near(name: string, spot: bytes): Sql {
        return sql"
            select id, similarity(name, ${name}) as score, st_distance(spot, ${spot}) as far, ip
            from places
            where similarity(name, ${name}) > 0.3";
    }
}

extern sql {
    function st_distance(a: geometry, b: geometry): float;
}
"#;
    let files = |extra: Vec<(&str, &str)>| {
        let mut files = vec![(PathBuf::from("Sql.potion"), shared.to_string()), (PathBuf::from("Places.potion"), places.to_string())];
        files.extend(extra.into_iter().map(|(p, s)| (PathBuf::from(p), s.to_string())));
        files
    };
    let outs = potion::compile_sources_with(files(vec![]), &[], &options).unwrap_or_else(|e| panic!("{}: {}", e.path.display(), e.error.message));
    let module = outs.iter().filter_map(|o| o.ast.as_ref()).find(|m| m.name == "Places").expect("the module, kept");
    let columns = module.functions[0].body.iter().find_map(|s| match s {
        potion::ast::Stmt::Return { value: Some(potion::ast::Expr { kind: potion::ast::ExprKind::Sql(lit), .. }), .. } => lit.columns.clone(),
        _ => None,
    });
    let columns: Vec<(String, String, bool)> = columns.expect("checked").into_iter().map(|c| (c.name, c.ty.name(), c.null)).collect();
    assert_eq!(
        columns,
        [
            ("id".to_string(), "integer".to_string(), false),
            ("score".into(), "double precision".into(), false),
            ("far".into(), "double precision".into(), false),
            ("ip".into(), "inet".into(), true)
        ]
    );
    // An error in a declaration is told in its own file.
    let error = |extra: Vec<(&str, &str)>, options: &potion::Options| match potion::compile_sources_with(files(extra), &[], options) {
        Ok(_) => panic!("expected an error"),
        Err(e) => (e.path.display().to_string(), e.error.span.line, e.error.message),
    };
    let (path, line, message) = error(vec![("Other.potion", "module Other {\n    export function f(): int { return 1; }\n}\nextern sql {\n    type geometry;\n}\n")], &options);
    assert_eq!((path.as_str(), line), ("Other.potion", 5), "{message}");
    assert!(message.contains("the SQL type `geometry` is declared twice: also in Sql.potion:2"), "{message}");
    let (path, line, message) = error(vec![("Other.potion", "extern sql {\n    function lower(a: string): string;\n}\n")], &options);
    assert_eq!((path.as_str(), line), ("Other.potion", 2), "{message}");
    assert!(message.contains("`lower` is one of Postgres's own functions"), "{message}");
    // A query that uses a function nobody declared: the line to add.
    let (path, _, message) = error(vec![("Other.potion", "module Other {\n    export function f(): Sql { return sql\"select unaccent(name) from places\"; }\n}\n")], &options);
    assert_eq!(path, "Other.potion");
    assert!(message.contains("declare it, as in `extern sql { function unaccent(a: string): T; }`"), "{message}");
    // Without `[sql]`, an `extern sql` block is an error.
    let (path, line, message) = error(vec![], &potion::Options::default());
    assert_eq!((path.as_str(), line), ("Sql.potion", 1), "{message}");
    assert!(message.contains("it needs a project whose potion.toml has a `[sql]` section"), "{message}");
}

#[test]
fn sql_queries() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("sql");
    std::fs::create_dir_all(&dir).unwrap();
    let schema = "create type tier as enum ('free', 'pro');\ncreate table users (id bigint primary key, name text, tier tier not null);\ncreate table t (\"order\" int);\n";
    let options = potion::Options {
        sql: Some(potion::sql::Setup { dialect: "postgres".into(), files: vec![(PathBuf::from("schema.sql"), schema.to_string())], database: None }),
        ..Default::default()
    };
    let src = r#"module Q {
    export function find(min: int, name: Option<string>, tier: #free | #pro, tiers: list<#free | #pro>, maybe: Option<list<#free | #pro>>): Sql {
        return sql"select id from users
where id >= ${min} and (${name}::text is null or name = ${name})
and tier = ${tier} and tier = any(${tiers}) and ${maybe}::tier[] is not null";
    }

    export function ordered(newest: bool, min: Option<int>): Sql {
        const filter = match (min) {
            Ok(m) -> sql"where id >= ${m}",
            #none -> sql"",
        };
        const order = newest ? sql"order by id desc" : sql"order by name";
        return sql"select id from users ${filter} ${order} limit ${5 * 2}";
    }

    export function kinds(): (Date, Sql) {
        const day = Date(2026, 12, 25);
        const doc: Json = #null;
        return (day, sql"select ${1.5}::float8, ${bytes[1, 2]}::bytea, ${true}::bool, ${day}::date, ${doc}::jsonb, ${"it's"}::text");
    }

    export function text(q: Sql): string {
        return Sql.text(q);
    }

    export function quoted(): string {
        return Sql.text(sql"select \"order\", 'a\_%', '\${x}' from t");
    }

    export function same(): bool {
        return sql"select ${1}::int" == sql"select ${1}::int";
    }

    export function raw(percent: float): Sql {
        return unchecked sql"select id from users tablesample system (${percent})";
    }
}
"#;
    build_files(&[("Q.potion", src)], &options, &dir);
    assert_erlang(
        &dir,
        &[
            // Values are parameters, apart from the text: NULL is `none`, an
            // enum's atom its text, a list an array.
            r#"'Potion.sql@':text('Potion.Q':find(1, none, pro, [free, pro], none)) =:= <<"select id from users\nwhere id >= $1 and ($2::text is null or name = $3)\nand tier = $4 and tier = any($5) and $6::tier[] is not null">>"#,
            r#"'Potion.sql@':params('Potion.Q':find(1, none, pro, [free, pro], none)) =:= [1, none, none, <<"pro">>, [<<"free">>, <<"pro">>], none]"#,
            r#"'Potion.sql@':params('Potion.Q':find(1, {ok, <<"Ada">>}, free, [], {ok, [pro]})) =:= [1, <<"Ada">>, <<"Ada">>, <<"free">>, [], [<<"pro">>]]"#,
            // Merged parts bring their text and parameters, in order.
            r#"'Potion.Q':text('Potion.Q':ordered(true, {ok, 5})) =:= <<"select id from users where id >= $1 order by id desc limit $2">>"#,
            r#"'Potion.sql@':params('Potion.Q':ordered(true, {ok, 5})) =:= [5, 10]"#,
            r#"'Potion.Q':text('Potion.Q':ordered(false, none)) =:= <<"select id from users  order by name limit $1">>"#,
            r#"'Potion.sql@':params('Potion.Q':ordered(false, none)) =:= [10]"#,
            // Other kinds go as they are, for the driver.
            r#"begin {Day, Kinds} = 'Potion.Q':kinds(), 'Potion.sql@':params(Kinds) =:= [1.5, <<1, 2>>, true, Day, null, <<"it's">>] andalso 'Potion.sql@':text(Kinds) =:= <<"select $1::float8, $2::bytea, $3::bool, $4::date, $5::jsonb, $6::text">> end"#,
            r#"'Potion.Q':quoted() =:= <<"select \"order\", 'a\\_%', '${x}' from t">>"#,
            "'Potion.Q':same()",
            // `unchecked` changes nothing in the value.
            r#"'Potion.Q':text('Potion.Q':raw(2.5)) =:= <<"select id from users tablesample system ($1)">> andalso 'Potion.sql@':params('Potion.Q':raw(2.5)) =:= [2.5]"#,
        ],
    );

    // Errors.
    let message = compile_error(&[("M.potion", "module M { export function f(): Sql { return sql\"select 1\"; } }")], &potion::Options::default());
    assert!(message.contains("`sql\"...\"` is checked against the tables of a schema: it needs a project whose potion.toml has a `[sql]` section"), "{message}");
    for (body, want) in [
        ("export function f(p: (int, int)): Sql { return sql\"select ${p}\"; }", "`(int, int)` cannot be a SQL parameter"),
        ("export function f(m: map<string, int>): Sql { return sql\"select ${m}\"; }", "`map<string, int>` cannot be a SQL parameter"),
        ("export function f(a: atom): Sql { return sql\"select ${a}\"; }", "an `atom` cannot be a SQL parameter"),
        ("export function f(o: Option<Option<int>>): Sql { return sql\"select ${o}\"; }", "an `Option` of an `Option` has two ways to be NULL"),
        ("export function f<T>(x: T): Sql { return sql\"select ${x}\"; }", "the type of a parameter must be known where the query is written"),
        ("export function f(t: string): Sql { return sql\"select 1 where name like '%${t}%'\"; }", "this `${...}` is in a quoted string of the SQL"),
        ("export function f(t: string): Sql { return sql\"select 1 -- ${t}\n\"; }", "is in a comment of the SQL"),
        ("export function f(t: string): Sql { return sql\"select 1 /* ${t} */\"; }", "is in a comment of the SQL"),
        ("export function f(t: string): Sql { return sql\"select \\\" ${t} \\\" from users\"; }", "is in a quoted name of the SQL"),
        ("export function f(t: string): Sql { return sql\"select $$ ${t} $$\"; }", "is in a `$$` string of the SQL"),
        ("export function f(): Sql { return sql\"select name from users where id = $1\"; }", "`$1` in the text is not one"),
        ("export function f(x: int): Sql { return sql\"select name${x}\"; }", "put a space or an operator between `e` and `${...}`"),
        ("export function f(x: int): Sql { return sql\"select ${x}name\"; }", "put a space or an operator between `${...}` and `n`"),
        ("export function f(x: int): Sql { return sql\"select 1${x}\"; }", "put a space or an operator between `1` and `${...}`"),
        ("export function f(x: int, y: int): Sql { return sql\"select ${x}${y}\"; }", "put a space or an operator between two `${...}`s"),
        ("export function f(): Sql { return sql\"select 'abc\"; }", "this SQL is not valid: unterminated string literal"),
        ("export pure function f(): int { const q = sql\"select 1\"; return 1; }", "cannot use `sql\"...\"` in a pure function"),
        ("export pure function f(q: Sql): int { return 1; }", "cannot use `Sql` in a pure function"),
    ] {
        let message = compile_error(&[("B.potion", &format!("module B {{\n    {body}\n}}\n"))], &options);
        assert!(message.contains(want), "{body}: {message}");
    }

    // Each whole query is checked against the schema, each way its parts
    // can be put together; an error is told at its place in the source.
    let checked = |src: &str| potion::compile_sources_with(vec![(PathBuf::from("C.potion"), src.to_string())], &[], &options);
    let error_at = |src: &str, word: &str, want: &str| match checked(src) {
        Ok(_) => panic!("expected an error: {src}"),
        Err(e) => {
            assert!(e.error.message.contains(want), "{src}: {}", e.error.message);
            let line = src.lines().position(|l| l.contains(word)).expect("the word is in the source");
            let col = src.lines().nth(line).unwrap().find(word).unwrap() + 1;
            assert_eq!((e.error.span.line, e.error.span.col), (line + 1, col), "{src}: {}", e.error.message);
        }
    };
    error_at("module C {\n    export function f(): Sql { return sql\"select nmae from users\"; }\n}\n", "nmae", "there is no column `nmae` in `users` (did you mean `name`?)");
    let part = |filter: &str, rest: &str| format!("module C {{\n    export function f(min: Option<int>, flag: bool): Sql {{\n        const filter = match (min) {{\n            Ok(m) -> sql\"{filter}\",\n            #none -> sql\"\",\n        }};\n{rest}    }}\n}}\n");
    let ret = "        return sql\"select id from users ${filter}\";\n";
    error_at(&part("where idd >= ${m}", ret), "idd", "there is no column `idd` in `users`");
    error_at(&part("where name = ${m}", ret), "${m}", "this parameter is `int`, and here the query wants `text`, which is `string` in Potion");
    error_at(
        &part("where id >= ${m}", "        const cols = flag ? sql\"id\" : sql\"id, name\";\n        return sql\"select ${cols} from users ${filter}\";\n"),
        "sql\"select ${cols}",
        "this query gives other columns with other parts merged into it (`id`, and `id, name`)",
    );
    // A part that leaves its function is checked as a whole query.
    error_at("module C {\n    export function f(): Sql { return sql\"where id = 1\"; }\n}\n", "where", "this SQL does not read as a statement");
    error_at(
        &part("where id >= ${m}", "        IO.println(Sql.text(filter));\n        return sql\"select id from users ${filter}\";\n"),
        "where id",
        "this SQL does not read as a statement",
    );
    // Literals of the same name in two blocks are two queries.
    error_at(
        "module C {\n    export function f(flag: bool): Sql {\n        if (flag) {\n            const q = sql\"select id from users\";\n            return q;\n        }\n        const q = sql\"select nmae from users\";\n        return q;\n    }\n}\n",
        "nmae",
        "there is no column `nmae`",
    );
    let many: String = (1..=7).map(|k| format!("        const p{k} = flag ? sql\"\" : sql\"\";\n")).collect();
    let refs: String = (1..=7).map(|k| format!(" ${{p{k}}}")).collect();
    error_at(
        &format!("module C {{\n    export function f(flag: bool): Sql {{\n{many}        return sql\"select id from users{refs}\";\n    }}\n}}\n"),
        "${p7}",
        "the parts merged into this query can make more than 64 statements",
    );
    // A merge the check cannot follow is an error, at the merged value.
    let lost = "Potion cannot tell which statement this query makes, so it cannot check it against the schema: the part merged here is";
    error_at("module C {\n    export function f(q: Sql): Sql { return sql\"select nmae from users ${q}\"; }\n}\n", "q}", &format!("{lost} the parameter `q`, whose queries are in the callers"));
    error_at(
        "module C {\n    function p(): Sql -> unchecked sql\"limit 1\";\n    export function f(): Sql { return sql\"select id from users ${p()}\"; }\n}\n",
        "p()}",
        &format!("{lost} what a call gives"),
    );
    error_at(
        "module C {\n    export function f(flag: bool): Sql {\n        let p = unchecked sql\"\";\n        if (flag) {\n            p = unchecked sql\"limit 1\";\n        }\n        return sql\"select id from users ${p}\";\n    }\n}\n",
        "p}",
        &format!("{lost} `p`, which is not a `const` of queries used only in `${{...}}`s"),
    );
    // Inside a part, and chosen with `?:`.
    error_at("module C {\n    export function f(q: Sql, flag: bool): Sql { return sql\"select id from users ${flag ? q : sql\"\"}\"; }\n}\n", "q :", &format!("{lost} the parameter `q`"));
    error_at(
        "module C {\n    export function f(q: Sql): Sql {\n        const w = sql\"where ${q}\";\n        return sql\"select id from users ${w}\";\n    }\n}\n",
        "q}",
        &format!("{lost} the parameter `q`"),
    );
    // With `unchecked`, on the query or on one of its parts: not checked.
    assert!(checked("module C {\n    export function f(q: Sql): Sql { return unchecked sql\"select nmae from users ${q}\"; }\n}\n").is_ok());
    assert!(checked("module C {\n    export function f(q: Sql): Sql {\n        const w = unchecked sql\"where ${q}\";\n        return sql\"select nmae from users ${w}\";\n    }\n}\n").is_ok());
    assert!(checked("module C {\n    export function f(): Sql {\n        const p = unchecked sql\"tablesample system (1)\";\n        return sql\"select id from users ${p}\";\n    }\n}\n").is_ok());
    // The columns of each whole query are kept, for what reads its rows.
    let kept = potion::Options { keep_ast: true, ..options.clone() };
    let outs = potion::compile_sources_with(vec![(PathBuf::from("K.potion"), part("where id >= ${m}", "        return sql\"select id, name, tier from users ${filter}\";\n"))], &[], &kept).unwrap();
    let module = outs.iter().find_map(|o| o.ast.as_ref()).expect("the module, kept");
    let columns = module.functions[0].body.iter().find_map(|s| match s {
        potion::ast::Stmt::Return { value: Some(potion::ast::Expr { kind: potion::ast::ExprKind::Sql(lit), .. }), .. } => lit.columns.clone(),
        _ => None,
    });
    let columns: Vec<(String, String, bool)> = columns.expect("checked").into_iter().map(|c| (c.name, c.ty.name(), c.null)).collect();
    assert_eq!(columns, [("id".to_string(), "bigint".to_string(), false), ("name".into(), "text".into(), true), ("tier".into(), "tier".into(), false)]);

    // The example project.
    let example = dir.join("example");
    copy_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/sql"), &example);
    let potion = |dir: &Path, args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_potion")).args(args).current_dir(dir).output().unwrap();
        (out.status.code(), String::from_utf8_lossy(&out.stdout).to_string(), String::from_utf8_lossy(&out.stderr).to_string())
    };
    let (code, stdout, stderr) = potion(&example, &["run", "Queries", "show"]);
    assert_eq!(code, Some(0), "{stderr}");
    assert!(stdout.ends_with(concat!(
        "select id, name from users where $1::tier is null or tier = $2\n",
        "select id, total from orders where tags && $1\n",
        "select id, total from orders where user_id = $1 and placed_on >= $2 order by placed_on desc\n",
        "select id, total from orders where user_id = $1  order by total desc\n",
        "select id, name from users where name like '%' || $1 || '%'\n",
        "select id, name from users where email = $1 or email = any($2)\n",
        "ok\n"
    )), "{stdout}");
    assert!(stdout.contains("            where age >= $1\n            order by name\n            limit 20 offset $2\n"), "{stdout}");
    assert!(stdout.contains("            left join orders o on o.user_id = u.id\n"), "{stdout}");
    assert!(stdout.contains("            select id, name, similarity(name, $1) as score, last_ip\n            from users\n            where similarity(name, $2) > 0.3\n"), "{stdout}");
    // Columns whose types take structs: pgvector's `vector(3)` a `Taste`,
    // a domain an `Email`.
    let (code, stdout, stderr) = potion(&example, &["run", "Profiles", "show"]);
    assert_eq!(code, Some(0), "{stderr}");
    assert!(
        stdout.ends_with(concat!(
            "select user_id, contact from profiles order by l2_distance(taste, $1) limit 5\n",
            "[1.0,0.5,0.0]\n",
            "sweet 0.5, salty 1.0, sour 0.0\n",
            "not a vector of 3 numbers: [1,2]\n",
            "ok\n"
        )),
        "{stdout}"
    );

    // A package checks its queries against its own schema, which it ships;
    // a project that uses it needs no `[sql]` of its own.
    let kit = dir.join("kit");
    std::fs::create_dir_all(kit.join("src")).unwrap();
    std::fs::write(
        kit.join("potion.toml"),
        "[project]\nname = \"kit\"\nversion = \"0.1.0\"\n\n[package]\ndescription = \"Queries\"\nlicenses = [\"MIT\"]\n\n[sql]\ndialect = \"postgres\"\nschema = \"schema.sql\"\n",
    )
    .unwrap();
    std::fs::write(kit.join("schema.sql"), "create table users (id bigint primary key, name text not null);\n").unwrap();
    std::fs::write(kit.join("src/users.potion"), "namespace Kit;\n\nmodule Users {\n    export function named(name: string): Sql -> sql\"select id from users where name = ${name}\";\n}\n").unwrap();
    let (code, stdout, stderr) = potion(&kit, &["package"]);
    assert_eq!(code, Some(0), "{stdout}{stderr}");
    assert!(stdout.contains("\n  schema.sql\n") && kit.join("_build/package/kit-0.1.0/schema.sql").is_file(), "{stdout}");
    let app = dir.join("app");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(app.join("potion.toml"), "[project]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nkit = { path = \"../kit\" }\n").unwrap();
    std::fs::write(app.join("src/main.potion"), "module Main {\n    export function run(): string -> Sql.text(Kit.Users.named(\"Ada\"));\n}\n").unwrap();
    let (code, stdout, stderr) = potion(&app, &["run", "Main", "run"]);
    assert_eq!((code, stdout.trim()), (Some(0), "<<\"select id from users where name = $1\">>"), "{stderr}");
    std::fs::write(app.join("src/own.potion"), "module Own {\n    export function q(): Sql -> sql\"select 1\";\n}\n").unwrap();
    let (code, _, stderr) = potion(&app, &["check"]);
    assert_eq!(code, Some(1));
    assert!(stderr.contains("it needs a project whose potion.toml has a `[sql]` section") && stderr.contains("own.potion:2:"), "{stderr}");
    // A schema that is not there.
    std::fs::write(kit.join("potion.toml"), std::fs::read_to_string(kit.join("potion.toml")).unwrap().replace("schema.sql", "gone.sql")).unwrap();
    let (code, _, stderr) = potion(&kit, &["check"]);
    assert_eq!(code, Some(1));
    assert!(stderr.contains("[sql] `schema = \"gone.sql\"`: there is no such folder or `.sql` file"), "{stderr}");
    // An error in the schema is told at its place in its file; the watcher
    // rebuilds when a schema file changes, or a new one comes.
    std::fs::write(kit.join("potion.toml"), std::fs::read_to_string(kit.join("potion.toml")).unwrap().replace("gone.sql", "migrations")).unwrap();
    std::fs::create_dir_all(kit.join("migrations")).unwrap();
    std::fs::write(kit.join("migrations/001_users.sql"), "create table users (id bigint primary key, name text not null);
").unwrap();
    std::fs::write(kit.join("migrations/002_orders.sql"), "-- Orders.
alter table orders add column total int;
").unwrap();
    let (code, _, stderr) = potion(&kit, &["check"]);
    assert_eq!(code, Some(1));
    assert!(stderr.contains("error: there is no table `orders` at this point of the schema") && stderr.contains("002_orders.sql:2:1"), "{stderr}");
    let project = potion::project::Project::load(&kit.join("potion.toml")).unwrap();
    let watched: Vec<PathBuf> = potion::watch::snapshot(&project).into_keys().collect();
    assert!(watched.contains(&kit.join("migrations/001_users.sql")) && watched.contains(&kit.join("migrations/002_orders.sql")), "{watched:?}");
}

#[test]
fn sql_value_structs() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("sql_values");
    std::fs::create_dir_all(&dir).unwrap();
    let schema = "create type tier as enum ('free', 'pro');\ncreate table users (id bigint primary key, name text not null, email text, tier tier not null, tags text[] not null default '{}');\n";
    let options = potion::Options {
        sql: Some(potion::sql::Setup { dialect: "postgres".into(), files: vec![(PathBuf::from("schema.sql"), schema.to_string())], database: None }),
        ..Default::default()
    };
    let structs = r#"struct Email(text: string): SqlValue<string> {
    export function to_sql(e: Email): string -> String.lower(e.text);
    export function from_sql(raw: string): Result<Email, string> ->
        String.contains(raw, "@") ? Ok(Email(raw)) : Error("not an email: ${raw}");
}

struct Level(n: int): SqlValue<#free | #pro> {
    export function to_sql(l: Level): #free | #pro -> l.n > 1 ? #pro : #free;
    export function from_sql(raw: #free | #pro): Result<Level, string> -> Ok(Level(raw == #pro ? 2 : 1));
}

struct Tags(items: list<string>): SqlValue<list<string>> {
    export function to_sql(t: Tags): list<string> -> t.items;
    export function from_sql(raw: list<string>): Result<Tags, string> -> Ok(Tags(raw));
}
"#;
    let src = r#"module Q {
    export function find(e: Email, maybe: Option<Email>, level: Level, all: list<Email>): Sql {
        return sql"select id from users where email = ${e} or email = ${maybe} or tier = ${level} or email = any(${all})";
    }

    export function tagged(tags: Tags): Sql {
        return sql"select id from users where tags && ${tags}";
    }

    export function named(v: SqlValue<string>): Sql {
        return sql"select id from users where name = ${v}";
    }

    export function insert(name: Email, maybe: Option<Email>): Sql {
        return sql"insert into users (id, name, email, tier) values (1, ${name}, ${maybe}, 'free')";
    }

    export function leveled(levels: Option<list<Level>>): Sql {
        return sql"select id from users where ${levels}::tier[] is null or tier = any(${levels})";
    }

    export function text(q: Sql): string -> Sql.text(q);
}
"#;
    build_files(&[("S.potion", structs), ("Q.potion", src)], &options, &dir);
    assert_erlang(
        &dir,
        &[
            // A struct goes in as its `to_sql` gives it, then as that kind
            // goes (an enum's atom as its text); NULL is `none`.
            r#"'Potion.sql@':params('Potion.Q':find('Potion.Email':'$potion_new'(<<"A@B.c">>), {ok, 'Potion.Email':'$potion_new'(<<"X@Y.z">>)}, 'Potion.Level':'$potion_new'(2), ['Potion.Email':'$potion_new'(<<"Q@W.e">>)])) =:= [<<"a@b.c">>, <<"x@y.z">>, <<"pro">>, [<<"q@w.e">>]]"#,
            r#"'Potion.sql@':params('Potion.Q':find('Potion.Email':'$potion_new'(<<"a@b">>), none, 'Potion.Level':'$potion_new'(0), [])) =:= [<<"a@b">>, none, <<"free">>, []]"#,
            r#"'Potion.sql@':params('Potion.Q':tagged('Potion.Tags':'$potion_new'([<<"x">>, <<"y">>]))) =:= [[<<"x">>, <<"y">>]]"#,
            // A `SqlValue<string>` value: its struct's `to_sql`, found when it runs.
            r#"'Potion.sql@':params('Potion.Q':named('Potion.Email':'$potion_new'(<<"N@M.o">>))) =:= [<<"n@m.o">>]"#,
            r#"'Potion.sql@':params('Potion.Q':insert('Potion.Email':'$potion_new'(<<"A">>), none)) =:= [<<"a">>, none]"#,
            r#"'Potion.sql@':params('Potion.Q':leveled({ok, ['Potion.Level':'$potion_new'(5), 'Potion.Level':'$potion_new'(1)]})) =:= [[<<"pro">>, <<"free">>], [<<"pro">>, <<"free">>]]"#,
            r#"'Potion.sql@':params('Potion.Q':leveled(none)) =:= [none, none]"#,
        ],
    );

    // Errors.
    for (body, want) in [
        ("export function f(e: Email): Sql { return sql\"select id from users where id = ${e}\"; }", "this parameter is `Email`, which goes in as `string` (its `to_sql`), and here the query wants `bigint`"),
        ("export function f(e: Option<Email>): Sql { return sql\"insert into users (id, name, tier) values (1, ${e}, 'free')\"; }", "`users.name` is `not null`, and this parameter can be NULL (it is an `Option`)"),
        ("export function f(l: Level): Sql { return sql\"select id from users where id = ${l}\"; }", "this parameter is `Level`, which goes in as `#free | #pro` (its `to_sql`), and here the query wants `bigint`"),
        ("export function f(v: SqlValue<int>): Sql { return sql\"select id from users where name = ${v}\"; }", "this parameter is `SqlValue<int>`, which goes in as `int` (its `to_sql`), and here the query wants `text`"),
        ("export function f(v: SqlValue<atom>): Sql { return sql\"select ${v}\"; }", "`SqlValue<atom>` cannot be a SQL parameter: its `to_sql` gives `atom`, and a parameter is"),
        ("export function f(v: SqlValue<Option<string>>): Sql { return sql\"select ${v}::text\"; }", "a `SqlValue`'s `Raw` cannot be an `Option`"),
    ] {
        let message = compile_error(&[("S.potion", structs), ("B.potion", &format!("module B {{\n    {body}\n}}\n"))], &options);
        assert!(message.contains(want), "{body}: {message}");
    }
    for (src, want) in [
        ("struct SqlValue(n: int);", "`SqlValue` is the lib's interface of the structs that queries take as values (lib/SqlValue.potion): give this struct another name, or put it in a namespace"),
        ("interface SqlValue<R> for T { function to_sql(v: T): R; }", "`SqlValue` is the lib's interface of the structs that queries take as values"),
        ("extern module lists as SqlValue { function reverse(xs: list<int>): list<int>; }", "call `lists` by another name (`as ...`)"),
        (
            "server Store(text: string = \"\"): SqlValue<string> {\n    export call to_sql(s: Store): string -> s.text;\n    export call from_sql(raw: string): Result<Store, string> -> Error(raw);\n}",
            "a server cannot implement `SqlValue`: a column holds a value",
        ),
    ] {
        let message = compile_error(&[("U.potion", src)], &potion::Options::default());
        assert!(message.contains(want), "{src}: {message}");
    }
}

/// `potion migrate`: the schema's new files, each in a transaction, through
/// the supervisor's database entry (a stand-in kept in files); a changed
/// file and a failing statement apply nothing; the entry is the one there
/// is, or the one `migrate.database` names.
#[test]
fn sql_migrate() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let fake = r##"extern module pg {
    unchecked function start_link(scope: atom): Result<pid<void>, (#already_started, pid<void>)>;
}
extern module erlang {
    unchecked function put(key: unknown, value: unknown): unknown;
    unchecked function get(key: unknown): unknown;
}

/// A database kept in two files of the folder `FAKE_DB`: `applied` (the
/// rows of potion_migrations) and `log` (what it was asked).
extern server Fake(): SqlDatabase {
    function start(state: Fake, name: atom): Result<pid<void>, (#already_started, pid<void>)> -> pg.start_link(name);

    export function query(connection: unknown, text: string, params: list<unknown>): Result<SqlRows, SqlError> {
        Store.log(text);
        if (String.contains(text, "boom")) {
            return Error((#check, "boom_check"));
        }
        if (String.contains(text, "1/0")) {
            raise "ERROR 22012 (division_by_zero) division by zero";
        }
        if (String.contains(text, "select name, checksum from potion_migrations")) {
            return Ok(SqlRows(columns: ["name", "checksum"], rows: [(n, c) in Store.rows() -> [n, c]], count: 0));
        }
        if (String.contains(text, "select checksum from potion_migrations where name = $1")) {
            return Ok(SqlRows(columns: ["checksum"], rows: [(n, c) in Store.rows() if [n] == params -> [c]], count: 0));
        }
        if (String.contains(text, "insert into potion_migrations")) {
            erlang.put(#pending, [params, ...Store.pending()]);
        }
        return Ok(SqlRows(columns: [], rows: [], count: 0));
    }

    export function transaction(connection: unknown, work: Fn<unknown, Result<unknown, unknown>>): Result<unknown, unknown> {
        Store.log("begin");
        erlang.put(#pending, []);
        const worked = work((#tx, connection));
        // A deferred constraint fails at the commit.
        const late = Store.late();
        const result: Result<unknown, unknown> = match (worked) {
            Ok(_) if late -> Error((#unique, "late_key")),
            other -> other,
        };
        match (result) {
            Ok(_) -> {
                Store.commit();
                Store.log("commit");
            },
            Error(_) -> Store.log("rollback"),
        };
        return result;
    }
}

module Store {
    function dir(): string -> Env.require("FAKE_DB");

    export function log(text: string) {
        File.append("${dir()}/log", "${text}\n---\n");
    }

    export function pending(): list<unknown> {
        return match (erlang.get(#pending)) {
            (xs: list<unknown>) -> xs,
            _ -> [],
        };
    }

    // Whether the transaction applied a file named `..._late.sql`.
    export function late(): bool {
        for (const p in pending()) {
            const [(name: string), ..._] = p else {
                continue;
            };
            if (String.contains(name, "late")) {
                return true;
            }
        }
        return false;
    }

    export function commit() {
        for (const p in List.reverse(pending())) {
            const [(name: string), (sum: string)] = p else {
                raise "not a row";
            };
            File.append("${dir()}/applied", "${name} ${sum}\n");
        }
    }

    export function rows(): list<(string, string)> {
        const Ok(text) = File.read("${dir()}/applied") else {
            return [];
        };
        return [line in String.split(text, "\n") if line != "" -> pair(line)];
    }

    function pair(line: string): (string, string) {
        const [name, sum] = String.split(line, " ") else {
            raise "bad line";
        };
        return (name, sum);
    }
}

supervisor App {
    Fake() as Db;
}
"##;
    let users = r##"-- The users.
create table users (
    id bigint primary key,
    name text not null default 'a; b'
);

create function touch() returns trigger as $$
begin
    new.name := 'x;y';
    return new;
end;
$$ language plpgsql;
"##;
    let orders = "create table orders (id bigint primary key, user_id bigint not null references users (id));\n";
    let base = out_dir("sql-migrate");
    let dir = base.join("app");
    let db = base.join("db");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("migrations")).unwrap();
    std::fs::create_dir_all(&db).unwrap();
    let toml = "[project]\nname = \"mig\"\n\n[application]\nsupervisor = \"App\"\n\n[sql]\ndialect = \"postgres\"\nschema = \"migrations\"\n";
    std::fs::write(dir.join("potion.toml"), toml).unwrap();
    std::fs::write(dir.join("src/Fake.potion"), fake).unwrap();
    std::fs::write(dir.join("migrations/001_users.sql"), users).unwrap();
    std::fs::write(dir.join("migrations/002_orders.sql"), orders).unwrap();
    let migrate = || {
        let o = Command::new(env!("CARGO_BIN_EXE_potion")).arg("migrate").current_dir(&dir).env("FAKE_DB", &db).stdin(std::process::Stdio::null()).output().unwrap();
        let _ = std::fs::remove_file(dir.join("erl_crash.dump"));
        (o.status.code(), String::from_utf8_lossy(&o.stdout).to_string(), String::from_utf8_lossy(&o.stderr).to_string())
    };
    let log = || std::fs::read_to_string(db.join("log")).unwrap_or_default();
    let applied = || std::fs::read_to_string(db.join("applied")).unwrap_or_default();

    // Both files, in order, each in its transaction; a statement at a time,
    // strings and `$$` bodies whole, comments and `;`s left out.
    let (code, stdout, stderr) = migrate();
    assert_eq!(code, Some(0), "{stdout}{stderr}");
    assert_eq!(stdout, "applied 001_users.sql\napplied 002_orders.sql\n`App.Db` is up to date (2 files applied)\n");
    let asked: Vec<String> = log().split("\n---\n").map(String::from).collect();
    assert_eq!(asked[0], "create table if not exists potion_migrations (name text primary key, checksum text not null, applied_at timestamptz not null default now())");
    assert_eq!(asked[1..6], ["select name, checksum from potion_migrations", "begin", "lock table potion_migrations in exclusive mode", "select checksum from potion_migrations where name = $1", "create table users (\n    id bigint primary key,\n    name text not null default 'a; b'\n)"]);
    assert!(asked[6].starts_with("create function touch() returns trigger as $$\nbegin\n    new.name := 'x;y';") && asked[6].ends_with("$$ language plpgsql"), "{}", asked[6]);
    assert_eq!(asked[7..10], ["insert into potion_migrations (name, checksum) values ($1, $2)", "commit", "begin"]);
    let rows = applied();
    assert!(rows.starts_with("001_users.sql ") && rows.contains("\n002_orders.sql ") && rows.lines().count() == 2, "{rows}");
    // Nothing new.
    let (code, stdout, _) = migrate();
    assert_eq!((code, stdout.as_str()), (Some(0), "`App.Db` is up to date\n"));

    // A file changed after it was applied: nothing is applied.
    std::fs::write(dir.join("migrations/002_orders.sql"), format!("{orders}-- more\n")).unwrap();
    std::fs::write(dir.join("migrations/003_more.sql"), "create table more (id int);\n").unwrap();
    let (code, _, stderr) = migrate();
    assert_eq!(code, Some(1));
    assert_eq!(stderr, "error: 002_orders.sql was applied to `App.Db` and changed since. A migration stays as it was applied: undo the change, and put it in a new file\n");
    assert_eq!(applied(), rows);
    std::fs::write(dir.join("migrations/002_orders.sql"), orders).unwrap();

    // A statement that fails: its file is rolled back, the files before it stay.
    std::fs::write(dir.join("migrations/004_boom.sql"), "create table boom (id int);\n").unwrap();
    let (code, stdout, stderr) = migrate();
    assert_eq!(code, Some(1));
    assert_eq!(stdout, "applied 003_more.sql\n");
    assert_eq!(stderr, "error: 004_boom.sql, line 1: the check constraint boom_check failed. Nothing of 004_boom.sql was applied\n");
    assert!(log().ends_with("create table boom (id int)\n---\nrollback\n---\n"), "{}", log());
    assert_eq!(applied().lines().count(), 3);
    // A failure that is no constraint (the package raises): the same.
    std::fs::write(dir.join("migrations/004_boom.sql"), "create table half (id int);\n\nselect 1/0;\n").unwrap();
    let (code, stdout, stderr) = migrate();
    assert_eq!((code, stdout.as_str()), (Some(1), ""));
    assert_eq!(stderr, "error: 004_boom.sql, line 3: ERROR 22012 (division_by_zero) division by zero. Nothing of 004_boom.sql was applied\n");
    assert!(log().ends_with("select 1/0\n---\nrollback\n---\n"), "{}", log());
    std::fs::remove_file(dir.join("migrations/004_boom.sql")).unwrap();
    // A constraint that fails at the commit.
    std::fs::write(dir.join("migrations/004_late.sql"), "create table late (id int);\n").unwrap();
    let (code, _, stderr) = migrate();
    assert_eq!(code, Some(1));
    assert_eq!(stderr, "error: 004_late.sql: the unique constraint late_key failed at the commit. Nothing of 004_late.sql was applied\n");
    assert_eq!(applied().lines().count(), 3);
    // A file cannot end its transaction: an error when it is built.
    std::fs::write(dir.join("migrations/004_late.sql"), "create table a (id int);\nCOMMIT;\nselect 1/0;\n").unwrap();
    let (code, _, stderr) = migrate();
    assert_eq!(code, Some(1));
    assert!(stderr.contains("`commit` in a schema file: `potion migrate` runs each file in a transaction of its own") && stderr.contains("004_late.sql:2:1"), "{stderr}");
    std::fs::remove_file(dir.join("migrations/004_late.sql")).unwrap();

    // A package's own transaction for migrations (one without a time limit).
    let own = fake.replace("    export function transaction(", "    export function migration_transaction(connection: unknown, work: Fn<unknown, Result<unknown, unknown>>): Result<unknown, unknown> {\n        Store.log(\"no time limit\");\n        return transaction(connection, work);\n    }\n\n    export function transaction(");
    std::fs::write(dir.join("src/Fake.potion"), &own).unwrap();
    std::fs::write(dir.join("migrations/005_long.sql"), "create table long (id int);\n").unwrap();
    let (code, stdout, stderr) = migrate();
    assert_eq!((code, stdout.as_str()), (Some(0), "applied 005_long.sql\n`App.Db` is up to date (1 file applied)\n"), "{stderr}");
    assert!(log().ends_with("select name, checksum from potion_migrations\n---\nno time limit\n---\nbegin\n---\nlock table potion_migrations in exclusive mode\n---\nselect checksum from potion_migrations where name = $1\n---\ncreate table long (id int)\n---\ninsert into potion_migrations (name, checksum) values ($1, $2)\n---\ncommit\n---\n"), "{}", log());

    // The program's `extern sql` types, for a database package.
    std::fs::write(dir.join("src/Types.potion"), "extern sql {\n    type geometry;\n    type inet as string;\n}\n\nmodule Types {\n    export function all(): list<(string, atom)> -> Sql.declared_types();\n}\n").unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_potion")).args(["run", "Types", "all"]).current_dir(&dir).env("FAKE_DB", &db).stdin(std::process::Stdio::null()).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&o.stdout), "[{<<\"geometry\">>,bytes},{<<\"inet\">>,string}]\n", "{}", String::from_utf8_lossy(&o.stderr));
    std::fs::remove_file(dir.join("src/Types.potion")).unwrap();

    // Two database entries: `migrate.database` names one.
    std::fs::write(dir.join("src/Fake.potion"), fake.replace("    Fake() as Db;\n", "    Fake() as Db;\n    Fake() as Reports;\n")).unwrap();
    let (code, _, stderr) = migrate();
    assert_eq!(code, Some(1));
    assert!(stderr.contains("the supervisors have several database entries (`App.Db`, `App.Reports`): name the one to apply the schema to with `migrate.database = \"App.Db\"` under [sql] in potion.toml"), "{stderr}");
    std::fs::write(dir.join("potion.toml"), format!("{toml}migrate.database = \"App.Reports\"\n")).unwrap();
    let (code, stdout, stderr) = migrate();
    assert_eq!((code, stdout.as_str()), (Some(0), "`App.Reports` is up to date\n"), "{stderr}");
    std::fs::write(dir.join("potion.toml"), format!("{toml}migrate.database = \"App.Nope\"\n")).unwrap();
    let (code, _, stderr) = migrate();
    assert_eq!(code, Some(1));
    assert!(stderr.contains("[sql] `migrate.database = \"App.Nope\"`: there is no database entry `App.Nope` (there is `App.Db`, `App.Reports`)"), "{stderr}");

    // No database entry.
    std::fs::write(dir.join("potion.toml"), toml).unwrap();
    std::fs::write(dir.join("src/Fake.potion"), format!("{}server Idle(n: int = 0) {{\n    export call get(s: Idle): int -> s.n;\n}}\n", fake.replace("    Fake() as Db;\n", "    Idle();\n"))).unwrap();
    let (code, _, stderr) = migrate();
    assert_eq!(code, Some(1));
    assert!(stderr.contains("no supervisor has a database entry to apply the schema to"), "{stderr}");

    // Only for a project with [sql].
    std::fs::write(dir.join("potion.toml"), "[project]\nname = \"mig\"\n").unwrap();
    let (code, _, stderr) = migrate();
    assert_eq!(code, Some(1));
    assert!(stderr.contains("`migrate` applies the schema of a potion.toml with [sql] to its database"), "{stderr}");
}

#[test]
fn sql_database_calls() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // A database package's extern server, faked: canned rows, and what it
    // was asked kept in the process.
    let fake = r#"extern module pg {
    unchecked function start_link(scope: atom): Result<pid<void>, (#already_started, pid<void>)>;
}
extern module erlang {
    unchecked function put(key: unknown, value: unknown): unknown;
    unchecked function get(key: unknown): unknown;
}

/// A database that answers from canned rows, and keeps in the process
/// what it was asked.
extern server Fake(): SqlDatabase {
    function start(state: Fake, name: atom): Result<pid<void>, (#already_started, pid<void>)> -> pg.start_link(name);

    export function query(connection: unknown, text: string, params: list<unknown>): Result<SqlRows, SqlError> {
        erlang.put(#asked, [(connection, text, params), ...Log.asked()]);
        if (String.contains(text, "insert")) {
            return Error((#unique, "users_email_key"));
        }
        if (String.contains(text, "update")) {
            return Ok(SqlRows(columns: [], rows: [], count: 3));
        }
        if (String.contains(text, "count(")) {
            return Ok(SqlRows(columns: ["count"], rows: [[2]], count: 1));
        }
        if (String.contains(text, "nme")) {
            return Ok(SqlRows(columns: ["id", "nme"], rows: [[1, "Ada"]], count: 1));
        }
        if (String.contains(text, "from things")) {
            return Ok(SqlRows(
                columns: ["id", "day", "at", "doc", "tags", "raw", "price", "ok", "spot", "shape"],
                rows: [[7, Date(2026, 12, 25), DateTime(unix_ms: 1000), "doc", ["a", "b"], bytes[u8(1), u8(2)], 1.5, true, bytes[u8(9)], bytes[u8(8)]]],
                count: 1
            ));
        }
        if (String.contains(text, "where false")) {
            return Ok(SqlRows(columns: ["id", "name", "email", "tier"], rows: [], count: 0));
        }
        const email = params == ["Bad"] ? "nope" : "ada@example.com";
        return Ok(SqlRows(columns: ["id", "name", "email", "tier"], rows: [[1, "Ada", email, "pro"], [2, "Bob", #none, "free"]], count: 2));
    }

    export function transaction(connection: unknown, work: Fn<unknown, Result<unknown, unknown>>): Result<unknown, unknown> {
        const result = work((#tx, connection));
        match (result) {
            (#error, _) -> erlang.put(#rolled_back, true),
            _ -> #ok,
        };
        return result;
    }
}

module Log {
    export function asked(): list<unknown> {
        return match (erlang.get(#asked)) {
            (xs: list<unknown>) -> xs,
            _ -> [],
        };
    }

    export function rolled_back(): bool -> erlang.get(#rolled_back) == true;

    /// The connection the last query went through.
    export function through(): string {
        return match (asked()) {
            [((#tx, _), _, _), ..._] -> "tx",
            [(_, _, _), ..._] -> "pool",
            _ -> "none",
        };
    }
}
"#;
    let shop = r#"struct Email(text: string): SqlValue<string> {
    export function to_sql(e: Email): string -> e.text;
    export function from_sql(raw: string): Result<Email, string> ->
        String.contains(raw, "@") ? Ok(Email(raw)) : Error("not an email: ${raw}");
}

struct User(id: int, name: string, email: Option<Email>, tier: #free | #pro, note: string = "-");

supervisor App {
    Fake() as Db;
}

module Shop {
    function show(u: User): string {
        const email = match (u.email) {
            Ok(e) -> e.text,
            #none -> "none",
        };
        return "${u.id} ${u.name} ${email} ${u.tier} ${u.note}";
    }

    function line(r: Result<string, SqlError>) {
        match (r) {
            Ok(text) -> IO.println(text),
            Error((kind, text)) -> IO.println("error ${kind} ${text}"),
        };
    }

    function users(name: string): Result<string, SqlError> {
        const users = App.Db.all<User>(sql"select id, name, email, tier from users where name <> ${name}")?;
        return Ok(String.join(List.map(users, show), ", "));
    }

    export function demo() {
        App.start();
        line(users("Zed"));
        line(users("Bad"));
        line(Result.map(App.Db.one<int>(sql"select count(*) from users"), (n) -> "count ${Option.unwrap_or(n, 0)}"));
        line(Result.map(App.Db.run(sql"update users set age = age + 1 returning seen"), (n) -> "updated ${n}"));
        line(Result.map(App.Db.run(sql"insert into users (name, age) values (${"Cy"}, 3)"), (n) -> "inserted ${n}"));
        line(Result.map(App.Db.all<User>(unchecked sql"select id, nme from users"), (us) -> "${List.length(us)}"));
        const done = App.Db.transaction((tx): Result<int, SqlError> -> {
            const n = tx.run(sql"update users set age = age + 1")?;
            IO.println("inside: ${Log.through()}");
            const m = App.Db.run(sql"update users set age = age + 1")?;
            IO.println("App.Db inside: ${Log.through()}");
            return Ok(n + m);
        });
        line(Result.map(done, (n) -> "transaction ${n}"));
        App.Db.run(sql"update users set age = age + 1");
        IO.println("after: ${Log.through()}");
        const failed = App.Db.transaction((tx): Result<int, string> -> {
            tx.run(sql"update users set age = age + 1");
            return Error("no stock");
        });
        const why = match (failed) {
            Error((text: string)) -> text,
            Error((kind, text)) -> "${kind} ${text}",
            Ok(_) -> "ok",
        };
        IO.println("${why}, rolled back: ${Log.rolled_back()}");
        match (try App.Db.one<User>(sql"select id, name, email, tier from users")) {
            Ok(_) -> IO.println("one row"),
            Error((_, text)) -> IO.println(text),
        };
        const boom = try App.Db.transaction((tx): Result<int, SqlError> -> {
            tx.run(sql"update users set age = age + 1");
            raise "boom";
        });
        App.Db.run(sql"update users set age = age + 1");
        const raised = match (boom) {
            Error((_, text)) -> text,
            Ok(_) -> "no raise",
        };
        IO.println("${raised}, then: ${Log.through()}");
        const nested = App.Db.transaction((tx): Result<int, SqlError> -> {
            const n = tx.transaction((inner) -> inner.run(sql"update users set age = age + 1"))?;
            const m = App.Db.run(sql"update users set age = age + 1")?;
            return Ok(n + m);
        });
        line(Result.map(nested, (n) -> "nested ${n}, then: ${Log.through()}"));
        match (Things.all()) {
            Ok([t]) -> IO.println("${t.id} ${t.day.year} ${t.at.unix_ms} ${List.length(t.tags)} ${Bytes.size(t.raw)} ${t.price} ${t.ok} ${Bytes.size(t.spot.b)} ${Bytes.size(t.shape.b)}"),
            Ok(_) -> IO.println("other rows"),
            Error((kind, why)) -> IO.println("error ${kind} ${why}"),
        };
        line(Result.map(App.Db.one<User>(Things.query()), (u) -> match (u) {
            #none -> "no row",
            Ok(_) -> "a row",
        }));
        line(Result.map(Things.first(App.Db, Things.query(), 0), (n) -> "generic ${n}"));
        line(Result.map(App.Db.all<User>(Things.query()), (us) -> "${List.length(us)} users"));
    }
}
"#;
    let things = r#"struct Point(b: bytes): SqlValue<bytes> {
    export function to_sql(p: Point): bytes -> p.b;
    export function from_sql(raw: bytes): Result<Point, string> -> Ok(Point(raw));
}

struct Line(b: bytes): SqlValue<bytes> {
    export function to_sql(l: Line): bytes -> l.b;
    export function from_sql(raw: bytes): Result<Line, string> -> Ok(Line(raw));
}

extern sql {
    type geometry;
    type geometry(Point) as Point;
    type geometry(LineString) as Line;
}

struct Thing(id: int, day: Date, at: DateTime, doc: Json, tags: list<string>, raw: bytes, price: float, ok: bool, spot: Point, shape: Line);

module Things {
    export function all(): Result<list<Thing>, SqlError> {
        return App.Db.all<Thing>(sql"select id, day, at, doc, tags, raw, price, ok, spot, shape from things");
    }

    export function query(): Sql {
        return sql"select id, name, email, tier from users where false";
    }

    /// A generic function runs a concrete row type.
    export function first<T>(db: server<Fake>, q: Sql, fallback: T): Result<int, SqlError> {
        const n = db.one<int>(sql"select count(*) from users")?;
        return Ok(Option.unwrap_or(n, 0));
    }
}
"#;
    // Code that takes any database, as a package's does: `App.Db` is a
    // `SqlDatabase` wherever a value goes.
    let any = r#"struct Names(db: SqlDatabase, label: string = "names") {
    export function count(n: Names): Result<int, SqlError> {
        const found = n.db.one<int>(sql"select count(*) from users")?;
        return Ok(found ?? 0);
    }

    export function age(n: Names): Result<int, SqlError | string> -> n.db.transaction((tx): Result<int, SqlError | string> -> {
        const own = tx.run(sql"update users set age = age + 1")?;
        IO.println("inside: ${Log.through()}");
        const other = App.Db.run(sql"update users set age = age + 1")?;
        IO.println("App.Db inside: ${Log.through()}");
        return more(tx, own + other);
    });

    function more(db: SqlDatabase, n: int): Result<int, string> -> n > 0 ? Ok(n) : Error("none");
}



module AnyDb {
    function show(r: Result<int, SqlError | string>): string -> match (r) {
        Ok(n) -> "${n}",
        Error((text: string)) -> text,
        Error((kind, text)) -> "${kind} ${text}",
    };

    function counts(dbs: list<SqlDatabase>): string -> String.join([db in dbs -> show(Names(db).count())], " ");

    function maybe(db: Option<SqlDatabase>): string -> match (db) {
        Ok(d) -> show(Names(d).count()),
        #none -> "no database",
    };

    function pick(slot: #here | (#db, SqlDatabase)): string -> match (slot) {
        (#db, db) -> show(db.run(sql"update users set age = 1")),
        #here -> "here",
    };

    function rows(db: SqlDatabase): string -> match (db.all<User>(sql"select id, name, email, tier from users where name <> ${"Zed"}")) {
        Ok(users) -> String.join([u in users -> u.name], ","),
        Error((kind, text)) -> "${kind} ${text}",
    };

    export function demo() {
        App.start();
        IO.println(show(Names(App.Db).count()));
        IO.println(show(Names(App.Db).age()));
        const servers = [App.Db, App.Db];
        IO.println(counts(servers));
        IO.println(counts([App.Db]));
        const one: Option<server<Fake>> = Ok(App.Db);
        IO.println("${maybe(one)}, ${maybe(#none)}");
        IO.println("${pick((#db, App.Db))}, ${pick(#here)}");
        const by_name: map<string, SqlDatabase> = {"main": App.Db, "alone": Fake.start()};
        for (const (name, db) in by_name) {
            IO.println("${name}: ${rows(db)}");
        }
        const found = App.Db == Names(App.Db).db ? "same" : "other";
        IO.println(found);
    }

    export function early(): string -> match (try Names(App.Db).count()) {
        Ok(_) -> "ran",
        Error((_, text)) -> text,
    };
}
"#;
    let project = out_dir("sql-database");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(project.join("potion.toml"), "[project]\nname = \"shop\"\nversion = \"0.1.0\"\n\n[sql]\ndialect = \"postgres\"\nschema = \"schema.sql\"\n").unwrap();
    std::fs::write(project.join("schema.sql"), r#"create type tier as enum ('free', 'pro');
create table users (
    id bigint generated always as identity primary key,
    name text not null,
    email text,
    age int not null,
    tier tier not null default 'free',
    seen timestamp
);
create table things (
    id bigint primary key,
    day date not null,
    at timestamptz not null,
    doc jsonb not null,
    tags text[] not null,
    raw bytea not null,
    price double precision not null,
    ok boolean not null,
    spot geometry(Point, 4326) not null,
    shape geometry not null
);
"#).unwrap();
    std::fs::write(project.join("src/Fake.potion"), fake).unwrap();
    std::fs::write(project.join("src/Shop.potion"), shop).unwrap();
    std::fs::write(project.join("src/Things.potion"), things).unwrap();
    std::fs::write(project.join("src/AnyDb.potion"), any).unwrap();
    let potion = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_potion")).args(args).current_dir(&project).stdin(std::process::Stdio::null()).output().unwrap();
        (out.status.code(), String::from_utf8_lossy(&out.stdout).to_string(), String::from_utf8_lossy(&out.stderr).to_string())
    };
    let (code, stdout, stderr) = potion(&["run", "Shop", "demo"]);
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(
        stdout,
        "1 Ada ada@example.com pro -, 2 Bob none free -\n\
         error read column `email`: not an email: nope\n\
         count 2\n\
         updated 3\n\
         error unique users_email_key\n\
         error read the query gives no column `name`\n\
         inside: tx\n\
         App.Db inside: tx\n\
         transaction 6\n\
         after: pool\n\
         no stock, rolled back: true\n\
         `one` takes a query that gives at most one row, and this one gave 2: add a `limit 1`, or use `all`\n\
         boom, then: pool\n\
         nested 6, then: tx\n\
         7 2026 1000 2 2 1.5 true 1 1\n\
         no row\n\
         generic 2\n\
         0 users\n\
         ok\n"
    );
    let (code, stdout, stderr) = potion(&["run", "AnyDb", "demo"]);
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(
        stdout,
        "2\ninside: tx\nApp.Db inside: tx\n6\n2 2\n2\n2, no database\n3, here\nalone: Ada,Bob\nmain: Ada,Bob\nsame\nok\n"
    );
    let (_, stdout, stderr) = potion(&["run", "AnyDb", "early"]);
    assert!(stdout.contains("no database runs under the name `Potion.App.Db`"), "{stdout}{stderr}");
    // What the call reads each row as, against the query's columns.
    let check = |source: &str| {
        std::fs::write(project.join("src/T.potion"), source).unwrap();
        let (code, _, stderr) = potion(&["check"]);
        let _ = std::fs::remove_file(project.join("src/T.potion"));
        (code, stderr)
    };
    let returning = |body: &str| {
        format!("struct Few(id: int);\nstruct Bad(id: string);\nstruct Two(id: int, name: string);\nstruct Tiers(tier: #free);\nmodule T {{\n    export function t(): unknown {{\n        return {body};\n    }}\n}}\n")
    };
    for (body, message) in [
        ("App.Db.all<User>(sql\"select id, name from users\")", "this query gives no column `email` for the field `email` of `User` (it gives `id`, `name`): name one so, as in `... as email`, or give the field a default"),
        ("App.Db.all<Few>(sql\"select u.id, v.id from users u, users v\")", "this query gives 2 columns named `id`, which the field `id` of `Few` is read from"),
        ("App.Db.all<Bad>(sql\"select id from users\")", "the field `id` of `Bad` cannot be read from this query's column `id`: it is `int` in Potion"),
        ("App.Db.all<Two>(sql\"select id, email as name from users\")", "the field `name` of `Two` cannot be read from this query's column `name`: it can be NULL, so it is read as an `Option<string>`"),
        ("App.Db.all<Tiers>(sql\"select tier from users\")", "`#pro` is a value of the enum `tier` that the field does not take"),
        ("App.Db.one<string>(sql\"select id, name from users\")", "A `string` is read from a row of one column, and this query gives 2 (it gives `id`, `name`)"),
        ("App.Db.one<int>(sql\"select seen from users\")", "this query's column `seen` cannot be read as an `int`: a `timestamp` without a time zone has no Potion type yet"),
        ("App.Db.all(sql\"select id from users\")", "give the type of a row: `App.Db.all<User>(sql\"...\")`"),
        ("App.Db.run<int>(sql\"select id from users\")", "`run` takes no type arguments"),
        ("App.Db.all<map<string, int>>(sql\"select id from users\")", "a row cannot be read as a `map<string, int>`"),
        ("App.Db.all<atom>(sql\"select tier from users\")", "an `atom` could be any name"),
        ("App.Db.all<SqlValue<string>>(sql\"select name from users\")", "a `SqlValue<string>` may be any struct"),
        ("App.Db.query(\"select 1\", [])", "`query` is what the database's package gives the calls that run queries: run a `sql\"...\"` with `all<T>`, `one<T>` or `run`"),
        ("Names(App.Db).db.all<Bad>(sql\"select id from users\")", "the field `id` of `Bad` cannot be read from this query's column `id`: it is `int` in Potion"),
        ("(d: SqlDatabase) -> d.query(\"select 1\", [])", "`query` is what the database's package gives the calls that run queries"),
        ("(d: SqlDatabase) -> d.migration_transaction(d)", "a `SqlDatabase` has no function `migration_transaction` for a program (it has: `all`, `one`, `run`, `transaction`)"),
        ("(d: Names) -> d.db.one(sql\"select id from users\")", "give the type of a row: `d.db.one<User>(sql\"...\")`"),
        ("Names(3)", "expected `SqlDatabase`, found `int`"),
        ("App.Db.all<Line>(sql\"select spot from things\")", "this query's column `spot` cannot be read as a `Line`: it is `bytes` in Potion, or `Point`, as `extern sql` declares it"),
    ] {
        let (code, stderr) = check(&returning(body));
        assert_eq!(code, Some(1), "{body}: {stderr}");
        assert!(stderr.contains(message) && stderr.contains("T.potion:"), "{body}: {stderr}");
    }
    // A row type is concrete.
    let (code, stderr) = check("module T {\n    export function g<T>(db: server<Fake>, x: T): unknown -> db.all<T>(sql\"select id from users\");\n}\n");
    assert_eq!(code, Some(1));
    assert!(stderr.contains("a row cannot be read as a `T`, which may be any type"), "{stderr}");
    // A plain `geometry` column takes each struct declared for the type.
    // Columns no call reads need no Potion type; nor do those of an
    // `unchecked` query, read when the program runs.
    for body in ["App.Db.all<Point>(sql\"select shape from things\")", "App.Db.all<Line>(sql\"select shape from things\")", "App.Db.run(sql\"update users set age = 1 returning seen\")", "App.Db.all<Few>(sql\"select id, seen from users\")", "App.Db.all<Few>(unchecked sql\"select id, nme from users\")"] {
        let (code, stderr) = check(&returning(body));
        assert_eq!(code, Some(0), "{body}: {stderr}");
    }
    // Who implements `SqlDatabase`, and what its server exports.
    let server = "extern module pg {\n    unchecked function start_link(scope: atom): Result<pid<void>, (#already_started, pid<void>)>;\n}\n";
    let database = |extra: &str| {
        format!(
            "{server}extern server Other(): SqlDatabase {{\n    function start(state: Other, name: atom): Result<pid<void>, (#already_started, pid<void>)> -> pg.start_link(name);\n    export function query(connection: unknown, text: string, params: list<unknown>): Result<SqlRows, SqlError> -> Ok(SqlRows(columns: [], rows: [], count: 0));\n    export function transaction(connection: unknown, work: Fn<unknown, Result<unknown, unknown>>): Result<unknown, unknown> -> work(connection);\n{extra}}}\n"
        )
    };
    let (code, stderr) = check(&database(""));
    assert_eq!(code, Some(0), "{stderr}");
    for (source, message) in [
        (database("    export function all(db: atom): int -> 1;\n"), "`Other` implements `SqlDatabase`, which gives it `all` (`App.Db.all(...)`): give this function another name"),
        (database("").replace("    export function transaction(connection: unknown, work: Fn<unknown, Result<unknown, unknown>>): Result<unknown, unknown> -> work(connection);\n", ""), "`Other` implements `SqlDatabase`, so it writes"),
        (database("").replace("query(connection: unknown,", "query(connection: atom,"), "`query` implements `SqlDatabase`, so its signature is"),
        ("struct NotADb(n: int): SqlDatabase {\n    export function query(connection: unknown, text: string, params: list<unknown>): Result<SqlRows, SqlError> -> Ok(SqlRows(columns: [], rows: [], count: 0));\n    export function transaction(connection: unknown, work: Fn<unknown, Result<unknown, unknown>>): Result<unknown, unknown> -> work(connection);\n}\n".to_string(), "`SqlDatabase` is implemented by an extern server, a package's pool of connections, and `NotADb` is a struct"),
        (format!("{server}extern server Pg(): Iterable<int> {{\n    function start(state: Pg, name: atom): Result<pid<void>, (#already_started, pid<void>)> -> pg.start_link(name);\n}}\n"), "an extern server implements no interface but `SqlDatabase` yet"),
        ("struct SqlRows(n: int);\n".to_string(), "`SqlRows` is the lib's struct of the rows a database gives (lib/SqlRows.potion): give this struct another name"),
        ("interface SqlDatabase for T {\n    function f(x: T): int;\n}\n".to_string(), "`SqlDatabase` is the lib's interface of a database"),
    ] {
        let (code, stderr) = check(&source);
        assert_eq!(code, Some(1), "{source}: {stderr}");
        assert!(stderr.contains(message), "{source}: {stderr}");
    }
}

#[test]
fn sql_struct_types() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("sql_struct_types");
    std::fs::create_dir_all(&dir).unwrap();
    let schema = "create extension if not exists postgis;\ncreate domain email as text;\ncreate table places (id int primary key, at geometry(Point, 4326) not null, area geometry(Polygon), shape geometry, owner email);\n";
    let options = potion::Options {
        sql: Some(potion::sql::Setup { dialect: "postgres".into(), files: vec![(PathBuf::from("schema.sql"), schema.to_string())], database: None }),
        ..Default::default()
    };
    // The structs of a type are named as their file means them: `Point`
    // in namespace `Geo`, and a full name in a file of extern declarations.
    let geo = r#"namespace Geo;

struct Point(lon: float, lat: float): SqlValue<bytes> {
    export function to_sql(p: Point): bytes -> String.to_bytes("POINT(${p.lon} ${p.lat})");
    export function from_sql(raw: bytes): Result<Point, string> -> Error("not read yet");
}

struct Polygon(points: list<Point>): SqlValue<bytes> {
    export function to_sql(p: Polygon): bytes -> String.to_bytes("POLYGON");
    export function from_sql(raw: bytes): Result<Polygon, string> -> Error("not read yet");
}

extern sql {
    type geometry;
    type geometry(Point) as Point;
    type geometry(Polygon) as Polygon;
}
"#;
    let sql = "extern sql {\n    type email as Shop.Email;\n}\n";
    let shop = r#"namespace Shop;

struct Email(text: string): SqlValue<string> {
    export function to_sql(e: Email): string -> String.lower(e.text);
    export function from_sql(raw: string): Result<Email, string> -> Ok(Email(raw));
}

module Places {
    export function add(id: int, at: Geo.Point, area: Option<Geo.Polygon>, owner: Email): Sql {
        return sql"insert into places (id, at, area, shape, owner) values (${id}, ${at}, ${area}, ${at}, ${owner})";
    }

    export function owned(owner: string, raw: bytes): Sql {
        return sql"select id from places where owner = ${owner} or shape = ${raw}";
    }

    export function text(q: Sql): string -> Sql.text(q);
}
"#;
    let files = [("Geo.potion", geo), ("Sql.potion", sql), ("Shop.potion", shop)];
    build_files(&files, &options, &dir);
    assert_erlang(
        &dir,
        &[
            // Each goes in as its `to_sql` gives it.
            r#"'Potion.sql@':params('Potion.Shop.Places':add(1, 'Potion.Geo.Point':'$potion_new'(1.5, 2.5), none, 'Potion.Shop.Email':'$potion_new'(<<"A@B">>))) =:= [1, <<"POINT(1.5 2.5)">>, none, <<"POINT(1.5 2.5)">>, <<"a@b">>]"#,
            r#"'Potion.sql@':params('Potion.Shop.Places':add(2, 'Potion.Geo.Point':'$potion_new'(0.0, 0.0), {ok, 'Potion.Geo.Polygon':'$potion_new'([])}, 'Potion.Shop.Email':'$potion_new'(<<"x">>))) =:= [2, <<"POINT(0.0 0.0)">>, <<"POLYGON">>, <<"POINT(0.0 0.0)">>, <<"x">>]"#,
            // The stored forms fit too.
            r#"'Potion.sql@':params('Potion.Shop.Places':owned(<<"o">>, <<1>>)) =:= [<<"o">>, <<1>>]"#,
        ],
    );

    // Errors, at their place.
    let error = |extra: &[(&str, &str)]| {
        let mut all: Vec<(PathBuf, String)> = files.iter().map(|(p, s)| (PathBuf::from(p), s.to_string())).collect();
        for (p, s) in extra {
            match all.iter_mut().find(|(q, _)| q == Path::new(p)) {
                Some(f) => f.1 = s.to_string(),
                None => all.push((PathBuf::from(p), s.to_string())),
            }
        }
        match potion::compile_sources_with(all, &[], &options) {
            Ok(_) => panic!("expected an error: {extra:?}"),
            Err(e) => (e.path.display().to_string(), e.error.span.line, e.error.message),
        }
    };
    let query = |body: &str| format!("namespace Shop;\n\nstruct Email(text: string): SqlValue<string> {{\n    export function to_sql(e: Email): string -> e.text;\n    export function from_sql(raw: string): Result<Email, string> -> Ok(Email(raw));\n}}\n\nmodule Places {{\n    {body}\n}}\n");
    let (path, line, message) = error(&[("Shop.potion", &query("export function f(p: Geo.Polygon): Sql -> sql\"update places set at = ${p}\";"))]);
    assert_eq!((path.as_str(), line), ("Shop.potion", 9), "{message}");
    assert!(
        message.contains("this parameter is `Geo.Polygon`, which goes in as `bytes` (its `to_sql`), and here the query wants `geometry(Point, 4326)`, which is `Point` in Potion (or `bytes`, as it is stored)"),
        "{message}"
    );
    let (_, _, message) = error(&[("Shop.potion", &query("export function f(e: Email): Sql -> sql\"update places set shape = ${e}\";"))]);
    assert!(message.contains("here the query wants `geometry`, which is `Point` or `Polygon` in Potion (or `bytes`, as it is stored)"), "{message}");
    let (_, _, message) = error(&[("Shop.potion", &query("export function f(): Sql -> sql\"update places set owner = ${Geo.Point(1.0, 2.0)}\";"))]);
    assert!(message.contains("here the query wants `email`, which is `Email` in Potion (or `string`, as it is stored)"), "{message}");
    // A struct name as the file means it: in a file of extern
    // declarations, the full name.
    let (path, line, message) = error(&[("Sql.potion", "extern sql {\n    type email as Email;\n}\n")]);
    assert_eq!((path.as_str(), line), ("Sql.potion", 2), "{message}");
    assert!(message.contains("unknown type `Email`"), "{message}");
    // A declaration's error, in its own file.
    let (path, line, message) = error(&[("Sql.potion", "extern sql {\n    type email as Shop.Email;\n    type geometry(Point) as Geo.Polygon;\n}\n")]);
    assert_eq!((path.as_str(), line), ("Sql.potion", 3), "{message}");
    assert!(message.contains("the SQL type `geometry(Point)` is declared twice: also in Geo.potion:15"), "{message}");
    let (path, line, message) = error(&[("Sql.potion", "extern sql {\n    type email as Shop.Email;\n    type geometry(LineString) as Shop.Email;\n}\n")]);
    assert_eq!((path.as_str(), line), ("Sql.potion", 3), "{message}");
    assert!(message.contains("`Email` is stored as `string` (its `SqlValue<string>`), and `geometry` as `bytes`"), "{message}");
    let (path, line, message) = error(&[("Sql.potion", "extern sql {\n    type email as Date;\n}\n")]);
    assert_eq!((path.as_str(), line), ("Sql.potion", 2), "{message}");
    assert!(message.contains("`Date` does not implement `SqlValue`, which gives what a column stores"), "{message}");
    // Through a `use` line of a part of a `partial` declaration, which
    // counts for its own file only (a project on disk).
    let project = dir.join("parts");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(project.join("potion.toml"), "[project]\nname = \"parts\"\nversion = \"0.1.0\"\n\n[sql]\ndialect = \"postgres\"\nschema = \"schema.sql\"\n").unwrap();
    std::fs::write(project.join("schema.sql"), "create domain email as text;\ncreate table users (id bigint primary key, owner email);\n").unwrap();
    std::fs::write(
        project.join("src/Shop.potion"),
        "namespace Shop;\n\nstruct Email(text: string): SqlValue<string> {\n    export function to_sql(e: Email): string -> e.text;\n    export function from_sql(raw: string): Result<Email, string> -> Ok(Email(raw));\n}\n",
    )
    .unwrap();
    std::fs::write(project.join("src/Decl.potion"), "partial module Decl {\n    export function f(e: Shop.Email): Sql -> sql\"update users set owner = ${e}\";\n}\n").unwrap();
    let part = |uses: &str| format!("{uses}partial module Decl {{\n    export function g(): int -> 2;\n}}\n\nextern sql {{\n    type email as Email;\n}}\n");
    std::fs::write(project.join("src/Decl.sql.potion"), part("use Shop;\n\n")).unwrap();
    let check = |dir: &Path| {
        let out = Command::new(env!("CARGO_BIN_EXE_potion")).arg("check").current_dir(dir).stdin(std::process::Stdio::null()).output().unwrap();
        (out.status.code(), String::from_utf8_lossy(&out.stderr).to_string())
    };
    let (code, stderr) = check(&project);
    assert_eq!(code, Some(0), "{stderr}");
    std::fs::write(project.join("src/Decl.potion"), "partial module Decl {\n    export function f(n: int): Sql -> sql\"update users set owner = ${n}\";\n}\n").unwrap();
    let (code, stderr) = check(&project);
    assert_eq!(code, Some(1));
    assert!(stderr.contains("here the query wants `email`, which is `Email` in Potion (or `string`, as it is stored)") && stderr.contains("Decl.potion:2:"), "{stderr}");
    std::fs::write(project.join("src/Decl.sql.potion"), part("")).unwrap();
    let (code, stderr) = check(&project);
    assert_eq!(code, Some(1));
    assert!(stderr.contains("unknown type `Email`") && stderr.contains("Decl.sql.potion:6:5"), "{stderr}");
}

#[test]
fn lib_numbers() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let example = read_example("numbers/Numbers.potion");
    // Each function twice: on the BEAM, and (`pure`) in native code.
    let twins = r#"module Twins {
    export function extremes(xs: list<int | float>): (Option<int | float>, Option<int | float>) { return (List.min(xs), List.max(xs)); }
    export pure function native_extremes(xs: list<int | float>): (Option<int | float>, Option<int | float>) { return (List.min(xs), List.max(xs)); }
    export function words(xs: list<string>): (Option<string>, Option<string>) { return (List.min(xs), List.max(xs)); }
    export pure function native_words(xs: list<string>): (Option<string>, Option<string>) { return (List.min(xs), List.max(xs)); }
    export function rounding(x: float): (int, int, int) { return (Float.round(x), Float.floor(x), Float.ceil(x)); }
    export pure function native_rounding(x: float): (int, int, int) { return (Float.round(x), Float.floor(x), Float.ceil(x)); }
    export function maths(x: float, y: float): list<float> {
        return [Math.PI, Math.sqrt(x), Math.pow(x, y), Math.exp(x), Math.log(x), Math.log2(x), Math.log10(x),
            Math.sin(x), Math.cos(x), Math.tan(x), Math.asin(y), Math.acos(y), Math.atan(x), Math.atan2(y, x)];
    }
    export pure function native_maths(x: float, y: float): list<float> {
        return [Math.PI, Math.sqrt(x), Math.pow(x, y), Math.exp(x), Math.log(x), Math.log2(x), Math.log10(x),
            Math.sin(x), Math.cos(x), Math.tan(x), Math.asin(y), Math.acos(y), Math.atan(x), Math.atan2(y, x)];
    }
    export function sums(): (int, float, float, int64, int) {
        const none: list<float> = [];
        return (List.sum([1, 2, 3]), List.sum([0.5, 1.5]), List.sum(none), List.sum<int64>([4, 5]), List.sum([9223372036854775807, 1]));
    }
    export function overflow(): int64 { return List.sum<int64>([9223372036854775807, 1]); }
}
"#;
    // A module's own `sleep`, and a program's own `Math`, win.
    let own = "module Own { function sleep(ms: int): int { return ms * 2; } export function f(): int { return sleep(4); } }";
    let dir = out_dir("lib-numbers");
    let sources = [("Numbers.potion", example.as_str()), ("Twins.potion", twins), ("Own.potion", own)];
    let outs = potion::compile_sources_with(sources.iter().map(|(n, t)| (PathBuf::from(n), t.to_string())).collect(), &[], &potion::Options::default())
        .unwrap_or_else(|e| panic!("{}", e.render()));
    for out in &outs {
        let forms = potion::write_forms(out, &dir).unwrap();
        potion::erlc(&forms, &dir).unwrap();
        build_nif(out, &dir);
    }
    let mine = out_dir("lib-numbers-own-math");
    build_files(
        &[("Math.potion", "module Math { export function sqrt(x: float): float { return -x; } }"), ("U.potion", "module U { export function f(): float { return Math.sqrt(4.0); } }")],
        &potion::Options::default(),
        &mine,
    );
    assert_erlang(&mine, &["'Potion.U':f() =:= -4.0"]);
    let same = |f: &str, args: &str| {
        format!(
            "(fun() -> R = fun(F) -> try F() of V -> {{ok, V}} catch C:E -> {{C, E}} end end, \
             [A || A <- {args}, R(fun() -> erlang:apply('Potion.Twins', {f}, A) end) =/= R(fun() -> erlang:apply('Potion.Twins', native_{f}, A) end)] =:= [] end)()"
        )
    };
    let floats = "[2.5, -2.5, 0.49999999999999994, -0.5, 0.5, 1.5, -1.5, 2.7, -2.7, 4503599627370497.0, 1.0e18, 1.0e19, -1.0e19, \
                  9.223372036854775807e18, -9.223372036854775808e18, 1.0e300, -0.0, 0.0]";
    assert_erlang(
        &dir,
        &[
            "'Potion.Numbers':demo() =:= {{1360, {ok, 120}, {ok, 990}}, 0, 2399, 3, {5.0, 53.13010235415598}, 1629, {4, -3, -3}}",
            // The message sent before `sleep` is still there after it.
            "(fun() -> Self = self(), spawn(fun() -> Self ! {nap, timer:tc(fun() -> 'Potion.Numbers':nap(20) end)} end), \
             receive {nap, {T, R}} -> R =:= <<\"came meanwhile\">> andalso T >= 20000 after 2000 -> false end end)()",
            "'Potion.Own':f() =:= 8",
            "'Potion.Twins':sums() =:= {6, 2.0, 0.0, 9, 9223372036854775808}",
            "try 'Potion.Twins':overflow() of _ -> false catch error:int_overflow -> true end",
            // Native code gives what the BEAM gives, bit for bit, errors too.
            &same("extremes", "[[[3, 1, 2]], [[1, 1.0]], [[1.0, 1]], [[2, 1.0, 1, 3.0, 3]], [[]], [[-0.0, 0.0]]]"),
            &same("words", "[[[<<\"b\">>, <<\"c\">>, <<\"a\">>]], [[]], [[<<195, 169>>, <<\"z\">>]]]"),
            &same("rounding", &format!("[[X] || X <- {floats}]")),
            &same(
                "maths",
                "[[X, Y] || X <- [0.5, 1.0, 2.0, 3.7, 10.0, 1.0e-5, 123.456, 700.0, 1000.0, 0.0, -1.0, 1.0e-320], Y <- [-1.0, -0.5, 0.0, 0.3, 0.5, 1.0, 2.0]]",
            ),
            "'Potion.Twins':native_extremes([1, 1.0]) =:= {{ok, 1}, {ok, 1}}",
            "'Potion.Twins':native_extremes([1.0, 1]) =:= {{ok, 1.0}, {ok, 1.0}}",
            "'Potion.Twins':native_rounding(2.5) =:= {3, 2, 3}",
            "'Potion.Twins':native_rounding(-2.5) =:= {-3, -3, -2}",
            "'Potion.Twins':native_rounding(9.223372036854775807e18) =:= {9223372036854775808, 9223372036854775808, 9223372036854775808}",
            "'Potion.Twins':native_rounding(-9.223372036854775808e18) =:= {-9223372036854775808, -9223372036854775808, -9223372036854775808}",
            "(fun() -> [try 'Potion.Twins':native_maths(X, Y) catch Cl:Er -> {Cl, Er} end || \
             {X, Y} <- [{-1.0, 0.5}, {0.0, 0.5}, {1000.0, 0.5}, {2.0, 2.0}, {0.0, -1.0}]] =:= lists:duplicate(5, {error, badarith}) end)()",
        ],
    );
    let cases: &[(&str, &str)] = &[
        ("module U { export pure function f(): int { sleep(5); return 1; } }", "`sleep` can never be used in a pure function"),
        ("module U { export pure function f(xs: list<int>): int { return List.sum(xs); } }", "cannot use `List.sum` in a pure function yet"),
        ("module U { export pure function f(xs: list<atom>): Option<atom> { return List.max(xs); } }", "cannot compare the elements of a `list<atom>`"),
        ("module U { export function f() { sleep(1.5); } }", "expected `int`, found `float`"),
    ];
    for (src, expected) in cases {
        let message = compile_error(&[("U.potion", src)], &potion::Options::default());
        assert!(message.contains(expected), "{src}: {message}");
    }
}

#[test]
fn as_equal_and_guard_calls() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("as_equal_and_guard_calls");
    let src = r#"
module Pats {
    export function positive(r: Result<int, string>): Result<int, string> {
        return match (r) {
            (#ok, n) as whole if n > 0 -> whole,
            (#ok, _) -> (#ok, 0),
            (#error, _) as e -> e,
        };
    }
    export function narrowed(r: (#ok, int) | #none | (#error, string)): (#ok, int) | #none {
        match (r) {
            (#ok, _) as ok -> { return ok; }
            #none as n -> { return n; }
            _ -> { return #none; }
        }
    }
    export function nested(xs: list<(int, int)>): (int, (int, int), list<(int, int)>) {
        let [(a, _) as first, ..._] as all = xs;
        return (a, first, all);
    }
    export function who(message: (atom, int), id: int): string {
        return match (message) {
            (#user, ==id) -> "me",
            (#user, _) -> "someone else",
            _ -> "?",
        };
    }
    export function same(a: (#ok, int) | #none, want: int): bool {
        let (#ok, ==want) = a else { return false; };
        return true;
    }
    export function keyed(m: map<string, int>, k: string): int {
        return match (m) { {[k]: n} as whole if Map.size(whole) == 1 -> n, _ -> 0 };
    }
    export function guards(m: map<atom, list<int>>): int {
        return match (m) {
            {a: xs} if List.length(xs) > 2 && Map.size(m) == 1 -> 1,
            {a: [x, ..._]} if Map.has_key(m, #b) && Int.abs(x) > Int.max(1, Int.min(2, 3)) -> 2,
            _ -> 0,
        };
    }
    export function fabs(x: float): bool {
        return match (x) { _ if Float.abs(x) > 1.0 -> true, _ -> false };
    }
    export function zero(n: int, d: int): atom {
        return match (n) { _ if n / d > 1 -> #big, _ -> #other };
    }
}
"#;
    let mut modules = build_files(&[("Pats.potion", src)], &potion::Options::default(), &dir);
    modules.sort();
    assert!(modules.contains(&"Pats".to_string()));
    let u = |call: &str, want: &str| format!("'Potion.Pats':{call} =:= {want}");
    assert_erlang(
        &dir,
        &[
            &u("positive({ok, 3})", "{ok, 3}"),
            &u("positive({ok, -3})", "{ok, 0}"),
            &u("positive({error, <<\"x\">>})", "{error, <<\"x\">>}"),
            &u("narrowed(none)", "none"),
            &u("narrowed({ok, 1})", "{ok, 1}"),
            &u("narrowed({error, <<>>})", "none"),
            &u("nested([{1, 2}, {3, 4}])", "{1, {1, 2}, [{1, 2}, {3, 4}]}"),
            &u("who({user, 1}, 1)", "<<\"me\">>"),
            &u("who({user, 2}, 1)", "<<\"someone else\">>"),
            &u("same({ok, 3}, 3)", "true"),
            &u("same({ok, 3}, 4)", "false"),
            &u("same(none, 4)", "false"),
            &u("keyed(#{<<\"a\">> => 1}, <<\"a\">>)", "1"),
            &u("keyed(#{<<\"a\">> => 1, <<\"b\">> => 2}, <<\"a\">>)", "0"),
            &u("guards(#{a => [1, 2, 3]})", "1"),
            &u("guards(#{a => [5], b => []})", "2"),
            &u("guards(#{a => [1], b => []})", "0"),
            &u("fabs(-1.5)", "true"),
            &u("fabs(0.5)", "false"),
            // A division by zero in a guard makes it false.
            &u("zero(5, 0)", "other"),
            &u("zero(5, 2)", "big"),
        ],
    );
    let err = |src: &str| compile_error(&[("Bad.potion", src)], &potion::Options::default());
    let e = err("module Bad { function h(xs: list<int>): int { return 1; }\n export function f(xs: list<int>): int { return match (xs) { [x, ..._] if h(xs) > 0 -> x, _ -> 0 }; } }");
    assert!(e.contains("a guard can only call the built-in functions"), "{e}");
    let e = err("module Bad { export function f(xs: list<int>): int { return match (xs) { [x, ..._] if List.first(xs) == (#ok, 1) -> x, _ -> 0 }; } }");
    assert!(e.contains("a guard can only call the built-in functions"), "{e}");
    let e = err("module Bad { export function f(xs: list<int>, x: float): int { return match (xs) { [==x] -> 1, _ -> 0 }; } }");
    assert!(e.contains("can never equal a value of type `int`"), "{e}");
    let e = err("module Bad { export function f(xs: list<int>): int { return match (xs) { [==nope] -> 1, _ -> 0 }; } }");
    assert!(e.contains("unknown variable `nope`"), "{e}");
    let e = err("module Bad { export function f(r: Result<int, string>): int { return match (r) { (#ok, n) as n -> 1, _ -> 0 }; } }");
    assert!(e.contains("`n` appears twice"), "{e}");
    let e = err("module Bad { export function f(x: int, y: int): int { let ==y = x; return 1; } }");
    assert!(e.contains("else"), "{e}");
    let e = err("module Bad { export function f(x: int, y: int): int { return match (x) { ==y -> 1 }; } }");
    assert!(e.contains("does not cover"), "{e}");
}

#[test]
fn patterns_example() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("patterns_example");
    build("Patterns.potion", &dir);
    let p = |call: &str, want: &str| format!("'Potion.Patterns':{call} =:= {want}");
    assert_erlang(
        &dir,
        &[
            &p("who(1, {user, 1})", "<<\"me\">>"),
            &p("who(1, {user, 2})", "<<\"someone else\">>"),
            &p("greet(1, {user, 1})", "<<\"hello, me\">>"),
            &p("greet(1, {user, 2})", "<<\"not me\">>"),
            &p("keep_positive({ok, 3})", "{ok, 3}"),
            &p("keep_positive({ok, 0})", "{error, <<\"not positive\">>}"),
            &p("keep_positive({error, <<\"x\">>})", "{error, <<\"x\">>}"),
            &p("first_pair([{1, 2}, {3, 4}])", "{1, {1, 2}, [{3, 4}]}"),
            &p("day_off(sun)", "<<\"weekend\">>"),
            &p("day_off({vacation, <<\"summer\">>})", "<<\"summer\">>"),
            &p("day_off(work)", "<<\"no\">>"),
            &p("first_big([200])", "<<\"big\">>"),
            &p("first_big([2])", "<<\"small\">>"),
            &p("first_big([])", "<<\"empty\">>"),
        ],
    );

    let src = r#"
module Alts {
    export function nested(p: (atom, int)): int {
        return match (p) {
            (#a | #b, n) if n > 0 -> n,
            (_, 0 | 1) as whole -> 100,
            _ -> -1,
        };
    }
    export function mixed(v: (#i, int) | (#f, float)): float {
        return match (v) {
            (#i, x) | (#f, x) -> match (x) { n: int -> (float) n, f: float -> f },
        };
    }
    export function lists(xs: list<int>): string {
        return match (xs) {
            [] | [_] -> "short",
            [1, ..._] | [_, 1, ..._] -> "has a 1 early",
            _ -> "long",
        };
    }
    function find(id: int): Option<string> {
        if (id == 1) {
            return (#ok, "ann");
        }
        return #none;
    }
    export function if_let(id: int, xs: list<int>, d: #sat | #sun | #mon): (string, int, string) {
        let who = "nobody";
        let n = 0;
        let kind = "work";
        if (const (#ok, name) = find(id)) {
            return (name, 0, kind);
        } else if (const [_, second, ..._] = xs) {
            return (who, second, kind);
        } else if (List.length(xs) == 1) {
            return (who, 1, kind);
        }
        if (const #sat | #sun = d) {
            return (who, n, "weekend");
        }
        return (who, n, kind);
    }
    export function msg(): string receives #ping | #pong | #stop {
        return receive {
            #ping | #pong -> "game",
            #stop -> "stop",
            after 0 -> "none",
        };
    }
}
"#;
    build_files(&[("Alts.potion", src)], &potion::Options::default(), &dir);
    let a = |call: &str, want: &str| format!("'Potion.Alts':{call} =:= {want}");
    assert_erlang(
        &dir,
        &[
            &a("nested({b, 5})", "5"),
            &a("nested({b, 0})", "100"),
            &a("nested({c, 1})", "100"),
            &a("nested({c, 7})", "-1"),
            &a("mixed({i, 2})", "2.0"),
            &a("mixed({f, 1.5})", "1.5"),
            &a("lists([])", "<<\"short\">>"),
            &a("lists([5])", "<<\"short\">>"),
            &a("lists([5, 1, 2])", "<<\"has a 1 early\">>"),
            &a("lists([5, 6])", "<<\"long\">>"),
            "begin self() ! pong, 'Potion.Alts':msg() =:= <<\"game\">> end",
            &a("if_let(1, [], mon)", "{<<\"ann\">>, 0, <<\"work\">>}"),
            &a("if_let(2, [4, 5], mon)", "{<<\"nobody\">>, 5, <<\"work\">>}"),
            &a("if_let(2, [4], mon)", "{<<\"nobody\">>, 1, <<\"work\">>}"),
            &a("if_let(2, [], sat)", "{<<\"nobody\">>, 0, <<\"weekend\">>}"),
            &a("if_let(2, [], mon)", "{<<\"nobody\">>, 0, <<\"work\">>}"),
        ],
    );

    let err = |src: &str| compile_error(&[("Bad.potion", src)], &potion::Options::default());
    for (src, want) in [
        ("module Bad { export function f(d: #a | #b | #c): int { return match (d) { #a | #b -> 1 }; } }", "does not cover `#c`"),
        ("module Bad { export function f(p: (atom, int)): int { return match (p) { (#a, n) | (#b, m) -> 1, _ -> 0 }; } }", "must bind the same names"),
        ("module Bad { export function f(p: (atom, int)): int { let (#a, n) | (#b, n) = p; return n; } }", "not in `let`"),
        ("module Bad { export function f(d: #a | #b): int { return match (d) { #a | #b -> 1, #a -> 2 }; } }", "can never run"),
        ("module Bad { export function f(x: (int, int)): int { if (const (a, b) = x) { return a; } return 0; } }", "matches every value"),
        ("module Bad { export function f(o: Option<int>): int { if (const (#ok, n) = o) { return n; } return n; } }", "unknown variable `n`"),
    ] {
        let e = err(src);
        assert!(e.contains(want), "{src}: {e}");
    }
}

#[test]
fn named_patterns() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let example = read_example("NamedPatterns.potion");
    let cases = std::fs::read_to_string("tests/pattern_cases.potion").unwrap();
    // A module's own pattern comes before Core's.
    let own = r#"
module Own {
    pattern Ok(v: int) -> (#fine, v);
    export function mine(): (#fine, int) -> Ok(1);
    export function core(): Result<int, string> -> Core.Ok(2);
    export function back(f: (#fine, int)): int -> match (f) { Ok(v) -> v };
}
"#;
    // Another module's patterns, through its namespace.
    let shapes = r#"
namespace Geo;
module Shapes {
    export pattern Circle(r: float) -> (#circle, r);
    export pattern Rect(w: float, h: float) -> (#rect, w, h);
    export type Shape = Circle(float) | Rect(float, float);
}
"#;
    let draw = r#"
use Geo;
module Draw {
    export function made(): list<Shapes.Shape> -> [Shapes.Circle(1), Shapes.Rect(h: 3, w: 2), 4.0 |> Shapes.Circle()];
    export function circles(rs: list<float>): list<Shapes.Shape> -> List.map(rs, Shapes.Circle);
    export function first(s: Shapes.Circle(float) | Shapes.Rect(float, float)): float -> match (s) {
        Shapes.Circle(r) -> r,
        Shapes.Rect(w, _) -> w,
    };
}
"#;
    let bank = "partial module Bank {\n    pattern Deposit(n: int) -> (#deposit, n);\n    export function make(): Move -> Deposit(5);\n}\n";
    let moves = "partial module Bank {\n    type Move = Deposit(int) | Withdraw(int);\n    pattern Withdraw(n: int) -> (#withdraw, n);\n    export function apply(balance: int, m: Move): int -> match (m) {\n        Deposit(n) -> balance + n,\n        Withdraw(n) -> balance - n,\n    };\n}\n";
    let dir = out_dir("named_patterns");
    build_files(
        &[
            ("NamedPatterns.potion", &example),
            ("PC.potion", &cases),
            ("Own.potion", own),
            ("Shapes.potion", shapes),
            ("Draw.potion", draw),
        ],
        &potion::Options::default(),
        &dir,
    );
    let n = |call: &str, want: &str| format!("'Potion.NamedPatterns':{call} =:= {want}");
    let c = |call: &str, want: &str| format!("'Potion.PC':{call} =:= {want}");
    assert_erlang(
        &dir,
        &[
            &n(
                "demo()",
                "{[12.0, 3.0, 0.75], [{circle, 1.0}, {circle, 2.5}], 4.0, [2.0, 0.5], [<<\"circle\">>, <<\"rect\">>, <<\"circle\">>], 6, {error, <<\"no shape is that big\">>}, {moved, {1.0, 2.0}, {circle, 3.0}}}",
            ),
            &n("area({rect, 2.0, 3.0})", "6.0"),
            &n("width({circle, 1.0})", "0.0"),
            &n("first_big([{circle, 6.0}], 100.0)", "{ok, {circle, 6.0}}"),
            // Arguments run in the order they are written, the piped value first.
            &c("order()", "{{2, 1}, [1, 2]}"),
            &c("piped_order()", "{{1, 2}, [1, 2]}"),
            &c("made()", "{{pair, 1, <<\"a\">>}, {pair, 2, <<\"b\">>}, {pair, 3, <<\"c\">>}, [{ok, 1}, {ok, 2}]}"),
            &c("doubled(<<\"21\">>)", "{ok, 42}"),
            &c("doubled(<<\"x\">>)", "{error, <<\"bad: x\">>}"),
            &c("clause({ok, 4})", "4"),
            &c("clause({error, <<\"e\">>})", "-1"),
            &c("param({pair, 9, <<\"s\">>})", "9"),
            &c("named_arm({pair, 3, <<\"x\">>})", "3"),
            &c("named_arm({pair, 3, <<\"y\">>})", "-3"),
            "[ 'Potion.PC':guarded({pair, N, <<\"a\">>}) || N <- [1, 11, 2]] =:= [<<\"one\">>, <<\"big\">>, <<\"other\">>]",
            &c("same()", "true"),
            &c("with_default()", "5"),
            &c("with_default({error, <<\"x\">>})", "0"),
            &c("mixed({ok, 3})", "3"),
            &c("mixed({error, <<\"x\">>})", "0"),
            &c("x_of(#{x => 1.5, y => 2.0})", "1.5"),
            &c("head([4, 5])", "4"),
            &c("head([])", "0"),
            &c("label()", "<<\"x\">>"),
            &c("wrapped()", "{ok, {wrapped, 3}}"),
            &c("unwrapped({ok, {wrapped, 8}})", "8"),
            &c("unwrapped(none)", "0"),
            &c("depth({node, {node, leaf, leaf}, leaf})", "2"),
            &c("job()", "{ok, 0}"),
            &c("if_const({ok, 2})", "2"),
            &c("if_const({error, <<\"x\">>})", "-1"),
            &c("let_else({ok, 6})", "6"),
            &c("let_else({error, <<\"x\">>})", "-1"),
            &c("total([{ok, 1}, {error, <<\"x\">>}, {ok, 2}])", "3"),
            &c("got()", "5"),
            "{'Potion.Own':mine(), 'Potion.Own':core(), 'Potion.Own':back({fine, 7})} =:= {{fine, 1}, {ok, 2}, 7}",
            "'Potion.Draw':made() =:= [{circle, 1.0}, {rect, 2.0, 3.0}, {circle, 4.0}]",
            "'Potion.Draw':circles([1.5]) =:= [{circle, 1.5}]",
            "'Potion.Draw':first({rect, 4.0, 1.0}) =:= 4.0",
        ],
    );

    // The parts of a `partial` module see each other's patterns.
    let root = out_dir("named_patterns_partial");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("potion.toml"), "[project]\nname = \"bank\"\nversion = \"0.1.0\"\n").unwrap();
    std::fs::write(root.join("src/bank.potion"), bank).unwrap();
    std::fs::write(root.join("src/bank.moves.potion"), moves).unwrap();
    for (args, want) in [(&["run", "Bank", "make"][..], "{deposit,5}"), (&["run", "Bank", "apply", "10", "{withdraw, 3}"][..], "7")] {
        let o = Command::new(env!("CARGO_BIN_EXE_potion")).args(args).current_dir(&root).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), want, "{}", String::from_utf8_lossy(&o.stderr));
    }

    // A struct named like one of Core's patterns is the struct; in a type,
    // the name with parentheses is still the pattern.
    let dir = out_dir("named_patterns_struct");
    let user = r#"
module User {
    export function err(): Error -> Error(code: 1);
    export function code(e: Error): int -> match (e) { Error(c) -> c };
    export function failed(): Result<int, string> -> Core.Error("no");
    export function typed(): Error(string) -> Core.Error("t");
}
"#;
    build_files(&[("Error.potion", "struct Error(code: int) {}"), ("User.potion", user)], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[
            "'Potion.User':code('Potion.User':err()) =:= 1",
            "'Potion.User':failed() =:= {error, <<\"no\">>}",
            "'Potion.User':typed() =:= {error, <<\"t\">>}",
        ],
    );

    // Patterns in pure functions: native, with the BEAM copy, BEAM only.
    let pure = r#"
module PurePatterns {
    pattern Circle(r: float) -> (#circle, r);
    export pure function area(s: Circle(float)): float {
        const Circle(r) = s;
        return 3.0 * r * r;
    }
    export pure function make(r: float): Circle(float) -> Circle(r);
    export pure function safe(a: float, b: float): Result<float, string> -> b == 0.0 ? Error("zero") : Ok(a / b);
}
"#;
    for mode in ALL_MODES {
        let dir = out_dir(&format!("named_patterns_pure-{mode:?}"));
        build_with("PurePatterns.potion", pure, &dir, mode);
        let probe = mode.probe("PurePatterns");
        assert_erlang(
            &dir,
            &[
                &probe,
                "'Potion.PurePatterns':area({circle, 2.0}) =:= 12.0",
                "'Potion.PurePatterns':make(2.0) =:= {circle, 2.0}",
                "'Potion.PurePatterns':safe(4.0, 2.0) =:= {ok, 2.0}",
                "'Potion.PurePatterns':safe(1.0, 0.0) =:= {error, <<\"zero\">>}",
            ],
        );
    }

    let hidden = "module S {\n    pattern Hidden(x: int) -> (#hidden, x);\n    export function f(): int -> 1;\n}\n";
    let e = compile_error(&[("S.potion", hidden), ("U.potion", "module U { export function f(): (#hidden, int) -> S.Hidden(1); }")], &potion::Options::default());
    assert!(e.contains("pattern `Hidden` of module `S` is not exported (mark it `export pattern`)"), "{e}");
    let one = |body: &str| format!("module U {{\n    {body}\n    export function z(): int -> 1;\n}}\n");
    for (src, want) in [
        (one("export function f(): (#ok, int) -> Ok();"), "`Ok()` leaves out `value`: a pattern is used with its parameters; for the atom alone, write `#ok`"),
        (one("export function f(x: (#ok, int)): int -> match (x) { Ok() -> 1 };"), "`Ok()` leaves out `value`"),
        (one("export function f(): Ok() -> Ok(1);"), "`Ok()` leaves out `value`"),
        (one("struct Circle(r: float) {}\n    pattern Circle(r: float) -> (#circle, r);"), "`Circle` is both a struct and a pattern of this module"),
        (one("pattern A(x: int) -> B(x);\n    pattern B(x: int) -> A(x);"), "pattern `A` refers to itself (through `B`): a pattern stands for a fixed shape"),
        (one("pattern A(x: int) -> (x, x);"), "parameter `x` is used twice in the shape"),
        (one("pattern A(x: int, y: int) -> (#a, x);"), "parameter `y` is not in the shape: each parameter is used once"),
        (one("pattern A(x: int) -> (#a, x + 1);"), "an operator cannot be in it"),
        (one("pattern A(x: int) -> (#a, g(x));\n    function g(x: int): int -> x;"), "a function call cannot be in it"),
        (one("pattern A(x: int) -> (#a, y);"), "unknown name `y`: a pattern's shape names only the pattern's parameters"),
        (one("pattern M(v: list<int>) -> [1, ...v, 2];"), "after `...` in a pattern's shape comes one of its parameters"),
        (one("export function f(): Foo(int) -> Ok(1);"), "unknown pattern `Foo`"),
        (one("export function f(): Nope.Foo(int) -> Ok(1);"), "unknown pattern `Nope.Foo`"),
        (one("export function f(x: (#ok, int)): int -> match (x) { Ok(n: int) -> n };"), "`int` is a type, not a name to bind"),
        (one("export function f(): (#ok, int) -> Ok(1, 2);"), "pattern `Ok` takes 1 argument(s) (`value`), found 2"),
        (one("export function f(): (#ok, int) -> Ok(valu: 1);"), "pattern `Ok` has no parameter `valu` (its parameters: `value`)"),
        (one("pattern P(a: int, b: int) -> (a, b);\n    export function f(): (int, int) -> P(b: 1);"), "pattern `P` needs `a` too"),
        (one("pattern P(a: int) -> (#p, a);\n    export function f(): (#p, int) -> 1 |> P(_, _);"), "`_` can appear only once in a piped call"),
        (one("pattern L(xs: list<int>) -> [1, ...xs];\n    export function f(): L(list<int>) -> L([2]);"), "pattern `L` cannot be a type: its shape holds a list"),
        (one("pattern C(r: float) -> (#c, r);\n    export function f(): (#c, float) -> C(\"x\");"), "type mismatch: expected `float`, found `string`"),
        (one("pattern circle(r: float) -> (#c, r);"), "a pattern's name starts with a capital letter, as a struct's does: `Circle`"),
        (one("pattern C(r: float): (#c, float) -> (#c, r);"), "a pattern has no return type: its shape is its type"),
        (one("pattern C(r: float) { return (#c, r); }"), "a pattern's body is its shape after `->`, not a block"),
        (one("pattern C(r: float = 1.0) -> (#c, r);"), "a pattern's parameters have no defaults"),
        (one("pattern C(r) -> (#c, r);"), "a pattern's parameter has a name and a type"),
        (one("pattern C(r: float) -> (#c, r);\n    pattern C(r: float) -> (#d, r);"), "pattern `C` is declared twice"),
        (one("function f(Ok(n)) -> n;"), "for clauses with patterns, write a signature ending in `;` right above them"),
        ("struct S(a: int) {\n    pattern C(r: float) -> (#c, r);\n}\n".to_string(), "a `pattern` is declared in a module, not in a struct or a server"),
        ("server S() {\n    pattern C(r: float) -> (#c, r);\n}\n".to_string(), "a `pattern` is declared in a module, not in a struct or a server"),
        (one("pattern M(v: int) -> {key: v, ...rest};"), "a map's `...` (a pattern's map lists its keys) cannot be in it"),
    ] {
        let e = compile_error(&[("U.potion", &src)], &potion::Options::default());
        assert!(e.contains(want), "{src}: {e}");
    }
    // `pattern` is a word only before a pattern's name.
    let dir = out_dir("named_patterns_word");
    build_files(&[("W.potion", "module W { export function f(): int { const pattern = 2; return pattern + 1; } }")], &potion::Options::default(), &dir);
    assert_erlang(&dir, &["'Potion.W':f() =:= 3"]);

    // At the prompt: a `pattern` declaration, then its uses.
    let base = out_dir("named_patterns_repl");
    std::fs::create_dir_all(&base).unwrap();
    let input = "pattern Pt(x: int, y: int) -> (#pt, x, y);\nPt(1, 2)\nconst Pt(a, b) = Pt(y: 4, x: 3);\na + b\nOk(1)\n";
    let (out, err) = repl(&base, &[], &[(Some(input), 0)]);
    assert_eq!(out, "(#pt, 1, 2) : (#pt, int, int)\n7 : int\n(#ok, 1) : (#ok, int)\n", "{err}");
}

/// The lib's own names (an extern block's `as Places` in lib/Regex.potion, a
/// call to `Error(...)`) never meet the program's modules and structs.
#[test]
fn lib_names_stay_in_the_lib() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // A module of the program for each name of an extern block in the lib.
    let aliases = ["Test", "Parts", "All", "Places", "Options", "Compiled", "Found", "Wrap", "Unwrap", "Run"];
    let mut files: Vec<(String, String)> =
        aliases.iter().map(|a| (format!("{a}.potion"), format!("module {a} {{\n    export function name(): string -> \"{a}\";\n}}\n"))).collect();
    // Structs named like `Core`'s patterns, which the lib uses.
    files.push(("Error.potion".into(), "struct Error(code: int) {}\n".into()));
    files.push(("Ok.potion".into(), "struct Ok(v: int) {}\n".into()));
    files.push((
        "Uses.potion".into(),
        r#"module Uses {
    export function regex(): (bool, Option<string>, list<string>, list<string>, Option<list<string>>, bool) {
        return (
            Regex.matches("tea", r"[a-z]+"),
            Regex.find("12 tea", r"[a-z]+"),
            Regex.find_all("tea and milk", r"[a-z]+"),
            Regex.split("a,b", r","),
            Regex.captures("2024-05", r"(\d+)-(\d+)"),
            Regex.parse("a+") != #none,
        );
    }
    export function streamed(): list<int> -> Stream.to_list(Stream.take(Stream.range(1, 10), 3));
    export function tasked(): int -> Task.await(Task.start(() -> 6 * 7));
    function failed(): Result<int, string> -> Core.Error("x");
    export function results(): (Result<int, int>, Option<int>, Option<int>) -> (Result.map_error(failed(), (e) -> 1), Int.parse("12"), Option.map(Int.parse("2"), (n) -> n + 1));
    export function own(): (Error, Ok, string) -> (Error(code: 1), Ok(v: 2), Places.name());
}
"#
        .into(),
    ));
    let refs: Vec<(&str, &str)> = files.iter().map(|(n, t)| (n.as_str(), t.as_str())).collect();
    let dir = out_dir("lib_names");
    build_files(&refs, &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[
            "'Potion.Uses':regex() =:= {true, {ok, <<\"tea\">>}, [<<\"tea\">>, <<\"and\">>, <<\"milk\">>], [<<\"a\">>, <<\"b\">>], {ok, [<<\"2024\">>, <<\"05\">>]}, true}",
            "'Potion.Uses':streamed() =:= [1, 2, 3]",
            "'Potion.Uses':tasked() =:= 42",
            "'Potion.Uses':results() =:= {{error, 1}, {ok, 12}, {ok, 3}}",
            "element(3, 'Potion.Uses':own()) =:= <<\"Places\">>",
        ],
    );
}

#[test]
fn processes() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("processes");
    build("Processes.potion", &dir);
    let p = |call: &str, want: &str| format!("'Potion.Processes':{call} =:= {want}");
    assert_erlang(
        &dir,
        &[
            &p("count_to(5)", "{ok, 5}"),
            &p("nothing()", "none"),
            // Many messages: the counter loops in constant stack, and a message
            // of the wrong type is dropped (logged) without stopping it.
            "begin C = 'Potion.Processes':start(), [C ! increment || _ <- lists:seq(1, 200000)], C ! wrong, C ! {get, self()}, \
             200000 = receive N -> N after 5000 -> timeout end, \
             [{stack_size, S}] = erlang:process_info(C, [stack_size]), true = S < 50, \
             C ! stop, timer:sleep(20), false = is_process_alive(C), true end",
        ],
    );

    // `after` counts from the start of the `receive`: messages of the wrong
    // type do not restart it.
    let src = r#"
module Waits {
    export function wait(): Option<int> receives int {
        return receive { n -> (#ok, n), after 200 -> #none };
    }
    export function two(): (int, int) receives int {
        let a = receive { n -> n, after 50 -> 0 };
        return (a, receive { n -> n + 1, after 50 -> -1 });
    }
    export function nested(): int receives int {
        return match (1) {
            1 -> receive { n if n > 10 -> n, n -> receive { m -> m + n, after 50 -> n } },
            _ -> 0,
        };
    }
    function quiet() {}
    export function names(spawn: int, send: int, receive: int, after: int): (int, pid<void>) {
        return (spawn + send + receive + after, spawn quiet());
    }
}
"#;
    let modules = build_files(&[("Waits.potion", src)], &potion::Options::default(), &dir);
    assert_eq!(modules, ["Waits"]);
    assert_erlang(
        &dir,
        &[
            "begin Me = self(), spawn(fun() -> [begin timer:sleep(40), Me ! junk end || _ <- lists:seq(1, 10)] end), \
             T0 = erlang:monotonic_time(millisecond), none = 'Potion.Waits':wait(), \
             T = erlang:monotonic_time(millisecond) - T0, true = T < 350, true end",
            "begin self() ! 4, {4, -1} = 'Potion.Waits':two(), true end",
            "begin self() ! 20, 20 = 'Potion.Waits':nested(), true end",
            "begin self() ! 2, self() ! 3, 5 = 'Potion.Waits':nested(), true end",
            "begin {10, P} = 'Potion.Waits':names(1, 2, 3, 4), is_pid(P) end",
        ],
    );

    let err = |src: &str| compile_error(&[("Bad.potion", src)], &potion::Options::default());
    for (src, want) in [
        ("module Bad { function f() receives int { g(); } function g() receives atom {} }", "start it with `spawn g(...)`"),
        ("module Bad { function f() { receive { _ -> {} } } }", "`receive` needs the type of the messages"),
        ("module Bad { function f(): pid<int> { return self(); } }", "write `receives T`"),
        ("module Bad { function f(p: pid<int>) { send(p, \"x\"); } }", "this process takes `int` messages"),
        ("module Bad { function f(p: pid<void>) { send(p, 1); } }", "takes no messages"),
        ("module Bad { type M = #a | #b; function f() receives M { receive { #a -> {} } } }", "this `receive` does not cover `#b`"),
        ("module Bad { function f<T>(x: T) receives T {} }", "`receives` needs a concrete type"),
        ("module Bad { function f(a: pid<int> | pid<atom>) {} }", "cannot be told apart"),
        ("module Bad { function f() receives int { receive { n -> {}, after \"x\" -> {} } } }", "the time of `after` is an `int`"),
        ("module Bad { pure function f() receives int {} }", "`receives` can never be used in a pure function"),
        ("extern module lists { function reverse(xs: list<int>): list<int>; } module Bad { function f(): pid<void> { return spawn lists.reverse([]); } }", "not an extern one"),
    ] {
        let e = err(src);
        assert!(e.contains(want), "{src}: {e}");
    }
}

#[test]
fn lambdas() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("lambdas");
    build_files(&[("Lambdas.potion", &read_example("Lambdas.potion"))], &potion::Options::default(), &dir);
    let p = |call: &str, want: &str| format!("'Potion.Lambdas':{call} =:= {want}");
    assert_erlang(
        &dir,
        &[
            &p("blend()", "14"),
            &p("basics()", "{8, 12, 5, 15, <<\"other\">>}"),
            &p("prices([50, 120, 200])", "{[120, 200], 370, [<<\"50\">>, <<\"120\">>, <<\"200\">>], {ok, 120}, [{ok, 50}, {ok, 7}]}"),
            &p("prices([])", "{[], 0, [], none, [none, {ok, 7}]}"),
            &p("parse_all([<<\"1\">>, <<\"x\">>])", "[{ok, 10}, {error, <<\"x\">>}]"),
        ],
    );

    let src = r#"
extern module erlang {
    function hd(xs: list<Fn<int, int>>): Fn<int, int>;
}
module Fns {
    export function lists(): (list<bool>, bool, bool, list<float>) {
        let xs = [1, 2, 3];
        let flags = List.map(xs, (x) -> x > 1);
        List.each(xs, (x) -> { let y = x; });
        return (flags, List.any(xs, (x) -> x > 2), List.all(xs, (x) -> x > 2), List.map(xs, (x) -> (float) x / 2.0));
    }
    export function curried(): int {
        let add = (x: int) -> (y: int) -> x + y;
        let add2 = add(2);
        return add2(3);
    }
    export function maybe_fn(f: Fn<int, int> | #none): int {
        return match (f) {
            #none -> 0,
            g: Fn<int, int> -> g(1),
        };
    }
    export function from_extern(fs: list<Fn<int, int>>): int {
        let f = erlang.hd(fs);
        return f(4);
    }
    export function generic_values(xss: list<list<int>>): (list<int>, list<Option<int>>, int) {
        let f: Fn<list<int>, int> = List.length;
        return (List.map(xss, List.length), xss |> List.map(List.first), f([1, 2, 3]));
    }
    export function nothing() {
        let f = () -> {};
        f();
    }

    // One parameter without a type: no parentheses.
    function apply(x: int, f: Fn<int, int>): int -> f(x);
    pure function doubled(xs: list<int>): list<int> -> List.map(xs, x -> x * 2);
    export function bare(c: bool): (int, list<int>, int, int, string, map<atom, int>, int, list<string>, list<int>, list<int>) {
        const add: Fn<int, Fn<int, int>> = a -> b -> a + b;
        const add2 = add(2);
        const sign: Fn<int, string> = n -> { if (n > 0) { return "pos"; } return "other"; };
        const tea: Fn<int, map<atom, int>> = n -> {tea: n};
        const step: Fn<int, int> = c ? a -> a + 1 : b -> b - 1;
        const both = [add(0), add(1)];
        return (add2(3), doubled([1, 2]), apply(4, f: n -> n + 1), 4 |> v -> v * v, sign(3), tea(3), step(1), List.map([1], _ -> "x"), List.map(both, f -> f(10)), [x in [1, 2] if x > 1 -> apply(x, y -> y + x)]);
    }
}
"#;
    build_bodies(&[("Fns.potion", src)], &potion::Options::default(), &dir);
    let f = |call: &str, want: &str| format!("'Potion.Fns':{call} =:= {want}");
    assert_erlang(
        &dir,
        &[
            &f("lists()", "{[false, true, true], true, false, [0.5, 1.0, 1.5]}"),
            &f("curried()", "5"),
            &f("maybe_fn(none)", "0"),
            &f("maybe_fn(fun(X) -> X * 7 end)", "7"),
            &f("from_extern([fun(X) -> X + 1 end])", "5"),
            &f("nothing()", "ok"),
            &f("bare(true)", "{5, [2, 4], 5, 16, <<\"pos\">>, #{tea => 3}, 2, [<<\"x\">>], [10, 11], [4]}"),
            &f("bare(false)", "{5, [2, 4], 5, 16, <<\"pos\">>, #{tea => 3}, 0, [<<\"x\">>], [10, 11], [4]}"),
            &f("generic_values([[1, 2], [], [3]])", "{[2, 0, 1], [{ok, 1}, none, {ok, 3}], 3}"),
            // An extern function's result is checked: a function of the
            // wrong arity raises.
            "begin {'EXIT', {{bad_return_type, _, _, _}, _}} = (catch 'Potion.Fns':from_extern([fun() -> 1 end])), true end",
        ],
    );

    let err = |src: &str| compile_error(&[("Bad.potion", src)], &potion::Options::default());
    for (src, want) in [
        ("module Bad { function f(): int { let g = (x) -> x; return 1; } }", "cannot tell the type of parameter `x`"),
        ("module Bad { function f(): int { let g = x -> x; return 1; } }", "cannot tell the type of parameter `x`: write it, as in `(x: int) -> ...`"),
        ("module Bad { function f(x: int): int { if (x => 3) { return 1; } return 2; } }", "`=>` is not used"),
        ("module Bad { function f(xs: list<int>): list<int> -> List.map(xs, x: int -> x); }", "is in parentheses: `(x: int) -> ...`"),
        ("module Bad { function f(): map<atom, int> -> {tea => 3}; }", "a map has `:` (`{tea: 3}`)"),
        ("module Bad { function f(g: int -> int): int -> 1; }", "expected `)`, found `->`"),
        ("module Bad { function f(): bool { let g = (x: int) -> x; return g == g; } }", "functions cannot be compared"),
        ("module Bad { function f() receives int { let g = () -> receive { n -> n }; } }", "`receive` cannot be used inside a lambda"),
        ("module Bad { function f() receives int { let g = () -> self(); } }", "`self()` cannot be used inside a lambda"),
        ("module Bad { pure function f(): int64 { let g = (x: int64) -> self(); return 1; } }", "in a pure function"),
        ("module Bad { function id<T>(x: T): T { return x; } function f(): int { let g = id; return 1; } }", "cannot tell what type parameter `T` of `id`"),
        ("module Bad { function f(): int { let g = (s: string) -> Int.parse(s)?; return 1; } }", "needs the lambda's return type"),
        ("module Bad { function f(x: int): int { return x(1); } }", "`x` is a `int`, not a function"),
        ("module Bad { function f(): int { let g = (x: int) -> { if (x > 0) { return [1]; } return [\"a\"]; }; return 1; } }", "cannot be told apart"),
        ("module Bad { function f(g: Fn<int, int> | Fn<string, int>) {} }", "cannot be told apart"),
        ("module Bad { function f(xs: list<int>): int { return match (xs) { [x, ..._] if List.any(xs, (y) -> y > x) -> 1, _ -> 0 }; } }", "a guard"),
    ] {
        let e = err(src);
        assert!(e.contains(want), "{src}: {e}");
    }
}

#[test]
fn pipes() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("pipes");
    build_files(&[("Pipes.potion", &read_example("Pipes.potion"))], &potion::Options::default(), &dir);
    let p = |call: &str, want: &str| format!("'Potion.Pipes':{call} =:= {want}");
    assert_erlang(
        &dir,
        &[
            &p("big_prices([50, 120, 200])", "<<\"120, 200\">>"),
            &p("doubled([1, 2, 3])", "[6, 4, 2]"),
            &p("parse_plus_one(<<\" 5 \">>)", "{ok, 6}"),
            &p("parse_plus_one(<<\"x\">>)", "none"),
            &p("named(2, [1, 5, 3, 9])", "{9, [9, 3, 5]}"),
            &p("shortest([<<\"ccc\">>, <<\"a\">>, <<\"a\">>, <<\"bb\">>])", "[{1, <<\"a\">>}, {2, <<\"bb\">>}]"),
            &p("has_many([1, 2, 3])", "true"),
            &p("has_many([1, 2])", "false"),
        ],
    );

    let src = r#"
module Order {
    function noisy(n: int): int receives int {
        send(self(), n);
        return n;
    }
    // The left side runs before the other arguments, also with `_`.
    export function order(): (int, int, int) receives int {
        let r = noisy(1) |> Int.max(noisy(2), _);
        let a = receive { n: int -> n };
        let b = receive { n: int -> n };
        return (r, a, b);
    }
    // Each `|>` has its own `_`: the nearest one around it.
    function pair(a: int, b: int): int receives int {
        send(self(), a * 10 + b);
        return a * 100 + b;
    }
    function drain(acc: list<int>): list<int> receives int {
        return receive {
            n: int -> drain([...acc, n]),
            after 0 -> acc,
        };
    }
    export function nested_first(): (int, list<int>) receives int {
        let r = noisy(1) |> pair(noisy(2) |> pair(noisy(3), _));
        return (r, drain([]));
    }
    export function nested_both(): (int, list<int>) receives int {
        let r = noisy(1) |> pair(noisy(2) |> pair(noisy(3), _), _);
        return (r, drain([]));
    }
    export function nested_simple(a: int, b: int, c: int): (int, int) receives int {
        let r1 = a |> pair(b |> pair(c, _));
        let r2 = a |> pair(b |> pair(c, _), _);
        let ignored = drain([]);
        return (r1, r2);
    }
    // A lambda on the right: the value is its parameter, evaluated once.
    export function lambda_once(): (int, list<int>) receives int {
        let r = noisy(4) |> (p) -> p * p + 1;
        return (r, drain([]));
    }
    export function lambda_nested(y: int): int {
        return 5 |> (v) -> Int.max(v, 3 |> Int.max(y, _) |> Int.min(v * 2, _));
    }
    export function lambda_block(s: string): Option<int> {
        return s |> (t): Option<int> -> {
            let n = Int.parse(t)?;
            return (#ok, n * 2);
        };
    }
    export function lambda_typed(): float {
        return 3 |> (x: float) -> x / 2.0;
    }
    export function call_var(x: int): int {
        let f = (y: int) -> y + 1;
        return x |> f() |> Int.max(10, _);
    }
    export function in_guard(xs: list<int>): int {
        return match (xs) {
            [x, ..._] if xs |> List.length() > 1 -> x,
            [x, ..._] if List.length(xs) |> Int.max(List.length(xs)) > 5 -> x + 1,
            _ -> 0,
        };
    }
    export pure function squares(x: int64): int64 {
        return x |> square() |> square();
    }
    pure function square(x: int64): int64 {
        return x * x;
    }
}
"#;
    build_files(&[("Order.potion", src)], &potion::Options { beam_fallback: true, ..Default::default() }, &dir);
    let f = |call: &str, want: &str| format!("'Potion.Order':{call} =:= {want}");
    assert_erlang(
        &dir,
        &[
            &f("order()", "{2, 1, 2}"),
            // pair(1, pair(3, 2)); messages: 1, 2, 3, then the inner and
            // the outer pair.
            &f("nested_first()", "{402, [1, 2, 3, 32, 312]}"),
            // pair(pair(3, 2), 1)
            &f("nested_both()", "{30201, [1, 2, 3, 32, 3021]}"),
            &f("nested_simple(1, 2, 3)", "{402, 30201}"),
            &f("lambda_once()", "{17, [4]}"),
            &f("lambda_nested(9)", "9"),
            &f("lambda_nested(1)", "5"),
            &f("lambda_block(<<\"4\">>)", "{ok, 8}"),
            &f("lambda_block(<<\"z\">>)", "none"),
            &f("lambda_typed()", "1.5"),
            &f("call_var(3)", "10"),
            &f("call_var(30)", "31"),
            &f("in_guard([7, 8])", "7"),
            &f("in_guard([7])", "0"),
            &f("squares(3)", "81"),
        ],
    );

    let err = |src: &str| compile_error(&[("Bad.potion", src)], &potion::Options::default());
    for (src, want) in [
        ("module Bad { export function f(x: int): string { return x |> Int.to_string; } }", "write `Int.to_string()`"),
        ("module Bad { export function f(x: int): int { return x |> Int.max(_ + 1, 2); } }", "`f(_ + 1)` is not allowed"),
        ("module Bad { export function f(x: int): int { return x |> Int.max(_, _); } }", "only once"),
        ("module Bad { export function f(x: int): int { return _; } }", "`_` stands for the value piped in"),
        ("module Bad { export function f(x: int): int { let g = (y: int) -> y; return x |> g; } }", "write `g()`"),
        ("module Bad { export function f(xs: list<int>): int { return xs |> List.map((y) -> _) |> List.length(); } }", "`_` stands for"),
        ("module Bad { export function f(x: int): int { return x |> 1 + 2; } }", "must be a function call or a lambda"),
        ("module Bad { export function f(x: int): int { return x |> (a, b) -> a + b; } }", "its one parameter, but this one has 2"),
        ("module Bad { export pure function f(x: int64): int64 { return x |> (v) -> g(v); } function g(x: int64): int64 -> x; }", "cannot call `g` in a pure function"),
        ("module Bad { export function f(x: int): int { return x |> (v) -> _; } }", "`_` stands for"),
        ("module Bad { export function f(x: int): string { return x |> (v: string) -> v; } }", "expected `string`, found `int`"),
    ] {
        let e = err(src);
        assert!(e.contains(want), "{src}: {e}");
    }
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let name = e.file_name();
        if name == "_build" || name == "erl_crash.dump" {
            continue;
        }
        if e.path().is_dir() {
            copy_dir(&e.path(), &to.join(&name));
        } else {
            std::fs::copy(e.path(), to.join(&name)).unwrap();
        }
    }
}

/// Compiles a project as `potion build` does (no_nif off).
fn build_project(root: &Path, options: potion::Options) -> Result<PathBuf, String> {
    let project = potion::project::Project::find(root).unwrap().unwrap();
    let options = potion::Options { rust: project.rust_setup()?, ..options };
    let outs = potion::compile_project(&project, &options).map_err(|e| e.render())?;
    for o in outs.iter().filter(|o| !o.extern_only) {
        let forms = potion::write_forms(o, &project.output).unwrap();
        potion::erlc(&forms, &project.output).unwrap();
        let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("nif-target");
        let _guard = NIF_BUILD.lock().unwrap_or_else(|e| e.into_inner());
        potion::build_nif(o, &project.output, Some(&target))?;
    }
    Ok(project.output)
}

#[test]
fn extern_rust_functions() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // The example: std, the libm crate and the project's geometry.rs.
    let dir = out_dir("rust");
    let root = dir.join("rust");
    copy_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/rust"), &root);
    let out = build_project(&root, potion::Options::default()).unwrap_or_else(|e| panic!("{e}"));
    assert_erlang(
        &out,
        &[
            "'Potion.Native':factorial(5.0) == 120.0",
            "'Potion.Native':distance(0.0, 0.0, 3.0, 4.0) == 5.0",
            "'Potion.Native':larger(3, 9) =:= 9",
            "'Potion.Native':rms(1.0, 7.0) == 5.0",
            "'Potion.Native':report(27.0) =:= <<\"side 3.0\">>",
            "'Potion.Native':factorials([3.0, 4.0]) == [6.0, 24.0]",
            // An infinite Rust result is badarith, a panic an ordinary error.
            "(catch 'Potion.Native':factorial(200.0)) =:= {'EXIT', badarith} orelse element(1, element(2, catch 'Potion.Native':factorial(200.0))) =:= badarith",
            "element(1, element(2, catch 'Potion.Native':square_side(-1.0))) =:= {rust_panic, <<\"negative area: -1\">>}",
            "'Potion.Native':square_side(16.0) == 4.0",
            "'Potion.Native':spread([1.0, 2.0, 6.0]) == 3.0",
            "'Potion.Native':spread([]) == 0.0",
            "'Potion.Native':label(<<\"side\">>, 2.0) =:= <<\"SIDE = 2.00\">>",
            "element(1, element(2, catch 'Potion.Native':label(<<255>>, 2.0))) =:= badarg",
        ],
    );
    let lock = std::fs::read_to_string(root.join("potion.lock")).unwrap();
    assert!(lock.contains("[[rust.package]]\n") && lock.contains("name = \"libm\""), "{lock}");
    assert!(!lock.contains("potion_nif_") && !root.join("Cargo.lock").exists(), "{lock}");

    // An exported declaration in another file; a pure function of another
    // module calling it is inlined into the caller's NIF.
    let root = dir.join("shared");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("potion.toml"), "[project]\nname = \"shared\"\n").unwrap();
    std::fs::write(root.join("src/decls.potion"), "extern rust module f64 as F64 { export pure function sqrt(x: float): float; }").unwrap();
    std::fs::write(root.join("src/a.potion"), "module A { export pure function root(x: float): float { return F64.sqrt(x); } }").unwrap();
    std::fs::write(root.join("src/b.potion"), "module B { export pure function twice(x: float): float { return A.root(x) * 2.0; } }").unwrap();
    let out = build_project(&root, potion::Options::default()).unwrap_or_else(|e| panic!("{e}"));
    assert_erlang(&out, &["'Potion.B':twice(9.0) == 6.0", "'Potion.A':root(4.0) == 2.0"]);
    // From code on the BEAM: a call, a value, a lambda, an inline body; a
    // panic or an infinite result still raises.
    std::fs::write(
        root.join("src/c.potion"),
        "extern rust module f64 as F64b { pure function ln(x: float): float; }\n\
         module C {\n\
             inline function log2(x: float): float { return F64b.ln(x) / F64b.ln(2.0); }\n\
             export function all(xs: list<float>): (float, list<float>, float, float) {\n\
                 let f = (x: float) -> F64.sqrt(x) * 2.0;\n\
                 return (F64.sqrt(16.0), List.map(xs, F64.sqrt), f(9.0), log2(8.0));\n\
             }\n\
             export function bad(): float { return F64b.ln(0.0); }\n\
         }",
    )
    .unwrap();
    let out = build_project(&root, potion::Options::default()).unwrap_or_else(|e| panic!("{e}"));
    assert_erlang(
        &out,
        &[
            "'Potion.C':all([1.0, 4.0]) == {4.0, [1.0, 2.0], 6.0, 3.0}",
            "element(1, element(2, catch 'Potion.C':bad())) =:= badarith",
        ],
    );
    let _ = std::fs::remove_file(root.join("src/c.potion"));

    // no_nif and beam_fallback need every pure function on the BEAM.
    let no_nif = potion::Options { beam_fallback: true, no_nif: true, ..Default::default() };
    let err = build_project(&root, no_nif).unwrap_err();
    assert!(err.contains("`f64::sqrt` is a Rust function") && err.contains("turn `no_nif` (`--no-nif`) off"), "{err}");
    let err = build_project(&root, potion::Options { beam_fallback: true, ..Default::default() }).unwrap_err();
    assert!(err.contains("`beam_fallback` (`--beam-fallback`)"), "{err}");

    // A declaration that does not fit the Rust function: the error points at it.
    std::fs::write(root.join("src/decls.potion"), "extern rust module f64 as F64 {\n    export pure function sqrt(x: float): float;\n    export pure function powi(x: float, n: int64): float;\n}").unwrap();
    std::fs::write(root.join("src/b.potion"), "module B { export pure function sq(x: float): float { return F64.powi(x, 2); } }").unwrap();
    let err = build_project(&root, potion::Options::default()).unwrap_err();
    assert!(err.contains("the Rust function `f64::powi` does not fit this declaration: mismatched types"), "{err}");
    assert!(err.contains("decls.potion:3:5"), "{err}");

    // A crate that is not a dependency.
    std::fs::write(root.join("src/b.potion"), "extern rust module nope { pure function f(x: float): float; }\nmodule B { export pure function g(x: float): float { return nope.f(x); } }").unwrap();
    let err = build_project(&root, potion::Options::default()).unwrap_err();
    assert!(err.contains("unknown Rust crate `nope`") && err.contains("[rust-dependencies]"), "{err}");
}

#[test]
fn collections_example() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("collections");
    build_files(&[("Collections.potion", &read_example("Collections.potion"))], &potion::Options::default(), &dir);
    let p = |call: &str, want: &str| format!("'Potion.Collections':{call} =:= {want}");
    assert_erlang(
        &dir,
        &[
            &p("summary()", "{[1, 2, 3, 5, 8], [<<\"a\">>, <<\"b\">>, <<\"c\">>, <<\"d\">>], 8, 18}"),
            &p("rest([1, 2, 3], 2)", "[3]"),
            &p("with_tax(#{<<\"tea\">> => 4.0})", "#{<<\"tea\">> => 5.0}"),
            &p("cheap(#{<<\"tea\">> => 4.0, <<\"cake\">> => 12.0})", "#{<<\"tea\">> => 4.0}"),
            &p("double_first([])", "none"),
            &p("parse_age(<<\"abc\">>)", "{ok, 30}"),
            &p("parse_age(<<>>)", "{error, <<\"bad age\">>}"),
        ],
    );
}

#[test]
fn nothing_after_raise() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // `raise` ends the function: what follows an `if`, a `match` or a loop's
    // round is not copied into a branch that raises.
    let dir = out_dir("after-raise");
    let src = r#"module After {
    export function withdraw(balance: int, amount: int): int {
        if (amount < 0) {
            raise "negative";
        }
        return balance - amount;
    }

    export function in_else(n: int): int {
        let m = n;
        if (n > 0) {
            m = n * 2;
        } else {
            raise "not positive";
        }
        return m;
    }

    export function both(n: int): int {
        if (n > 0) {
            raise "positive";
        } else {
            raise "not positive";
        }
    }

    export function nested(n: int): int {
        if (n > 0) {
            if (n > 10) {
                raise "big";
            } else {
                raise "small";
            }
        }
        return n;
    }

    export function arms(n: int): int {
        match (n) {
            0 -> raise "zero",
            1 -> {
                raise "one";
            },
            _ -> {},
        }
        return n;
    }

    export function bound(n: int): int {
        const k = match (n) {
            0 -> raise "zero",
            1 -> {
                return 100;
            },
            _ -> n * 2,
        };
        return k + 1;
    }

    export function in_loop(xs: list<int>): int {
        let total = 0;
        for (const x in xs) {
            if (x < 0) {
                raise "negative";
            }
            total += x;
        }
        return total;
    }

    export function let_else(o: Option<int>): int {
        let total = 1;
        if (total > 0) {
            const Ok(v) = o else {
                raise "none";
            };
            total += v;
        }
        return total;
    }

    export function deferred(n: int): int {
        defer IO.print("");
        if (n < 0) {
            raise "negative";
        }
        return n;
    }

    export function uses(x: int): int {
        return checked(x) + 1;
    }

    inline function checked(x: int): int {
        if (x < 0) {
            raise "negative";
        }
        return x * 2;
    }
}
"#;
    let pure = r#"module PureAfter {
    export pure function half(n: int64): int64 {
        if (n < 0) {
            raise "negative";
        }
        let m = n;
        if (n % 2 == 1) {
            raise "odd";
        } else {
            m = n + 2;
        }
        return m / 2;
    }

    export pure function pick(n: int64): int64 {
        const k = match (n) {
            0 -> raise "zero",
            1 -> {
                return 10;
            },
            _ -> n * 2,
        };
        return k;
    }

    export pure function always(n: int64): int64 {
        raise "never";
    }

    export pure function first(xs: list<int64>): int64 {
        const [x, ...rest] = xs else {
            raise "empty";
        };
        return x;
    }
}
"#;
    let sources = vec![(PathBuf::from("After.potion"), src.to_string()), (PathBuf::from("PureAfter.potion"), pure.to_string())];
    let outs = potion::compile_sources_with(sources, &[], &potion::Options::default()).unwrap_or_else(|e| panic!("{}", e.render()));
    for out in &outs {
        let forms = potion::write_forms(out, &dir).unwrap();
        potion::erlc(&forms, &dir).unwrap();
        if out.module == "Potion.After" {
            // `error(...)` ends its clause: nothing follows it.
            let erl = std::fs::read_to_string(potion::write_erl(&forms, &dir).unwrap()).unwrap();
            let raises: Vec<&str> = erl.lines().filter(|l| l.contains("error(<<")).collect();
            assert!(raises.len() >= 12, "{erl}");
            assert!(raises.iter().all(|l| !l.trim_end().ends_with(',')), "{erl}");
            // A `defer` whose rest returns or raises on every path has no code
            // for going on after its `try`.
            assert!(!erl.contains("{done} ->"), "{erl}");
        }
    }
    // The Rust of pure functions returns the error, and has nothing after a
    // final `return` or `raise`.
    let native = outs.iter().find_map(|o| o.rust.as_ref()).unwrap();
    assert!(native.contains("return Err(Fb::Raise(") && !native.contains("let _ = { return Err("), "{native}");
    for name in ["always", "first"] {
        let f = &native[native.find(&format!("fn p_PureAfter__{name}")).unwrap()..];
        assert!(!f[..f.find("\n}\n").unwrap()].contains("unreachable"), "{native}");
    }
    for out in outs.iter().filter(|o| o.rust.is_some()) {
        build_nif(out, &dir);
    }
    let raises = |call: &str, text: &str| format!("try {call} of _ -> false catch error:<<\"{text}\">> -> true end");
    assert_erlang(
        &dir,
        &[
            "'Potion.After':withdraw(10, 3) =:= 7",
            &raises("'Potion.After':withdraw(10, -1)", "negative"),
            "'Potion.After':in_else(2) =:= 4",
            &raises("'Potion.After':in_else(0)", "not positive"),
            &raises("'Potion.After':both(1)", "positive"),
            &raises("'Potion.After':both(0)", "not positive"),
            &raises("'Potion.After':nested(20)", "big"),
            &raises("'Potion.After':nested(5)", "small"),
            "'Potion.After':nested(0) =:= 0",
            &raises("'Potion.After':arms(0)", "zero"),
            &raises("'Potion.After':arms(1)", "one"),
            "'Potion.After':arms(5) =:= 5",
            &raises("'Potion.After':bound(0)", "zero"),
            "'Potion.After':bound(1) =:= 100",
            "'Potion.After':bound(3) =:= 7",
            "'Potion.After':in_loop([1, 2]) =:= 3",
            &raises("'Potion.After':in_loop([1, -1])", "negative"),
            "'Potion.After':let_else({ok, 2}) =:= 3",
            &raises("'Potion.After':let_else(none)", "none"),
            "'Potion.After':deferred(3) =:= 3",
            &raises("'Potion.After':deferred(-1)", "negative"),
            "'Potion.After':uses(2) =:= 5",
            &raises("'Potion.After':uses(-2)", "negative"),
            "'Potion.PureAfter':half(4) =:= 3",
            &raises("'Potion.PureAfter':half(-2)", "negative"),
            &raises("'Potion.PureAfter':half(3)", "odd"),
            &raises("'Potion.PureAfter':pick(0)", "zero"),
            "'Potion.PureAfter':pick(1) =:= 10",
            "'Potion.PureAfter':pick(3) =:= 6",
            &raises("'Potion.PureAfter':always(1)", "never"),
            "'Potion.PureAfter':first([4, 5]) =:= 4",
            &raises("'Potion.PureAfter':first([])", "empty"),
        ],
    );
    // What the error says code after it follows.
    for (body, want) in [
        ("raise \"x\"; return 1;", "unreachable code after `raise`"),
        ("return 1; return 2;", "unreachable code after `return`"),
        ("if (n > 0) { raise \"a\"; } else { return 2; } return 3;", "unreachable code: the statement above never goes on to the next one"),
        ("for (const x in [1]) { break; n += x; } return n;", "unreachable code after `break`"),
    ] {
        let message = compile_error(&[("U.potion", &format!("module U {{ export function f(n: int): int {{ {body} }} }}"))], &potion::Options::default());
        assert!(message.contains(want), "{body}: {message}");
    }
}

/// Inline bodies, strings and `void` calls as short Erlang: no applied funs,
/// no variables for literals, no `ok` nobody reads.
#[test]
fn short_erlang() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let source = r#"module Short {
    export function hello() {
        IO.println("Mixing the potion...");
    }
    export function text(n: string, i: int): string {
        IO.println("${n} has ${i}");
        sleep(5);
        return "a${"b"}c${1}${n}";
    }
    export function more(xs: list<int>, s: string): list<int> {
        List.each(xs, (x) -> IO.print("${x}"));
        const one = File.exists("a${s}");
        return List.map(xs, (x) -> x + 1);
    }
    export function fails(
        s: string
    ): string {
        const upper = String.upper(
            s
        );
        return "${upper}!";
    }
}
"#;
    let dir = out_dir("short_erlang");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Short.potion"), source).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_potion")).arg("build").arg(dir.join("Short.potion")).arg("-o").arg(&dir).arg("--emit-erl").output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let erl = std::fs::read_to_string(dir.join("Potion.Short.erl")).unwrap();
    let body: String = erl.lines().skip_while(|l| !l.starts_with("hello()")).filter(|l| !l.starts_with("-spec")).collect();
    let tight = |s: &str| s.split_whitespace().collect::<String>();
    assert_eq!(
        tight(&body),
        tight(r#"hello() -> io:put_chars(<<"Mixing the potion...\n">>). text(N, I) -> io:put_chars(<<N/binary, " has ", (integer_to_binary(I))/binary, "\n">>), timer:sleep(5), <<"abc1",N/binary>>. more(Xs, S) -> lists:foreach(fun(X) -> io:put_chars(integer_to_binary(X)) end, Xs), One = filelib:is_file(<<"a",S/binary>>), lists:map(fun(X@1) -> X@1 + 1 end, Xs). fails(S) -> Upper = string:uppercase(S), <<Upper/binary,"!">>."#)
    );
    // A failure in an inline body is at the line of the call.
    assert_erlang(&dir, &["try 'Potion.Short':fails(foo) catch error:_:St -> {_, fails, 1, At} = lists:keyfind('Potion.Short', 1, St), {line, 18} =:= lists:keyfind(line, 1, At) end"]);

    // The same values, effects and order as calls.
    let order = r#"
extern module erlang {
    unchecked function put(key: atom, value: list<int>): list<int>;
    unchecked function get(key: atom): list<int>;
}
module O {
    function log(n: int): int { const old = erlang.get(#log); erlang.put(#log, [n, ...old]); return n; }
    inline function sub(a: int, b: int): int -> b - a;
    inline function add3(a: int, b: int, c: int): int -> a + b * 2 + c;
    inline function twice(a: int): int -> a + a;
    inline function skip(a: int, b: int): int -> b;
    inline function maybe(c: bool, a: int): int -> c ? a : 0;
    inline function each(xs: list<int>, a: int): list<int> -> [x in xs -> x + a];
    inline function late(a: int, f: Fn<int, int>): int { log(50); return f(a); }
    inline function clamp(n: int): int { if (n > 10) { n = 10; } n += 1; return n; }
    inline function early(xs: list<int>): int { for (const x in xs) { if (x > 1) { return x; } } return -1; }
    inline function word(a: string, b: string): string -> "${b}-${a}";
    inline function wait(ms: int): string {
        const p = spawn receives int { receive { n -> show(n), after ms -> show(ms) }; };
        send(p, 5);
        return "late";
    }
    inline function guarded(n: int, m: int): string -> match (n) { x if x > m -> "big", _ -> "small" };
    function show(n: int): string { log(n); return "s${n}"; }
    function run(f: Fn<int>): (int, list<int>) { erlang.put(#log, []); const r = f(); return (r, erlang.get(#log)); }
    export function all(): list<(int, list<int>)> {
        const x = 7;
        return [
            run(() -> sub(log(1), log(2))),
            run(() -> sub(log(1), 5)),
            run(() -> add3(log(1), log(2), log(3))),
            run(() -> add3(x, log(2), log(3))),
            run(() -> twice(log(4))),
            run(() -> skip(log(1), log(2))),
            run(() -> maybe(false, log(9))),
            run(() -> List.length(each([1, 2, 3], log(9)))),
            run(() -> late(log(1), (n) -> n + log(2) + x)),
            run(() -> clamp(log(20)) + clamp(3)),
            run(() -> early([log(1), log(2), 3])),
            run(() -> log(1) |> sub(log(2), _)),
            run(() -> log(1) |> add3(log(2), _, log(3))),
            run(() -> log(1) |> add3(x, _, log(3))),
        ];
    }
    export function loops(): list<int> {
        let out: list<int> = [];
        for (const i in 1..3) {
            out = [early([i, i + 1]), ...out];
            if (clamp(i) == 3) { continue; }
            out = [clamp(i + 9), ...out];
        }
        return out;
    }
    export function text(): (string, string, string, list<int>, string) {
        erlang.put(#log, []);
        const a = word(show(1), show(2));
        const w = "${wait(1)}${wait(2)}é${1}${#tea}${true}${2.5}";
        return (a, w, guarded(log(3), log(2)), erlang.get(#log), word("ü", "x"));
    }
}
"#;
    build_files(&[("O.potion", order)], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[
            "'Potion.O':all() =:= [{1, [2,1]}, {4, [1]}, {8, [3,2,1]}, {14, [3,2]}, {8, [4]}, {2, [2,1]}, {0, [9]}, {3, [9]}, {10, [2,50,1]}, {15, [20]}, {2, [2,1]}, {-1, [2,1]}, {7, [3,2,1]}, {12, [3,1]}]",
            "'Potion.O':loops() =:= [11, 3, 2, 11, 2]",
            "'Potion.O':text() =:= {<<\"s2-s1\">>, <<\"latelate\u{e9}1teatrue2.5\"/utf8>>, <<\"big\">>, [2,3,2,1], <<\"x-\u{fc}\"/utf8>>}",
        ],
    );
}

#[test]
fn inline_functions() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("inline");
    build_files(&[("Inline.potion", &read_example("Inline.potion"))], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[
            "'Potion.Inline':demo() =:= {[3, 2, 1], 10, 0, {ok, 42}, {error, <<\"no id yet\">>}, [[2, 1], [4, 3]]}",
            // Not compiled: only `demo` is exported.
            "lists:usort([F || {F, _} <- 'Potion.Inline':module_info(exports)]) =:= [demo, module_info]",
        ],
    );

    // From another module: the body calls its module's exported functions by
    // name; arguments run once, in order.
    let util = r#"
module Util {
    export inline function twice_then(x: int, f: Fn<int, int>): int {
        let x2 = helper(x);
        return f(x2);
    }
    export function helper(x: int): int {
        return x * 2;
    }
    export inline function shout(): void {
        let ignored = 1;
    }
}
"#;
    let main = r#"
extern module erlang {
    unchecked function put(key: atom, value: list<int>): list<int>;
    unchecked function get(key: atom): list<int>;
}
module Main {
    function log(n: int): int {
        let old = erlang.get(#log);
        erlang.put(#log, [n, ...old]);
        return n;
    }
    export function run(): (int, list<int>, int) {
        erlang.put(#log, []);
        let x = 100;
        let r = Util.twice_then(log(1), (y) -> y + log(2) + x);
        Util.shout();
        return (r, erlang.get(#log), x);
    }
}
"#;
    build_files(&[("Util.potion", util), ("Main.potion", main)], &potion::Options::default(), &dir);
    assert_erlang(&dir, &["'Potion.Main':run() =:= {104, [2, 1], 100}"]);

    // The lib's thin wrappers are inline: a call becomes the call it wraps,
    // as a value too, and a struct's function as well (`t.add(d)`,
    // `t.is_before` as a value, `DateTime.to_string_at(t, 180)`).
    let uses = r#"
module Uses {
    export function dates(): (int, bool, bool, int, string, string, int, int) {
        const t = DateTime(86400000);
        const later = t.add(Duration(hours: 1));
        const before = t.is_before;
        const day = Date(2026, 12, 25);
        return (later.diff_ms(t), later.is_after(t), before(later), Duration(minutes: 2).to_ms(), t.to_string(), DateTime.to_string_at(t, 180), day.day_of_week(), Date.day_of_week(day));
    }

    export function values(): (list<bool>, list<int>, list<string>) {
        const t = DateTime(1000);
        const ts = [DateTime(0), DateTime(2000)];
        return (List.map(ts, t.is_after), List.map([Duration(ms: 5)], Duration.to_ms), List.map(ts, DateTime.to_string));
    }

    export function tasks(): (int, Option<int>, list<int>, list<int>, bool) {
        const t = Task.start(() -> 21 * 2);
        const slow = Task.start(() -> {
            sleep(5000);
            return 1;
        });
        const r = Task.await_within(slow, 10);
        Task.stop(slow);
        return (Task.await(t), r, Task.map([1, 2], (x) -> x * 10), Task.map_limit([3], 1, (x) -> x + 1), DateTime.now().unix_ms > 0);
    }

    export function misc(): (bool, Option<int>, Option<int>) {
        List.each([], IO.println);
        [""] |> List.each(IO.print);
        return (File.exists("/no/such/file"), Int.parse("ff", base: 16), Int.parse("12"));
    }
}
"#;
    let outs = potion::compile_sources_with(vec![(PathBuf::from("Uses.potion"), uses.to_string())], &[], &potion::Options::default())
        .unwrap_or_else(|e| panic!("{}", e.render()));
    let own = outs.iter().find(|o| o.module.ends_with("Uses")).unwrap();
    // No function of theirs is called; a struct value of theirs is made by
    // its module (another module's record is made by its constructor).
    let remotes = remote_calls(&own.forms);
    for m in ["IO", "List", "File", "Int", "Task", "DateTime", "Date", "Duration"] {
        let module = format!("'Potion.{m}'");
        let calls: Vec<_> = remotes.iter().filter(|(r, f)| *r == module && f != "'$potion_new'").collect();
        assert!(calls.is_empty(), "a call of `{m}`: {calls:?}\n{}", own.forms);
    }
    // (What `Task.start` wraps.)
    assert!(own.forms.contains("{remote,") && own.forms.contains("'Potion.task@'"), "{}", own.forms);
    for out in &outs {
        let forms = potion::write_forms(out, &dir).unwrap();
        potion::erlc(&forms, &dir).unwrap();
    }
    assert_erlang(
        &dir,
        &[
            "'Potion.Uses':dates() =:= {3600000, true, true, 120000, <<\"1970-01-02T00:00:00.000Z\">>, <<\"1970-01-02T03:00:00.000+03:00\">>, 5, 5}",
            "'Potion.Uses':values() =:= {[true, false], [5], [<<\"1970-01-01T00:00:00.000Z\">>, <<\"1970-01-01T00:00:02.000Z\">>]}",
            "'Potion.Uses':tasks() =:= {42, none, [10, 20], [4], true}",
            "'Potion.Uses':misc() =:= {false, {ok, 255}, {ok, 12}}",
        ],
    );

    for (src, want) in [
        ("module T { export inline function f(n: int): int { return f(n); } }", "inline function `f` calls itself:"),
        (
            "module T { export inline function f(n: int): int { return g(n); } inline function g(n: int): int { return f(n); } }",
            "calls itself (through `g`)",
        ),
        (
            "module T { export inline function f(n: int): int { return h(n); } function h(n: int): int { return n; } }",
            "exported inline function `f` calls `h`, which is not exported",
        ),
        ("module T { inline function w() { } export function k() { spawn w(); } }", "`spawn` cannot start an `inline` function"),
        ("module T { export inline function w() receives int { } }", "cannot take messages"),
        ("module T { export pure inline function w(): int64 { return 1; } }", "a pure function cannot be `inline` yet"),
        ("module T { export portable function w(): int64 { return 1; } }", "`portable` is only for lib functions"),
        ("module T { export inline pure function w(): int64 { return 1; } }", "a pure function cannot be `inline` yet"),
    ] {
        let err = compile_error(&[("T.potion", src)], &potion::Options::default());
        assert!(err.contains(want), "{src}: {err}");
        // The editor check finds the same.
        let err = potion::check_file(Path::new("T.potion"), src, &[]).unwrap_err().message;
        assert!(err.contains(want), "{src}: {err}");
    }
    // A private inline function may call private functions; `inline` stays a name.
    build_files(
        &[(
            "P.potion",
            "module P { inline function f(n: int): int { return h(n); } function h(n: int): int { return n + 1; } export function inline(): int { return f(1); } }",
        )],
        &potion::Options::default(),
        &dir,
    );
    assert_erlang(&dir, &["'Potion.P':inline() =:= 2"]);
}

#[test]
fn structs() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("structs");
    build_files(&[("Structs.potion", &read_example("Structs.potion"))], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[
            "'Potion.Structs':demo() =:= {<<\"Ms. Ada\">>, 37, [<<\"Dr. Ada\">>, <<\"Prof. Ada\">>], [<<\"Ada\">>, <<\"Guest is away\">>], \
             <<\"Tom (a young cat), Rex (a dog), Old Tom\">>, 3}",
            "'Potion.Structs':average_age(['Potion.User':guest(), 'Potion.User':birthday('Potion.User':guest())]) =:= 0",
            // A struct value is a native record of its module.
            "'Potion.User':guest() =:= #'Potion.User':'User'{name = <<\"Guest\">>, age = 0, active = false}",
            // Its functions take it first, from Erlang too.
            "records:get(age, 'Potion.User':birthday('Potion.User':guest())) =:= 1",
        ],
    );
    // The editor check sees the whole file.
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/Structs.potion");
    let m = potion::check_file(&path, &read_example("Structs.potion"), &[]).unwrap_or_else(|e| panic!("{}", e.message));
    assert_eq!(m.name, "Structs");
    assert_eq!(m.structs.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["User", "Page", "Cat", "Dog", "Structs.Tally"]);

    // A struct in another file, used only through a value: its file is found
    // by name, like a module's; `u.birthday()` is a call into `User`.
    let user = "struct User(name: string, age: int) { export function birthday(u: User): User { return {...u, age: u.age + 1}; } }";
    let users = "module Users { export function ada(): User { return User(\"Ada\", age: 36); } }";
    let app = "module App { export function main(): int { let u = Users.ada(); return u.birthday().age; } }";
    let dir2 = out_dir("structs_files");
    let files = [("App.potion", app), ("Users.potion", users), ("User.potion", user)];
    build_files(&files, &potion::Options::default(), &dir2);
    assert_erlang(&dir2, &["'Potion.App':main() =:= 37"]);

    // The editor check of a file that uses structs of other files.
    let disk = out_dir("structs_disk");
    std::fs::create_dir_all(&disk).unwrap();
    for (name, text) in files {
        std::fs::write(disk.join(name), text).unwrap();
    }
    potion::check_file(&disk.join("App.potion"), app, &[]).unwrap_or_else(|e| panic!("{}", e.message));

    // Extern declarations of the file, generic functions as dot values,
    // pipes into dot calls, uppercase function names, and a variable named
    // like an extern module (a struct value calls its struct, other values
    // the extern module).
    let src = r#"
extern module lists { function reverse(xs: list<int>): list<int>; }
struct Box(xs: list<int>) {
    export function flip(b: Box): Box { return {...b, xs: lists.reverse(b.xs)}; }
    export function tag<T>(b: Box, x: T): (list<int>, T) { return (b.xs, x); }
    export function Make(n: int): Box { return Box([n, n + 1]); }
    export function twice(b: Box): list<int> {
        const flip = (x: int) -> x;
        return b.flip().flip().xs;
    }
}
module Edge {
    export function main(): (list<int>, list<(list<int>, string)>, list<int>, list<int>, list<int>) {
        const b = Box.Make(1);
        const lists = b;
        const (piped, _) = "x" |> Box([7]).tag();
        return (b.flip().xs, List.map(["a"], b.tag), lists.flip().xs, piped, b.twice());
    }
    export function other(): list<int> { const lists = 3; return lists.reverse([1, lists]); }
}"#;
    let dir3 = out_dir("structs_edge");
    let outs = potion::compile_sources_with(vec![(PathBuf::from("Edge.potion"), src.to_string())], &[], &potion::Options::default())
        .unwrap_or_else(|e| panic!("{}", e.render()));
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    for out in &outs {
        potion::erlc(&potion::write_forms(out, &dir3).unwrap(), &dir3).unwrap();
    }
    assert_erlang(
        &dir3,
        &[
            "'Potion.Edge':main() =:= {[2, 1], [{[1, 2], <<\"a\">>}], [2, 1], [7], [1, 2]}",
            "'Potion.Edge':other() =:= [3, 1]",
        ],
    );

    // A struct inside a module is private to it (and to its other structs).
    let shop = r#"
namespace Store;
module Shop {
    struct Item(
        name: string,
        price: int,
    ) {
        export function discounted(item: Item): Item { return {...item, price: item.price - 1}; }
        export function cheap(): Item { return Item("pen", price: 1); }
        export function price(): int { return 0; }
    }
    struct Cart(items: list<Item>);
    function total(cart: Cart): int { return List.reduce(cart.items, 0, (acc, i) -> acc + i.price); }
    export function main(): int {
        let cart = Cart([Item("book", price: 10).discounted(), Item.cheap()]);
        return match (cart.items) {
            [Item(_, price: 9), ..._] -> total(cart),
            _ -> 0,
        };
    }
}"#;
    let dir4 = out_dir("structs_private");
    build_files(&[("Shop.potion", shop)], &potion::Options::default(), &dir4);
    assert_erlang(&dir4, &["'Potion.Store.Shop':main() =:= 10", "'Potion.Store.Shop.Item':cheap() =:= #'Potion.Store.Shop.Item':'Item'{name = <<\"pen\">>, price = 1}"]);
    for (body, want) in [
        ("export function f(): int { return Shop.Item.cheap().price; }", "struct `Store.Shop.Item` is private to module `Store.Shop`"),
        ("export function f(): int { let i = Shop.Item(\"a\", price: 1); return 1; }", "is private to module `Store.Shop`"),
        ("function f(i: Shop.Item) { }", "is private to module `Store.Shop`"),
    ] {
        let src = format!("namespace Store; module Other {{ {body} }}");
        let err = compile_error(&[("Other.potion", &src), ("Shop.potion", shop)], &potion::Options::default());
        assert!(err.contains(want), "{body}: {err}");
    }
    for (src, want) in [
        ("module Leak { struct Secret(v: int); export function f(): Secret { return Secret(1); } }", "struct `Secret` is private to module `Leak`, so exported function `f` cannot use it"),
        ("module Leak { struct Secret(v: int); export type S = list<Secret>; export function f(): int { return 1; } }", "so exported type `S` cannot use it"),
        ("struct A(v: int) { struct B(w: int); } module M { }", "a struct cannot be declared inside a struct"),
    ] {
        let err = compile_error(&[("M.potion", src)], &potion::Options::default());
        assert!(err.contains(want), "{src}: {err}");
    }

    // Errors.
    let user = "struct User(name: string, age: int, active: bool = true) { \
                export function rename(u: User, n: string): User { return {...u, name: n}; } \
                export function guest(): User { return User(\"Guest\", age: 0); } }";
    for (body, want) in [
        ("export function f(): User { return User(\"a\"); }", "struct `User` needs a value for field(s) `age` (they have no default)"),
        ("export function f(): User { return User(\"a\", 1, ag: 3); }", "struct `User` has no field or function `ag`"),
        ("export function f(): User { return User(\"a\", age: 1, age: 2); }", "field `age` is given twice"),
        ("export function f(): User { return User(age: 1, \"a\"); }", "positional fields come before named ones"),
        ("export function f(): User { return User(\"a\", 1, true, 4); }", "struct `User` has 3 field(s), but more values were given"),
        ("export function f(u: User): int { return u.agee; }", "struct `User` has no field or function `agee`"),
        ("export function f(u: User): User { return {...u, nam: \"x\"}; }", "struct `User` has no field or function `nam`"),
        ("export function f(u: User): User { return u.guest(); }", "the first parameter of `User.guest` is not a `User`"),
        ("export function f(x: int): int { return x.abs(); }", "`.abs(...)` calls a function of a struct, and `int` is not one"),
        ("export function f(): int { const g = (x: int) -> x; return g(x: 2); }", "a function value takes its arguments by position"),
        ("export pure function f(u: User, m: map<string, int>): int64 { return 1; }", "cannot use `map<string, int>` in a pure function yet"),
        ("type T = User | map<string, int>; export function f(t: T): int { return 1; }", "cannot be told apart at run time"),
        ("export function f(u: Usr): int { return 1; }", "unknown type `Usr`"),
        ("export function f(u: User): string { return match (u) { User(name, active: true) -> name }; }", "does not cover `User(_, _, false)`"),
    ] {
        let src = format!("module M {{ {body} }}");
        let err = compile_error(&[("M.potion", &src), ("User.potion", user)], &potion::Options::default());
        assert!(err.contains(want), "{body}: {err}");
    }
    for (src, want) in [
        ("struct User(name: string) { function name(u: User): string { return u.name; } } module M { }", "both a field and a function"),
        ("struct User(name: string, age: int = f()); module M { export function f(): int { return 1; } }", "a field's default is a constant"),
        ("struct User(name: string); module User { }", "`User` is already declared in this file"),
        ("struct User(name: string); module A { } module B { }", "a file has one `module`"),
        ("struct user(name: string); module M { }", "a struct name starts with an uppercase letter: `User`"),
        ("struct User() { export function f(): int { return 1; } } module M { }", "a struct has at least one"),
        ("struct User(name: string) { export function f(): int { return 1; } age: int } module M { }", "a struct's fields go in its parentheses"),
        ("struct User { name: string, age: int } module M { }", "the fields go in parentheses: `struct User(name: string, age: int) { functions }`"),
        ("struct User(name: string) module M { }", "`{` with the struct's functions, or `;`"),
        ("struct User(name: map<string, int>) { pure function f(u: User): int64 { return 1; } } module M { }", "cannot use `map<string, int>` in a pure function yet"),
        ("module M { function f(u: User) { } }", "unknown type `User`"),
    ] {
        let err = compile_error(&[("M.potion", src)], &potion::Options::default());
        assert!(err.contains(want), "{src}: {err}");
    }
    // An unused struct result is a warning: a call gives a new struct.
    let src = "module M { export function f(u: User) { u.rename(\"x\"); } }";
    let outs = potion::compile_sources_with(
        vec![(PathBuf::from("M.potion"), src.to_string()), (PathBuf::from("User.potion"), user.to_string())],
        &[],
        &potion::Options::default(),
    )
    .unwrap_or_else(|e| panic!("{}", e.render()));
    assert!(outs.iter().flat_map(|o| &o.warnings).any(|w| w.message.contains("this `User` is not used")));
}

#[test]
fn structs_from_elixir() {
    let elixir = potion::deps::elixir_paths();
    if !have_erlang() || elixir.is_empty() {
        eprintln!("skipping: erl or elixir not found");
        return;
    }
    let src = "struct User(name: string, age: int = 1) { export function birthday(u: User): User { return {...u, age: u.age + 1}; } }";
    let dir = out_dir("structs_elixir");
    let outs = potion::compile_sources_with(vec![(PathBuf::from("User.potion"), src.to_string())], &[], &potion::Options::default())
        .unwrap_or_else(|e| panic!("{}", e.render()));
    for out in &outs {
        potion::erlc(&potion::write_forms(out, &dir).unwrap(), &dir).unwrap();
        if out.bridge.is_empty() {
            continue; // a run-time module (`code_change` calls Potion.migrate@)
        }
        let bridge = dir.join(format!("{}.abstr", potion::codegen::bridge_module(&out.module)));
        std::fs::write(&bridge, &out.bridge).unwrap();
        potion::erlc(&bridge, &dir).unwrap();
    }
    // A struct value is a native record, not an Elixir struct: `new/1`
    // builds one from keywords (the defaults filled in), `update/2` changes
    // fields, `to_map/1` reads them all.
    let code = r#"u = Potion.User.new(name: "Ada"); %{name: "Ada", age: 2} = Potion.User.to_map(Potion.User.birthday(u)); %{name: "Bo", age: 1} = Potion.User.to_map(Potion.User.update(u, name: "Bo")); true = Potion.User.birthday(u) == Potion.User.new(name: "Ada", age: 2); IO.write("ok")"#;
    let out = Command::new("elixir").args(["-pa"]).arg(&dir).args(["-e", &format!("Code.eval_string(~S[{code}])")]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "ok", "{}", String::from_utf8_lossy(&out.stderr));
    // A field without a default is required, a key it does not have is an
    // error, as for an Elixir struct; `update/2` knows the fields too.
    for (code, message) in [
        ("Potion.User.new(age: 3)", "** (ArgumentError) the following keys must also be given when building Potion.User: [:name]"),
        ("Potion.User.new(name: \"Ada\", nick: \"A\")", "** (ArgumentError) unknown keys for Potion.User: [:nick]"),
        ("Potion.User.update(Potion.User.new(name: \"Ada\"), nick: \"A\")", ":badfield, {{:\"Potion.User\", :User}, :nick}"),
    ] {
        let out = Command::new("elixir").args(["-pa"]).arg(&dir).args(["-e", &format!("Code.eval_string(~S[{code}])")]).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success() && err.contains(message), "{code}: {err}");
    }
}

#[test]
fn servers() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("servers");
    build_files(&[("Servers.potion", &read_example("Servers.potion"))], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[
            "'Potion.Servers':demo() =:= {{ok, <<\"green\">>}, {ok, <<\"black\">>}, none, 1, {ok, <<\"white\">>}}",
            // Real `gen_server`s: Erlang calls the client functions with a pid.
            "begin P = 'Potion.Cache':start_detached(#'Potion.Cache':'Cache'{items = #{}, reads = 0}), ok = 'Potion.Cache':put(P, <<\"a\">>, <<\"b\">>), \
             {ok, <<\"b\">>} = 'Potion.Cache':get(P, <<\"a\">>), {ok, <<\"b\">>} = gen_server:call(P, {get, <<\"a\">>}), \
             P ! not_a_message, P ! {expire, <<\"a\">>}, none =:= 'Potion.Cache':get(P, <<\"a\">>) end",
        ],
    );

    // A failing `init` raises in the caller, once, for both starts.
    let bad = r#"
server Bad(n: int) {
    function init(state: Bad): Bad { return {...state, n: 10 / state.n}; }
    export call get(state: Bad): int { return state.n; }
}
module Main {
    export function linked(n: int): int { let b = Bad.start(n); return b.get(); }
    export function detached(n: int): int { let b = Bad.start_detached(n); return b.get(); }
}"#;
    let dir2 = out_dir("servers_bad");
    build_files(&[("Bad.potion", bad)], &potion::Options::default(), &dir2);
    assert_erlang(
        &dir2,
        &[
            "'Potion.Main':linked(5) =:= 2",
            "element(1, element(1, element(2, catch 'Potion.Main':linked(0)))) =:= server_start_failed",
            "element(1, element(1, element(2, catch 'Potion.Main':detached(0)))) =:= server_start_failed",
            "receive _ -> false after 100 -> true end",
        ],
    );

    // A call to a server of its own type may wait for itself.
    let src = "server Loop(n: int = 0) { \
               export call get(state: Loop): int { return state.n; } \
               export call twice(state: Loop, other: server<Loop>): int { return other.get() * 2; } }";
    let outs = potion::compile_sources_with(vec![(PathBuf::from("Loop.potion"), src.to_string())], &[], &potion::Options::default())
        .unwrap_or_else(|e| panic!("{}", e.render()));
    let warnings: Vec<String> = outs.iter().flat_map(|o| o.warnings.iter().map(|w| w.message.clone())).collect();
    assert!(warnings.iter().any(|w| w.contains("`get` is a `call` of this server's own type")), "{warnings:?}");

    let cache = "server Cache(items: map<string, string> = {}) { \
                 export call get(state: Cache, key: string): Option<string> { return Map.get(state.items, key); } \
                 export cast put(state: Cache, key: string, value: string): Cache { return {...state, items: {...state.items, [key]: value}}; } \
                 receive(state: Cache, message: #clean): Cache { return Cache(); } }";
    for (body, want) in [
        ("export function f(): int { let c = Cache.start(); return c.get(1); }", "expected `string`"),
        ("export function f() { let c = Cache.start(); c.nope(); }", "server `Cache` has no `call` or `cast` named `nope` (it has: `get`, `put`)"),
        ("export function f() { let c = Cache.start(); send(c, #other); }", "this process takes `#clean` messages"),
        ("export function f(): Option<string> { return Cache.get(Cache(), \"a\"); }", "`get` is a `call` of server `Cache`: call it on a running server"),
        ("export function f(): Option<string> { return Cache().get(\"a\"); }", "it runs on a running server (`server<Cache>`), not on its state"),
        ("export function f() { let c = Cache.start(items: 3); }", "expected `map<string, string>`"),
        ("export function f(s: server<int>) { }", "`server<int>`: `int` is not a server"),
        ("export function f(): list<Option<string>> { return List.map([\"a\"], Cache.get); }", "`Cache.get` is a `call` of a server"),
    ] {
        let src = format!("module M {{ {body} }}");
        let err = compile_error(&[("M.potion", &src), ("Cache.potion", cache)], &potion::Options::default());
        assert!(err.contains(want), "{body}: {err}");
    }
    for (src, want) in [
        ("server S(n: int) { export cast put(state: S, n: int): int { return n; } }", "a `cast` takes the state first and gives the new state"),
        ("server S(n: int) { export call get(n: int): int { return n; } }", "a `call` takes the state first"),
        ("server S(n: int) { receive(state: S): S { return state; } }", "`receive` takes the state and a message"),
        ("server S(n: int) { export function init(state: S): S { return state; } }", "`init` takes the first state"),
        ("server S(n: int) { function start(): int { return 1; } }", "`start` is a name the compiler gives to a server's own functions"),
        ("server S(n: int) { export function f(): int receives int { return 1; } }", "not `receives`"),
        ("server S(n: int) { export cast put(state: S): S timeout 5 { return state; } }", "only a server's `call` has a `timeout`"),
        ("server S(n: int) { export receive(state: S, m: int): S { return state; } }", "`receive` takes the messages sent to the server: it is not exported"),
        ("server S<T>(n: T) { }", "a server cannot take type parameters yet"),
        ("server S(n: int) { export call init(state: S): int { return 1; } }", "`init` is a function the server runs itself"),
        ("struct U(n: int); module M { export function f(u: server<U>) { } }", "`server<U>`: `U` is not a server"),
        ("module M { function f() { let s = self(); } }", "`self()` is a `pid<T>`"),
    ] {
        let err = compile_error(&[("S.potion", src)], &potion::Options::default());
        assert!(err.contains(want), "{src}: {err}");
    }
}

#[test]
fn supervisors() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let example = read_example("Supervisors.potion");
    // One more copy, and a lone `Payments`-like supervisor under `one_for_one`.
    let extra = "supervisor Three { Payments(); Payments() as Eu; Payments() as Us; }\n\
                 supervisor Solo { Ledger(); Gateway(ledger: Ledger, fee: 0); }\n";
    let dir = out_dir("supervisors");
    build_files(&[("Supervisors.potion", &format!("{example}\n{extra}"))], &potion::Options::default(), &dir);
    assert_erlang(&dir, &["'Potion.Supervisors':demo() =:= {105, 1, 9, 149}"]);
    // A crashed child starts again from its initial state, under the same
    // name; the other children keep theirs (`one_for_one`).
    // `Old` and `Wait` (with suffix `k`, one per block of the same VM).
    let wait = |name: &str, k: &str| {
        format!(
            "Old{k} = whereis('{name}'), Wait{k} = fun W(0) -> timeout; W(N) -> case whereis('{name}') of P when is_pid(P), P =/= Old{k} -> P; _ -> timer:sleep(10), W(N - 1) end end"
        )
    };
    assert_erlang(
        &dir,
        &[
            &format!(
                "begin ok = 'Potion.App':start(), ok = 'Potion.Counter':add('Potion.App.Clicks', 5), \
                 ok = 'Potion.Counter':add('Potion.App.Errors', 1), {}, ok = 'Potion.Counter':crash('Potion.App.Clicks'), \
                 true = is_pid(Wait1(300)), \
                 {{100, 1}} =:= {{'Potion.Counter':get('Potion.App.Clicks'), 'Potion.Counter':get('Potion.App.Errors')}} end",
                wait("Potion.App.Clicks", "1")
            ),
            // Three copies of `Payments`, each with its own `Ledger`.
            "begin ok = 'Potion.Three':start(), 9 = 'Potion.Gateway':pay('Potion.Three.Gateway', 10), \
             49 = 'Potion.Gateway':pay('Potion.Three.Eu.Gateway', 50), 4 = 'Potion.Gateway':pay('Potion.Three.Us.Gateway', 5), \
             [9, 49, 4] =:= [ 'Potion.Ledger':total(L) || L <- ['Potion.Three.Ledger', 'Potion.Three.Eu.Ledger', 'Potion.Three.Us.Ledger'] ] end",
            // `Gateway` reaches the restarted `Ledger` (it keeps its name, not a pid).
            &format!(
                "begin ok = 'Potion.Solo':start(), 7 = 'Potion.Gateway':pay('Potion.Solo.Gateway', 7), {}, exit(Old2, kill), \
                 true = is_pid(Wait2(300)), 3 =:= 'Potion.Gateway':pay('Potion.Solo.Gateway', 3) end",
                wait("Potion.Solo.Ledger", "2")
            ),
        ],
    );
    // Other files that name only `App` (three files deep), checked as the
    // editor does; `Payments.start()` alone has paths from `Payments`.
    let counter = "server Counter(count: int = 0) { export call plus(state: Counter, n: int): int { return state.count + n; } \
                   export cast add(state: Counter, n: int): Counter { return {...state, count: state.count + n}; } }";
    let payments = "supervisor Payments { Counter() as Ledger; }";
    let app = "supervisor App { Counter(count: 1); Payments() as PaymentsEu; }";
    let user = "module Use { export function bump(): int { App.Counter.add(1); App.PaymentsEu.Ledger.add(5); \
                return (2 |> App.Counter.plus()) + App.PaymentsEu.Ledger.plus(0); } \
                export function alone(): int { Payments.start(); Payments.Ledger.add(3); return Payments.Ledger.plus(0); } \
                export function via(c: server<Counter>): int { return 3 |> c.plus(); } }";
    let disk = out_dir("supervisors_disk");
    std::fs::create_dir_all(&disk).unwrap();
    for (name, text) in [("Counter.potion", counter), ("Payments.potion", payments), ("App.potion", app), ("Use.potion", user)] {
        std::fs::write(disk.join(name), text).unwrap();
    }
    potion::check_file(&disk.join("Use.potion"), user, &[]).unwrap_or_else(|e| panic!("{}", e.message));
    let dir5 = out_dir("supervisors_files");
    let outs = potion::compile_files_with(&[disk.join("Use.potion")], &[], &potion::Options::default()).unwrap_or_else(|e| panic!("{}", e.render()));
    for o in &outs {
        potion::erlc(&potion::write_forms(o, &dir5).unwrap(), &dir5).unwrap();
    }
    assert_erlang(
        &dir5,
        &[
            "begin ok = 'Potion.App':start(), 9 =:= 'Potion.Use':bump() end",
            "5 =:= 'Potion.Use':via('Potion.App.Counter')",
            "3 =:= 'Potion.Use':alone()",
        ],
    );
    let server = "server C(n: int = 0) { export call get(state: C): int { return state.n; } }\n";
    for (src, want) in [
        ("supervisor App(strategy: #all) { A(); }", "a strategy: `#one_for_one`, `#one_for_all` or `#rest_for_one`"),
        ("supervisor App(speed: 3) { A(); }", "a supervisor has no option `speed`"),
        ("supervisor App { }", "a supervisor has at least one child: `Cache();`"),
        ("supervisor App { 3; }", "a child is a server with its initial state"),
        ("supervisor App { child c = C(); }", "a supervisor lists its children: `Cache();`, `Payments();`, and names a copy with `as`"),
        ("struct P(x: int); supervisor App { P(1); }", "child `P` must be a server or a supervisor, and `P` is a struct"),
        ("module M { } supervisor App { M(); }", "`M` is a module: a child is a server"),
        ("supervisor App { C() as sessions; }", "a child's name starts with an uppercase letter: `as Sessions`"),
        ("supervisor App { C(); C(n: 1); }", "`App.C` is listed twice: name a copy with `as`"),
        ("supervisor P { C(); } supervisor App { C(); P(); }", "`App.C` comes from both `C()` and `P()`: name one with `as`"),
        ("supervisor P { C(); } supervisor App { P(); P(); }", "`App.P` is listed twice"),
        ("supervisor P { C(); } supervisor App { P(); P() as Q; } module M { export function f(): int { return App.Q.get(); } }", "`App.Q` is a supervisor: reach its servers through it, as in `App.Q.C`"),
        ("supervisor App { App(); }", "supervisor `App` cannot contain itself"),
        ("supervisor A { C(); B(); } supervisor B { A(); }", "supervisor `A` contains itself: A → B → A"),
        ("supervisor P { C(); } supervisor App { P(x: 1); }", "supervisor `P` takes no values: `P()`"),
        ("server G(c: server<C>) { } supervisor App { G(c: C); C(); }", "`C` is listed after `G`: list it first"),
        ("server G(c: server<C>) { } supervisor App { C() as One; G(c: C); }", "unknown variable `C` (a server of this supervisor is named by its child"),
        ("supervisor App { C(); } module M { export function f(): int { return App.D.get(); } }", "supervisor `App` has no server `App.D` (it has: `App.C`)"),
    ] {
        let err = compile_error(&[("App.potion", &format!("{server}{src}"))], &potion::Options::default());
        assert!(err.contains(want), "{src}: {err}");
    }
}

#[test]
fn servers_in_elixir_supervisors() {
    let elixir = potion::deps::elixir_paths();
    if !have_erlang() || elixir.is_empty() {
        eprintln!("skipping: erl or elixir not found");
        return;
    }
    let dir = out_dir("servers_elixir");
    let src = "server Counter(count: int = 0) { \
               export call get(state: Counter): int { return state.count; } \
               export cast add(state: Counter, n: int): Counter { return {...state, count: state.count + n}; } } \
               supervisor App { Counter(count: 7) as C; }";
    let outs = potion::compile_sources_with(vec![(PathBuf::from("Counter.potion"), src.to_string())], &[], &potion::Options::default())
        .unwrap_or_else(|e| panic!("{}", e.render()));
    for out in &outs {
        potion::erlc(&potion::write_forms(out, &dir).unwrap(), &dir).unwrap();
        if out.bridge.is_empty() {
            continue; // a run-time module (`code_change` calls Potion.migrate@)
        }
        let bridge = dir.join(format!("{}.abstr", potion::codegen::bridge_module(&out.module)));
        std::fs::write(&bridge, &out.bridge).unwrap();
        potion::erlc(&bridge, &dir).unwrap();
    }
    // `{Potion.Counter, count: 3}` and `Potion.App` as children of an Elixir supervisor.
    let code = r#"{:ok, sup} = Supervisor.start_link([{Potion.Counter, count: 3}, Potion.App], strategy: :one_for_one); [{Potion.App, _, :supervisor, _}, {Potion.Counter, pid, :worker, _}] = Supervisor.which_children(sup); 3 = Potion.Counter.get(pid); :ok = Potion.Counter.add(:"Potion.App.C", 1); 8 = Potion.Counter.get(:"Potion.App.C"); IO.write("ok")"#;
    let out = Command::new("elixir").args(["-pa"]).arg(&dir).args(["-e", &format!("Code.eval_string(~S|{code}|)")]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "ok", "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn map_values_after_arrows() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // After `->`, `{` starts a map when `...`, `key:`, `[key]:`,
    // `name,` or `name}` follows; otherwise (and `{}`) a block.
    let src = r#"
struct S(items: map<string, int>, n: int = 0);
module Arms {
    export function f(m: #clean | #reset | #stop | (#add, string)): (S, map<string, int>, map<atom, int>, map<atom, int>, map<string, int>) {
        let s = S({"q": 1}, n: 2);
        let tea = 3;
        let t = match (m) {
            #clean -> {...s, items: {}},
            #reset -> ({...s, n: 0}),
            (#add, k) -> {...s, items: {...s.items, [k]: 1}},
            #stop -> { return (s, {}, {}, {}, {}); },
        };
        let a = match (t.n) { 0 -> {"x": 1}, _ -> {[String.join(["a", "b"], "")]: 2} };
        let b = match (t.n) { 0 -> {tea}, _ -> {tea, coffee: 4} };
        let g = (x: int) -> {module: x, status: 0};
        let h = (x: int) -> { return {...t.items, ["z"]: x}; };
        let none = () -> {};
        none();
        return (t, a, b, {only: unchecked g(1).module}, h(5));
    }
}"#;
    let dir = out_dir("map_arms");
    build_files(&[("Arms.potion", src)], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[
            "'Potion.Arms':f(clean) =:= {#'Potion.S':'S'{items = #{}, n = 2}, #{<<\"ab\">> => 2}, #{tea => 3, coffee => 4}, #{only => 1}, #{<<\"z\">> => 5}}",
            "element(3, 'Potion.Arms':f(reset)) =:= #{tea => 3}",
            "element(1, 'Potion.Arms':f({add, <<\"w\">>})) =:= #'Potion.S':'S'{items = #{<<\"q\">> => 1, <<\"w\">> => 1}, n = 2}",
        ],
    );
    let err = compile_error(
        &[("B.potion", "struct S(n: int); module B { export function f(s: S): S { return match (s.n) { _ -> {n: 1} }; } }")],
        &potion::Options::default(),
    );
    assert!(err.contains("a map is not a struct: build one with `S(...)`"), "{err}");
}

#[test]
fn digit_separators() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let src = "module Digits { export function f(n: int): (int, float, float, bool) { \
               let big = match (n) { 1_000 -> 2_305_843_009_213_693_951, _ -> 0 }; \
               return (big, 1_000.5, 1.5e1_0, 60_000 == 60000); } }";
    let dir = out_dir("digits");
    build_files(&[("Digits.potion", src)], &potion::Options::default(), &dir);
    assert_erlang(&dir, &["'Potion.Digits':f(1000) =:= {2305843009213693951, 1000.5, 1.5e10, true}"]);
    for bad in ["1_", "1__0", "1_.5", "1.5_", "1.5e_1"] {
        let src = format!("module M {{ export function f(): float {{ return {bad}; }} }}");
        let err = compile_error(&[("M.potion", &src)], &potion::Options::default());
        assert!(err.contains("`_` in a number goes between two digits") || err.contains("malformed float exponent"), "{bad}: {err}");
    }
    let err = compile_error(&[("M.potion", "module M { export function f(): int { return 1__0; } }")], &potion::Options::default());
    assert!(err.contains("`_` in a number goes between two digits, as in `60_000`"), "{err}");
    // A name may still start with `_`.
    let ok = "module N { export function f(_x: int): int { let _1 = 2; return _1; } }";
    potion::compile_sources_with(vec![(PathBuf::from("N.potion"), ok.to_string())], &[], &potion::Options::default())
        .unwrap_or_else(|e| panic!("{}", e.render()));
}

#[test]
fn servers_as_pids() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // `native type server<T>: pid<T.receive>;`: a server is a pid of its
    // `receive` messages; a supervisor child becomes the pid running now.
    let counter = "server Counter(count: int = 0) { export call get(state: Counter): int { return state.count; } \
                   receive(state: Counter, message: #tick): Counter { return {...state, count: state.count + 1}; } }";
    let app = "supervisor App { Counter() as C; }";
    let user = r#"module Use {
        export function bump(s: server<Counter>): int { let p: pid<#tick> = s; tick(p); tick(s); return s.get(); }
        export function child(): (pid<#tick>, list<pid<#tick>>) { return (App.C, [App.C]); }
        export function named() { send(App.C, #tick); }
        function tick(p: pid<#tick>) { send(p, #tick); }
    }"#;
    let dir = out_dir("servers_as_pids");
    build_files(&[("Use.potion", user), ("App.potion", app), ("Counter.potion", counter)], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[
            "begin S = 'Potion.Counter':start(#'Potion.Counter':'Counter'{count = 0}), 2 =:= 'Potion.Use':bump(S) end",
            // Nothing registered: the conversion raises, `send` by name raises badarg.
            "{server_not_running, 'Potion.App.C'} =:= element(1, element(2, catch 'Potion.Use':child()))",
            "badarg =:= element(1, element(2, catch 'Potion.Use':named()))",
            "begin ok = 'Potion.App':start(), {P, [P]} = 'Potion.Use':child(), is_pid(P) andalso P =:= whereis('Potion.App.C') end",
        ],
    );
    for (src, want) in [
        ("module M { export function f(s: server<Counter>) { let p: pid<#tock> = s; } }", "(a `server<Counter>` converts only to `pid<#tick>`)"),
        ("module M { export function f(p: pid<#tick>): server<Counter> { return p; } }", "expected `server<Counter>`, found `pid<#tick>`"),
        ("module M { export function f(s: list<server<Counter>>): list<pid<#tick>> { return s; } }", "expected `list<pid<#tick>>`"),
    ] {
        let err = compile_error(&[("M.potion", src), ("Counter.potion", counter)], &potion::Options::default());
        assert!(err.contains(want), "{src}: {err}");
    }
    // A server without `receive` is a `pid<void>`: nothing can be sent.
    let quiet = "server Quiet() { export call hi(state: Quiet): int { return 1; } }";
    let err = compile_error(&[("M.potion", "module M { export function f(q: server<Quiet>) { send(q, #x); } }"), ("Quiet.potion", quiet)], &potion::Options::default());
    assert!(err.contains("this process takes no messages"), "{err}");
}

#[test]
fn servers_carry_their_node() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // A supervisor's child as a value is `{Name, Node}`, so that sent to
    // another node it still means this one's; called directly, by its name.
    let counter = "server Counter(count: int = 0) { export call get(state: Counter): int { return state.count; } \
                   export cast add(state: Counter, n: int): Counter { return {...state, count: state.count + n}; } \
                   receive(state: Counter, message: #tick): Counter { return {...state, count: state.count + 1}; } }";
    let app = "supervisor App { Counter() as C; }";
    let user = r#"module Use {
        export function handle(): server<Counter> -> App.C;
        export function direct(): int { App.C.add(2); return App.C.get(); }
        export function through(s: server<Counter>): int { s.add(1); send(s, #tick); return s.get(); }
        export function later(s: server<Counter>): bool { const t = send_after(s, #tick, 10); return cancel_timer(t); }
        export function soon(s: server<Counter>) { send_after(s, #tick, 1); }
        export function pid_of(s: server<Counter>): pid<#tick> -> s;
        export function same(a: server<Counter>, b: server<Counter>): bool -> a == b;
        export function either(x: server<Counter> | int): string -> match (x) { n: int -> "int", _ -> "server" };
    }"#;
    let dir = out_dir("servers_carry_their_node");
    build_files(&[("Use.potion", user), ("App.potion", app), ("Counter.potion", counter)], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[
            "begin ok = 'Potion.App':start(), true end",
            "{'Potion.App.C', node()} =:= 'Potion.Use':handle()",
            "2 =:= 'Potion.Use':direct()",
            // The new handle, and an atom kept from an older version.
            "4 =:= 'Potion.Use':through('Potion.Use':handle())",
            "6 =:= 'Potion.Use':through('Potion.App.C')",
            "whereis('Potion.App.C') =:= 'Potion.Use':pid_of('Potion.Use':handle())",
            "true =:= 'Potion.Use':later('Potion.Use':handle())",
            "begin 'Potion.Use':soon('Potion.Use':handle()), timer:sleep(50), 7 =:= 'Potion.Counter':get('Potion.App.C') end",
            "<<\"server\">> =:= 'Potion.Use':either('Potion.Use':handle())",
            // A kept atom is not equal to a new handle.
            "false =:= 'Potion.Use':same('Potion.App.C', 'Potion.Use':handle())",
            // One of another node: asked of it (none here: not running).
            "{server_not_running, 'Potion.App.C'} =:= element(1, element(2, catch 'Potion.Use':pid_of({'Potion.App.C', 'nobody@127.0.0.1'})))",
        ],
    );
    // A server may be two atoms: such a tuple cannot be told apart from it.
    let err = compile_error(
        &[("M.potion", "module M { export function f(x: server<Counter> | (atom, atom)): int -> 1; }"), ("Counter.potion", counter)],
        &potion::Options::default(),
    );
    assert!(err.contains("server<Counter>"), "{err}");
    assert!(potion::compile_sources_with(vec![(PathBuf::from("M.potion"), "module M { export function f(x: server<Counter> | (int, atom)): int -> 1; }".into()), (PathBuf::from("Counter.potion"), counter.into())], &[], &potion::Options::default()).is_ok());
    // `App.on(node)` reaches servers; not yet keyed ones, topics, extern servers.
    let ext = "extern server Lib(): SqlDatabase {\n    function start(state: Lib, name: atom): Result<pid<void>, (#already_started, pid<void>)> {\n        raise \"not started here\";\n    }\n    export function query(connection: unknown, text: string, params: list<unknown>): Result<SqlRows, SqlError> -> Ok(SqlRows(columns: [], rows: [], count: 0));\n    export function transaction(connection: unknown, work: Fn<unknown, Result<unknown, unknown>>): Result<unknown, unknown> -> work(connection);\n}\n";
    let sup = "supervisor Big {\n    Counter() as C;\n    Counter(count: _) as Per;\n    Topic<string, int>() as News;\n    Lib() as Db;\n    Inner() as Pay;\n}\n\nsupervisor Inner {\n    Counter() as Ledger;\n}\n";
    // A nested path.
    let nested = "module M { export function f(n: node): server<Counter> -> Big.on(n).Pay.Ledger; export function g(n: node): int -> Big.on(n).Pay.Ledger.get(); }";
    let built = potion::compile_sources_with(
        vec![(PathBuf::from("M.potion"), nested.into()), (PathBuf::from("Counter.potion"), counter.into()), (PathBuf::from("Lib.potion"), ext.into()), (PathBuf::from("Big.potion"), sup.into())],
        &[],
        &potion::Options::default(),
    );
    let forms = built.unwrap_or_else(|e| panic!("{}", e.render())).iter().find(|o| o.module == "M").unwrap().forms.clone();
    assert!(forms.contains("'Potion.Big.Pay.Ledger'"), "{forms}");
    for (body, want) in [
        ("App.on(n).Per", "is opened per key: give the key, as in `App.on(...).Per(42)`"),
        ("App.on(n).News", "a topic is not reached through another node; to publish to the members of every node, list it as `Topic<...>(all_nodes: true)`"),
        ("App.on(n).Db", "an extern server is the library's process, used on its own node only"),
        ("App.on(1).C", "`App.on` takes a `node`"),
        ("App.on(n).Nope", "has no server `App.Nope`"),
        ("App.on(n).Per(\"x\")", "the key of `App.on(...).Per` is `int`"),
        ("App.on(n).Per.find()", "`App.on(...).Per.find` takes 1 argument"),
        ("App.on(n).C(1)", "is one server, not one per key"),
        ("App.on(n)", "reaches the servers of that node: name one"),
    ] {
        let src = format!("module M {{ export function f(n: node): unknown -> {body}; }}").replace("App.", "Big.");
        let err = compile_error(&[("M.potion", &src), ("Counter.potion", counter), ("Lib.potion", ext), ("Big.potion", sup)], &potion::Options::default());
        assert!(err.contains(&want.replace("App.", "Big.")), "{body}: {err}");
    }

}

#[test]
fn nodes_reach_servers() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // Two nodes on loopback, with a cookie and an epmd of their own (a
    // HOME of the test's, a port of its own), so nothing reaches past this
    // machine and no ~/.erlang.cookie is written.
    let d = out_dir("nodes_reach_servers");
    std::fs::create_dir_all(d.join("src")).unwrap();
    let home = d.join("home");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join(".erlang.cookie"), format!("potiontest{}", std::process::id())).unwrap();
    Command::new("chmod").arg("400").arg(home.join(".erlang.cookie")).status().unwrap();
    let port = (20000 + std::process::id() % 20000).to_string();
    std::fs::write(d.join("potion.toml"), "[project]\nname = \"nodes\"\n\n[application]\nsupervisor = \"App\"\n").unwrap();
    std::fs::write(
        d.join("src/App.potion"),
        r#"extern module erlang {
    unchecked function halt(code: int): void;
}

server Counter(count: int = 0) {
    export call get(state: Counter): int -> state.count;
    export cast add(state: Counter, n: int): Counter -> {...state, count: state.count + n};
    export cast stop(state: Counter): Counter {
        erlang.halt(0);
        return state;
    }
    receive(state: Counter, message: #tick): Counter -> {...state, count: state.count + 1};
}

supervisor App {
    Counter() as C;
    Counter(count: _) as Per;
}

module Use {
    // Waits for the other node, which stops it.
    export function serve() {
        sleep(30_000);
    }

    export function remote(name: string): (int, bool, bool, bool) {
        const Ok(n) = Node.connect(name) else {
            raise "unreachable";
        };
        const c = App.on(n).C;
        c.add(2);
        send(c, #tick);
        const t = send_after(c, #tick, 5_000);
        const cancelled = cancel_timer(t);
        send_after(c, #tick, 10);
        sleep(200);
        const count = c.get();
        const connected = List.any(Node.list(), (m) -> m == n);
        const away = Node.connect("nobody@127.0.0.1") == Error(#unreachable);
        return (count, cancelled, connected, away);
    }

    // Servers opened per key, on the other node: opened there, found,
    // listed, started and stopped there; a handle names its node.
    export function keyed(name: string): (int, bool, list<int>, bool, bool, bool, list<int>) {
        const Ok(n) = Node.connect(name) else {
            raise "unreachable";
        };
        const per = App.on(n).Per(5);
        per.add(2);
        per.add(1);
        const count = per.get();
        const found = App.on(n).Per.find(5) != #none && App.on(n).Per.find(9) == #none;
        const started = match (App.on(n).Per.start(6)) {
            Ok(six) -> six.get() == 6,
            Error(_) -> false,
        };
        const again = App.on(n).Per.start(6) == Error(#already_started);
        const keys = App.on(n).Per.keys();
        App.on(n).Per.stop(6);
        // This node's `App.Per(5)` is another server.
        const here = App.Per(5).get() == 5;
        return (count, found, keys, started, again, here, App.on(n).Per.keys());
    }

    // The other node stops: its server's monitor says `#noproc`, a cast
    // is lost, a call raises.
    export function lost(name: string): (string, string) receives Down<string> {
        const Ok(n) = Node.connect(name) else {
            raise "unreachable";
        };
        const c = App.on(n).C;
        monitor(c, "counter");
        c.stop();
        const why = receive {
            Down(key, #noproc) -> "${key}: noproc",
            Down(key, _) -> "${key}: other",
            after 5_000 -> "no Down",
        };
        c.add(1);
        const gone = match (try c.get()) {
            Ok(_) -> "answered",
            Error(_) -> "raised",
        };
        return (why, gone);
    }

    // The node of servers opened per key stops: a kept handle's cast is
    // lost, its call raises; opening, `find`, `keys`, `start` and `stop`
    // raise.
    export function keyed_lost(name: string): list<string> {
        const Ok(n) = Node.connect(name) else {
            raise "unreachable";
        };
        const per = App.on(n).Per(5);
        App.on(n).C.stop();
        sleep(500);
        per.add(1);
        return [
            raised(() -> per.get()),
            raised(() -> App.on(n).Per(7).get()),
            raised(() -> App.on(n).Per.find(5) == #none ? 0 : 1),
            raised(() -> List.length(App.on(n).Per.keys())),
            raised(() -> App.on(n).Per.start(8) == Error(#already_started) ? 0 : 1),
            raised(() -> {
                App.on(n).Per.stop(5);
                return 0;
            }),
        ];
    }

    function raised(work: Fn<int>): string {
        return match (try work()) {
            Ok(_) -> "answered",
            Error((_, why)) -> String.contains(why, "nodedown") ? "nodedown" : why,
        };
    }
}
"#,
    )
    .unwrap();
    let potion = |args: &[&str]| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_potion"));
        c.args(args).current_dir(&d).env("HOME", &home).env("ERL_EPMD_PORT", &port).env("ERL_EPMD_ADDRESS", "127.0.0.1").stdin(std::process::Stdio::null());
        c
    };
    let o = potion(&["build"]).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let b = format!("b{}@127.0.0.1", std::process::id());
    let a = format!("a{}@127.0.0.1", std::process::id());
    struct Stop(std::process::Child);
    impl Drop for Stop {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let server = Stop(potion(&["run", "--name", &b, "Use", "serve"]).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().unwrap());
    // B is up once it is registered with the epmd.
    let short = b.split('@').next().unwrap().to_string();
    for _ in 0..100 {
        let names = Command::new("epmd").arg("-names").env("ERL_EPMD_PORT", &port).output().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
        if names.contains(&format!("name {short} ")) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let o = potion(&["run", "--name", &a, "Use", "remote", &format!("<<\"{b}\">>")]).output().unwrap();
    let out = String::from_utf8_lossy(&o.stdout).to_string();
    let o3 = potion(&["run", "--name", &a, "Use", "keyed", &format!("<<\"{b}\">>")]).output().unwrap();
    let keyed = String::from_utf8_lossy(&o3.stdout).to_string();
    let o2 = potion(&["run", "--name", &a, "Use", "lost", &format!("<<\"{b}\">>")]).output().unwrap();
    let lost = String::from_utf8_lossy(&o2.stdout).to_string();
    drop(server);
    // Again, for the keyed servers' node lost.
    let server = Stop(potion(&["run", "--name", &b, "Use", "serve"]).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().unwrap());
    for _ in 0..100 {
        let names = Command::new("epmd").arg("-names").env("ERL_EPMD_PORT", &port).output().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
        if names.contains(&format!("name {short} ")) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let o4 = potion(&["run", "--name", &a, "Use", "keyed_lost", &format!("<<\"{b}\">>")]).output().unwrap();
    let keyed_lost = String::from_utf8_lossy(&o4.stdout).to_string();
    drop(server);
    let _ = Command::new("epmd").arg("-kill").env("ERL_EPMD_PORT", &port).output();
    assert_eq!(out, "{4,true,true,true}\n", "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(lost, "{<<\"counter: noproc\">>,<<\"raised\">>}\n", "{}", String::from_utf8_lossy(&o2.stderr));
    assert_eq!(keyed, "{8,true,[5,6],true,true,true,[5]}\n", "{}", String::from_utf8_lossy(&o3.stderr));
    assert_eq!(keyed_lost.replace(char::is_whitespace, ""), format!("[{}]\n", ["<<\"nodedown\">>"; 6].join(",")).trim(), "{}", String::from_utf8_lossy(&o4.stderr));
    // Without a name, `Node.connect` says how to get one; `--name` is checked.
    let o = potion(&["run", "Use", "remote", "<<\"x@127.0.0.1\">>"]).output().unwrap();
    assert!(String::from_utf8_lossy(&o.stderr).contains("`Node.connect` needs a node with a name"), "{}", String::from_utf8_lossy(&o.stderr));
    let o = potion(&["run", "--name", "nohost", "Use", "serve"]).output().unwrap();
    assert!(String::from_utf8_lossy(&o.stderr).contains("a node's name is `name@host`"), "{}", String::from_utf8_lossy(&o.stderr));
    let o = potion(&["build", "--name", &a]).output().unwrap();
    assert!(String::from_utf8_lossy(&o.stderr).contains("`--name` is for `potion start` and `potion run`"), "{}", String::from_utf8_lossy(&o.stderr));
}

#[test]
fn use_functions_and_renames() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // `use Shapes.double;`, `use Shapes.first as head;`, lib functions; a
    // variable of the name wins.
    let shapes = r#"module Shapes {
    export function double(x: int): int -> x * 2;
    export function first<T>(xs: list<T>): Option<T> -> List.first(xs);
    function hidden(): int -> 1;
}
"#;
    let main = r#"use Shapes.double;
use Shapes.first as head;
use Int.to_string;
use Json.decode;

module Main {
    type User = (string, int);
    export function run(): (int, list<int>, int, Option<int>, string, Result<list<int>, string>) {
        const a = double(3);
        const b = List.map([1, 2], double);
        const c = 4 |> double();
        const d = head<int>([7, 8]);
        const e = 5 |> to_string();
        const f = decode<list<int>>("[1, 2]");
        return (a, b, c, d, e, f);
    }

    export function shadow(double: Fn<int, int>): int -> double(10);
}
"#;
    let dir = out_dir("use_functions");
    build_files(&[("Shapes.potion", shapes), ("Main.potion", main)], &potion::Options::default(), &dir);
    assert_erlang(&dir, &[r#"{6,[2,4],8,{ok,7},<<"5">>,{ok,[1,2]}} =:= 'Potion.Main':run()"#, "11 =:= 'Potion.Main':shadow(fun(X) -> X + 1 end)"]);
    // `use Shop.Web as W;`, `use Shop.Web.Http as H;`: in calls, types,
    // patterns and constructions.
    let web = r#"namespace Shop.Web;

struct Request(path: string, method: string = "GET");

module Http {
    export type Reply = (int, string);
    export function text(body: string): Reply -> (200, body);
}
"#;
    let renamed = r#"use Shop.Web as W;
use Shop.Web.Http as H;
use Shop.Web.Http.text as reply;

module Main {
    export function run(): (W.Http.Reply, H.Reply, string, string, (int, string)) {
        const r = W.Request(path: "/a");
        const W.Request(path: p) = r;
        const m = match (r) {
            W.Request(method: m) -> m,
        };
        return (W.Http.text("x"), H.text("y"), p, m, reply("z"));
    }
}
"#;
    let dir = out_dir("use_renames");
    build_files(&[("Web.potion", web), ("Main.potion", renamed)], &potion::Options::default(), &dir);
    assert_erlang(&dir, &[r#"{{200,<<"x">>},{200,<<"y">>},<<"/a">>,<<"GET">>,{200,<<"z">>}} =:= 'Potion.Main':run()"#]);
    for (src, want) in [
        ("use decode;\nmodule M { }", "a function is used with its module, as in `use Json.decode;`"),
        ("use Shapes.double;\nuse Shapes.first as double;\nmodule M { }", "`double` is already used (line 1): name one of them with `as`"),
        ("use Shapes.double;\nmodule M { export function double(): int -> 1; }", "this file's `M` has a function `double` too: name the used one with `as`"),
        ("use Shapes.double as send;\nmodule M { }", "`send` is a built-in function: name the used one with `as`"),
        ("use Nope.double;\nmodule M { }", "unknown module `Nope`"),
        ("use Shapes.triple;\nmodule M { }", "triple"),
        ("use Shapes.hidden;\nmodule M { }", "`hidden` is not exported by module `Shapes`"),
        ("use erlang.node;\nextern module erlang { function node(): atom; }\nmodule M { }", "not yet of extern modules"),
        ("use Shapes as Int;\nmodule M { }", "`Int` is already the module `Int`: choose another name"),
        ("use Shapes as shapes;\nmodule M { }", "the name of a namespace or module starts with an upper-case letter: `as Shapes`"),
        ("use Shapes.double as Double;\nmodule M { }", "a function's name starts with a lower-case letter: `as double`"),
        ("use Shapes as S;\nuse Json as S;\nmodule M { }", "`S` is already a name of `Shapes` (line 1)"),
        ("use Json as Shop;\nmodule M { export function f(): (int, string) -> Shop.Web.Http.text(\"a\"); }", "`Shop` is already a namespace (of `Shop.Web.Http`): choose another name"),
    ] {
        let message = compile_error(&[("Shapes.potion", shapes), ("Web.potion", web), ("M.potion", src)], &potion::Options::default());
        assert!(message.contains(want), "{src}: {message}");
    }
    // A generic used function as a value, and in `spawn`, `defer`, `try`.
    let more = r#"use Shapes.double;
use Shapes.first as head;

module More {
    export function run(): (list<Option<int>>, Result<int, Failure>) {
        spawn double(1);
        defer double(2);
        return (List.map([[1], [2]], head), try double(2));
    }
}
"#;
    let dir = out_dir("use_more");
    build_files(&[("Shapes.potion", shapes), ("More.potion", more)], &potion::Options::default(), &dir);
    assert_erlang(&dir, &["{[{ok,1},{ok,2}],{ok,4}} =:= 'Potion.More':run()"]);
    // Unused ones warn.
    let outs = potion::compile_sources_with(
        vec![(PathBuf::from("Shapes.potion"), shapes.into()), (PathBuf::from("M.potion"), "use Shapes.double;\nuse Shapes.first as head;\nuse Shapes as S;\nmodule M { export function f(): int -> 1; }".into())],
        &[],
        &potion::Options::default(),
    )
    .unwrap_or_else(|e| panic!("{}", e.render()));
    let warnings: Vec<String> = outs.iter().flat_map(|o| o.warnings.iter().map(|w| w.message.clone())).collect();
    for w in ["`use Shapes.double` is never used", "`use Shapes.first as head` is never used", "`use Shapes as S` is never used"] {
        assert!(warnings.iter().any(|x| x == w), "{w}: {warnings:?}");
    }
}

#[test]
fn rest_function_types() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // Functions with other parameters before the `...` part, lambdas, a
    // list of `Fn<..., unknown>`, and Erlang calling them.
    let source = r#"struct Route(name: string, handler: Fn<..., string, int>);

module Rest {
    function one(s: string): int -> String.length(s);
    function three(n: int, flag: bool, s: string): int -> n + String.length(s);
    function nothing(): void { }

    export function routes(): list<Route> {
        return [
            Route("one", one),
            Route("three", three),
            Route("lambda", (a: int, s: string) -> a * String.length(s)),
        ];
    }

    export function arity(r: Route): int {
        const (_, n) = erlang.fun_info(r.handler, #arity);
        return n;
    }

    export function any(): list<Fn<..., unknown>> -> [one, three, nothing, (x: int) -> x];

    export function apply3(r: Route): int -> erlang.apply(r.handler, [2, true, "abc"]);
}

extern module erlang {
    function apply(f: Fn<..., unknown>, args: list<unknown>): int;
    function fun_info(f: Fn<..., unknown>, item: #arity): (#arity, int);
}
"#;
    let dir = out_dir("rest_types");
    build_files(&[("Rest.potion", source)], &potion::Options::default(), &dir);
    assert_erlang(&dir, &["[1,3,2] =:= [ 'Potion.Rest':arity(R) || R <- 'Potion.Rest':routes()]", "5 =:= 'Potion.Rest':apply3(lists:nth(2, 'Potion.Rest':routes()))", "4 =:= length('Potion.Rest':any())"]);
    let route = "struct Route(name: string, handler: Fn<..., string, int>);\n";
    for (src, want) in [
        ("module M { export function f(r: Route): int { const h = r.handler; return h(\"x\"); } }", "`h` is a `Fn<..., string, int>`: a function type with `...` does not say what to pass, so it cannot be called from Potion"),
        ("module M { export function f(g: Fn<..., int>): int -> g(1); }", "cannot be called from Potion"),
        ("module M { export function f(r: Route): Fn<string, int> -> r.handler; }", "type mismatch: expected `Fn<string, int>`, found `Fn<..., string, int>`"),
        ("module M { export function f(g: Fn<..., int>): Fn<int, int> -> g; }", "type mismatch: expected `Fn<int, int>`, found `Fn<..., int>`"),
        ("module M { export function f(): Route -> Route(\"a\", (s) -> 1); }", "a lambda given for `Fn<..., string, int>` writes the types of its parameters"),
        ("module M { export function f(): Fn<..., ..., int> -> f; }", "a function type has at most one `...`"),
        ("module M { export function f(x: (int, ...)): int -> 1; }", "`...` stands for parameters of a function type"),
        ("module M { export pure function f(x: Fn<..., int>): int -> 1; }", "a function type with `...` (`Fn<..., int>`) cannot be used in a pure function"),
        ("module M { export function f(): Route -> Route(\"a\", (n: int) -> n); }", "type mismatch: expected `Fn<..., string, int>`, found `Fn<int, int>`"),
        ("module M { function two(): string -> \"\"; export function f(): Fn<..., int> -> two; }", "type mismatch: expected `Fn<..., int>`, found `Fn<string>`"),
    ] {
        let message = compile_error(&[("M.potion", &format!("{route}{src}"))], &potion::Options::default());
        assert!(message.contains(want), "{src}: {message}");
    }
}

#[test]
fn annotations_checked() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // `@annotation<...>` functions, used with their module, by `use`, on
    // functions and fields; `@deprecated` warns at each call.
    let web = r#"struct Request(path: string);
struct Route(method: string, path: Template);

module Web {
    export type Reply = (int, string);

    @annotation<Fn<..., Request, Reply>>
    export function get(path: Template): Route -> Route("GET", path);

    @annotation<Field>
    export function column(name: string): string -> name;
}
"#;
    let orders = r#"use Web.get;

struct Order(
    id: int,
    @Web.column("created_at") created: string,
);

struct Orders(prefix: string) {
    /// One order.
    @get("/orders/${id}")
    export function show(c: Orders, id: int, req: Request): Web.Reply -> (200, "${c.prefix}${id}");

    const ALL = "/orders";
    @Web.get(ALL)
    @deprecated("use show")
    export function index(c: Orders, req: Request): Web.Reply -> (200, "all");
}

module Main {
    export function run(): (int, string) {
        const o = Orders("o");
        return o.index(Request("/orders"));
    }
}
"#;
    let dir = out_dir("annotations_checked");
    build_files(&[("Web.potion", web), ("Orders.potion", orders)], &potion::Options::default(), &dir);
    let outs = potion::compile_sources_with(vec![(PathBuf::from("Web.potion"), web.into()), (PathBuf::from("Orders.potion"), orders.into())], &[], &potion::Options::default())
        .unwrap_or_else(|e| panic!("{}", e.render()));
    let warnings: Vec<String> = outs.iter().flat_map(|o| o.warnings.iter().map(|w| w.message.clone())).collect();
    assert_eq!(warnings, ["`Orders.index` is deprecated: use show"]);
    assert_erlang(&dir, &[r#"{200,<<"all">>} =:= 'Potion.Main':run()"#]);
    let o = "struct O(n: int) {\n";
    for (src, want) in [
        ("module M { function plain(): int -> 1;\n@plain export function f(): int -> 1; }".to_string(), "`plain` is not an annotation: an annotation is an exported function marked `@annotation<...>`"),
        (format!("{o}@Web.get(\"/\" + \"x\") export function f(o: O, r: Request): Web.Reply -> (1, \"\"); }}"), "operator `+` cannot be applied to"),
        (format!("{o}@Web.get(path()) export function f(o: O, r: Request): Web.Reply -> (1, \"\"); }}"), "an annotation's arguments are constants"),
        (format!("{o}@Web.get(\"/x\") function f(o: O, r: Request): Web.Reply -> (1, \"\"); }}"), "a function with annotations is exported: `export function f`"),
        (format!("{o}@Web.get(\"/x\") export function f(o: O, r: Request): int -> 1; }}"), "`@Web.get` goes on a function of type `Fn<..., Request, (int, string)>`, but `f` without its struct is a `Fn<Request, int>`"),
        (format!("{o}@Web.get(\"/x\") export function f(o: O, id: int, r: Request): Web.Reply -> (1, \"\"); }}"), "parameter `id` of `f` is not in `@Web.get`: write `${id}` in its text"),
        (format!("{o}@Web.get(\"/x/${{id}}/${{other}}\") export function f(o: O, id: int, r: Request): Web.Reply -> (1, \"\"); }}"), "`f` has no parameter `other` (it has `o`, `id`, `r`)"),
        (format!("{o}@Web.get(\"/x/${{id}}\") export function f(o: O, id: float, r: Request): Web.Reply -> (1, \"\"); }}"), "so it is a `string` or an `int`, not a `float`"),
        (format!("{o}@Web.column(\"x\") export function f(o: O): int -> 1; }}"), "`@Web.column` goes on a struct's field, not on function `f`"),
        ("struct M(@Web.get(\"/\") n: int);".to_string(), "`@Web.get` goes on a function (`Fn<..., Request, (int, string)>`), not on field `n`"),
        ("module M { @deprecated export function f(): int -> 1; }".to_string(), "`@deprecated` takes the text each call warns with"),
        ("module M { @annotation<int> export function f(): int -> 1; }".to_string(), "`@annotation<int>`: an annotation goes on a struct's field (`Field`) or on a function (a function type)"),
        ("module M { export function f(): void { annotation(); } }".to_string(), "unknown function `annotation`"),
        ("module M { @annotation<Field> function f(n: string): string -> n; }".to_string(), "a function with annotations is exported"),
        ("module M { @Web.get<int>(\"/\") export function f(r: Request): Web.Reply -> (1, \"\"); }".to_string(), "`@Web.get` takes no type arguments"),
        ("module M { @Web.get(5) export function f(r: Request): Web.Reply -> (1, \"\"); }".to_string(), "type mismatch: expected `Core.Template`, found `int`"),
        ("module M { @deprecated(\"x\") const a = 1; }".to_string(), "expected a function after its annotations"),
    ] {
        let message = compile_error(&[("Web.potion", web), ("M.potion", &src)], &potion::Options::default());
        assert!(message.contains(want), "{src}: {message}");
    }
    // A program's own `deprecated` is an ordinary function.
    let dir = out_dir("annotations_own");
    build_files(&[("M.potion", "module M { export function deprecated(x: int): int -> x; export function g(): int -> deprecated(1); }")], &potion::Options::default(), &dir);
    assert_erlang(&dir, &["1 =:= 'Potion.M':g()"]);
}

#[test]
fn annotations_read_while_compiling() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // `annotations<V, Where>(value)`: the annotations of a struct's
    // functions and fields, called on the value; `{name}`s from a map.
    let http = r#"struct Request(path: string);
struct Route(method: string, path: Template);

module Http {
    export type Reply = (int, string);

    @annotation<Fn<..., Request, Reply>>
    export function get(path: Template): Route -> Route("GET", path);

    @annotation<Field>
    export function column(name: string): string -> name;

    export inline function routes(controller: unknown): list<(string, list<string | Param>, Option<Reply>)> {
        const found = annotations<Route, Fn<..., Request, Reply>>(controller);
        return [r in found -> (r.name, r.value.path.parts, r.call({"id": "12", "line": "a"}, Request("/x")))];
    }

    export inline function bad(controller: unknown): list<Option<Reply>> -> [r in annotations<Route, Fn<..., Request, Reply>>(controller) -> r.call({"id": "x"}, Request("/x"))];

    export function param(name: string): Param -> Param(name);

    export inline function columns(value: unknown): list<(string, string)> -> [c in annotations<string, Field>(value) -> (c.value, c.call.name)];
}
"#;
    let orders = r#"struct Orders(prefix: string, @Http.column("created_at") created: string = "now") {
    @Http.get("/orders/${id}")
    export function show(c: Orders, id: int, req: Request): Http.Reply -> (200, "${c.prefix}-${id}");

    @Http.get("/orders/${id}/lines/${line}")
    export function line(c: Orders, id: int, line: string, req: Request): Http.Reply -> (200, "${c.prefix}-${id}/${line}");

    @Http.get("/orders")
    export function all(c: Orders, req: Request): Http.Reply -> (200, "all");

    export function plain(c: Orders): int -> 1;
}

module Main {
    export function run(): (list<(string, list<string | Param>, Option<Http.Reply>)>, list<Option<Http.Reply>>, list<(string, string)>, list<(string, list<string | Param>, Option<Http.Reply>)>) {
        const o = Orders("o");
        return (Http.routes(o), Http.bad(o), Http.columns(o), Http.routes(Request("/")));
    }
}
"#;
    let dir = out_dir("annotation_tables");
    build_files(&[("Http.potion", http), ("Orders.potion", orders)], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[r#"begin P = fun(N) -> 'Potion.Http':param(N) end, {[{<<"show">>,[<<"/orders/">>,P(<<"id">>)],{ok,{200,<<"o-12">>}}},{<<"line">>,[<<"/orders/">>,P(<<"id">>),<<"/lines/">>,P(<<"line">>)],{ok,{200,<<"o-12/a">>}}},{<<"all">>,[<<"/orders">>],{ok,{200,<<"all">>}}}],[none,none,{ok,{200,<<"all">>}}],[{<<"created_at">>,<<"created">>}],[]} =:= 'Potion.Main':run() end"#],
    );
    // Nothing of them is left in the struct's module.
    let o = Command::new("erl").args(["-noshell", "-pa", dir.to_str().unwrap(), "-eval", "code:ensure_loaded('Potion.Orders'), io:format(\"~w\", [[F || {F, _} <- 'Potion.Orders':module_info(exports), F =:= annotations@]]), halt()"]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&o.stdout), "[]");
    // The caller in another namespace, with a renamed path and the type
    // under another name; a struct in a namespace.
    let web = "namespace Web;\n\nstruct Req(path: string);\nstruct Route(path: Template);\n\nmodule Http {\n    export type Reply = (int, string);\n\n    @annotation<Fn<..., Req, Reply>>\n    export function get(path: Template): Route -> Route(path);\n}\n";
    let shop = "namespace Shop;\n\nuse Web.Http as H;\n\nstruct Items(n: int) {\n    @H.get(\"/items/${id}\")\n    export function show(c: Items, id: string, r: Web.Req): (int, string) -> (c.n, id);\n}\n";
    let app = "namespace App;\n\nuse Web as W;\n\nmodule Main {\n    type Answer = (int, string);\n\n    export function run(): list<Option<Answer>> -> [a in annotations<W.Route, Fn<..., W.Req, Answer>>(Shop.Items(7)) -> a.call({\"id\": \"x\"}, W.Req(\"/\"))];\n}\n";
    let dir = out_dir("annotation_tables_namespaces");
    build_files(&[("Web.potion", web), ("Shop.potion", shop), ("App.potion", app)], &potion::Options::default(), &dir);
    assert_erlang(&dir, &[r#"[{ok,{7,<<"x">>}}] =:= 'Potion.App.Main':run()"#]);
    let head = "struct Req(path: string);\nstruct Route(path: Template);\nmodule Http {\n    @annotation<Fn<..., Req, int>>\n    export function get(path: Template): Route -> Route(path);\n}\n";
    for (src, want) in [
        ("module M { export function f(x: unknown): list<unknown> -> annotations(x); }", "`annotations` takes two type arguments"),
        ("module M { export function f(x: unknown): int -> List.length(annotations<Route>(x)); }", "`annotations` takes two type arguments"),
        ("module M { export function f(x: unknown): int -> List.length(annotations<Route, Fn<..., Req, int>>(x)); }", "the struct of this value is not known here (it is `unknown`)"),
        ("module M { inline function f(x: unknown): int -> List.length(annotations<string, Field>(x)); export function g(): int -> f(5); }", "the struct of this value is not known here (it is `int`)"),
        ("module M { export function f<T>(x: T): int -> List.length(annotations<string, Field, T>()); }", "`T` is not a struct known here"),
        ("module M { export inline function f<T>(): int -> List.length(annotations<string, Field, T>()); export function g(): int -> f(); }", "`f` needs to know what `T` is"),
        ("module M { export function f(): int -> List.length(annotations<string, Field, int>()); }", "`int` is not a struct"),
        ("module M { export function f(): int -> List.length(annotations<Route, Fn<..., Req, int>, Req>()); }", "has no value to call the functions on"),
        ("module M { export function f(r: Req): int -> List.length(annotations<string, Field, Req>(r)); }", "takes no value"),
        ("module M { export function f<T>(x: T): int -> List.length(annotations<T, Field>(x)); }", "the type arguments of `annotations` are concrete types"),
        ("module M { export function f(x: unknown): int -> List.length(annotations<Route, int>(x)); }", "`annotations<Route, int>`: an annotation goes on a struct's field"),
        ("struct S(n: int) {\n    @Http.get(\"/\")\n    export inline function f(s: S, r: Req): int -> 1;\n}", "`@Http.get` goes on a plain function, not on an `inline` function: `f`"),
        ("struct S(n: int) {\n    @Http.get(\"/\")\n    export function f<T>(s: S, r: Req): int -> 1;\n}", "not on a generic function: `f`"),
        ("server S(n: int) {\n    @Http.get(\"/\")\n    call f(s: S, r: Req): int -> 1;\n}", "not on a server's `call`, `cast` or `receive`: `f`"),
    ] {
        let message = compile_error(&[("Http.potion", head), ("M.potion", src)], &potion::Options::default());
        assert!(message.contains(want), "{src}: {message}");
    }
}

#[test]
fn annotations_name_parameters() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // `${id}` in an annotation's text makes a `Template`, `id` by itself a
    // `Param`, in lists and maps too. The program has a `Template` and a
    // `Param` of its own, and the annotations' namespace takes the lib's.
    let http = r#"namespace Web;

struct Req(path: string);
struct Route(path: Core.Template, title: string);
struct Steps(path: list<string | Core.Param>, more: map<string, Core.Param>);

module Http {
    export const V = "/v1";

    @annotation<Fn<..., Req, string>>
    export function get(path: Core.Template, title: string = ""): Route -> Route(path, title);

    @annotation<Fn<..., Req, string>>
    export function on(path: list<string | Core.Param>, more: map<string, Core.Param> = {}): Steps -> Steps(path, more);

    @annotation<Fn<Req, string>>
    export function fixed(path: Core.Template): Route -> Route(path, "");

    @annotation<Fn<..., Req, string>>
    export function plain(path: string): string -> path;

    export function text(p: string | Core.Param): string -> match (p) {
        Core.Param(name) -> "<${name}>",
        t: string -> "'${t}'",
    };

    export inline function routes(c: unknown): list<(string, string, Option<string>)> {
        return [r in annotations<Route, Fn<..., Req, string>>(c) -> (String.join([p in r.value.path.parts -> text(p)], ""), r.value.title, r.call({"id": "7", "x": "y"}, Req("/")))];
    }

    export inline function steps(c: unknown): list<(string, list<string>, Option<string>)> {
        return [r in annotations<Steps, Fn<..., Req, string>>(c) -> (String.join([p in r.value.path -> text(p)], ""), [(k, p) in r.value.more -> "${k}: ${p.name}"], r.call({"id": "7", "x": "y"}, Req("/")))];
    }
}
"#;
    let orders = r#"use Web;

struct Template(subject: string);
struct Param(n: int);

struct Orders(p: Param) {
    const SHORT: string = "/o";

    @Http.get("${Http.V}/orders/${id}", title: "Order {id}")
    export function show(c: Orders, id: int, req: Req): string -> "${c.p.n} ${id}";

    @Http.on(["orders", id], more: {"x": x})
    @Http.get(title: "two", path: "${id}${x}")
    export function step(c: Orders, id: int, x: string, req: Req): string -> "${x} ${id}";

    @Http.get("")
    @Http.get(SHORT)
    @Http.fixed("/{id}")
    export function none(c: Orders, req: Req): string -> "none";
}

module Main {
    export function run(): (list<(string, string, Option<string>)>, list<(string, list<string>, Option<string>)>, string) {
        const o = Orders(Param(3));
        return (Http.routes(o), Http.steps(o), Template("own").subject);
    }
}
"#;
    let dir = out_dir("annotations_name_parameters");
    build_files(&[("Web.potion", http), ("Orders.potion", orders)], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[r#"{[{<<"'/v1/orders/'<id>">>,<<"Order {id}">>,{ok,<<"3 7">>}},{<<"<id><x>">>,<<"two">>,{ok,<<"y 7">>}},{<<>>,<<>>,{ok,<<"none">>}},{<<"'/o'">>,<<>>,{ok,<<"none">>}}],[{<<"'orders'<id>">>,[<<"x: x">>],{ok,<<"y 7">>}}],<<"own">>} =:= 'Potion.Main':run()"#],
    );
    for (on, params, want) in [
        ("@Http.get(\"/${idd}\")", "id: int, ", "`f` has no parameter `idd` (it has `o`, `id`, `r`): a name in an annotation is a parameter of the function under it, or a constant"),
        ("@Http.on([\"a\", idd])", "id: int, ", "`f` has no parameter `idd`"),
        ("@Http.get(\"/${id + 1}\")", "id: int, ", "`${...}` in an annotation holds a parameter's name or a constant, not a computation with a parameter"),
        ("@Http.get(\"/${id}/${id}\")", "id: int, ", "`@Http.get` names parameter `id` twice"),
        ("@Http.on([id], more: {\"a\": id})", "id: int, ", "`@Http.on` names parameter `id` twice"),
        ("@Http.get(\"/${r}\")", "", "`@Http.get` cannot name `r`: only the parameters under the `...` of `Fn<..., Web.Req, string>` come from the annotation"),
        ("@Http.get(\"/${o}/${id}\")", "id: int, ", "`@Http.get` cannot name `o`"),
        ("@Http.get(\"/{id}\")", "id: int, ", "parameter `id` of `f` is not in `@Http.get`: write `${id}` in its text"),
        ("@Http.plain(\"/${id}\")", "id: int, ", "`@Http.plain` takes a plain text here (a `string`, not a `Template`), so it cannot name parameter `id`"),
        ("@Http.fixed(\"/${r}\")", "", "`@Http.fixed` cannot name parameter `r`: it goes on a `Fn<Web.Req, string>`, and only parameters under a `...` there come from the annotation"),
        ("@Http.get(\"/${NO}\")", "", "no constant `NO` here"),
        ("@deprecated(\"use ${id}\")", "id: int, ", "`@deprecated` takes "),
    ] {
        let src = format!("use Web;\nstruct O(n: int) {{\n    {on}\n    export function f(o: O, {params}r: Req): string -> \"\";\n}}\n");
        let message = compile_error(&[("Web.potion", http), ("O.potion", &src)], &potion::Options::default());
        assert!(message.replace("`@Web.Http.", "`@Http.").contains(want), "{on}: {message}");
    }
}

#[test]
fn annotations_of_known_values() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // Where the struct is known: lists written in a call or in a `const`,
    // lists of one struct, type parameters; each value is computed once.
    let jobs = r#"struct Time(hour: int);

module Jobs {
    @annotation<Fn<string, string>>
    export function at(hour: int): Time -> Time(hour);

    // More than a value: called when the program runs.
    @annotation<Field>
    export function words(text: string): list<string> -> String.split(text, " ");

    @annotation<Field>
    export function label(text: string): string -> text;

    export inline function run(owners: list<unknown>, hour: int, day: string): list<string> ->
        [o in owners, job in annotations<Time, Fn<string, string>>(o) if job.value.hour == hour -> job.call(day)];

    export inline function names(owner: unknown): list<string> {
        const found = annotations<Time, Fn<string, string>>(owner);
        let out: list<string> = [];
        for (const job in found) {
            out = [job.name, ...out];
        }
        return out;
    }

    export inline function labels<T>(): list<(string, string)> -> [a in annotations<string, Field, T>() -> (a.name, a.value)];

    export inline function labels_of<A>(value: A): list<(string, string)> -> labels<A>();

    export inline function split<T>(): list<list<string>> -> [a in annotations<list<string>, Field, T>() -> a.value];
}
"#;
    let house = r#"struct House(@Jobs.label("Name") @Jobs.words("a b") name: string, @Jobs.label("Rooms") rooms: int = 1) {
    @Jobs.at(7)
    export function open(h: House, day: string): string -> "${h.name} opens ${day}";

    @Jobs.at(7)
    @Jobs.at(16)
    export function tea(h: House, params: string): string -> "${h.name} tea ${params}";

    export function tea(h: House): string -> "no";
}

struct Shed(id: int) {
    @Jobs.at(7)
    export function sweep(s: Shed, day: string): string -> "${s.id} swept ${day}";
}

module Main {
    function made(name: string): House {
        IO.println("made ${name}");
        return House(name);
    }

    export function direct(day: string): list<string> -> Jobs.run([made("a"), Shed(2)], 7, day);

    export function named(): list<string> {
        const all = [made("a"), Shed(2)];
        const hour = 16;
        return [...Jobs.run(all, hour, "x"), ...Jobs.run(all, 7, "y")];
    }

    export function one_kind(names: list<string>): list<string> {
        const houses = [n in names -> House(n)];
        return Jobs.run(houses, 16, "z");
    }

    // The function's own names do not get in the way of these.
    export function clash(params: House, job: string): list<string> {
        const o = "o";
        const jobs = Jobs.run([params], 7, "${job}${o}");
        return [...jobs, ...[a in annotations<Time, Fn<string, string>>(params) -> tag(a.name, a.value.hour)]];
    }

    function tag(params: string, hour: int): string -> "${params}${hour}";

    export function statements(): list<string> -> Jobs.names(made("b"));

    export function types(): (list<(string, string)>, list<(string, string)>, list<list<string>>, list<(string, string)>) ->
        (Jobs.labels<House>(), Jobs.labels_of(House("x")), Jobs.split<House>(), Jobs.labels<Shed>());
}
"#;
    let dir = out_dir("annotations_of_known_values");
    build_files(&[("Jobs.potion", jobs), ("House.potion", house)], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[
            r#"[<<"a opens d">>,<<"a tea d">>,<<"2 swept d">>] =:= 'Potion.Main':direct(<<"d">>)"#,
            r#"[<<"a tea x">>,<<"a opens y">>,<<"a tea y">>,<<"2 swept y">>] =:= 'Potion.Main':named()"#,
            r#"[<<"p tea z">>,<<"q tea z">>] =:= 'Potion.Main':one_kind([<<"p">>,<<"q">>])"#,
            r#"[<<"h opens jo">>,<<"h tea jo">>,<<"open7">>,<<"tea7">>,<<"tea16">>] =:= 'Potion.Main':clash('Potion.House':'$potion_new'(<<"h">>, 1), <<"j">>)"#,
            r#"[<<"tea">>,<<"tea">>,<<"open">>] =:= 'Potion.Main':statements()"#,
            r#"{[{<<"name">>,<<"Name">>},{<<"rooms">>,<<"Rooms">>}],[{<<"name">>,<<"Name">>},{<<"rooms">>,<<"Rooms">>}],[[<<"a">>,<<"b">>]],[]} =:= 'Potion.Main':types()"#,
        ],
    );
    let o = Command::new("erl").args(["-noshell", "-pa", dir.to_str().unwrap(), "-eval", "'Potion.Main':direct(<<>>), 'Potion.Main':named(), 'Potion.Main':statements(), halt()"]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&o.stdout), "made a\nmade a\nmade b\n");
}

#[test]
fn json_names() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // `@Json.name("key")` on a field: its JSON key, read and written on the
    // BEAM and in pure functions, and named in errors.
    let user = r#"use Json.name as key;

struct User(@key("user_name") name: string, age: int, address: Address) {
    export pure function parse(text: string): Result<User, string> -> Json.decode<User>(text);
    export pure function write(u: User): string -> Json.encode(u);
    export function parse_beam(text: string): Result<User, string> -> Json.decode<User>(text);
    export function write_beam(u: User): string -> Json.encode(u);
}

struct Address(@Json.name("zip_code") zip: string, city: string = "Lund");
"#;
    let dir = out_dir("json_names");
    // (`User` first: its pure functions are the NIF's)
    build_source("User.potion", user, &dir);
    assert_erlang(
        &dir,
        &[
            r#"begin T = <<"{\"user_name\":\"ada\",\"age\":36,\"address\":{\"zip_code\":\"222\"}}">>, {ok, U} = 'Potion.User':parse(T), {ok, U} = 'Potion.User':parse_beam(T), W = <<"{\"user_name\":\"ada\",\"age\":36,\"address\":{\"zip_code\":\"222\",\"city\":\"Lund\"}}">>, W =:= 'Potion.User':write(U) andalso W =:= 'Potion.User':write_beam(U) end"#,
            r#"begin B = <<"{\"user_name\":\"ada\",\"age\":36,\"address\":{\"zip_code\":2}}">>, E = {error, <<"address.zip_code: expected string, found int">>}, E =:= 'Potion.User':parse(B) andalso E =:= 'Potion.User':parse_beam(B) end"#,
            r#"{error, <<"user_name: expected string, found nothing (the field is missing)">>} =:= 'Potion.User':parse_beam(<<"{\"name\":\"ada\",\"age\":1,\"address\":{\"zip_code\":\"1\"}}">>)"#,
        ],
    );
    for (src, want) in [
        ("struct M(@Json.name(\"b\") a: int, b: int);", "fields `a` and `b` both have JSON key `b`: give one another `@Json.name(...)`"),
        ("struct M(@Json.name(\"k\") a: int, @Json.name(\"k\") b: int);", "fields `a` and `b` both have JSON key `k`"),
        ("module M { @Json.name(\"k\") export function f(): int -> 1; }", "`@Json.name` goes on a struct's field, not on function `f`"),
    ] {
        let message = compile_error(&[("M.potion", src)], &potion::Options::default());
        assert!(message.contains(want), "{src}: {message}");
    }
}

#[test]
fn topics_on_all_nodes() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // Two nodes on loopback, as in `nodes_reach_servers`: B runs a member
    // that repeats what it hears on `App.Chat`, a topic on all nodes, under
    // the key "echo"; A publishes and listens.
    let d = out_dir("topics_on_all_nodes");
    std::fs::create_dir_all(d.join("src")).unwrap();
    let home = d.join("home");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join(".erlang.cookie"), format!("potiontopic{}", std::process::id())).unwrap();
    Command::new("chmod").arg("400").arg(home.join(".erlang.cookie")).status().unwrap();
    let port = (21000 + std::process::id() % 20000).to_string();
    std::fs::write(d.join("potion.toml"), "[project]\nname = \"topics\"\n\n[application]\nsupervisor = \"App\"\n").unwrap();
    std::fs::write(
        d.join("src/App.potion"),
        r#"extern module erlang {
    unchecked function halt(code: int): void;
}

supervisor App(strategy: #rest_for_one) {
    Topic<string, string>(all_nodes: true) as Chat;
    Topic<string, string>() as Local;
}

module Use {
    // B: a member of "room" on both topics, which repeats what it hears
    // under "echo" on `App.Chat`.
    export function serve() {
        const repeater = spawn repeat();
        App.Chat.join("room", repeater);
        App.Local.join("room", repeater);
        sleep(30_000);
    }

    function repeat() receives string {
        const heard = receive {
            "stop" -> {
                erlang.halt(0);
                return;
            }
            text -> text,
        };
        App.Chat.publish("echo", "B heard ${heard}");
        repeat();
    }

    function next(): string receives string {
        return receive {
            text -> text,
            after 2_000 -> "nothing",
        };
    }

    export function talk(name: string): (int, int, int, list<string>, int, int, bool) receives string {
        const Ok(n) = Node.connect(name) else {
            raise "unreachable";
        };
        // B's member of "room" was there before this node connected: it is
        // found at once. This process is a member of "echo" only.
        const me = self();
        App.Chat.join("echo", me);
        const everywhere = List.length(App.Chat.members("room"));
        const local_here = List.length(App.Local.members("room"));
        const Ok(theirs) = List.find(App.Chat.members("room"), (p) -> p != me) else {
            raise "no member on B";
        };
        // On B only: no echo comes for this one.
        App.Local.publish("room", "local");
        // A sender's messages arrive in order.
        for (const i in 1..20) {
            App.Chat.publish("room", "m${i}");
        }
        let heard: list<string> = [];
        for (const i in 1..20) {
            heard = [next(), ...heard];
        }
        // A member of another node leaves and joins there.
        App.Chat.leave("room", theirs);
        sleep(200);
        const after_leave = List.length(App.Chat.members("room"));
        App.Chat.join("room", theirs);
        const after_join = List.length(App.Chat.members("room"));
        App.Chat.publish("room", "again");
        const again = next() == "B heard again";
        const echo_members = List.length(App.Chat.members("echo"));
        App.Chat.publish("room", "stop");
        return (everywhere, local_here, echo_members, List.reverse(heard), after_leave, after_join, again);
    }

    // B is gone: `members` gives this node's, `publish` reaches them.
    export function alone(name: string): (int, bool) receives string {
        const Ok(n) = Node.connect(name) else {
            return (List.length(App.Chat.members("room")), true);
        };
        return (-1, false);
    }
}
"#,
    )
    .unwrap();
    let potion = |args: &[&str]| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_potion"));
        c.args(args).current_dir(&d).env("HOME", &home).env("ERL_EPMD_PORT", &port).env("ERL_EPMD_ADDRESS", "127.0.0.1").stdin(std::process::Stdio::null());
        c
    };
    let o = potion(&["build"]).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let b = format!("tb{}@127.0.0.1", std::process::id());
    let a = format!("ta{}@127.0.0.1", std::process::id());
    struct Stop(std::process::Child);
    impl Drop for Stop {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let server = Stop(potion(&["run", "--name", &b, "Use", "serve"]).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().unwrap());
    let short = b.split('@').next().unwrap().to_string();
    for _ in 0..100 {
        let names = Command::new("epmd").arg("-names").env("ERL_EPMD_PORT", &port).output().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
        if names.contains(&format!("name {short} ")) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    // B's member joins once its VM is up.
    std::thread::sleep(std::time::Duration::from_millis(500));
    let o = potion(&["run", "--name", &a, "Use", "talk", &format!("<<\"{b}\">>")]).output().unwrap();
    let out = String::from_utf8_lossy(&o.stdout).replace(char::is_whitespace, "");
    let mut server = server;
    let _ = server.0.wait();
    let o2 = potion(&["run", "--name", &a, "Use", "alone", &format!("<<\"{b}\">>")]).output().unwrap();
    let alone = String::from_utf8_lossy(&o2.stdout).to_string();
    let _ = Command::new("epmd").arg("-kill").env("ERL_EPMD_PORT", &port).output();
    let heard: Vec<String> = (1..=20).map(|i| format!("<<\"Bheardm{i}\">>")).collect();
    assert_eq!(out, format!("{{1,0,1,[{}],0,1,true}}", heard.join(",")), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(alone, "{0,true}\n", "{}", String::from_utf8_lossy(&o2.stderr));
}

#[test]
fn servers_take_calls_of_another_build() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // A node running another build may send a call or cast this server does
    // not know: the call raises in the caller, the cast is dropped, and the
    // server goes on.
    let counter = "server Counter(count: int = 0) { export call get(state: Counter): int { return state.count; } \
                   export cast add(state: Counter, n: int): Counter { return {...state, count: state.count + n}; } }";
    let dir = out_dir("servers_take_calls_of_another_build");
    build_files(&[("Counter.potion", counter)], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[
            "begin S = 'Potion.Counter':start(#'Potion.Counter':'Counter'{count = 0}), \
             {unknown_call, {nope, 1}} = try 'Potion.Counter':'call@'(S, {nope, 1}, 5000) catch error:E -> E end, \
             logger:set_primary_config(level, none), gen_server:cast(S, {nope, 2}), 'Potion.Counter':add(S, 3), \
             3 =:= 'Potion.Counter':get(S) andalso is_process_alive(S) end",
        ],
    );
}

#[test]
fn default_type_arguments() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("defaults");
    let src = std::fs::read_to_string("examples/Defaults.potion").unwrap();
    build_files(&[("Defaults.potion", &src)], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &["'Potion.Defaults':demo() =:= {{ok, 42}, {error, 404}, {1, 2}, #'Potion.Page':'Page'{items = [<<\"a\">>, <<\"b\">>], meta = <<\"first\">>}}"],
    );
    // From another module, and a default that is a struct of its module.
    let shop = "struct Item(n: int); module Shop { export type Box<T, W = Item> = (T, W); export type R<T, E = string> = (#ok, T) | (#error, E); }";
    let user = "module U { export function f(): (Shop.Box<int>, Shop.R<int>) { return ((1, Item(2)), (#error, \"no\")); } }";
    let dir2 = out_dir("defaults_remote");
    build_files(&[("U.potion", user), ("Shop.potion", shop)], &potion::Options::default(), &dir2);
    assert_erlang(&dir2, &["'Potion.U':f() =:= {{1, #'Potion.Item':'Item'{n = 2}}, {error, <<\"no\">>}}"]);
    for (src, want) in [
        ("module M { type R<T, E = string> = (T, E); function f(r: R) { } }", "`R` takes 1 to 2 type argument(s): `R<T, E = string>`"),
        ("module M { type R<T = int, E> = (T, E); }", "type parameter `E` needs a default: parameters with defaults come last"),
        ("module M { type R<A = B, B = int> = (A, B); }", "can only name the parameters before it, not `B`"),
        ("module M { function f<T = int>(x: T) { } }", "a function's are inferred from its arguments"),
        ("struct P<T, M = string>(t: T, m: M); module M { function f(p: P) { } }", "struct `P` takes 1 to 2 type argument(s)"),
    ] {
        let err = compile_error(&[("M.potion", src)], &potion::Options::default());
        assert!(err.contains(want), "{src}: {err}");
    }
}

#[test]
fn application_projects() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // `[application] supervisor = "App"`: `run` starts the application (and
    // so `App`) first; the build writes `<name>.app`.
    let root = out_dir("application").join("demo");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("potion.toml"), "[project]\nname = \"demo\"\n\n[application]\nsupervisor = \"App\"\n").unwrap();
    std::fs::write(
        root.join("src/app.potion"),
        "server Counter(count: int = 0) { export call get(state: Counter): int { return state.count; } \
         export cast add(state: Counter, n: int): Counter { return {...state, count: state.count + n}; } }\n\
         supervisor App { Counter(count: 100) as Clicks; }\n\
         module Main { export function hits(): int { App.Clicks.add(1); return App.Clicks.get(); } }",
    )
    .unwrap();
    let potion = |args: &[&str]| Command::new(env!("CARGO_BIN_EXE_potion")).args(args).current_dir(&root).output().unwrap();
    let out = potion(&["run", "Main", "hits"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "101");
    let app = std::fs::read_to_string(root.join("_build/demo.app")).unwrap();
    assert!(app.contains("{mod,{'Potion.App',[]}}") && app.contains("{applications,['kernel','stdlib']}"), "{app}");
    // The supervisor must exist and be a supervisor.
    std::fs::write(root.join("potion.toml"), "[project]\nname = \"demo\"\n[application]\nsupervisor = \"Counter\"\n").unwrap();
    let out = potion(&["build"]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("names no supervisor: `Counter` is a server"), "{}", String::from_utf8_lossy(&out.stderr));
    std::fs::write(root.join("potion.toml"), "[project]\nname = \"Demo\"\n[application]\nsupervisor = \"App\"\n").unwrap();
    let out = potion(&["build"]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("an application's `project.name` is its OTP name"), "{}", String::from_utf8_lossy(&out.stderr));
    // The example project.
    let example = root.parent().unwrap().join("example");
    let _ = std::fs::remove_dir_all(&example);
    std::fs::create_dir_all(example.join("src")).unwrap();
    for f in ["potion.toml", "src/app.potion"] {
        std::fs::copy(Path::new("examples/application").join(f), example.join(f)).unwrap();
    }
    let out = Command::new(env!("CARGO_BIN_EXE_potion")).args(["run", "Visits", "today"]).current_dir(&example).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "{3,1003}", "{}", String::from_utf8_lossy(&out.stderr));
    // Without `[application]`, `start` has nothing to start.
    std::fs::write(root.join("potion.toml"), "[project]\nname = \"demo\"\n").unwrap();
    let out = potion(&["start"]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("`start` needs a potion.toml with `[application]"), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn supervisor_paths_across_files() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // A file that names only `App`; `App`, `Payments`, `Ledger` and
    // `Gateway` each in their own file. Checked as the editor does (plain
    // folder and project), built, and run.
    let files = [
        ("Ledger.potion", "server Ledger(total: int = 0) { \
            export call add(state: Ledger, n: int): (int, Ledger) { return (state.total + n, {...state, total: state.total + n}); } \
            receive(state: Ledger, message: #reset): Ledger { return {...state, total: 0}; } }"),
        ("Gateway.potion", "server Gateway(ledger: server<Ledger>) { export call pay(state: Gateway, n: int): int { return state.ledger.add(n); } }"),
        ("Payments.potion", "supervisor Payments { Ledger(); Gateway(ledger: Ledger); }"),
        ("App.potion", "supervisor App { Payments() as PaymentsEu; }"),
        ("Use.potion", "module Use { export function f(): int { App.PaymentsEu.Ledger.add(1); let l = App.PaymentsEu.Ledger; \
            send(App.PaymentsEu.Ledger, #reset); return App.PaymentsEu.Gateway.pay(2) + l.add(0); } }"),
    ];
    let mut plain = PathBuf::new();
    for project in [false, true] {
        let root = out_dir(if project { "paths_project" } else { "paths_plain" });
        if !project {
            plain = root.clone();
        }
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        if project {
            std::fs::write(root.join("potion.toml"), "[project]\nname = \"paths\"\n[build]\nsource = [\".\"]\n").unwrap();
        }
        for (name, text) in files {
            std::fs::write(root.join(name), text).unwrap();
        }
        let user = root.join("Use.potion");
        potion::check_file(&user, files[4].1, &[]).unwrap_or_else(|e| panic!("project {project}: {}", e.message));
    }
    // A nested supervisor declared in the file of the one that uses it.
    let same = out_dir("paths_same_file");
    std::fs::create_dir_all(&same).unwrap();
    std::fs::write(same.join("Ledger.potion"), files[0].1).unwrap();
    std::fs::write(same.join("App.potion"), "supervisor Payments { Ledger(); }\nsupervisor App { Payments() as PaymentsEu; }").unwrap();
    let user = "module Use { export function f(): int { return App.PaymentsEu.Ledger.add(2); } }";
    std::fs::write(same.join("Use.potion"), user).unwrap();
    potion::check_file(&same.join("Use.potion"), user, &[]).unwrap_or_else(|e| panic!("same file: {}", e.message));
    let dir = plain;
    let outs = potion::compile_files_with(&[dir.join("Use.potion")], &[], &potion::Options::default()).unwrap_or_else(|e| panic!("{}", e.render()));
    for o in &outs {
        potion::erlc(&potion::write_forms(o, &dir).unwrap(), &dir).unwrap();
    }
    assert_erlang(&dir, &["begin ok = 'Potion.App':start(), 4 =:= 'Potion.Use':f() end"]);
}

#[test]
fn servers_opened_per_key() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let example = read_example("Carts.potion");
    let extra = "server Bad(id: int) { function init(state: Bad): Bad { return {...state, id: state.id / (state.id - state.id)}; } \
                 export call get(state: Bad): int { return state.id; } }\n\
                 supervisor Other { Bad(id: _); }\n\
                 module KeyedUse {\n\
        export function clear(u: int): list<string> { App.Cart(u).add(\"x\"); send(App.Cart(u), #clear); return App.Cart(u).items(); }\n\
        export function by_pid(u: int): list<string> { App.Cart(u).add(\"x\"); let p: pid<#clear> = App.Cart(u); send(p, #clear); return App.Cart(u).items(); }\n\
        export function held(u: int): server<Cart> { return App.Cart(u); }\n\
        export function later(u: int): list<string> { App.Cart(u).add(\"x\"); send_after(App.Cart(u), #clear, 20); return App.Cart(u).items(); }\n\
        export function cast_closed(): bool { App.Room(\"Kiev\", 9).leave(); return true; }\n\
        export function is_server(x: server<Cart> | (int, int)): bool { return match (x) { (a, b) -> false, s -> true }; }\n\
    }\n";
    let dir = out_dir("keyed");
    let modules = build_files(&[("Carts.potion", &example), ("KeyedUse.potion", extra)], &potion::Options::default(), &dir);
    assert!(modules.contains(&"keyed@".to_string()), "{modules:?}");
    assert_erlang(
        &dir,
        &[
            "'Potion.Carts':demo() =:= {1, [<<\"milk\">>, <<\"tea\">>], [42], <<\"Lund 3\">>}",
            // `find` does not open; `limit: 3` holds; `send`, and the pid.
            "{true, false} =:= {'Potion.Carts':find(42), 'Potion.Carts':find(8)}",
            "{3, 3} =:= {'Potion.Cart':add('Potion.KeyedUse':held(42), <<\"a\">>), 'Potion.Cart':add('Potion.KeyedUse':held(42), <<\"b\">>)}",
            "[] =:= 'Potion.KeyedUse':clear(42)",
            "[] =:= 'Potion.KeyedUse':by_pid(43)",
            "{true, false} =:= {'Potion.KeyedUse':is_server('Potion.KeyedUse':held(1)), 'Potion.KeyedUse':is_server({1, 2})}",
            // Fifty processes asking for one key at once get one server.
            "begin Self = self(), [spawn(fun() -> Self ! {got, 'Potion.keyed@':whereis_name(element(3, 'Potion.KeyedUse':held(500)))} end) || _ <- lists:seq(1, 50)], \
             Pids = [receive {got, P} -> P end || _ <- lists:seq(1, 50)], [_] = lists:usort(Pids), is_pid(hd(Pids)) end",
            // A crashed server opens again with the same key; a handle taken
            // before still reaches it.
            "begin H = 'Potion.KeyedUse':held(9), 2 = 'Potion.Cart':add(H, <<\"a\">>) + 1, Old = 'Potion.keyed@':whereis_name(element(3, H)), \
             ok = 'Potion.Cart':crash(H), \
             Wait = fun W(0) -> timeout; W(N) -> case 'Potion.keyed@':whereis_name(element(3, H)) of P when is_pid(P), P =/= Old -> P; _ -> timer:sleep(10), W(N - 1) end end, \
             true = is_pid(Wait(300)), {[], 9} =:= {'Potion.Cart':items(H), 'Potion.Cart':owner(H)} end",
            // One key crashing again and again closes alone (`App`'s limit,
            // 3 restarts in 5 seconds); the others and `App` stay.
            "begin K = 'Potion.KeyedUse':held(11), Crash = fun C(0) -> ok; C(N) -> case 'Potion.keyed@':'lookup@'(element(3, K)) of undefined -> ok; P -> \
             Ref = monitor(process, P), exit(P, kill), receive {'DOWN', Ref, _, _, _} -> ok end, timer:sleep(20), C(N - 1) end end, Crash(6), \
             undefined = 'Potion.keyed@':'lookup@'(element(3, K)), true = is_pid(whereis('Potion.App')), \
             true = lists:member(42, 'Potion.keyed@':'keys@'('Potion.App.Cart')), false = lists:member(11, 'Potion.keyed@':'keys@'('Potion.App.Cart')), \
             1 =:= 'Potion.Cart':add('Potion.KeyedUse':held(11), <<\"back\">>) end",
            // `manual`: not opened on use, so a call fails as for any server
            // that is not running; `stop` closes it again.
            "begin R = 'Potion.keyed@':'get@'('Potion.App.Room', {<<\"Oslo\">>, 1}), {'EXIT', {noproc, _}} = (catch 'Potion.Room':enter(R)), \
             none = 'Potion.keyed@':'find@'('Potion.App.Room', {<<\"Oslo\">>, 1}), ok = 'Potion.keyed@':'stop@'('Potion.App.Room', {<<\"Lund\">>, 3}), \
             [] =:= 'Potion.keyed@':'keys@'('Potion.App.Room') end",
            // `send_after`; a cast to a closed `manual` key is lost.
            "begin [<<\"x\">>] = 'Potion.KeyedUse':later(60), timer:sleep(100), [] =:= 'Potion.Cart':items('Potion.KeyedUse':held(60)) end",
            "'Potion.KeyedUse':cast_closed()",
            // A server whose `init` fails: `App.Bad(1)` and `start` raise.
            "begin ok = 'Potion.Other':start(), {'EXIT', {{server_start_failed, 'Potion.Other.Bad', 1, _}, _}} = (catch 'Potion.keyed@':'get@'('Potion.Other.Bad', 1)), \
             {'EXIT', {{server_start_failed, 'Potion.Other.Bad', 2, _}, _}} = (catch 'Potion.keyed@':'start@'('Potion.Other.Bad', 2)), \
             [] =:= 'Potion.keyed@':'keys@'('Potion.Other.Bad') end",
            // Copies have their own carts.
            "'Potion.Carts':copies() =:= {2, 1}",
        ],
    );
    // Checked as the editor does, in a plain folder: a file naming only
    // `App.Cart(42)` (and `Shop.App` in a namespace, from `use Shop`).
    let plain = out_dir("keyed_plain");
    std::fs::create_dir_all(&plain).unwrap();
    let cart = "server Cart(user_id: int, items: list<string> = []) { export call count(state: Cart): int { return state.user_id; } }";
    std::fs::write(plain.join("Cart.potion"), cart).unwrap();
    std::fs::write(plain.join("App.potion"), "supervisor Inner { Cart(user_id: _); }\nsupervisor App { Inner() as Eu; }").unwrap();
    let user = "module Use { export function f(): int { return App.Eu.Cart(42).count() + List.length(App.Eu.Cart.keys()); } }";
    std::fs::write(plain.join("Use.potion"), user).unwrap();
    potion::check_file(&plain.join("Use.potion"), user, &[]).unwrap_or_else(|e| panic!("plain: {}", e.message));
    let plain = out_dir("keyed_namespace");
    std::fs::create_dir_all(plain.join("Shop")).unwrap();
    std::fs::write(plain.join("Shop/Cart.potion"), format!("namespace Shop;\n{cart}")).unwrap();
    std::fs::write(plain.join("Shop/App.potion"), "namespace Shop;\nsupervisor App { Cart(user_id: _); }").unwrap();
    let user = "use Shop;\nmodule Use2 { export function f(): int { App.start(); return App.Cart(42).count(); } }";
    std::fs::write(plain.join("Use2.potion"), user).unwrap();
    potion::check_file(&plain.join("Use2.potion"), user, &[]).unwrap_or_else(|e| panic!("namespace: {}", e.message));
    let outs = potion::compile_files_with(&[plain.join("Use2.potion")], &[], &potion::Options::default()).unwrap_or_else(|e| panic!("{}", e.render()));
    for o in &outs {
        potion::erlc(&potion::write_forms(o, &plain).unwrap(), &plain).unwrap();
    }
    assert_erlang(&plain, &["42 =:= 'Potion.Use2':f()"]);
    // The server from a `use`d namespace, the supervisor outside it.
    let plain = out_dir("keyed_use");
    std::fs::create_dir_all(plain.join("Shop")).unwrap();
    std::fs::write(plain.join("Shop/Cart.potion"), format!("namespace Shop;\n{cart}")).unwrap();
    std::fs::write(plain.join("App.potion"), "use Shop;\nsupervisor Inner { Cart(user_id: _); }\nsupervisor App { Inner(); }").unwrap();
    let user = "module Use3 { export function f(): int { App.start(); return App.Cart(42).count(); } }";
    std::fs::write(plain.join("Use3.potion"), user).unwrap();
    potion::check_file(&plain.join("Use3.potion"), user, &[]).unwrap_or_else(|e| panic!("use: {}", e.message));
    // Mistakes.
    let cases: &[(&str, &str)] = &[
        ("module U { export function f() { App.Cart(\"42\").items(); } }", "the key of `App.Cart` is `int`"),
        ("module U { export function f() { let c = App.Cart; } }", "`App.Cart` is opened per key: give the key, as in `App.Cart(42)`"),
        ("module U { export function f() { App.Cart(1, 2).items(); } }", "`App.Cart` takes 1 argument (the key), as in `App.Cart(42)`, found 2"),
        ("module U { export function f() { App.Cart.get(1); } }", "`App.Cart` itself has `find`, `keys`, `start` and `stop`"),
        ("module U { export function f() { App.Room(\"Lund\").enter(); } }", "`App.Room` takes 2 arguments (the key), as in `App.Room(\"ada\", 42)`, found 1"),
        ("module U { export function f() { App.Room.keys(1); } }", "`App.Room.keys` takes 0 arguments (the key), found 1"),
        ("module U { export pure function f(): int64 { App.Cart.stop(1); return 1; } }", "a server (`App.Cart`) can never be used in a pure function"),
        ("supervisor B { Cart(user_id: _); }\nmodule U { export function f() { B.Cart(1).items(); App.Eu.Cart(1).items(); } }", "supervisor `App` has no server `App.Eu.Cart`"),
    ];
    for (user, expected) in cases {
        let message = compile_error(&[("Carts.potion", &example), ("U.potion", user)], &potion::Options::default());
        assert!(message.contains(expected), "{user}: {message}");
    }
    let server = "server C(id: int, n: int = 0) { export call get(state: C): int { return state.n; } }\n";
    let cases: &[(&str, &str)] = &[
        ("supervisor S { manual C(id: 1); }", "`manual` is for servers opened per key: give the key fields `_`, as in `manual C(id: _);`"),
        ("supervisor S { C(id: [_]); }", "`_` stands for a whole field given at run time"),
        ("supervisor S { C(_); }", "`_` stands for a whole field given at run time"),
        ("supervisor S { C(nope: _); }", "server `C` has no field `nope` (it has: `id`, `n`)"),
        ("server G(c: server<C>) { export call get(state: G): int { return 1; } }\nsupervisor S { C(id: _); G(c: C); }", "`C` is opened per key, so it is no single server to pass"),
        ("supervisor S { C(id: 1); }\nmodule U { export function f() { S.C(1).get(); } }", "`S.C` is one server, not one per key"),
        ("supervisor P { C(id: 1); }\nsupervisor S { P(x: _); }", "supervisor `P` takes no values"),
    ];
    for (rest, expected) in cases {
        let message = compile_error(&[("S.potion", &format!("{server}{rest}"))], &potion::Options::default());
        assert!(message.contains(expected), "{rest}: {message}");
    }
}

#[test]
fn runtime_forms_match_source() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // src/runtime/erlang.forms is made from erlang.erl; remake it after a change:
    //   escript src/runtime/forms.escript src/runtime/erlang.erl > src/runtime/erlang.forms
    for (erl, forms) in [("erlang", potion::codegen::ERLANG_HELPER_FORMS), ("task", potion::codegen::TASK_FORMS), ("test", potion::codegen::TEST_FORMS), ("watch", potion::watch::FORMS), ("repl", potion::repl::FORMS)] {
        let out = Command::new("escript").args(["src/runtime/forms.escript", &format!("src/runtime/{erl}.erl")]).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert!(String::from_utf8_lossy(&out.stdout) == forms, "src/runtime/{erl}.forms is out of date: remake it from {erl}.erl");
    }
}

#[test]
fn extern_servers() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let example = read_example("ExternServer.potion");
    let probe = "extern module gen_event {\n\
            unchecked function start_link(): Result<pid<void>, string>;\n\
            unchecked function which_handlers(manager: atom): list<atom>;\n\
        }\n\
        extern module pg { unchecked function start_link(scope: atom): Result<pid<void>, (#already_started, pid<void>)>; }\n\
        // A gen_event manager traps exits; started with no name, Potion registers it.\n\
        extern server Events() {\n\
            function start(state: Events): Result<pid<void>, string> -> gen_event.start_link();\n\
            export function handlers(events: atom): list<atom> -> gen_event.which_handlers(events);\n\
        }\n\
        // A library that registers its process under a name of its own.\n\
        extern server Fixed() {\n\
            function start(state: Fixed): Result<pid<void>, (#already_started, pid<void>)> -> pg.start_link(#fixed_scope);\n\
        }\n\
        struct Holder(rooms: server<Rooms>);\n\
        supervisor Region { Rooms() as Db; Events(); }\n\
        supervisor Top { Region() as Eu; }\n\
        module Probe {\n\
            function count(h: Holder, room: string): int -> List.length(h.rooms.members(room));\n\
            export function join(): int receives string {\n\
                App.Rooms.join(\"probe\", self());\n\
                return List.length(App.Rooms.members(\"probe\"));\n\
            }\n\
            export function nested(): (int, list<atom>) receives string {\n\
                Top.start();\n\
                Top.Eu.Db.join(\"eu\", self());\n\
                return (count(Holder(rooms: Top.Eu.Db), \"eu\"), Top.Eu.Events.handlers());\n\
            }\n\
            export function events(): list<atom> -> Events.start().handlers();\n\
            export function rooms(): int receives string {\n\
                const r = Rooms.start();\n\
                r.join(\"x\", self());\n\
                return List.length(r.members(\"x\"));\n\
            }\n\
            export function fixed() { Fixed.start(); }\n\
        }\n";
    let dir = out_dir("extern_servers");
    let modules = build_files(&[("ExternServer.potion", &example), ("Probe.potion", probe)], &potion::Options::default(), &dir);
    assert!(modules.contains(&"extern@".to_string()), "{modules:?}");
    assert_erlang(
        &dir,
        &[
            // Started on its own by a process that ends normally: pg does
            // not trap exits, so it outlives it and keeps the name...
            "begin Self = self(), spawn(fun() -> Self ! {rooms, 'Potion.Probe':rooms()} end), receive {rooms, 1} -> ok end, \
             timer:sleep(50), is_pid(whereis('Potion.Rooms@')) end",
            // ... and the next one cannot start under it.
            "try 'Potion.Probe':rooms(), false catch error:{server_start_failed, 'Potion.Rooms', {already_started, Running}} -> Running =:= whereis('Potion.Rooms@') end",
            "begin exit(whereis('Potion.Rooms@'), kill), timer:sleep(20), whereis('Potion.Rooms@') =:= undefined end",
            // A start that gives neither `{ok, Pid}` nor `{error, _}`; the
            // library's own error is not wrapped.
            "'Potion.extern@':start(odd_start, fun() -> weird end) =:= {error, {bad_start, weird}} andalso \
             'Potion.extern@':start(odd_start, fun() -> {ok, not_a_pid} end) =:= {error, {bad_start, {ok, not_a_pid}}} andalso \
             'Potion.extern@':start(odd_start, fun() -> {error, own} end) =:= {error, own}",
            // A starter that ends for another reason takes it along.
            "begin Self = self(), spawn(fun() -> 'Potion.Probe':rooms(), Self ! started, exit(shutdown) end), receive started -> ok end, \
             timer:sleep(50), whereis('Potion.Rooms@') =:= undefined end",
            // gen_event traps exits: it ends with its starter, also when
            // that one ends normally. Registered by Potion.
            "begin Self = self(), spawn(fun() -> Self ! {events, 'Potion.Probe':events()} end), receive {events, []} -> ok end, \
             timer:sleep(50), whereis('Potion.Events@') =:= undefined end",
            // A process the library registered under another name: stopped.
            "try 'Potion.Probe':fixed(), false catch error:{server_start_failed, 'Potion.Fixed', {registered_as, fixed_scope}} -> \
             timer:sleep(20), whereis(fixed_scope) =:= undefined end",
            "'Potion.Chat':demo() =:= {2, 7, 1}",
            // The library's process is the supervisor's child, with nothing
            // in between.
            "case supervisor:get_childspec('Potion.App', 'Rooms') of {ok, #{type := worker, shutdown := infinity, modules := []}} -> true; _ -> false end",
            "begin [{'Rooms', Child, worker, []}] = [C || {'Rooms', _, _, _} = C <- supervisor:which_children('Potion.App')], Child =:= whereis('Potion.App.Rooms') end",
            // Killed: started again under the same name, which the calls
            // (and the sibling that keeps it) reach.
            "begin P1 = whereis('Potion.App.Rooms'), exit(P1, kill), \
             Wait = fun W(0) -> undefined; W(N) -> case whereis('Potion.App.Rooms') of Q when is_pid(Q), Q =/= P1 -> Q; _ -> timer:sleep(10), W(N - 1) end end, \
             is_pid(Wait(200)) andalso 'Potion.Probe':join() =:= 1 andalso 'Potion.Lobby':enter('Potion.App.Lobby', self()) =:= 1 end",
            "'Potion.Probe':nested() =:= {1, []}",
            // Started again when Potion did the registering (gen_event
            // takes no name here).
            "begin E1 = whereis('Potion.Top.Eu.Events'), exit(E1, kill), \
             Again = fun A(0) -> undefined; A(K) -> case whereis('Potion.Top.Eu.Events') of E when is_pid(E), E =/= E1 -> E; _ -> timer:sleep(10), A(K - 1) end end, \
             is_pid(Again(200)) andalso 'Potion.Events':handlers('Potion.Top.Eu.Events') =:= [] end",
        ],
    );
    let errors: &[(&str, &str)] = &[
        ("module U { export function f() { send(Rooms.start(), \"x\"); } }", "`send` cannot take a `server<Rooms>`: an extern server's process is the library's"),
        ("module U { export function f() { monitor(Rooms.start(), #k); } }", "`monitor` cannot take a `server<Rooms>`"),
        ("module U { export function f() { link(Rooms.start()); } }", "`link` cannot take a `server<Rooms>`"),
        ("module U { export function f(): pid<void> -> Rooms.start(); }", "an extern server's `server<Rooms>` is the name of the library's process, and does not convert to a `pid`"),
        ("module U { export function f(): list<pid<string>> -> Rooms.members(#x, \"a\"); }", "`members` of extern server `Rooms` is called on a running one"),
        ("module U { export function f() { Rooms.start_detached(); } }", "an extern server's process is linked to the one that starts it"),
        ("module U { export function f() { Rooms.start().nope(); } }", "extern server `Rooms` has no exported function `nope` (it has: `join`, `members`, `say`)"),
        ("extern server Tag(t: string) { function start(state: Tag): Result<pid<void>, string> -> Error(\"no\"); }\nsupervisor S { Tag(t: _); }", "an extern server is not opened per key yet"),
        ("extern server E2() { export function members(group: string): int -> 1; }", "an extern server has a `start` function"),
        ("extern server E2() { export function start(state: E2): Result<pid<void>, string> -> Error(\"no\"); }", "`start` is not exported"),
        ("extern server E2() { function start(state: E2): pid<void> -> self(); }", "`start` takes the arguments"),
        ("extern server E2() { function start(state: E2): Result<pid<void>, string> -> Error(\"no\"); export function size(group: string): int -> 1; }", "an extern server's exported function takes first the name its process is registered under"),
        ("extern server E2() { function start(state: E2): Result<pid<void>, string> -> Error(\"no\"); function terminate(state: E2) {} }", "no `terminate` of its own runs"),
        ("extern server E2() { function start(state: E2): Result<pid<void>, string> -> Error(\"no\"); export function again(e: atom): server<E2> -> start(E2()); }", "an extern server's `start` is called by the compiler"),
        ("extern server E2() { function start(state: E2): Result<pid<void>, string> -> Error(\"no\"); export call get(state: E2): int { return 1; } }", "an extern server has no `call`, `cast` or `receive`"),
        ("extern server E2(n: int = 1) { migrate 0.1 to 0.2 { upgrade n(n: int): int { return n; } } function start(state: E2): Result<pid<void>, string> -> Error(\"no\"); }", "an extern server has no state of its own to convert"),
    ];
    for (source, want) in errors {
        let err = compile_error(&[("ExternServer.potion", &example), ("U.potion", source)], &potion::Options::default());
        assert!(err.contains(want), "{source}\n{err}");
    }
}

/// An extern server a package exports, under the project's supervisor: the
/// library's process is the child, started again under its name.
#[test]
fn extern_server_in_a_package() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let base = out_dir("extern_package");
    let (kit, app) = (base.join("rooms_kit"), base.join("rooms_app"));
    std::fs::create_dir_all(kit.join("src")).unwrap();
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(kit.join("potion.toml"), "[project]\nname = \"rooms_kit\"\nversion = \"0.1.0\"\n\n[package]\ndescription = \"Rooms on pg.\"\nlicenses = [\"Apache-2.0\"]\n").unwrap();
    std::fs::write(kit.join("src/rooms.potion"), r#"namespace RoomsKit;

extern module pg {
    unchecked function start_link(scope: atom): Result<pid<void>, (#already_started, pid<void>)>;
    function join(scope: atom, group: string, member: pid<string>): #ok;
    unchecked function get_members(scope: atom, group: string): list<pid<string>>;
}

/// Rooms of processes.
extern server Rooms() {
    function start(state: Rooms, name: atom): Result<pid<void>, (#already_started, pid<void>)> -> pg.start_link(name);

    /// Puts `member` in `room`.
    export function join(rooms: atom, room: string, member: pid<string>) {
        pg.join(rooms, room, member);
    }

    export function members(rooms: atom, room: string): list<pid<string>> -> pg.get_members(rooms, room);
}
"#).unwrap();
    std::fs::write(app.join("potion.toml"), "[project]\nname = \"rooms_app\"\n\n[dependencies]\nrooms_kit = { path = \"../rooms_kit\" }\n").unwrap();
    std::fs::write(app.join("src/app.potion"), r#"use RoomsKit;

extern module erlang {
    unchecked function whereis(name: atom): pid<void> | #undefined;
    function exit(p: pid<void>, reason: atom): bool;
}
extern module timer { function sleep(ms: int): #ok; }

supervisor App {
    Rooms() as Db;
}

module Use {
    // Started again by the supervisor, under the same name.
    function restarted(old: pid<void> | #undefined, tries: int): bool {
        const now = erlang.whereis(#"Potion.App.Db");
        if (now != #undefined && now != old) {
            return true;
        }
        if (tries == 0) {
            return false;
        }
        timer.sleep(10);
        return restarted(old, tries - 1);
    }

    export function demo(): (int, bool, int) receives string {
        App.start();
        App.Db.join("a", self());
        const before = List.length(App.Db.members("a"));
        const old = erlang.whereis(#"Potion.App.Db");
        if (const p: pid<void> = old) {
            erlang.exit(p, #kill);
        }
        const again = restarted(old, 100);
        App.Db.join("b", self());
        const solo = RoomsKit.Rooms.start();
        solo.join("c", self());
        return (before, again, List.length(App.Db.members("b")) + List.length(solo.members("c")));
    }
}
"#).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_potion")).args(["run", "Use", "demo"]).current_dir(&app).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{stdout}{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(stdout.lines().last(), Some("{1,true,2}"), "{stdout}");
    // Its documentation, and its package, which needs `Potion.extern@`
    // from `potion_lib`.
    let out = Command::new(env!("CARGO_BIN_EXE_potion")).arg("doc").current_dir(&kit).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let page = std::fs::read_to_string(kit.join("doc/RoomsKit.Rooms.html")).unwrap();
    assert!(page.contains("extern server") && page.contains("Puts <code>member</code> in <code>room</code>"), "{page}");
    let out = Command::new(env!("CARGO_BIN_EXE_potion")).arg("package").current_dir(&kit).output().unwrap();
    let listed = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && listed.contains("\n  src/Potion.RoomsKit.Rooms.erl\n") && !listed.contains("extern@"), "{listed}");
}

#[test]
fn monitors() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let example = read_example("Monitors.potion");
    let extra = "server Cache(n: int = 0) { export call get(state: Cache): int { return state.n; } }\n\
        server Cart(id: int) { export call id(state: Cart): int { return state.id; } }\n\
        supervisor App { Cache(); Cart(id: _); }\n\
        module Watch {\n\
        function wait(): int { return 1; }\n\
        function sleeper() receives #go { receive { #go -> {} } }\n\
        function next(): Option<(atom, ExitReason)> receives #tick | Down<atom> {\n\
            return receive { #tick -> next(), Down(k, r) -> Ok((k, r)), after 1000 -> #none };\n\
        }\n\
        // `Down` and `Crash` are patterns of Core: values too, and the tuples they stand for.\n\
        export function made(): (Down<string>, bool, string) {\n\
            const d = Down(\"x\", Crash(\"why\"));\n\
            const Down(_, reason) = d;\n\
            const Down(_, Crash(why)) = (#down, \"z\", (#crash, \"w\"));\n\
            return (d, match ((#down, \"y\", #normal)) { Down(\"y\", #normal) -> reason != #normal, _ -> false }, why);\n\
        }\n\
        // A process already gone: `#noproc` at once.\n\
        export function gone(): Option<(atom, ExitReason)> receives #tick | Down<atom> {\n\
            let p = spawn wait(); let w = monitor(p, #warm); next(); monitor(p, #gone); send(self(), #tick); return next();\n\
        }\n\
        // `demonitor` drops a message already waiting.\n\
        export function dropped(): Option<(atom, ExitReason)> receives #tick | Down<atom> {\n\
            let p = spawn wait(); let w = monitor(p, #first); next(); let m = monitor(p, #again); demonitor(m); return next();\n\
        }\n\
        export function normal(): Option<(atom, ExitReason)> receives #tick | Down<atom> {\n\
            let p = spawn sleeper(); monitor(p, #s); send(p, #go); return next();\n\
        }\n\
        // A supervisor's child: the process running now.\n\
        export function cache(): ref<#monitor> receives #tick | Down<atom> { return monitor(App.Cache, #cache); }\n\
        export function cart(): Option<(atom, ExitReason)> receives #tick | Down<atom> {\n\
            App.Cart(42).id(); monitor(App.Cart(42), #cart); App.Cart.stop(42); return next();\n\
        }\n\
        export function waiting(): Option<(atom, ExitReason)> receives #tick | Down<atom> { return next(); }\n\
        export function not_running(): Option<(atom, ExitReason)> receives #tick | Down<atom> { monitor(App.Cache, #nr); return next(); }\n\
        export function stopped(): Option<(atom, ExitReason)> receives #tick | Down<atom> { let h = App.Cart(7); App.Cart.stop(7); monitor(h, #st); return next(); }\n\
        export function shadowed(): int { let monitor = (x: int) -> x; return monitor(1); }\n\
        }\n";
    let dir = out_dir("monitors");
    let modules = build_files(&[("Monitors.potion", &example), ("Watch.potion", extra)], &potion::Options::default(), &dir);
    assert!(modules.contains(&"monitor@".to_string()), "{modules:?}");
    assert_erlang(
        &dir,
        &[
            "'Potion.Monitors':demo() =:= {[<<\"ada\">>, <<\"bob\">>], [<<\"bob\">>], {ok, {<<\"divide\">>, {crash, <<\"badarith\">>}}}}",
            "'Potion.Monitors':quiet() =:= none",
            "'Potion.Monitors':story() =:= {<<\"divide crashed: badarith\">>, <<\"one went fine\">>}",
            "'Potion.Watch':made() =:= {{down, <<\"x\">>, {crash, <<\"why\">>}}, true, <<\"w\">>}",
            "'Potion.Watch':gone() =:= {ok, {gone, noproc}}",
            "'Potion.Watch':dropped() =:= none",
            "'Potion.Watch':normal() =:= {ok, {s, normal}}",
            "'Potion.Watch':shadowed() =:= 1",
            // A server that is not running: `#noproc` at once.
            "'Potion.Watch':not_running() =:= {ok, {nr, noproc}}",
            "begin ok = 'Potion.App':start(), true = is_reference('Potion.Watch':cache()), Old = whereis('Potion.App.Cache'), exit(Old, kill), \
             {ok, {cache, {crash, <<\"killed\">>}}} = 'Potion.Watch':waiting(), \
             {ok, {cart, shutdown}} = 'Potion.Watch':cart(), {ok, {st, noproc}} =:= 'Potion.Watch':stopped() end",
            // One-way: the watched process lives on when the watcher ends.
            "begin Self = self(), W = spawn(fun() -> Self ! {cache, 'Potion.Watch':cache()} end), receive {cache, _} -> ok end, \
             timer:sleep(20), false = is_process_alive(W), is_pid(whereis('Potion.App.Cache')) end",
        ],
    );
    // A struct of the project named `Monitor` wins over Core's.
    let dir = out_dir("monitors_struct");
    build_files(
        &[("Monitor.potion", "struct Monitor(name: string);"), ("Own.potion", "module Own { export function f(): string { let m: Monitor = Monitor(\"mine\"); return m.name; } }")],
        &potion::Options::default(),
        &dir,
    );
    assert_erlang(&dir, &["'Potion.Own':f() =:= <<\"mine\">>"]);
    // A module's own `pattern Crash` comes before Core's, which is then
    // `Core.Crash(...)`; a struct of the program named `Crash` hides it too,
    // and the errors say so.
    let dir = out_dir("monitors_crash");
    build_files(
        &[(
            "Own.potion",
            "module Own {\n    pattern Crash(code: int) -> (#crashed, code);\n\n    \
             export function f(): (int, string) {\n        const Crash(n) = Crash(3);\n        const r: ExitReason = Core.Crash(\"x\");\n        \
             return (n, match (r) { Core.Crash(why) -> why, _ -> \"\" });\n    }\n}\n",
        )],
        &potion::Options::default(),
        &dir,
    );
    assert_erlang(&dir, &["'Potion.Own':f() =:= {3, <<\"x\">>}"]);
    let hides = "(`Crash(...)` here is the struct `Crash`, which hides `Core`'s pattern `Crash`: write `Core.Crash(...)` for it)";
    for src in [
        "module U { export function f(d: Down<string>): string { return match (d) { Down(what, Crash(why)) -> why, _ -> \"\" }; } }",
        "module U { export function f(): ExitReason { return Crash(\"y\"); } }",
    ] {
        let message = compile_error(&[("Crash.potion", "struct Crash(why: string);"), ("U.potion", src)], &potion::Options::default());
        assert!(message.contains(hides), "{src}: {message}");
    }
    let cases: &[(&str, &str)] = &[
        ("module U { function w() {} export function f() { monitor(spawn w(), #k); } }", "`monitor` sends `Down<#k>` to this process when the other one ends, and `f` takes no messages: write `receives Down<#k>`"),
        ("module U { function w() {} export function f() receives #tick { monitor(spawn w(), #k); } }", "and it takes `#tick`: add `| Down<#k>` to the messages it takes"),
        ("module U { function w() {} export function f() receives Down<string> { monitor(spawn w(), 5); } }", "add `| Down<int>`"),
        ("module U { export function f() receives Down<string> { monitor(5, \"x\"); } }", "`monitor` watches a process, a `pid<T>` or a server; found `int`"),
        ("module U { export function f() { demonitor(5); } }", "expected `ref<#monitor>`"),
        ("module U { function w() {} export function f() receives (#down, string, int) { monitor(spawn w(), \"x\"); } }", "add `| Down<string>`"),
        ("module U { function w() {} export function f() receives Down<string> { let g = () -> monitor(spawn w(), \"x\"); } }", "`monitor` cannot be used inside a lambda"),
        ("server S(n: int = 0) { export cast c(state: S, p: pid<int>): S { monitor(p, 1); return state; } receive(state: S, message: #x): S { return state; } }", "add `| Down<int>`"),
    ];
    for (src, expected) in cases {
        let message = compile_error(&[("U.potion", src)], &potion::Options::default());
        assert!(message.contains(expected), "{src}: {message}");
    }
}

#[test]
fn topics() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let example = read_example("Topics.potion");
    let extra = "server Board(chat: Topic<string, Rooms.ChatMsg>, seen: int = 0) {\n\
            function init(state: Board): Board { state.chat.join(\"lund\", self()); return state; }\n\
            export call seen(state: Board): int { return state.seen; }\n\
            receive(state: Board, message: Rooms.ChatMsg): Board { return {...state, seen: state.seen + 1}; }\n\
        }\n\
        supervisor Site(strategy: #rest_for_one) { Topic<string, Rooms.ChatMsg>() as Chat; Board(chat: Chat); }\n\
        supervisor Two { Site() as Eu; Site() as Us; Topic<int, string>(); }\n\
        module T {\n\
            function quiet() receives string { receive { s -> {} } }\n\
            function gone() receives string {}\n\
            export function boards(): (int, int, int) {\n\
                Two.start();\n\
                Two.Eu.Chat.publish(\"lund\", (#said, \"ada\", \"hi\"));\n\
                Two.Eu.Chat.publish(\"lund\", (#said, \"ada\", \"again\"));\n\
                Two.Us.Chat.publish(\"lund\", (#said, \"bob\", \"hi\"));\n\
                return (Two.Eu.Board.seen(), Two.Us.Board.seen(), List.length(Two.Topic.members(1)));\n\
            }\n\
            export function twice(): int { let q = spawn quiet(); Two.Topic.join(1, q); Two.Topic.join(1, q); return List.length(Two.Topic.members(1)); }\n\
            export function dead(): int { let p = spawn idle(1); Two.Topic.join(2, Two.Topic.members(1)[0]); return 0; }\n\
            export function topic(): Topic<int, string> { return Two.Topic; }\n\
        }\n";
    let extra = extra.replace("Two.Topic.join(2, Two.Topic.members(1)[0]); return 0;", "Two.Topic.join(2, p); return List.length(Two.Topic.members(2));").replace("spawn idle(1)", "spawn gone()");
    let dir = out_dir("topics");
    let modules = build_files(&[("Topics.potion", &example), ("T.potion", &extra)], &potion::Options::default(), &dir);
    assert!(modules.contains(&"topic@".to_string()), "{modules:?}");
    assert_erlang(
        &dir,
        &[
            "'Potion.Rooms':demo() =:= {[<<\"ada: hello\">>, <<\"echo: hello\">>], 2, 0, <<\"echo left\">>}",
            // Copies have their own topics; a server joins in `init`.
            "begin {2, 1, 0} = 'Potion.T':boards(), true end",
            // Joining twice is joining once.
            "'Potion.T':twice() =:= 1",
            // A process already gone is taken out at once.
            "begin _ = 'Potion.T':dead(), timer:sleep(20), [] =:= 'Potion.topic@':members('Potion.Two.Topic', 2) end",
            "'Potion.T':topic() =:= 'Potion.Two.Topic'",
            // When the topic's process crashes, its members end too; the
            // board restarts and joins again.
            "begin [Q] = 'Potion.topic@':members('Potion.Two.Topic', 1), Ref = monitor(process, Q), OldBoard = whereis('Potion.Two.Eu.Board'), \
             exit(whereis('Potion.Two.Topic'), kill), receive {'DOWN', Ref, _, _, _} -> ok after 1000 -> error(member_alive) end, \
             Wait = fun W(0) -> timeout; W(N) -> case whereis('Potion.Two.Eu.Board') of B when is_pid(B), B =/= OldBoard -> ok; _ -> timer:sleep(10), W(N - 1) end end, \
             exit(whereis('Potion.Two.Eu.Chat'), kill), ok = Wait(300), timer:sleep(50), \
             1 =:= length('Potion.topic@':members('Potion.Two.Eu.Chat', <<\"lund\">>)) end",
            // A member that joined many keys leaves all of them when it
            // ends, `leave` only the one key; nothing stays in either table.
            "begin T = 'Potion.Two.Topic', J = fun(K, P) -> 'Potion.topic@':join(T, K, P) end, Ks = lists:seq(10, 59), \
             A = spawn(fun() -> receive stop -> ok end end), B = spawn(fun() -> receive stop -> ok end end), \
             [begin J(K, A), J(K, B) end || K <- Ks], ok = 'Potion.topic@':leave(T, 10, A), [B] = 'Potion.topic@':members(T, 10), \
             [A, B] = lists:sort('Potion.topic@':members(T, 11)), exit(A, crash), timer:sleep(50), \
             [[B] = 'Potion.topic@':members(T, K) || K <- Ks], 50 = ets:info('Potion.Two.Topic@pids', size), \
             [ok = 'Potion.topic@':leave(T, K, B) || K <- Ks], timer:sleep(50), \
             {links, L} = process_info(B, links), {[], 0, 0} =:= {L, ets:info(T, size), ets:info('Potion.Two.Topic@pids', size)} end",
            // Joining and leaving from several processes at once: no row
            // is left that the member's end would not take out.
            "begin T2 = 'Potion.Two.Topic', M2 = [spawn(fun() -> receive stop -> ok end end) || _ <- [1, 2, 3]], Me2 = self(), \
             Ws = [spawn_monitor(fun() -> [begin P = lists:nth(rand:uniform(3), M2), K = rand:uniform(3), \
                   case rand:uniform(2) of 1 -> 'Potion.topic@':join(T2, K, P); 2 -> 'Potion.topic@':leave(T2, K, P) end end || _ <- lists:seq(1, 3000)] end) || _ <- lists:seq(1, 6)], \
             [receive {'DOWN', R, _, _, normal} -> ok end || {_, R} <- Ws], \
             [true = lists:member({K, P}, ets:tab2list(T2)) =< lists:member({P, K}, ets:tab2list('Potion.Two.Topic@pids')) || K <- [1, 2, 3], P <- M2], \
             [exit(P, kill) || P <- M2], timer:sleep(50), true = is_pid(Me2), {0, 0} =:= {ets:info(T2, size), ets:info('Potion.Two.Topic@pids', size)} end",
            // A topic that is not running: no members, `publish` does nothing,
            // `join` raises.
            "begin [] = 'Potion.topic@':members('Potion.Nope', 1), ok = 'Potion.topic@':publish('Potion.Nope', 1, x), \
             {'EXIT', {{topic_not_running, 'Potion.Nope'}, _}} = (catch 'Potion.topic@':join('Potion.Nope', 1, self())), true end",
        ],
    );
    let cases: &[(&str, &str)] = &[
        ("module U { export function f() { App.Chat.publish(\"lund\", \"hi\"); } }", "the topic sends `(#said, string, string)` messages"),
        ("module U { export function f() { App.Chat.publish(1, (#said, \"a\", \"b\")); } }", "the topic's keys are `string`"),
        ("module U { function q() receives int { receive { n -> {} } } export function f() { App.Chat.join(\"lund\", spawn q()); } }", "the topic sends `(#said, string, string)` messages, and this process takes `int`: it cannot join"),
        ("module U { export function f() { App.Chat.send(\"lund\"); } }", "a topic has `join(key, pid)`"),
        ("module U { export function f() { App.Chat.members(); } }", "`members` takes 1 argument(s): `members(key)`, found 0"),
        ("module U { export pure function f(): int64 { App.Chat.members(\"x\"); return 1; } }", "a topic can never be used in a pure function"),
    ];
    for (src, expected) in cases {
        let message = compile_error(&[("Topics.potion", &example), ("U.potion", src)], &potion::Options::default());
        assert!(message.contains(expected), "{src}: {message}");
    }
    let message = compile_error(&[("S.potion", "supervisor S { Topic<string>(); }")], &potion::Options::default());
    assert!(message.contains("`,` and the message type"), "{message}");
    // A topic whose crash can stop its supervisor is warned about, also in
    // the editor's check; one alone, or first under `#rest_for_one`, not.
    let board = "server B(n: int = 0) { export call n(state: B): int { return state.n; } }\n";
    let warned = |sup: &str| -> Vec<String> {
        let source = format!("{board}{sup}");
        let outs = potion::compile_sources_with(vec![(PathBuf::from("S.potion"), source.clone())], &[], &potion::Options::default()).unwrap_or_else(|e| panic!("{}", e.render()));
        let mut build: Vec<String> = outs.iter().flat_map(|o| o.warnings.iter().map(|w| w.message.clone())).collect();
        let dir = out_dir("topic_warning");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("S.potion"), &source).unwrap();
        let checked = potion::check_file(&dir.join("S.potion"), &source, &[]).unwrap_or_else(|e| panic!("{}", e.message));
        let mut editor: Vec<String> = potion::typecheck::warnings(&checked).into_iter().map(|w| w.message).collect();
        build.sort();
        editor.sort();
        assert_eq!(build, editor, "{sup}");
        build.into_iter().filter(|m| m.starts_with("topic ")).collect()
    };
    let w = warned("supervisor S { Topic<string, int>() as Chat; B(); }");
    assert!(
        w.len() == 1 && w[0].contains("topic `Chat`: supervisor `S` restarts its children one by one (`#one_for_one`, also the default). When the topic ends, its members end too, and each one counts as a restart: more than 3 stop `S`. List the topic first and write `supervisor S(strategy: #rest_for_one)`"),
        "{w:?}"
    );
    assert_eq!(warned("supervisor S(strategy: #rest_for_one) { B(); Topic<string, int>(); }").len(), 1);
    assert!(warned("supervisor S { Topic<string, int>(); }").is_empty());
    assert!(warned("supervisor S(strategy: #rest_for_one) { Topic<string, int>(); B(); }").is_empty());
    assert!(warned("supervisor S(strategy: #one_for_all) { B(); Topic<string, int>(); }").is_empty());
    let message = compile_error(&[("S.potion", "supervisor S { manual Topic<string, int>(); }")], &potion::Options::default());
    assert!(message.contains("`manual` is for servers opened per key, not topics"), "{message}");
    // `all_nodes` is the only value a topic takes.
    for (src, want) in [
        ("supervisor S { Topic<string, int>(nodes: true); }", "a topic takes only `all_nodes`"),
        ("supervisor S { Topic<string, int>(all_nodes: 1); }", "`all_nodes` is `true` or `false`"),
        ("supervisor S { Topic<string, int>(all_nodes: true, x: 1); }", "a topic takes only `all_nodes: true`"),
    ] {
        let message = compile_error(&[("S.potion", src)], &potion::Options::default());
        assert!(message.contains(want), "{src}: {message}");
    }
    assert!(potion::compile_sources_with(vec![(PathBuf::from("S.potion"), "supervisor S { Topic<string, int>(all_nodes: false); Topic<string, int>(all_nodes: true) as All; }".into())], &[], &potion::Options::default()).is_ok());
    // Checked as the editor does: the supervisor, the message type's module
    // and the user in separate files; a named copy; a `use`d namespace.
    let plain = out_dir("topics_plain");
    std::fs::create_dir_all(plain.join("Shop")).unwrap();
    std::fs::write(plain.join("Rooms.potion"), "module Rooms { export type Msg = (#said, string); }").unwrap();
    std::fs::write(plain.join("Two.potion"), "supervisor Site { Topic<string, Rooms.Msg>() as Chat; }\nsupervisor Two { Site() as Eu; }").unwrap();
    std::fs::write(plain.join("Shop/News.potion"), "namespace Shop;\nsupervisor News { Topic<int, string>(); }").unwrap();
    let user = "use Shop;\nmodule Use { export function f(): int { Two.Eu.Chat.publish(\"lund\", (#said, \"hi\")); News.Topic.publish(1, \"x\"); \
                return List.length(Two.Eu.Chat.members(\"lund\")) + List.length(News.Topic.members(1)); } }";
    std::fs::write(plain.join("Use.potion"), user).unwrap();
    potion::check_file(&plain.join("Use.potion"), user, &[]).unwrap_or_else(|e| panic!("editor check: {}", e.message));
    // A process that left survives the topic's crash.
    assert_erlang(
        &dir,
        &["begin ok = 'Potion.Two':start(), Self = self(), P = spawn(fun() -> 'Potion.topic@':join('Potion.Two.Topic', 5, self()), \
           'Potion.topic@':leave('Potion.Two.Topic', 5, self()), Self ! left, receive stop -> ok end end), receive left -> ok end, \
           exit(whereis('Potion.Two.Topic'), kill), timer:sleep(50), is_process_alive(P) end"],
    );
}

#[test]
fn editor_check_accepts_every_example() {
    // The editor's single-file check must agree with a whole build.
    let mut failures = Vec::new();
    let mut files = Vec::new();
    let mut dirs = vec![PathBuf::from("examples")];
    while let Some(d) = dirs.pop() {
        for entry in std::fs::read_dir(&d).unwrap().flatten() {
            let path = entry.path();
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            if path.is_dir() && !["_build", "deps", "target"].contains(&name.as_str()) {
                dirs.push(path);
            } else {
                files.push(path);
            }
        }
    }
    for path in files {
        if path.extension().is_some_and(|e| e == "potion") {
            let source = std::fs::read_to_string(&path).unwrap();
            match potion::check_file(&path, &source, &[]) {
                Err(e) => failures.push(format!("{}: {}", path.display(), e.message)),
                // Examples show the advised way: no topic warning.
                Ok(m) => failures.extend(
                    potion::typecheck::warnings(&m).into_iter().filter(|w| w.message.starts_with("topic ")).map(|w| format!("{}: {}", path.display(), w.message)),
                ),
            }
        }
    }
    // The lib files, checked as the editor checks them.
    for entry in std::fs::read_dir("lib").unwrap().flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|e| e != "potion") {
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        match potion::check_lib_file(&source) {
            Err(e) => failures.push(format!("{}: {}", path.display(), e.message)),
            // Its documentation is all above declarations.
            Ok(m) => failures.extend(
                potion::typecheck::warnings(&m).into_iter().filter(|w| w.message.starts_with("`///`")).map(|w| format!("{}:{}: {}", path.display(), w.span.line, w.message)),
            ),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn timers_and_refs() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let example = read_example("Timers.potion");
    let extra = "extern module erlang { unchecked function make_ref(): ref<#mine>; unchecked function whereis(name: atom): pid<int> | #undefined; }\n\
        module R { export function mine(): ref<#mine> { return erlang.make_ref(); } \
        export function nobody(): bool { return erlang.whereis(#nobody_here) == #undefined; } }";
    let dir = out_dir("timers");
    build_files(&[("Timers.potion", &example), ("R.potion", extra)], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &["'Potion.Timers':demo() =:= {true, soon, late, false, none}", "is_reference('Potion.R':mine())", "'Potion.R':nobody()"],
    );
    let cases: &[(&str, &str)] = &[
        ("module U { export function f() receives #t { let t = send_after(self(), #t, 10); demonitor(t); } }", "expected `ref<#monitor>`, found `ref<#timer>`"),
        ("module U { export function f(r: ref<#monitor>): bool { return cancel_timer(r); } }", "expected `ref<#timer>`, found `ref<#monitor>`"),
        ("module U { export function f(r: ref<#monitor> | ref<#timer>) {} }", "ref<#monitor>"),
        ("module U { export function f(r: ref<void>) {} }", "not `void`"),
        ("module U { export pure function f(): int64 { cancel_timer(5); return 1; } }", "`cancel_timer` can never be used in a pure function"),
        // A run-time check cannot see a ref's tag or a process's messages.
        ("extern module erlang { function make_ref(): ref<#mine>; } module U {}", "`make_ref` gives a `ref<#mine>`: at run time only \"is a reference\" can be checked, not what made it. Declare it `unchecked function make_ref(...)` to trust it"),
        ("extern module erlang { function f(): (#ok, list<ref<#a>>); } module U {}", "`f` gives a `ref<#a>`"),
        ("extern module erlang { function whereis(n: atom): pid<int> | #undefined; } module U {}", "`whereis` gives a `pid<int>`: at run time only \"is a process\" can be checked, not the messages it takes"),
        ("module U { type P = map<string, pid<int>>; } extern module erlang { function f(): map<string, pid<int>>; }", "`f` gives a `pid<int>`"),
    ];
    for (src, expected) in cases {
        let message = compile_error(&[("U.potion", src)], &potion::Options::default());
        assert!(message.contains(expected), "{src}: {message}");
    }
}

#[test]
fn streams() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let example = read_example("Streams.potion");
    let extra = r#"module T {
    function counted(log: pid<int>, s: stream<int>): stream<int> {
        return s |> Stream.map((n) -> {
            send(log, n);
            return n;
        });
    }

    function heard(n: int): int receives int {
        return receive {
            _ -> heard(n + 1),
            after 0 -> n,
        };
    }

    // How many elements each run asks for.
    export function asked(): list<int> receives int {
        const me = self();
        const s = counted(me, Stream.iterate(1, (n) -> n + 1));
        const a = Stream.to_list(Stream.take(s, 3));
        const n1 = heard(0);
        const b = Stream.first(s);
        const n2 = heard(0);
        const c = Stream.find(s, (n) -> n == 5);
        const n3 = heard(0);
        const d = Stream.to_list(Stream.take(s, 0));
        const n4 = heard(0);
        const e = Stream.to_list(Stream.chunk(Stream.take(s, 4), 2));
        const n5 = heard(0);
        const f = Stream.to_list(Stream.take(Stream.zip(Stream.from([1, 2]), s), 5));
        const n6 = heard(0);
        let g = 0;
        for (const x in s) {
            if (x == 7) {
                break;
            }
            g += x;
        }
        const n7 = heard(0);
        // Built twice: run twice.
        const twice = Stream.to_list(Stream.take(s, 2)) == Stream.to_list(Stream.take(s, 2));
        const n8 = heard(0);
        return [n1, n2, n3, n4, n5, n6, n7, n8, List.length(a), b == (#ok, 1) ? 1 : 0, c == (#ok, 5) ? 1 : 0, List.length(d), List.length(e), List.length(f), g, twice ? 1 : 0];
    }

    export function shapes(): (list<int>, list<int>, list<int>, list<int>, list<int>, list<int>, list<int>, list<list<int>>) {
        const s = Stream.range(1, 6);
        return (
            Stream.to_list(Stream.drop(s, 4)),
            Stream.to_list(Stream.drop(s, -1)),
            Stream.to_list(Stream.take(s, -2)),
            Stream.to_list(Stream.take_while(s, (n) -> n < 3)),
            Stream.to_list(Stream.drop_while(s, (n) -> n < 5)),
            Stream.to_list(Stream.flat_map(Stream.from([1, 2, 3]), (n) -> [n, n * 10])),
            Stream.to_list(Stream.range(3, 1)),
            Stream.to_list(Stream.chunk(Stream.from([1, 2, 3, 4]), 2))
        );
    }

    // Long streams take constant stack.
    export function long(n: int): (int, int, int, int) {
        let looped = 0;
        for (const x in Stream.range(1, n)) {
            looped += x;
        }
        let each = 0;
        Stream.each(Stream.range(1, 10), (x) -> {
            send_nothing(x);
        });
        each = List.length(Stream.to_list(Stream.range(1, n)));
        return (Stream.reduce(Stream.range(1, n), 0, (a, x) -> a + x), looped, each, Stream.to_list(Stream.filter(Stream.range(1, n), (x) -> x == n)) |> List.length());
    }

    function send_nothing(x: int) {
    }

    // An error in a function given to a stream is raised where it runs.
    export function late(): (Result<stream<int>, Failure>, Result<list<int>, Failure>) {
        const built = try Stream.map(Stream.range(0, 2), (n) -> 10 / n);
        return (built, try Stream.to_list(Stream.map(Stream.range(0, 2), (n) -> 10 / n)));
    }

    export function bad_chunk(): Result<stream<list<int>>, Failure> -> try Stream.chunk(Stream.range(1, 3), 0);

    export function total_of(x: stream<int> | #none): int {
        return match (x) {
            s: stream<int> -> Stream.reduce(s, 0, (a, b) -> a + b),
            #none -> 0,
        };
    }

    // Several sources: those from the stream on are evaluated in turn, and
    // see what the body assigned.
    export function sources(): (list<(int, int)>, list<int>, map<int, int>, int) {
        let pairs: list<(int, int)> = [];
        let limit = 1;
        outer: for (const a in Stream.range(1, 4), b in Stream.range(1, limit)) {
            limit += 1;
            if (a == 4) {
                break outer;
            }
            if (b == 2) {
                continue;
            }
            pairs = [...pairs, (a, b)];
        }
        let found = 0;
        for (const xs in [[1, 2], [3]], x in Stream.from(xs)) {
            if (x == 3) {
                break;
            }
            found += x;
        }
        let matched: list<int> = [];
        for (const (#ok, v) in Stream.from([(#ok, 1), #none, (#ok, 3)]) if v != 3) {
            matched = [...matched, v];
        }
        return (pairs, [x in Stream.range(1, 3), y in Stream.from([x, 0]) -> x + y], {x in Stream.range(1, 3) -> [x]: x * x}, found);
    }

    // `let` names come fresh with each element, also with several sources.
    export function fresh(): list<int> {
        let out: list<int> = [];
        for (let a in Stream.range(1, 2), b in Stream.range(1, 3)) {
            a = a * 10;
            out = [...out, a];
        }
        return out;
    }

    export function stopped(): Result<int, string> {
        for (const x in Stream.iterate(0, (n) -> n + 1)) {
            if (x == 5) {
                const r: Result<int, string> = (#error, "five");
                r?;
            }
        }
        return (#ok, 0);
    }
}
"#;
    let dir = out_dir("streams");
    build_files(&[("Streams.potion", &example), ("T.potion", extra)], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[
            "'Potion.Streams':demo() =:= {[1, 2, 4, 8, 16, 32, 64, 128, 256, 512], 1089154, [[1, 2, 3], [4, 5, 6], [7]], [{1, <<\"tea\">>}, {2, <<\"coffee\">>}], {ok, 1}, 6, 5}",
            "'Potion.T':asked() =:= [3, 1, 5, 0, 4, 2, 7, 4, 3, 1, 1, 0, 2, 2, 21, 1]",
            "'Potion.T':shapes() =:= {[5, 6], [1, 2, 3, 4, 5, 6], [], [1, 2], [5, 6], [1, 10, 2, 20, 3, 30], [], [[1, 2], [3, 4]]}",
            "'Potion.T':long(2000000) =:= {2000001000000, 2000001000000, 2000000, 1}",
            // Built without error; the error comes when it runs.
            "is_function(element(2, element(1, 'Potion.T':late())), 0) andalso element(2, 'Potion.T':late()) =:= {error, {error, <<\"badarith\">>}}",
            "'Potion.T':bad_chunk() =:= {error, {error, <<\"badarg\">>}}",
            "'Potion.T':total_of('Potion.Stream':range(1, 4)) =:= 10 andalso 'Potion.T':total_of(none) =:= 0",
            "'Potion.T':sources() =:= {[{1, 1}, {2, 1}, {3, 1}, {3, 3}, {3, 4}], [2, 1, 4, 2, 6, 3], #{1 => 1, 2 => 4, 3 => 9}, 3}",
            "'Potion.T':stopped() =:= {error, <<\"five\">>}",
            "'Potion.T':fresh() =:= [10, 10, 10, 20, 20, 20]",
        ],
    );
    let cases: &[(&str, &str)] = &[
        ("module U { export function f(a: stream<int>, b: stream<int>): bool { return a == b; } }", "streams cannot be compared with `==`"),
        ("module U { export function f(a: stream<int> | Fn<int>): int { return 1; } }", "cannot be told apart at run time"),
        ("module U { export pure function f(a: stream<map<string, int>>): int64 { return 1; } }", "cannot use `map<string, int>` in a pure function yet"),
        ("extern module m { function g(s: stream<int>): int; }\nmodule U { export function f(): int { return 1; } }", "cannot use a `stream` in an `extern` declaration yet"),
        ("extern module m { unchecked function g(s: U.S): int; }\nmodule U { export type S = stream<int>; export function f(): int { return 1; } }", "cannot use a `stream` in an `extern` declaration yet"),
        ("module U { export function f(): string { return Json.encode(Stream.range(1, 2)); } }", "has no JSON form"),
        ("module U { export function f(): stream<void> { return Stream.from([]); } }", "a stream cannot give `void`"),
    ];
    for (src, expected) in cases {
        let message = compile_error(&[("U.potion", src)], &potion::Options::default());
        assert!(message.contains(expected), "{src}: {message}");
    }
    let warned = potion::compile_sources_with(vec![(PathBuf::from("U.potion"), "module U { export function f() { Stream.map(Stream.range(1, 3), (n) -> n); } }".to_string())], &[], &potion::Options::default()).unwrap_or_else(|e| panic!("{}", e.render()));
    let warnings: Vec<String> = warned.iter().flat_map(|o| o.warnings.iter().map(|w| w.message.clone())).collect();
    assert!(warnings.iter().any(|w| w.contains("this stream is thrown away")), "{warnings:?}");
}

#[test]
fn spawn_blocks() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let example = read_example("Processes.potion");
    let extra = r#"module T {
    type Msg = (#add, int) | (#total, pid<int>);

    function adder(sum: int): void receives Msg {
        receive {
            (#add, n) -> adder(sum + n),
            (#total, to) -> send(to, sum),
        }
    }

    function twice(n: int): int -> n * 2;

    export function basic(id: int): int receives (#loaded, int) {
        const me = self();
        spawn {
            send(me, (#loaded, twice(id)));
        }
        return receive { (#loaded, n) -> n };
    }

    // `self()` in the block is the new process; a function with the same
    // `receives` is called directly.
    export function worker(): int receives int {
        const me = self();
        const w = spawn receives Msg {
            const own: pid<Msg> = self();
            send(own, (#add, 100));
            send(me, 0);
            receive {
                (#add, n) -> adder(n),
                (#total, to) -> send(to, 0),
            }
        };
        receive { _ -> {} }
        send(w, (#add, 1));
        send(w, (#add, 2));
        send(w, (#total, me));
        return receive { n -> n };
    }

    // Reads what the variables hold at the `spawn`; `n as const` for one
    // that is assigned.
    export function captured(): list<int> receives int {
        const me = self();
        let n = 1;
        let got: list<int> = [];
        for (const i in 1..3) {
            n = n * 10;
            spawn {
                send(me, i + (n as const));
            }
            got = [...got, receive { v -> v }];
        }
        return got;
    }

    // `return;` ends the process.
    export function ends(): int receives int {
        const me = self();
        spawn {
            send(me, 1);
            const done = true;
            if (done) {
                return;
            }
            send(me, 2);
        }
        const a = receive { v -> v };
        const b = receive { v -> v, after 100 -> 0 };
        return a + b;
    }

    export function crash(): (pid<void>, int) receives int {
        const me = self();
        const p = spawn {
            send(me, 7);
            raise "boom";
        };
        return (p, receive { x -> x });
    }

    // In a lambda; the process outlives the one that started it.
    export function orphan(to: pid<int>): void {
        const start = (k: int) -> spawn receives int {
            receive {
                n -> send(to, n + k),
                after 50 -> send(to, k),
            }
        };
        start(5);
        raise "parent";
    }

    // `spawn` is still a name.
    export function named(): int {
        const spawn = (x: int) -> x + 1;
        return spawn(2);
    }
}
"#;
    let dir = out_dir("spawn_blocks");
    build_files(&[("Processes.potion", &example), ("T.potion", extra)], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[
            "'Potion.Processes':squares([3, 1, 4]) =:= [1, 9, 16]",
            "'Potion.Processes':echo(<<\"hi\">>) =:= {ok, <<\"hi\">>}",
            "'Potion.T':basic(21) =:= 42",
            "'Potion.T':worker() =:= 103",
            "'Potion.T':captured() =:= [11, 102, 1003]",
            "'Potion.T':ends() =:= 1",
            "begin {P, V} = 'Potion.T':crash(), timer:sleep(20), {V, is_process_alive(P)} end =:= {7, false}",
            "begin Me = self(), spawn(fun() -> 'Potion.T':orphan(Me) end), receive R -> R after 1000 -> none end end =:= 5",
            "'Potion.T':named() =:= 3",
        ],
    );
    let cases: &[(&str, &str)] = &[
        ("module U { export function f(): void { spawn { send(self(), 1); } } }", "take its pid before it, as in `const me = self();`"),
        ("module U { export function f(): void { spawn { receive { x -> {} } } } }", "write `spawn receives T { ... }`"),
        ("module U { export function f(): void { let n = 1; spawn { n = 2; } } }", "a `spawn` block cannot assign `n`"),
        ("module U { struct P(x: int) {} export function f(): void { let p = P(1); spawn { p.x = 2; } } }", "a `spawn` block cannot assign `p`"),
        ("module U { export function f(): void { let n = 1; n = 3; spawn { const m = n; } } }", "this `spawn` block must say which value it reads: `n as const`"),
        ("module U { export function f(): Result<int, string> { spawn { const x = g()?; } return (#ok, 1); } function g(): Result<int, string> -> (#ok, 1); }", "`?` cannot be used in a `spawn` block"),
        ("module U { export function f(): void { for (const i in [1]) { spawn { break; } } } }", "`break` cannot leave a `spawn` block"),
        ("module U { export function f(): void { spawn { return 1; } } }", "a `spawn` block gives no value"),
        ("module U { export pure function f(): int { spawn { }; return 1; } }", "`spawn` can never be used in a pure function"),
        ("module U { function g(): void receives int { receive { x -> {} } } export function f(): void { spawn { g(); } } }", "call it from `spawn receives int { ... }`"),
        ("module U { export function f(): void { spawn receives int { const h = () -> self(); } } }", "`self()` cannot be used inside a lambda"),
        ("module U { export function f<T>(x: T): void { spawn receives T { } } }", "`receives` needs a concrete type"),
        ("module U { export function f(): void { const p: pid<int> = spawn { }; } }", "expected `pid<int>`, found `pid<void>`"),
    ];
    for (src, expected) in cases {
        let message = compile_error(&[("U.potion", src)], &potion::Options::default());
        assert!(message.contains(expected), "{src}: {message}");
    }
    // A dot call on what is not a struct points at the call.
    let src = "module U {\n    export function f(): list<int> {\n        const s = Stream.range(1, 5);\n        return s.take(2);\n    }\n}";
    let Err(e) = potion::compile_sources_with(vec![(PathBuf::from("U.potion"), src.to_string())], &[], &potion::Options::default()) else { panic!("compiled") };
    let message = e.render();
    assert!(message.contains("`stream<int>` is not one") && message.contains("U.potion:4:16"), "{message}");
}

#[test]
fn tasks() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let example = read_example("Tasks.potion");
    let extra = r#"extern module timer {
    function sleep(ms: int): #ok;
}

module T {
    function later(ms: int, v: int): int {
        timer.sleep(ms);
        return v;
    }

    // A failing element raises at the call (the first in list order, once
    // those before it are in), and the rest are stopped: 4 never tells
    // `log`.
    export function failing(log: pid<int>): Result<list<int>, Failure> {
        return try Task.map([1, 2, 3, 4], (x) -> {
            if (x == 3) {
                raise "three";
            }
            if (x == 4) {
                timer.sleep(250);
                send(log, 4);
                return 4;
            }
            timer.sleep(x == 1 ? 30 : 100);
            send(log, x);
            return x;
        });
    }

    export function limited(): list<int> -> Task.map_limit([60, 60, 60, 60], 2, (ms) -> later(ms, ms));

    // Fast answers of elements after the failing one: none left behind.
    export function divided(): Result<list<int>, Failure> {
        return try Task.map([0, 1, 2, 3], (x) -> 10 / x);
    }

    export function bad_limit(): Result<list<int>, Failure> {
        return try Task.map_limit([1], 0, (x) -> x);
    }

    export function empty(): list<int> -> Task.map([], (x: int) -> x);

    // A result is taken once.
    export function twice(): (int, Result<int, Failure>) {
        const t = Task.start(() -> 5);
        const first = Task.await(t);
        return (first, try Task.await(t));
    }

    // A late result does not come to the mailbox; the task is awaited again.
    export function late(): (Option<int>, int) {
        const t = Task.start(() -> later(30, 7));
        const early = Task.await_within(t, 1);
        timer.sleep(50);
        return (early, Task.await(t));
    }

    export function stopped(): (Result<int, Failure>, Result<int, Failure>) {
        const running = Task.start(() -> later(1000, 1));
        const finished = Task.start(() -> 2);
        timer.sleep(10);
        Task.stop(running);
        Task.stop(finished);
        return (try Task.await(running), try Task.await(finished));
    }

    export function nothing(): #ok {
        const t = Task.start(() -> {
            timer.sleep(1);
        });
        Task.await(t);
        return #ok;
    }

    export function start(ms: int): task<int> -> Task.start(() -> later(ms, ms));

    export function await(t: task<int>): int -> Task.await(t);

    // The task of a process that ended: stopped with it.
    export function orphan(to: pid<task<int>>): void {
        send(to, start(1000));
    }

    // An error nobody awaited is logged when the starter ends.
    export function unawaited(): void {
        const t = Task.start(() -> 1 / 0);
        timer.sleep(10);
    }
}
"#;
    let dir = out_dir("tasks");
    build_files(&[("Tasks.potion", &example), ("T.potion", extra)], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[
            "begin {Us1, V1} = timer:tc(fun() -> 'Potion.Tasks':total(<<\"tea\">>, <<\"coffee\">>) end), {V1, Us1 < 90000} end =:= {900, true}",
            "'Potion.Tasks':patient() =:= {none, 300}",
            "'Potion.Tasks':divided(4) =:= {ok, 25} andalso 'Potion.Tasks':divided(0) =:= {error, {error, <<\"badarith\">>}}",
            "'Potion.Tasks':prices([<<\"a\">>, <<\"bb\">>, <<\"ccc\">>]) =:= {[100, 200, 300], [100, 200, 300]}",
            "'Potion.Tasks':stopped() =:= {ok, {error, {exit, <<\"noproc\">>}}}",
            "begin R2 = 'Potion.T':failing(self()), timer:sleep(300), {R2, [receive X2 -> X2 after 0 -> none end || _ <- [1, 2, 3]]} end =:= {{error, {error, <<\"three\">>}}, [1, 2, none]}",
            "begin {Us3, V3} = timer:tc(fun() -> 'Potion.T':limited() end), {V3, Us3 >= 110000, Us3 < 230000} end =:= {[60, 60, 60, 60], true, true}",
            "'Potion.T':bad_limit() =:= {error, {error, <<\"badarg\">>}}",
            "'Potion.T':empty() =:= []",
            "'Potion.T':twice() =:= {5, {error, {exit, <<\"noproc\">>}}}",
            // Also where exits are trapped (a server): nothing is left in the mailbox.
            "begin process_flag(trap_exit, true), R4 = {'Potion.T':late(), 'Potion.T':limited()}, process_flag(trap_exit, false), {messages, Ms4} = process_info(self(), messages), {R4, Ms4} end =:= {{{none, 7}, [60, 60, 60, 60]}, []}",
            "begin R7 = 'Potion.T':divided(), timer:sleep(20), {messages, Ms7} = process_info(self(), messages), {R7, Ms7} end =:= {{error, {error, <<\"badarith\">>}}, []}",
            // Another monitor's DOWN is not taken.
            "begin {_, M8} = spawn_monitor(fun() -> timer:sleep(10), exit(boom) end), R8 = 'Potion.T':limited(), {R8, receive {'DOWN', M8, _, _, W8} -> W8 after 0 -> none end} end =:= {[60, 60, 60, 60], boom}",
            "'Potion.T':stopped() =:= {{error, {exit, <<\"noproc\">>}}, {error, {exit, <<\"noproc\">>}}}",
            "'Potion.T':nothing() =:= ok",
            // Any process may await a task.
            "begin T5 = 'Potion.T':start(5), {_, M5} = spawn_monitor(fun() -> exit({got, 'Potion.T':await(T5)}) end), receive {'DOWN', M5, _, _, R5} -> R5 end end =:= {got, 5}",
            "begin Me6 = self(), spawn(fun() -> 'Potion.T':orphan(Me6) end), T6 = receive X6 -> X6 end, timer:sleep(20), is_process_alive(T6) end =:= false",
        ],
    );
    let cases: &[(&str, &str)] = &[
        ("module U { export function f(a: task<int> | task<string>): int { return 1; } }", "cannot be told apart at run time"),
        ("module U { export function f(a: task<int> | pid<int>): int { return 1; } }", "cannot be told apart at run time"),
        ("extern module m { function g(s: task<int>): int; }\nmodule U { export function f(): int { return 1; } }", "cannot use a `task` in an `extern` declaration yet"),
        ("module U { export pure function f(a: task<int>): int64 { return 1; } }", "`task<int>` can never be used in a pure function"),
        ("module U { export function f(): string { return Json.encode(Task.start(() -> 1)); } }", "has no JSON form"),
        ("module U { export function f(): string { const t = Task.start(() -> {}); return Task.await_within(t, 1); } }", "found `#ok | #none`"),
        ("extern module \"Potion.task@\" as R { function start(): int; }\nmodule U { export function f(): int { return 1; } }", "an extern module is named by its name, not a string"),
    ];
    for (src, expected) in cases {
        let message = compile_error(&[("U.potion", src)], &potion::Options::default());
        assert!(message.contains(expected), "{src}: {message}");
    }
    let warned = potion::compile_sources_with(vec![(PathBuf::from("U.potion"), "module U { export function f() { Task.start(() -> 1); } }".to_string())], &[], &potion::Options::default()).unwrap_or_else(|e| panic!("{}", e.render()));
    let warnings: Vec<String> = warned.iter().flat_map(|o| o.warnings.iter().map(|w| w.message.clone())).collect();
    assert!(warnings.iter().any(|w| w.contains("use `spawn { ... }`")), "{warnings:?}");
}

#[test]
fn potion_test() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let root = out_dir("potion-test");
    copy_dir(Path::new("examples/testing"), &root);
    let _ = std::fs::remove_dir_all(root.join("_build"));
    let potion = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_potion")).args(args).current_dir(&root).output().unwrap();
        (out.status.code(), String::from_utf8_lossy(&out.stdout).to_string(), String::from_utf8_lossy(&out.stderr).to_string())
    };
    // The example's tests pass, from both kinds of test files.
    let (code, stdout, stderr) = potion(&["test"]);
    assert_eq!(code, Some(0), "{stdout}{stderr}");
    for name in ["Bank: takes the fee too", "Bank: refuses a negative amount", "Counter: starts at zero", "Counter: adds", "CheckoutTest: pays from a fresh account", "CheckoutTest: hears from a worker"] {
        assert!(stdout.contains(&format!("PASS  {name}\n")), "{name}: {stdout}");
    }
    assert!(stdout.ends_with("\n6 tests, all passed\n"), "{stdout}");
    // One file's tests, or the test at a line.
    let (code, stdout, _) = potion(&["test", "src/bank.potion"]);
    assert_eq!(code, Some(0));
    assert!(stdout.ends_with("\n2 tests, all passed\n"), "{stdout}");
    let (_, stdout, _) = potion(&["test", "src/bank.test.potion:11"]);
    assert!(stdout.contains("PASS  Bank: refuses a negative amount") && stdout.ends_with("\n1 test, all passed\n"), "{stdout}");
    let (code, _, stderr) = potion(&["test", "src/bank.test.potion:2"]);
    assert_eq!(code, Some(1));
    assert!(stderr.contains("has no test at line 2"), "{stderr}");
    // A build leaves the tests and `test/` out, and has no warning for a
    // function only the tests call.
    let (code, stdout, stderr) = potion(&["build"]);
    assert_eq!(code, Some(0), "{stderr}");
    assert!(!stderr.contains("warning"), "{stderr}");
    assert!(stdout.contains("Potion.Bank.beam") && !stdout.contains("CheckoutTest") && !stdout.contains("Fixtures"), "{stdout}");
    assert!(root.join("_build/test/Potion.CheckoutTest.beam").is_file());
    let (_, stdout, _) = potion(&["test", "test/checkout.test.potion"]);
    assert!(stdout.ends_with("\n2 tests, all passed\n"), "{stdout}");
    // A struct's test part; a private function only a test calls: no
    // warning in a build, and not in its output.
    std::fs::write(
        root.join("src/point.potion"),
        "struct Point(x: int, y: int) {\n    export function moved(p: Point, dx: int): Point {\n        return {...p, x: p.x + dx};\n    }\n\n    function twice(n: int): int {\n        return n * 2;\n    }\n}\n",
    )
    .unwrap();
    std::fs::write(
        root.join("src/point.test.potion"),
        "partial struct Point {\n    test \"moves\" {\n        const p = Point(x: 1, y: 2);\n        assert moved(p, twice(2)) == Point(x: 5, y: 2);\n    }\n}\n",
    )
    .unwrap();
    let (code, stdout, stderr) = potion(&["test", "src/point.potion"]);
    assert_eq!(code, Some(0), "{stdout}{stderr}");
    assert!(stdout.contains("PASS  Point: moves\n"), "{stdout}");
    let (code, _, stderr) = potion(&["build"]);
    assert_eq!(code, Some(0), "{stderr}");
    assert!(!stderr.contains("warning"), "{stderr}");
    let out = Command::new("erl")
        .args(["-noshell", "-pa"])
        .arg(root.join("_build"))
        .args(["-eval", "io:format(\"~p\", [lists:keymember(twice, 1, 'Potion.Point':module_info(functions))]), halt()."])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "false");

    // Failures: an `assert` (both sides, each computed once), a pattern, a
    // raise, a linked crash; the servers a failed test started are gone
    // before the next test starts them again.
    let failing = r#"partial server Counter {
    test "fails with App running" {
        App.start();
        App.Counter.add(1);
        assert App.Counter.get() == 2;
    }

    test "starts App again" {
        App.start();
        assert App.Counter.get() == 0;
    }

    test "no match" {
        assert const (#ok, _) = try fail();
    }

    test "raises" {
        App.start();
        fail();
    }

    test "linked crash" receives int {
        App.start();
        spawn_link {
            fail();
        }
        receive {
            _ -> {},
            after 1000 -> {}
        };
    }

    test "starts App once more" {
        App.start();
        assert App.Counter.get() == 0;
    }

    test "assert in a linked process" receives int {
        spawn_link {
            assert 1 + 1 == 3;
        }
        receive {
            _ -> {},
            after 1000 -> {}
        };
    }

    test "assert in a task" {
        const t = Task.start(() -> check(4));
        assert Task.await(t) == 4;
    }

    test "printé sans fin de ligne ✓" {
        io.put_chars("no line break");
        assert "çay ☕" == "tea";
    }

    function check(n: int): int {
        assert n == 5;
        return n;
    }

    function fail(): int {
        raise "boom";
    }

    test "struct values" {
        assert Point(x: 1, y: 2).moved(1) == Point(x: 1, y: 2);
    }
}

extern module io {
    function put_chars(text: string): atom;
}
"#;
    std::fs::write(root.join("src/counter.test.potion"), failing).unwrap();
    let (code, stdout, stderr) = potion(&["test", "src/counter.potion"]);
    assert_eq!(code, Some(1), "{stdout}{stderr}");
    assert!(
        stdout.contains("FAIL  Counter: fails with App running\n --> src/counter.test.potion:5:9\n  |\n5 |         assert App.Counter.get() == 2;\n  |\n  left:  1\n  right: 2\n"),
        "{stdout}"
    );
    assert!(stdout.contains("PASS  Counter: starts App again\n"), "{stdout}");
    assert!(stdout.contains("FAIL  Counter: no match\n") && stdout.contains("  the pattern does not match: (#error, (#error, \"boom\"))\n"), "{stdout}");
    assert!(stdout.contains("FAIL  Counter: raises\n  --> src/counter.test.potion:64\n") && stdout.contains("  error: boom\n"), "{stdout}");
    assert!(stdout.contains("FAIL  Counter: linked crash\n  --> src/counter.test.potion:22:5\n") && stdout.contains("  a linked process ended: boom\n"), "{stdout}");
    assert!(stdout.contains("PASS  Counter: starts App once more\n"), "{stdout}");
    assert!(stdout.contains("FAIL  Counter: assert in a linked process\n  --> src/counter.test.potion:40:13\n") && stdout.contains("  left:  2\n  right: 3\n"), "{stdout}");
    assert!(stdout.contains("FAIL  Counter: assert in a task\n  --> src/counter.test.potion:59:9\n") && stdout.contains("  left:  4\n  right: 5\n"), "{stdout}");
    assert!(stdout.contains("no line break\n\nFAIL  Counter: printé sans fin de ligne ✓\n  --> src/counter.test.potion:55:9\n") && stdout.contains("  left:  \"çay ☕\"\n  right: \"tea\"\n"), "{stdout}");
    assert!(stdout.contains("FAIL  Counter: struct values\n") && stdout.contains("  left:  Point(x: 2, y: 2)\n  right: Point(x: 1, y: 2)\n"), "{stdout}");
    assert!(stdout.ends_with("\n10 tests, 8 failed\n"), "{stdout}");
    // The VM's late "Error in process" report of the linked crash is not
    // shown: it could land inside a later test's output.
    assert!(!stdout.contains("Error in process"), "{stdout}");
    // The same with a terminal that is not UTF-8: the runner writes ASCII.
    let out = Command::new(env!("CARGO_BIN_EXE_potion")).args(["test", "src/counter.potion"]).env("LC_ALL", "C").env("LANG", "C").current_dir(&root).output().unwrap();
    let c_stdout = String::from_utf8_lossy(&out.stdout);
    assert!(c_stdout.contains("  left:  \"çay ☕\"\n") && c_stdout.ends_with("\n10 tests, 8 failed\n"), "{c_stdout}");
    // A test file that does not compile fails `potion test` and `check`, not `build`.
    std::fs::write(root.join("src/bank.test.potion"), "partial module Bank { test \"x\" { assert fee(1) == ; } }").unwrap();
    assert_eq!(potion(&["build"]).0, Some(0));
    assert_eq!(potion(&["check"]).0, Some(1));
    let (code, _, stderr) = potion(&["test"]);
    assert_eq!(code, Some(1));
    assert!(stderr.contains("src/bank.test.potion:1:"), "{stderr}");

    // A test past its time limit is stopped (the limit given to the runner).
    let dir = out_dir("potion-test-limit");
    let slow = "module Slow { export function f(): int { return 1; } }\nserver Tick(n: int = 0) { export call get(s: Tick): int { return s.n; } }\nsupervisor Clock { Tick(); }";
    let slow_test = "partial module Slow { test \"sleeps\" receives int { Clock.start(); receive { _ -> {}, after 5000 -> {} }; } test \"next\" { Clock.start(); assert Clock.Tick.get() == f() - 1; } }";
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Slow.potion"), slow).unwrap();
    std::fs::write(dir.join("Slow.test.potion"), slow_test).unwrap();
    let options = potion::Options { tests: potion::Tests::Run, ..Default::default() };
    let outs = potion::compile_files_with(&[dir.join("Slow.potion")], &[], &options).unwrap_or_else(|e| panic!("{}", e.render()));
    for out in &outs {
        potion::erlc(&potion::write_forms(out, &dir).unwrap(), &dir).unwrap();
    }
    let tests = &outs.iter().find(|o| o.module == "Slow").unwrap().tests;
    assert_eq!(tests.iter().map(|t| (t.name.as_str(), t.line)).collect::<Vec<_>>(), [("sleeps", 1), ("next", 1)]);
    let list: Vec<String> = tests.iter().map(|t| format!("{{'Potion.Slow', '{}'}}", t.function)).collect();
    let out = Command::new("erl")
        .args(["-noshell", "-pa"])
        .arg(&dir)
        .args(["-eval", &format!("'Potion.test@':main([{}], 200).", list.join(", "))])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("\"index\":1,\"ms\":200,\"result\":\"timeout\"") && text.contains("\"index\":2,\"result\":\"pass\""), "{text}");

    // Where tests and `assert` may be, and what test files hold.
    let errors = out_dir("potion-test-errors");
    let err = |files: &[(&str, &str)]| -> String {
        let _ = std::fs::remove_dir_all(&errors);
        std::fs::create_dir_all(&errors).unwrap();
        for (n, t) in files {
            std::fs::write(errors.join(n), t).unwrap();
        }
        match potion::compile_files_with(&[errors.join(files[0].0)], &[], &potion::Options::default()) {
            Ok(_) => panic!("expected an error: {files:?}"),
            Err(e) => e.error.message,
        }
    };
    let main = "module M { function h(): int { return 1; } export function f(): int { return h(); } }";
    let cases: &[(&[(&str, &str)], &str)] = &[
        (&[("M.potion", "module M { test \"x\" { } export function f(): int { return 1; } }")], "`test` blocks go in the test file `M.test.potion`, next to `M.potion`"),
        (&[("M.potion", "module M { export function f(): int { assert 1 == 1; return 1; } }")], "`assert` is for tests"),
        (&[("M.potion", main), ("M.test.potion", "partial module M { export function g(): int { return 1; } }")], "`g` cannot be exported"),
        (&[("M.potion", main), ("M.test.potion", "partial module M { type T = int; }")], "type `T` goes in `M.potion`"),
        (&[("M.potion", main), ("M.test.potion", "module M { test \"a\" { } }")], "holds the tests of `M.potion`: `partial module M"),
        (&[("M.potion", main), ("M.test.potion", "partial pure module M { test \"a\" { } }")], "tests are ordinary code"),
        (&[("M.potion", "module M { export function f(): int { return helper(); } }"), ("M.test.potion", "partial module M { function helper(): int { return 1; } test \"a\" { assert helper() == 1; } }")], "`helper` is a function of the test file `M.test.potion`: only its tests can use it"),
        (&[("M.potion", main), ("M.test.potion", "partial module M { test \"a\" { } test \"a\" { } }")], "test \"a\" is also at line 1"),
        (&[("M.potion", main), ("M.test.potion", "partial module M { test \"a\" { assert const x = f(); } }")], "so this `assert` can never fail"),
        (&[("M.potion", main), ("M.test.potion", "partial module M { test \"a\" { assert f(); } }")], "`assert` takes a bool"),
        (&[("M.potion", main), ("M.test.potion", "partial module M { pure function p(n: int64): int64 { assert n == 1; return n; } test \"a\" { assert p(1) == 1; } }")], "`assert` can never be used in a pure function"),
        (&[("M.potion", main), ("M.test.potion", "partial module M { test \"a\" { receive { _ -> {} }; } }")], "write `receives T` after the test's name: `test \"a\" receives T { ... }`"),
    ];
    for (files, expected) in cases {
        let message = err(files);
        assert!(message.contains(expected), "{files:?}: {message}");
    }
    // `assert` and `test` stay names elsewhere.
    let names = "module N { function assert(b: bool): bool { return b; } export function f(): bool { const test = true; assert(test); return assert(test); } }";
    potion::compile_sources_with(vec![(PathBuf::from("N.potion"), names.to_string())], &[], &potion::Options::default()).unwrap_or_else(|e| panic!("{}", e.render()));
    // Code in `src/` cannot use the `test/` folder.
    std::fs::write(root.join("src/bank.test.potion"), "partial module Bank { }").unwrap();
    std::fs::write(root.join("src/uses.potion"), "module Uses { export function f(): int { return Fixtures.balance(); } }").unwrap();
    let (code, _, stderr) = potion(&["check"]);
    assert_eq!(code, Some(1));
    assert!(stderr.contains("`Fixtures` is in the `test/` folder: only tests can use it"), "{stderr}");
    // The editor's check too, which checks test files as the others.
    let uses = root.join("src/uses.potion");
    let message = potion::check_file(&uses, &std::fs::read_to_string(&uses).unwrap(), &[]).unwrap_err().message;
    assert!(message.contains("`Fixtures` is in the `test/` folder"), "{message}");
    let checkout = root.join("test/checkout.test.potion");
    potion::check_file(&checkout, &std::fs::read_to_string(&checkout).unwrap(), &[]).unwrap();
}

#[test]
fn links() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let example = read_example("Links.potion");
    let extra = r#"extern module timer {
    function sleep(ms: int): #ok;
}

server Keeper(log: pid<string>, count: int = 0) {
    export call bump(state: Keeper): (int, Keeper) {
        return (state.count + 1, {...state, count: state.count + 1});
    }

    export cast attach(state: Keeper, other: pid<void>): Keeper {
        link(other);
        return state;
    }

    export cast detach(state: Keeper, other: pid<void>): Keeper {
        timer.sleep(30);
        unlink(other);
        return state;
    }

    function terminate(state: Keeper, reason: ExitReason) {
        send(state.log, match (reason) {
            Crash(text) -> "crash: ${text}",
            _ -> "other",
        });
    }
}

module T {
    function crasher(ms: int): void {
        timer.sleep(ms);
        raise "boom";
    }

    function quitter(ms: int): void {
        timer.sleep(ms);
    }

    export function linked_crash(): pid<void> {
        return spawn_link crasher(10);
    }

    export function block(): pid<void> {
        return spawn_link {
            timer.sleep(10);
            raise "block";
        };
    }

    export function keeper(log: pid<string>): server<Keeper> -> Keeper.start_detached(log);

    export function attach_crash(k: server<Keeper>, ms: int): void {
        k.attach(spawn crasher(ms));
    }

    export function attach_quit(k: server<Keeper>): void {
        k.attach(spawn quitter(5));
    }

    // Linked, crashes while the server sleeps, then unlinked: the waiting
    // exit is dropped.
    export function attach_detach(k: server<Keeper>): void {
        const p = spawn crasher(10);
        k.attach(p);
        k.detach(p);
    }

    export function gone(): void {
        const p = spawn quitter(0);
        timer.sleep(10);
        link(p);
    }

    export function named(): int {
        const link = 3;
        return link;
    }
}
"#;
    let dir = out_dir("links");
    build_files(&[("Links.potion", &example), ("T.potion", extra)], &potion::Options::default(), &dir);
    // How a process started to run `F` ended (`{returned, V}` if it did).
    let ended = "W = fun(F) -> {_, R} = spawn_monitor(fun() -> exit({returned, F()}) end), receive {'DOWN', R, _, _, X} -> X end end";
    assert_erlang(
        &dir,
        &[
            &format!("begin {ended}, W(fun() -> 'Potion.Links':finished() end) end =:= {{returned, 25}}"),
            &format!("begin {ended}, element(1, W(fun() -> 'Potion.Links':crashed() end)) end =:= badarith"),
            &format!("begin {ended}, W(fun() -> 'Potion.Links':unlinked() end) end =:= {{returned, 1}}"),
            "begin Me1 = self(), {_, R1} = spawn_monitor(fun() -> 'Potion.Links':tied(Me1), timer:sleep(1000) end), receive {'DOWN', R1, _, _, X1} -> X1 after 50 -> running end end =:= running",
            &format!("begin {ended}, element(1, W(fun() -> 'Potion.T':linked_crash(), timer:sleep(100) end)) end =:= <<\"boom\">>"),
            &format!("begin {ended}, element(1, W(fun() -> 'Potion.T':block(), timer:sleep(100) end)) end =:= <<\"block\">>"),
            &format!("begin {ended}, element(1, W(fun() -> 'Potion.T':gone() end)) end =:= noproc"),
            // A server with `terminate`: a linked crash ends it ...
            "begin Me2 = self(), Log2 = spawn(fun() -> receive X2 -> Me2 ! {log, X2} end end), K2 = 'Potion.T':keeper(Log2), 'Potion.T':attach_crash(K2, 10), timer:sleep(50), {is_process_alive(K2), receive {log, A2} -> A2 after 100 -> none end} end =:= {false, <<\"crash: boom\">>}",
            // ... a linked normal end does not ...
            "begin K3 = 'Potion.T':keeper(self()), 'Potion.T':attach_quit(K3), timer:sleep(50), 'Potion.Keeper':bump(K3) end =:= 1",
            // ... nor an exit already waiting when it unlinks.
            "begin K4 = 'Potion.T':keeper(self()), 'Potion.T':attach_detach(K4), timer:sleep(80), 'Potion.Keeper':bump(K4) end =:= 1",
            "'Potion.T':named() =:= 3",
        ],
    );
    let cases: &[(&str, &str)] = &[
        ("module U { export pure function f(): int64 { link(self()); return 1; } }", "can never be used in a pure function"),
        ("module U { export function f(): void { link(3); } }", "`link` takes a process, a `pid<T>` or a server; found `int`"),
        ("module U { export pure function f(): int64 { spawn_link { }; return 1; } }", "`spawn_link` can never be used in a pure function"),
        ("extern module m { function g(): int; }\nmodule U { export function f(): void { spawn_link m.g(); } }", "`spawn_link` starts a Potion function, not an extern one"),
        ("module U { export function f(): void { spawn_link { send(self(), 1); } } }", "as in `const me = self();`"),
    ];
    for (src, expected) in cases {
        let message = compile_error(&[("U.potion", src)], &potion::Options::default());
        assert!(message.contains(expected), "{src}: {message}");
    }
}

#[test]
fn for_ranges_are_lazy() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let src = r#"module R {
    export function first_square_over(limit: int): int {
        for (const i in 1..1_000_000_000_000) {
            if (i * i > limit) {
                return i;
            }
        }
        return 0;
    }

    export function sum(n: int): int {
        let total = 0;
        for (let i in 1..n) {
            i = i * 2;
            total += i;
        }
        return total;
    }

    export function once(): list<int> {
        let out: list<int> = [];
        let lo = 1;
        let hi = 3;
        for (const i in lo..hi) {
            hi = 10;
            lo = 7;
            out = [...out, i];
        }
        for (const i in 5..1) {
            out = [...out, i];
        }
        for (const 2 in 1..3) {
            out = [...out, 20];
        }
        for (const i in 1..4 if i % 2 == 0) {
            out = [...out, i * 100];
        }
        return out;
    }

    export function pairs(n: int): list<(int, int)> {
        let out: list<(int, int)> = [];
        let m = 2;
        outer: for (const a in 1..n, b in a..m, c in [a]) {
            m = 100;
            if (b == 3) {
                continue outer;
            }
            if (a == 5) {
                break outer;
            }
            out = [...out, (a, b + c - a)];
        }
        return out;
    }

    function mark(a: int): list<int> receives int {
        send(self(), a);
        return [a];
    }

    function waiting(n: int): int receives int {
        return receive {
            _ -> waiting(n + 1),
            after 0 -> n,
        };
    }

    // A later source that calls something: all elements first, as before.
    export function eager(): list<int> receives int {
        let seen: list<int> = [];
        for (const a in 1..3, b in mark(a)) {
            seen = [...seen, waiting(0)];
        }
        return seen;
    }

    export function nested(n: int): int {
        let count = 0;
        for (const a in 1..n) {
            for (const b in 1..a) {
                count += 1;
            }
        }
        return count;
    }
}
"#;
    let dir = out_dir("for_ranges_are_lazy");
    build_files(&[("R.potion", src)], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[
            // A list of 10^12 numbers would never be built in time.
            "'Potion.R':first_square_over(1000000) =:= 1001",
            "'Potion.R':sum(10000000) =:= 100000010000000",
            "'Potion.R':once() =:= [1, 2, 3, 20, 200, 400]",
            "'Potion.R':pairs(9) =:= [{1, 1}, {1, 2}, {2, 2}]",
            "'Potion.R':eager() =:= [3, 0, 0]",
            "'Potion.R':nested(300) =:= 45150",
        ],
    );
}

#[test]
fn for_loops() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let example = read_example("For.potion");
    let extra = "module G {\n\
        export function ranges(): (list<int>, list<int>, int) { return ([n in 3..1 -> n], [n in 2..2 -> n], List.length([n in 1..0 -> n])); }\n\
        export function dup(): map<int, string> { return {(k, v) in [(1, \"a\"), (1, \"b\")] -> [k]: v}; }\n\
        export function nested(): list<list<int>> { return [xs in [[1, 2], [3]] -> [x in xs -> x * 10]]; }\n\
        export function lambdas(): list<list<int>> { return [f in [(x: int) -> x + 1] -> List.map([1, 2], (y) -> f(y))]; }\n\
        export function typed(): list<int> { let xs: list<int | string> = [1, \"a\", 2]; return [n: int in xs -> n]; }\n\
        export function names(): list<string> { return [{name} in [{name: \"ada\"}, {name: \"bob\"}] -> name]; }\n\
    }\n";
    let dir = out_dir("for_loops");
    build_files(&[("For.potion", &example), ("G.potion", extra)], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[
            "'Potion.Loops':demo() =:= {[10, 240, 14, 600], [120, 300], #{<<\"tea\">> => 6, <<\"coffee\">> => 10}, [<<\"ada\">>, <<\"cy\">>], [{1, <<\"a\">>}, {1, <<\"b\">>}, {2, <<\"a\">>}], 3}",
            // A range whose end is below its start is empty.
            "'Potion.G':ranges() =:= {[], [2], 0}",
            // A repeated key: the last one wins.
            "'Potion.G':dup() =:= #{1 => <<\"b\">>}",
            "'Potion.G':nested() =:= [[10, 20], [30]]",
            "'Potion.G':lambdas() =:= [[2, 3]]",
            "'Potion.G':typed() =:= [1, 2]",
            "'Potion.G':names() =:= [<<\"ada\">>, <<\"bob\">>]",
        ],
    );
    let cases: &[(&str, &str)] = &[
        ("module U { function g(): Result<int, string> { return (#ok, 1); } export function f(): Result<list<int>, string> { return (#ok, [x in [1] -> g()?]); } }", "`?` cannot be used in the head of a `for` or `while`, or in a comprehension"),
        ("module U { function g(): Result<list<int>, string> { return (#ok, [1]); } export function f(): Result<int, string> { for (const x in g()?) {} return (#ok, 1); } }", "`?` cannot be used in the head of a `for`"),
        ("module U { export function f() { break; } }", "`break` is only for a `for` statement, and there is none around it"),
        ("module U { export function f() { for (const x in [1]) { let g = () -> { continue; }; } } }", "`continue` cannot leave a loop from inside a lambda"),
        ("module U { export function f() { for (const x in [1]) { break nope; } } }", "no loop around this `break` is labelled `nope`"),
        ("module U { export function f() { a: for (const x in [1]) { a: for (const y in [1]) {} } } }", "a loop around this one is already labelled `a`"),
        ("module U { export function f() { for (const x in [1]) { for (const y in [1]) { break 2; } } } }", "`break` takes a loop's label, not a number"),
        ("module U { export function f(): list<int> { return a: [x in [1] -> x]; } }", "expected"),
        ("module U { export function f(): int { return [x in 5 -> x]; } }", "a `for` goes over a list, a map, a stream, a range of numbers (`1..10`) or an `Iterable` (a struct that implements it), not `int`"),
        ("module U { export function f(): list<int> { return [x in 1..\"a\" -> x]; } }", "a range goes over numbers (`int`), found `string`"),
        ("module U { export function f(): list<int> { return [x in [1] if x -> x]; } }", "expected `bool`"),
        ("module U { export function f(): list<int> { return [(#ok, x) in [1] -> x]; } }", "this pattern can never match a `int`"),
        ("module U { export function f() { let xs = for x in [1] -> x; } }", "expected an expression"),
        ("module U { export function f(): list<int> { return [for x in [1] -> x]; } }", "a comprehension is written without `for`, with `->` before what it makes: `[x in xs if x > 0 -> x * 2]`"),
        ("module U { export pure function f(): int64 { let m = {x in [1] -> [x]: x}; return 1; } }", "cannot use `{x in xs -> [key]: value}` in a pure function yet"),
        ("module U { export function f(): list<int> { return [x in [1] -> x] ; } export function g(): int { return x; } }", "unknown"),
    ];
    for (src, expected) in cases {
        let message = compile_error(&[("U.potion", src)], &potion::Options::default());
        assert!(message.contains(expected), "{src}: {message}");
    }
}

#[test]
fn assignment_and_loop_control() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let example = read_example("Assign.potion");
    let cases = std::fs::read_to_string("tests/assign_cases.potion").unwrap();
    let dir = out_dir("assignment");
    build_files(&[("Assign.potion", &example), ("A.potion", &cases)], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[
            "'Potion.Assign':demo() =:= {34, busy, {ok, 3}, {error, <<\"x\">>}, {3, -1}, {1, 10}}",
            "'Potion.A':sum([1, 2, 3]) =:= 6",
            // An inner `let b` does not change the outer `b`; `a = 2` does.
            "'Potion.A':branch(true) =:= {2, 1}",
            "'Potion.A':branch(false) =:= {1, 3}",
            "{'Potion.A':arm({ok, 5}), 'Potion.A':arm(none)} =:= {5, 0}",
            "{'Potion.A':first_big([1, 20, 30]), 'Potion.A':first_big([1])} =:= {20, -1}",
            "'Potion.A':grid([[1, 2], [0, 9], [3, -1, 5], [8]]) =:= {3, -1}",
            // `return` from the inner of two loops.
            "'Potion.A':deep([[1], [2, 7]]) =:= 70",
            // `break` after an assignment, with two sources.
            "'Potion.A':brk([1, 2, 3], [1, 2, 3]) =:= 6",
            "'Potion.A':iflet([{ok, 1}, none, {ok, 2}]) =:= 1003",
            // Skipped elements keep the carried values.
            "'Potion.A':skip([{ok, 1}, none, {ok, 2}]) =:= 3",
            // Constant stack: 100,000 rounds.
            "'Potion.A':big() =:= 5000050000",
            "'Potion.A':lam() =:= {1, 10}",
            // The filter sees the assigned values.
            "'Potion.A':filt([1, 3, 2, 5, 4]) =:= 3",
            "{'Potion.A':hide({ok, 7}, true), 'Potion.A':hide(none, true)} =:= {{7, 5}, {1, 5}}",
        ],
    );
    let errors: &[(&str, &str)] = &[
        ("module U { export function f(): int { let a = 4; let a = 5; return a; } }", "`a` is already declared here: to give it a new value, write `a = ...;`"),
        ("module U { export function f(n: int): int { let n = 5; return n; } }", "`n` is already declared here"),
        ("module U { export function f(): int { const a = 4; a = 5; return a; } }", "`a` is a `const` and cannot be assigned"),
        ("module U { export function f(): int { const (a, b) = (1, 2); b = 3; return a; } }", "`b` is a `const`"),
        ("module U { export function f(): int { a = 5; return 1; } }", "unknown variable `a`"),
        ("module U { export function f(xs: list<int>): int { for (const x in xs) { x = 1; } return 0; } }", "`x` is a `const` and cannot be assigned"),
        ("module U { export function f(): atom { let s = #idle; s = #busy; return s; } }", "`s` holds `#idle` (the type of its first value), and this is a `#busy`: write the type when declaring it, as in `let s: #idle | #busy = ...;`"),
        ("module U { export function f(): int { let a = 1; a = \"x\"; return a; } }", "`a` holds `int` values, and this is a `string`"),
        ("module U { export function f(): int { let n = 1; let g = () -> n; n = 2; return g(); } }", "`n` is assigned, so this lambda must say which value it reads: `n as const`"),
        ("module U { export function f(): int { let n = 1; let g = () -> { n = 3; return 1; }; return g(); } }", "a lambda cannot assign `n`, a variable from outside it"),
        ("module U { export function f(): int { let n = 1; return n as const; } }", "`n as const` is only for a lambda, a `defer` or a `spawn` block reading a variable from outside it"),
    ];
    for (src, expected) in errors {
        let message = compile_error(&[("U.potion", src)], &potion::Options::default());
        assert!(message.contains(expected), "{src}: {message}");
    }
    // A `let` never assigned, and a `const`, are read as they are.
    let ok = "module V { export function f(): int { let n = 1; const m = 2; let g = () -> n + m; return g(); } }";
    let dir2 = out_dir("assignment_ok");
    build_files(&[("V.potion", ok)], &potion::Options::default(), &dir2);
    assert_erlang(&dir2, &["'Potion.V':f() =:= 3"]);
}

#[test]
fn while_loops() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let example = read_example("While.potion");
    let cases = std::fs::read_to_string("tests/while_cases.potion").unwrap();
    let dir = out_dir("while_loops");
    build_files(&[("While.potion", &example), ("W.potion", &cases)], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[
            "'Potion.While':demo() =:= {111, 6, 64, 1}",
            "'Potion.W':collatz(6) =:= 8",
            "'Potion.W':drain([1, 2, 3]) =:= 6",
            "'Potion.W':forever() =:= 50",
            // `break outer` and `continue outer` from two loops inside.
            "'Potion.W':find([[1, 2], [3, 200, 6]]) =:= 3",
            "'Potion.W':find([[1, 2], [200, 6]]) =:= -1",
            "'Potion.W':evens(7) =:= [0, 2, 4, 6]",
            // Constant stack: a million rounds.
            "'Potion.W':big() =:= 500000500000",
            "'Potion.W':parse_all([<<\"1\">>, <<\"2\">>]) =:= {ok, 3}",
            "'Potion.W':parse_all([<<\"1\">>, <<\"z\">>]) =:= {error, <<\"z\">>}",
        ],
    );
    let errors: &[(&str, &str)] = &[
        ("module U { export function f(n: int) { while (n) { } } }", "expected `bool`"),
        ("module U { function g(): Result<bool, string> { return (#ok, true); } export function f(): Result<int, string> { while (g()?) { } return (#ok, 1); } }", "`?` cannot be used in the head of a `for` or `while`"),
        ("module U { export function f(x: Option<int>) { while (const (#ok, a) | (#ok, a) = x) { } } }", "`|` alternatives cannot be used in `while (const ...)`"),
        ("module U { export function f(n: int) { a: while (n > 0) { a: while (n > 1) { } } } }", "a loop around this one is already labelled `a`"),
        // Only `while true` without a way out counts as never ending.
        ("module U { export function f(n: int): int { while (n > 0) { n = n - 1; } } }", "must return"),
        ("module U { export function f(): int { while (true) { break; } } }", "must return"),
    ];
    for (src, expected) in errors {
        let message = compile_error(&[("U.potion", src)], &potion::Options::default());
        assert!(message.contains(expected), "{src}: {message}");
    }
    let warned = |src: &str| -> Vec<String> {
        let module = potion::check_file(std::path::Path::new("U.potion"), src, &[]).unwrap_or_else(|e| panic!("{}", e.message));
        potion::typecheck::warnings(&module).into_iter().map(|w| w.message).collect()
    };
    let w = warned("module U { export function f(n: int): int { while (n > 0) { let x = 1; } return n; } }");
    assert!(w.iter().any(|m| m.contains("this loop may never end: its condition reads only `n`")), "{w:?}");
    // Labels that no `break` or `continue` names.
    let labels = |src: &str| -> Vec<(String, usize, usize)> {
        let module = potion::check_file(std::path::Path::new("U.potion"), src, &[]).unwrap_or_else(|e| panic!("{}", e.message));
        potion::typecheck::warnings(&module).into_iter().filter(|w| w.message.starts_with("label")).map(|w| (w.message, w.span.line, w.span.col)).collect()
    };
    let src = "module U { export function f(xs: list<list<int>>, o: Option<int>): int {\n\
        let t = 0;\n\
        outer: for (const row in xs) { inner: for (const x in row) { if (x < 0) { continue outer; } t = t + x; } }\n\
        again: while (t > 100) { t = t - 1; }\n\
        each: while (const (#ok, v) = o) { break; }\n\
        used: while (t > 50) { if (t == 60) { break used; } t = t - 1; }\n\
        same: for (const row in xs) { same2: for (const x in row) { break same; } }\n\
        return t; } }";
    assert_eq!(
        labels(src),
        [
            ("label `inner` is never used (no `break inner` or `continue inner` in this loop)".to_string(), 3, 32),
            ("label `again` is never used (no `break again` or `continue again` in this loop)".to_string(), 4, 1),
            ("label `each` is never used (no `break each` or `continue each` in this loop)".to_string(), 5, 1),
            ("label `same2` is never used (no `break same2` or `continue same2` in this loop)".to_string(), 7, 31),
        ]
    );
    for quiet in [
        "module U { export function f(n: int): int { while (n > 0) { n = n - 1; } return n; } }",
        "module U { export function f(n: int): int { while (n > 0) { break; } return n; } }",
        "module U { export function f(n: int): int { while (true) { if (n > 0) { return 1; } } } }",
        "module U { function g(): bool { return false; } export function f(): int { while (g()) { } return 1; } }",
    ] {
        let w = warned(quiet);
        assert!(!w.iter().any(|m| m.contains("never end")), "{quiet}: {w:?}");
    }
}

#[test]
fn nesting_limits() {
    // (A debug build needs more stack than a test's thread has.)
    let run = || {
        let nested = |open: &str, close: &str, n: usize| {
            format!("module U {{\n    export function f(a: int): int {{\n        const x = {}a{};\n        return a;\n    }}\n}}\n", open.repeat(n), close.repeat(n))
        };
        let warned = |src: &str| -> Vec<(String, usize, usize)> {
            let outs = potion::compile_sources_with(vec![(PathBuf::from("U.potion"), src.to_string())], &[], &potion::Options::default()).unwrap_or_else(|e| panic!("{}", e.render()));
            outs.iter().flat_map(|o| &o.warnings).map(|w| (w.message.clone(), w.span.line, w.span.col)).collect()
        };
        assert_eq!(warned(&nested("(", ")", 20)), []);
        for n in [21, 30] {
            assert_eq!(
                warned(&nested("(", ")", n)),
                [("this is too complex: parentheses nested more than 20 deep (more than 30 is an error); give the inner parts names (`const part = ...;`) or move them to a function".to_string(), 3, 39)]
            );
        }
        for n in [31, 100_000] {
            let src = nested("(", ")", n);
            let message = compile_error(&[("U.potion", &src)], &potion::Options::default());
            assert!(message.contains("this is too complex: parentheses nested more than 30 deep"), "{message}");
            // The editor's check says the same.
            let e = potion::check_file(Path::new("U.potion"), &src, &[]).unwrap_err();
            assert!(e.message.contains("parentheses nested more than 30 deep"), "{}", e.message);
        }
        for (open, close, what) in [("[", "]", "square brackets nested"), ("{a: ", "}", "braces nested"), ("\"${", "}\"", "strings inside `${...}` nested"), ("!", "", "more than 300 levels deep"), ("a + ", "", "more than 300 levels deep")] {
            let message = compile_error(&[("U.potion", &nested(open, close, 20_000))], &potion::Options::default());
            assert!(message.contains(what), "{message}");
        }
        for (depth, what) in [(21, None), (31, Some("types nested more than 30 deep"))] {
            let src = format!("module U {{ export type T = {}int{}; }}", "map<int, ".repeat(depth - 1), ">".repeat(depth - 1));
            match what {
                None => assert!(warned(&src)[0].0.contains("types nested more than 20 deep")),
                Some(what) => assert!(compile_error(&[("U.potion", &src)], &potion::Options::default()).contains(what)),
            }
        }
    };
    std::thread::Builder::new().stack_size(256 << 20).spawn(run).unwrap().join().unwrap();
}

#[test]
fn growing_list_warning() {
    let warned = |body: &str| -> Vec<(usize, usize)> {
        let src = format!("module U {{ export function f(n: int, xs: list<int>): list<int> {{ let out: list<int> = [];\n{body}\nreturn out; }} }}");
        let outs = potion::compile_sources_with(vec![(PathBuf::from("U.potion"), src)], &[], &potion::Options::default()).unwrap_or_else(|e| panic!("{body}: {}", e.render()));
        outs.iter().flat_map(|o| &o.warnings).filter(|w| w.message.starts_with("`out = [...out, ...]` in a loop copies")).map(|w| (w.span.line, w.span.col)).collect()
    };
    for (body, at) in [
        ("for (const x in xs) { out = [...out, x]; }", 23),
        ("for (const x in 1..n) { if (x > 2) { out = [...out, x, ...xs]; } }", 38),
        ("for (let i = 0; i < n; i++) { out = [...out, i]; }", 31),
        ("let i = 0; while (i < n) { i++; out = [...out, i]; }", 33),
        ("for (const x in xs) { match (x) { 1 -> { out = [...out, x]; } _ -> {} } }", 42),
        ("for (const x in xs) { for (const y in [1, 2]) { out = [...out, x * y]; } }", 49),
    ] {
        assert_eq!(warned(body), [(2, at)], "{body}");
    }
    for quiet in [
        "out = [...out, 1]; if (n > 0) { out = [...out, 2]; }",
        "for (const x in xs) { out = [x, ...out]; }",
        "for (const x in xs) { out = [...xs, x]; }",
        "for (const x in xs) { if (x > 3) { out = [...out, x]; break; } }",
        "for (const x in [1, 2, 3]) { out = [...out, x]; }",
        "for (const x in xs) { let row = [x]; row = [...row, n]; out = [List.length(row), ...out]; }",
    ] {
        assert!(warned(quiet).is_empty(), "{quiet}");
    }
}

#[test]
fn idle_timeout_and_terminate() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let example = read_example("Idle.potion");
    let cases = std::fs::read_to_string("tests/idle_cases.potion").unwrap();
    let dir = out_dir("idle");
    build_files(&[("Idle.potion", &example), ("IdleUse.potion", &cases)], &potion::Options::default(), &dir);
    // Each check binds its own names: the checks share one shell.
    let wait = |n: u32| format!("Wait{n} = fun W(_, 0) -> timeout; W(F, N) -> case F() of true -> ok; _ -> timer:sleep(10), W(F, N - 1) end end");
    assert_erlang(
        &dir,
        &[
            // Closes when idle (`terminate` gets #normal), opens again on
            // use (`init` loads), `stop` gives #shutdown.
            "'Potion.Idle':demo() =:= {[1001], [], [<<\"milk\">>, <<\"tea\">>], [shutdown, normal]}",
            // An error in the server's own code: `terminate` gets the crash
            // and the last good state; the server starts again.
            &format!(
                "begin {}, C1 = 'Potion.App.Cart', H1 = {{via, 'Potion.keyed@', {{C1, 5}}}}, 1 = 'Potion.Cart':add(H1, <<\"x\">>), \
                 Old1 = 'Potion.keyed@':'lookup@'({{C1, 5}}), ok = 'Potion.Cart':crash(H1), \
                 ok = Wait1(fun() -> is_pid('Potion.keyed@':'lookup@'({{C1, 5}})) andalso 'Potion.keyed@':'lookup@'({{C1, 5}}) =/= Old1 end, 100), \
                 [{{crash, <<\"badarith\">>}} | _] = 'Potion.Store':reasons(whereis('Potion.App.Store')), \
                 [<<\"x\">>] =:= 'Potion.Cart':items(H1) end",
                wait(1)
            ),
            // A linked process that crashes still ends the server (it traps
            // exits for `terminate`); one that ends normally does not.
            &format!(
                "begin {}, C2 = 'Potion.App.Guests', H2 = {{via, 'Potion.keyed@', {{C2, 6}}}}, 1 = 'Potion.Cart':add(H2, <<\"y\">>), \
                 P2 = 'Potion.keyed@':'lookup@'({{C2, 6}}), spawn(fun() -> link(P2) end), timer:sleep(20), \
                 P2 = 'Potion.keyed@':'lookup@'({{C2, 6}}), spawn(fun() -> link(P2), exit(boom) end), \
                 ok = Wait2(fun() -> not is_process_alive(P2) end, 100), \
                 [{{crash, <<\"boom\">>}} | _] = 'Potion.Store':reasons(whereis('Potion.App.Store')), true end",
                wait(2)
            ),
            // Killed: no `terminate`.
            &format!(
                "begin {}, C3 = 'Potion.App.Guests', H3 = {{via, 'Potion.keyed@', {{C3, 7}}}}, 1 = 'Potion.Cart':add(H3, <<\"z\">>), \
                 Before3 = 'Potion.Store':reasons(whereis('Potion.App.Store')), P3 = 'Potion.keyed@':'lookup@'({{C3, 7}}), exit(P3, kill), \
                 ok = Wait3(fun() -> not is_process_alive(P3) end, 100), timer:sleep(20), \
                 Before3 =:= 'Potion.Store':reasons(whereis('Potion.App.Store')) end",
                wait(3)
            ),
            // Calls keep working around the moment the server closes.
            "begin ok = 'Potion.Hotel':start(), Q = 'Potion.IdleUse':quick(1), \
             Ns = [begin timer:sleep(I rem 6), 'Potion.Quick':bump(Q) end || I <- lists:seq(1, 300)], \
             300 =:= length([N || N <- Ns, is_integer(N)]) end",
            // A user's `#timeout` is an ordinary message: `receive` takes it
            // and the server stays open; one without `receive` drops it.
            // Both still close when idle.
            &format!(
                "begin {}, B5 = 'Potion.IdleUse':bell(1), 0 = 'Potion.Bell':rings(B5),                  P5 = 'Potion.keyed@':'lookup@'({{'Potion.Hotel.Bell', 1}}), P5 ! timeout, timer:sleep(20),                  true = is_process_alive(P5), 1 = 'Potion.Bell':rings(B5),                  M5 = 'Potion.IdleUse':mute(1), 1 = 'Potion.Mute':ping(M5), PM5 = 'Potion.keyed@':'lookup@'({{'Potion.Hotel.Mute', 1}}),                  PM5 ! timeout, timer:sleep(20), true = is_process_alive(PM5),                  ok = Wait5(fun() -> not is_process_alive(P5) andalso not is_process_alive(PM5) end, 100), true end",
                wait(5)
            ),
            // The idle timer running out with messages waiting (`#timeout`
            // among them) loses none of them.
            "begin B6 = 'Potion.IdleUse':bell(2), 0 = 'Potion.Bell':rings(B6), \
             P6 = 'Potion.keyed@':'lookup@'({'Potion.Hotel.Bell', 2}), erlang:suspend_process(P6), \
             P6 ! ring, P6 ! timeout, P6 ! ring, timer:sleep(250), erlang:resume_process(P6), timer:sleep(20), \
             P6 = 'Potion.keyed@':'lookup@'({'Potion.Hotel.Bell', 2}), 3 =:= 'Potion.Bell':rings(B6) end",
            // `manual`: after closing when idle, the handle fails until `start`.
            &format!(
                "begin {}, {{ok, R4}} = 'Potion.IdleUse':opened(3), 1 = 'Potion.Room':enter(R4), \
                 ok = Wait4(fun() -> 'Potion.keyed@':'lookup@'({{'Potion.Hotel.Room', 3}}) =:= undefined end, 100), \
                 {{'EXIT', {{noproc, _}}}} = (catch 'Potion.Room':enter(R4)), {{ok, _}} = 'Potion.IdleUse':opened(3), \
                 1 =:= 'Potion.Room':enter(R4) end",
                wait(4)
            ),
            // However a server ends, its row leaves the table: closed for
            // being idle, crashing until its supervisor gives up, stopped.
            // What stays is the entry and the sweeper; and the sweeper,
            // started again, watches the servers that were open.
            &format!(
                "begin {}, B8 = 'Potion.Hotel.Bell', [0 = 'Potion.Bell':rings('Potion.IdleUse':bell(K)) || K <- lists:seq(100, 200)], \
                 true = ets:info(B8, size) > 100, ok = Wait8(fun() -> ets:info(B8, size) =:= 2 end, 200), \
                 G8 = 'Potion.App.Guests', H8 = {{via, 'Potion.keyed@', {{G8, 8}}}}, 1 = 'Potion.Cart':add(H8, <<\"z\">>), \
                 [{{sweeper, S8}}] = ets:lookup(G8, sweeper), exit(S8, kill), \
                 ok = Wait8(fun() -> [{{sweeper, N}}] = ets:lookup(G8, sweeper), N =/= S8 end, 100), true = ets:member(G8, {{key, 8}}), \
                 ok = 'Potion.keyed@':'stop@'(G8, 8), ok = Wait8(fun() -> not ets:member(G8, {{key, 8}}) end, 100), \
                 1 = 'Potion.Cart':add({{via, 'Potion.keyed@', {{G8, 9}}}}, <<\"z\">>), \
                 Crash8 = fun C(0) -> ok; C(N) -> case 'Potion.keyed@':'lookup@'({{G8, 9}}) of undefined -> ok; P -> exit(P, kill), timer:sleep(20), C(N - 1) end end, \
                 Crash8(6), Wait8(fun() -> not ets:member(G8, {{key, 9}}) end, 100) =:= ok end",
                wait(8)
            ),
            // `start` right after a key's server closed for being idle, while
            // its supervisor is still closing (held here): it waits for it.
            &format!(
                "begin {}, {{ok, R7}} = 'Potion.IdleUse':opened(7), 1 = 'Potion.Room':enter(R7), \
                 P7 = 'Potion.keyed@':'lookup@'({{'Potion.Hotel.Room', 7}}), \
                 [S7] = [S || {{7, S, _, _}} <- supervisor:which_children('Potion.Hotel.Room')], erlang:suspend_process(S7), \
                 ok = Wait7(fun() -> not is_process_alive(P7) end, 100), Me7 = self(), \
                 spawn(fun() -> Me7 ! {{opened7, 'Potion.IdleUse':opened(7)}} end), timer:sleep(50), erlang:resume_process(S7), \
                 receive {{opened7, {{ok, _}}}} -> 1 =:= 'Potion.Room':enter(R7) after 2000 -> false end end",
                wait(7)
            ),
        ],
    );
    let errors: &[(&str, &str)] = &[
        ("server S(n: int) { export call get(state: S): int { return state.n; } }\nsupervisor U { S(n: 1) idle_timeout 100; }", "`idle_timeout` is for servers opened per key"),
        ("server S(n: int) { export call get(state: S): int { return state.n; } }\nsupervisor U { S(n: _) idle_timeout 0; }", "an `idle_timeout` is a number of milliseconds above 0"),
        ("server S(n: int) { export call get(state: S): int { return state.n; } }\nsupervisor U { S(n: _) idle_timeout; }", "a number of milliseconds after `idle_timeout`"),
        ("supervisor U { Topic<string, int>() idle_timeout 5; }", "`idle_timeout` is for servers opened per key, not topics"),
        ("server S(n: int) { function terminate(state: S): void {} }", "`terminate` runs when the server ends"),
        ("server S(n: int) { export function terminate(state: S, reason: ExitReason) {} }", "`terminate` runs when the server ends"),
        ("server S(n: int) { function terminate(state: S, reason: ExitReason): int { return 1; } }", "`terminate` runs when the server ends"),
        ("server S(n: int) { export cast terminate(state: S): S { return state; } }", "`terminate` is a function the server runs itself"),
    ];
    for (src, expected) in errors {
        let message = compile_error(&[("U.potion", src)], &potion::Options::default());
        assert!(message.contains(expected), "{src}: {message}");
    }
}

#[test]
fn try_and_raise() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let example = read_example("Try.potion");
    let extra = "extern module erlang { unchecked function throw(x: string): int; }\n\
    module TryUse {\n\
        function boom() { raise \"boom\"; }\n\
        export function nothing(): #ok | (#error, Failure) { return try boom(); }\n\
        export function fine(): Result<int, Failure> { return try List.length([1]); }\n\
        export function thrown(): Result<int, Failure> { return try erlang.throw(\"x\"); }\n\
        export function down(): Option<ExitReason> receives Down<string> {\n\
            monitor(spawn boom(), \"b\");\n\
            return receive { (#down, _, reason) -> (#ok, reason), after 1000 -> #none };\n\
        }\n\
        export function in_lambda(): Result<int, Failure> { let f = (n: int) -> try Try.withdraw(1, n); return f(-1); }\n\
        export function head(): int { let n = 0; while (try Try.withdraw(1, n) != (#ok, -2)) { n = n + 1; } return n; }\n\
    }\n";
    let dir = out_dir("try");
    build_files(&[("Try.potion", &example), ("TryUse.potion", extra)], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[
            "'Potion.Try':demo() =:= {{ok, 70}, {error, {error, <<\"amount can't be negative\">>}}, {error, {error, <<\"badarith\">>}}, \
             {error, {exit, <<\"a counter only goes up\">>}}, {error, {error, <<\"unknown plan: gold\">>}}}",
            "'Potion.Try':total([<<\"basic\">>, <<\"pro\">>]) =:= {ok, 35}",
            "{'Potion.TryUse':nothing(), 'Potion.TryUse':fine()} =:= {{error, {error, <<\"boom\">>}}, {ok, 1}}",
            // Erlang sees `raise` as an ordinary error.
            "try 'Potion.Try':withdraw(1, -1) catch error:<<\"amount can't be negative\">> -> caught end =:= caught",
            "'Potion.TryUse':thrown() =:= {error, {throw, <<\"x\">>}}",
            // `Down` carries the text itself.
            "'Potion.TryUse':down() =:= {ok, {crash, <<\"boom\">>}}",
            "'Potion.TryUse':in_lambda() =:= {error, {error, <<\"amount can't be negative\">>}}",
            "'Potion.TryUse':head() =:= 3",
        ],
    );
    let errors: &[(&str, &str)] = &[
        ("module U { function g(): Result<int, string> { return (#ok, 1); } export function f(): Result<int, Failure> { return try (g()? + 1); } }", "`?` cannot be used inside `try`"),
        ("module U { export function f() { raise 5; } }", "`raise` takes a `string`, the error's text; found `int`"),
        ("module U { export function f(): int { let x = 1 + raise \"a\"; return x; } }", "`raise` is a statement"),
        ("module U { export pure function f(n: int64): int64 { let r = try n; return n; } }", "cannot use `try` in a pure function yet"),
    ];
    for (src, expected) in errors {
        let message = compile_error(&[("U.potion", src)], &potion::Options::default());
        assert!(message.contains(expected), "{src}: {message}");
    }
    // A function ending in `raise` needs no `return`.
    let dir2 = out_dir("try_ok");
    build_files(&[("V.potion", "module V { export function f(n: int): int { if (n > 0) { return n; } raise \"not positive\"; } }")], &potion::Options::default(), &dir2);
    assert_erlang(&dir2, &["'Potion.V':f(2) =:= 2"]);
}

#[test]
fn binary_data() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let example = read_example("Bytes.potion");
    let cases = std::fs::read_to_string("tests/bytes_cases.potion").unwrap();
    let dir = out_dir("bytes");
    build_files(&[("Bytes.potion", &example), ("ByteCases.potion", &cases)], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[
            "'Potion.Packet':demo() =:= {<<1,0,5,\"hello\">>, [{1, <<\"hello\">>}, {2, <<\"cafe\">>}], [png, gif, unknown], {1, 15, 1000, 0.5}, \
             {error, {error, <<\"256 does not fit in u8\">>}}}",
            "'Potion.Packet':decode(<<1,0,9,7>>) =:= {error, bad_packet}",
            "'Potion.Packet':read_header(<<1,2>>) =:= none",
            "'Potion.ByteCases':sum(<<1,2,3>>) =:= 6",
            "'Potion.ByteCases':firsts([<<5,6>>, <<>>, <<7>>]) =:= [7,5]",
            "[ 'Potion.ByteCases':tag(B1) || B1 <- [<<1,9,9>>, <<2,9>>, <<\"GET /a\">>, <<255>>, <<255,255>>, <<>>, <<3>>] ] =:= [2,1,102,-1,65535,0,999]",
            "{'Potion.ByteCases':take(<<1,2,3>>, 2), 'Potion.ByteCases':take(<<1>>, 2)} =:= {{ok, <<1,2>>}, none}",
            "'Potion.ByteCases':numbers(-2, 70000) =:= <<-2:16/signed, 70000:24/little, 1.0:32/float, 2.5:64/float-little, \"ab\">>",
            "'Potion.ByteCases':read('Potion.ByteCases':numbers(-2, 70000)) =:= {-2, 70000, 1.0, 2.5}",
            "'Potion.ByteCases':wide(5) =:= <<160,0,80>>",
            "try 'Potion.ByteCases':wide(8) catch error:<<\"8 does not fit in u3\">> -> caught end =:= caught",
            "try 'Potion.ByteCases':numbers(40000, 1) catch error:<<\"40000 does not fit in i16\">> -> caught end =:= caught",
            "'Potion.ByteCases':sized(<<7,8>>, 2) =:= <<1,7,8,2>>",
            "try 'Potion.ByteCases':sized(<<7,8,9>>, 2) catch error:<<\"bytes(x, 2): x has 3 bytes\">> -> caught end =:= caught",
            "'Potion.ByteCases':wide_numbers((1 bsl 128) - 1) =:= <<255,255>>",
            "try 'Potion.ByteCases':wide_numbers(1 bsl 128) catch error:<<\"340282366920938463463374607431768211456 does not fit in u128\">> -> caught end =:= caught",
            "{'Potion.ByteCases':guarded(<<5,97>>, 3), 'Potion.ByteCases':guarded(<<5>>, 3)} =:= {3, 0}",
            "[ 'Potion.ByteCases':either(V1) || V1 <- [<<1>>, 7, <<2>>] ] =:= [1, 7, 3]",
            // Computed sizes: a size that is negative, too large or fails
            // to compute does not match; 0 matches no bytes.
            "'Potion.Packet':unframe('Potion.Packet':frame(<<\"hi\">>)) =:= {ok, {<<\"hi\">>, <<>>}}",
            "'Potion.Packet':unframe(<<0,1,7>>) =:= none",
            "[ 'Potion.ByteCases':framed(F1) || F1 <- [<<0,4,7,8,9>>, <<0,1,7>>, <<0,9,7>>, <<0,2>>] ] =:= [{ok, <<7,8>>}, none, none, {ok, <<>>}]",
            "'Potion.ByteCases':after_prefix(<<1,2,3,4>>, <<9,9>>) =:= {ok, <<3,4>>}",
            "{'Potion.ByteCases':by_map(<<1,2,3>>, #{size => 2}), 'Potion.ByteCases':by_map(<<1,2,3>>, #{})} =:= {{ok, <<1,2>>}, none}",
            "{'Potion.ByteCases':divided(<<1,2,3,4,5>>, 2), 'Potion.ByteCases':divided(<<1>>, 0)} =:= {{ok, <<1,2>>}, none}",
            "'Potion.ByteCases':inner_name(<<1,7,8,9>>, 5) =:= {ok, <<7,8>>}",
            "{'Potion.ByteCases':long(<<1,2,3>>), 'Potion.ByteCases':long(<<1>>)} =:= {true, false}",
            "'Potion.ByteCases':built(<<1,2>>, 1) =:= <<1,2>>",
            "try 'Potion.ByteCases':built(<<1>>, -1) catch error:<<\"bytes(x, -2): x has 1 bytes\">> -> caught end =:= caught",
            // The lib.
            "'Potion.ByteCases':lib() =:= {3, <<2,3>>, <<>>, <<>>, <<\"cafe\">>, {ok, <<202,254>>}, none, none, {ok, <<\"hi\">>}, none, <<1,2,3>>, <<104,195,169>>}",
        ],
    );
    let errors: &[(&str, &str)] = &[
        ("module U { export function f(b: bytes): int { return match (b) { bytes[u8(x), ..._] -> x }; } }", "does not cover every `bytes`"),
        ("module U { export function f(a: int): bytes { return bytes[u4(a)]; } }", "holds whole bytes, and these segments make 4 bits"),
        ("module U { export function f(b: bytes): int { return match (b) { bytes[..._, u8(x)] -> x, _ -> 0 }; } }", "`...rest` stands at the end"),
        ("module U { export function f(b: bytes): int { return match (b) { bytes[u4(x), ..._] -> x, _ -> 0 }; } }", "`...rest` starts on a whole byte"),
        ("module U { export function f(): bytes { return bytes[u8(256)]; } }", "256 does not fit in `u8`, which holds 0 to 255"),
        ("module U { export function f(): bytes { return bytes[0x100]; } }", "a byte is a number from 0 to 255"),
        ("module U { export function f(x: string | bytes): int { return 1; } }", "`string` and `bytes` cannot be told apart"),
        ("module U { export function f(s: string): bytes { return s; } }", "expected `bytes`, found `string`"),
        ("module U { export pure function f(b: bytes): int64 { return match (b) { bytes[u8(x), ...r] -> 1, _ -> 0 }; } }", "cannot take `bytes[...]` apart in a pure function yet"),
        ("module U { export function f(a: int): bytes { return bytes[u7le(a), u1(0)]; } }", "little-endian takes whole bytes"),
        ("module U { export function f(a: int): bytes { return bytes[w8(a)]; } }", "`w8` is no segment of `bytes[...]`"),
        ("module U { export function f(b: bytes): int { return match (b) { bytes[u8(x), bytes(y, z)] -> x, _ -> 0 }; } }", "unknown variable `z`"),
        ("module U { export function f(p: (int, bytes)): int { return match (p) { (n, bytes[bytes(x, n)]) -> 1, _ -> 0 }; } }", "unknown variable `n`: the number of bytes comes from an earlier segment"),
        ("module U { export function f(b: bytes): int { return match (b) { bytes[bytes(x, -1)] -> 1, _ -> 0 }; } }", "the number of bytes cannot be negative"),
        ("module U { export function f(b: bytes): bytes { return bytes[bytes(b, -1)]; } }", "the number of bytes cannot be negative"),
        ("module U { function two(): int { return 2; } export function f(b: bytes): int { return match (b) { bytes[bytes(x, two())] -> 1, _ -> 0 }; } }", "the number of bytes in a pattern is computed like a guard, which can only call"),
        ("module U { export function f(b: bytes): int { return match (b) { bytes[bytes(x, \"a\")] -> 1, _ -> 0 }; } }", "the number of bytes is an `int`, found `string`"),
        ("module U { export function f(b: bytes): int { return match (b) { bytes[u8(x), bytes(y)] -> x, _ -> 0 }; } }", "says how many bytes"),
        ("module U { export function f(b: bytes): int { let bytes[u8(n), ..._] = b; return n; } }", "does not match every `bytes`"),
        ("module U { export function f(b: bytes): int { return match (b) { bytes[f32(1.5)] -> 1, bytes[u8((x, y))] -> 2, _ -> 0 }; } }", "holds a name, `_` or an integer"),
        ("module U { export function f(b: bytes, n: int): int { return match (n) { x if b == bytes[u8(x)] -> 1, _ -> 0 }; } }", "a guard cannot use an integer segment"),
        ("module U { export function f(): bytes { return bytes[u128(-1)]; } }", "-1 does not fit in `u128`"),
    ];
    for (src, expected) in errors {
        let message = compile_error(&[("U.potion", src)], &potion::Options::default());
        assert!(message.contains(expected), "{src}: {message}");
    }
}

/// The coverage check on a struct that holds itself ends.
#[test]
fn recursive_struct_coverage() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let src = "struct Node(value: int, next: Node | #none = #none);\n\
    module Chain {\n\
        export function first(at: Node | #none): int { return match (at) { #none -> 0, n: Node -> n.value }; }\n\
        export function two(at: Node): int {\n\
            return match (at) {\n\
                Node(value: v, next: Node(value: w, next: #none)) -> v + w,\n\
                Node(next: #none) -> 1,\n\
                Node(next: Node(next: _)) -> 2,\n\
            };\n\
        }\n\
        export function demo(): (int, int, int, int, int) {\n\
            let one = Node(1);\n\
            return (first(#none), first(one), two(Node(1, next: Node(2))), two(one), two(Node(1, next: Node(2, next: one))));\n\
        }\n\
    }\n";
    let dir = out_dir("recursive_struct");
    build_files(&[("Chain.potion", src)], &potion::Options::default(), &dir);
    assert_erlang(&dir, &["'Potion.Chain':demo() =:= {0, 1, 3, 1, 2}"]);
    let missing = "struct Node(value: int, next: Node | #none = #none);\n\
    module U { export function f(at: Node): int { return match (at) { Node(next: #none) -> 1, Node(next: Node(next: #none)) -> 2 }; } }";
    let message = compile_error(&[("U.potion", missing)], &potion::Options::default());
    assert!(message.contains("does not cover `Node(_, Node(_, Node(_, _)))`"), "{message}");
}

#[test]
fn values_in_strings() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let example = read_example("Interpolation.potion");
    let cases = "module Strs {\n\
        function day(): #sat | #sun { return #sun; }\n\
        function half(n: int): Result<int, string> { if (n % 2 == 1) { return (#error, \"odd\"); } return (#ok, n / 2); }\n\
        export function kinds(name: string, n: int, big: int64, x: float): string {\n\
            return \"${name}|${n + 1}|${big}|${x}|${n > 2}|${#ok}|${day()}|${\"in${\"ner\"}\"}|$5|\\${no}|${String.upper(name) |> String.lower()}|é${n}\";\n\
        }\n\
        export function q(n: int): Result<string, string> { return (#ok, \"half: ${half(n)?}\"); }\n\
        export function t(n: int): Result<string, Failure> { return try \"x${n / 0}\"; }\n\
        export function order(log: pid<int>): string { return \"${send_and(log, 1)}${send_and(log, 2)}\"; }\n\
        function send_and(log: pid<int>, n: int): int { send(log, n); return n; }\n\
    }\n";
    let dir = out_dir("interpolation");
    build_files(&[("Interpolation.potion", &example), ("Strs.potion", cases)], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[
            "'Potion.Interpolation':demo() =:= {<<\"Hello ADA! Visit 6, a weekend, costs $5 (${not a value})\">>, \
             {ok, <<\"order #7 (2 items, 12.5 EUR), 10% off\">>}, {error, <<\"unknown code: SUMMER\">>}, \
             <<\"Hello GUEST! Visit 1, a weekday, costs $5 (${not a value})\">>}",
            "'Potion.Strs':kinds(<<\"Ada\">>, 3, -9223372036854775808, 1.5) =:= <<\"Ada|4|-9223372036854775808|1.5|true|ok|sun|inner|$5|${no}|ada|\", 195, 169, \"3\">>",
            "{'Potion.Strs':q(4), 'Potion.Strs':q(3)} =:= {{ok, <<\"half: 2\">>}, {error, <<\"odd\">>}}",
            "'Potion.Strs':t(1) =:= {error, {error, <<\"badarith\">>}}",
            // Left to right, once each.
            "begin <<\"12\">> = 'Potion.Strs':order(self()), [1, 2] =:= [receive N1 -> N1 end, receive N2 -> N2 end] end",
        ],
    );
    let errors: &[(&str, &str)] = &[
        ("module U { export function f(): string { return \"${}\"; } }", "`${}` needs an expression inside"),
        ("module U { export function f(): string { return \"a ${1 + \"; } }", "`${` is not closed with `}` on this line"),
        ("module U { export function f(s: string): string { return \"${s 1}\"; } }", "`}` to end the value in `${...}`"),
        ("module U { export function f(o: Option<int>): string { return \"${o}\"; } }", "`${Option.unwrap_or(x, 0)}`"),
        ("module U { export function f(o: int | #none): string { return \"${o}\"; } }", "use `match` to pick a text for each case"),
        ("struct P(x: int);\nmodule U { export function f(p: P): string { return \"${p}\"; } }", "write `${value.to_string()}`"),
        ("module U { export function f(xs: list<int>): string { return \"${xs}\"; } }", "cannot put a `list<int>` into a string"),
        ("module U { export function f<T>(x: T): string { return \"${x}\"; } }", "cannot put a `T` into a string"),
        ("module U { export function f(b: bytes): string { return \"${b}\"; } }", "cannot put a `bytes` into a string"),
        ("module U { function g() { } export function f(): string { return \"${g()}\"; } }", "cannot put a `void` into a string"),
        ("module U { export function f(t: (int, int)): string { return \"${t}\"; } }", "cannot put a `(int, int)` into a string"),
        ("module U { export function f(s: string): int { return match (s) { \"a${s}\" -> 1, _ -> 0 }; } }", "a pattern cannot hold `${...}`"),
        ("module U { export function f(s: string): int { return match (s) { x if x == \"a${s}\" -> 1, _ -> 0 }; } }", "a guard cannot use `${...}`"),
        ("module U { export pure function f(a: atom): int64 { let s = \"${a}\"; return 1; } }", "cannot put an `atom` into a string in a pure function yet"),
        ("module U { export function f(s: string): atom { return #\"a ${s}\"; } }", "an atom's name is fixed"),
        ("module U { export function f(s: string): map<string, int> { return {\"a ${s}\": 1}; } }", "a quoted map key cannot hold `${...}`"),
        ("module U { export function f(s: string): bytes { return bytes[\"a ${s}\"]; } }", "a string in `bytes[...]` cannot hold `${...}`"),
    ];
    for (src, expected) in errors {
        let message = compile_error(&[("U.potion", src)], &potion::Options::default());
        assert!(message.contains(expected), "{src}: {message}");
    }
    // `examples/Defaults.potion` meant it: "not a number: ${text}".
    let dir2 = out_dir("interpolation_defaults");
    build_files(&[("V.potion", "module V { export function f(text: string): Result<int, string> { return match (Int.parse(text)) { (#ok, n) -> (#ok, n), #none -> (#error, \"not a number: ${text}\") }; } }")], &potion::Options::default(), &dir2);
    assert_erlang(&dir2, &["'Potion.V':f(<<\"x\">>) =:= {error, <<\"not a number: x\">>}"]);
}

#[test]
fn recursive_types() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let example = read_example("Recursive.potion");
    // Types of two modules that refer to each other.
    let x = r#"module X {
        export type Expr = (#num, int) | (#add, Y.Expr2, Y.Expr2);
        type L1 = (int, L1) | #end;
        type L2 = (int, L2) | #end;
        type Deep = list<Deep>;
        export function eval(e: Expr): int {
            return match (e) { (#num, n) -> n, (#add, a, b) -> Y.eval2(a) + Y.eval2(b) };
        }
        // Two recursive types of the same shape are the same type.
        export function same(a: L1): L2 { return a; }
        export function depth(d: Deep): int {
            let best = 0;
            for (const x in d) { best = Int.max(best, depth(x)); }
            return best + 1;
        }
        export function first(t: Option<Recursive.Tree<int>>): int {
            return match (t) { (#ok, (#node, _, v, _)) -> v, (#ok, #leaf) -> -1, #none -> 0 };
        }
        export function demo(): (int, L2, int, int, int, int) {
            let e: Expr = (#add, (#neg, (#num, 2)), (#num, 5));
            let leaf: Deep = [];
            let d: Deep = [leaf, [leaf, [[]]]];
            let t = Recursive.insert(#leaf, 4);
            return (eval(e), same((1, (2, #end))), depth(d), first((#ok, t)), first((#ok, #leaf)), Recursive.to_list(t) |> List.length());
        }
    }"#;
    let y = r#"module Y {
        export type Expr2 = (#neg, X.Expr) | X.Expr;
        export function eval2(e: Expr2): int {
            return match (e) { (#neg, x) -> 0 - X.eval(x), (#num, n) -> n, (#add, _, _) as whole -> X.eval(whole) };
        }
    }"#;
    // Struct fields may refer to the struct with other type arguments.
    let nest = "struct Nest<T>(value: T, next: Nest<(T, T)> | #none = #none);\n\
        module N { export function n(): Nest<int> { return Nest(1, next: Nest((2, 3))); } }\n";
    // What an extern function returns is checked all the way down.
    let ext = r#"extern module erlang {
        function binary_to_term(b: string): Z.Tree;
        function term_to_binary(t: Z.Tree): string;
    }
    module Z {
        export type Tree = (#node, Tree, int, Tree) | #leaf;
        export function sum(t: Tree): int {
            return match (t) { #leaf -> 0, (#node, l, v, r) -> sum(l) + v + sum(r) };
        }
        export function read(b: string): int { return sum(erlang.binary_to_term(b)); }
        export function round(): int { return read(erlang.term_to_binary((#node, #leaf, 4, (#node, #leaf, 5, #leaf)))); }
    }"#;
    let dir = out_dir("recursive_types");
    build_files(
        &[("Recursive.potion", &example), ("X.potion", x), ("Y.potion", y), ("N.potion", nest), ("Z.potion", ext)],
        &potion::Options::default(),
        &dir,
    );
    assert_erlang(
        &dir,
        &[
            "'Potion.Recursive':demo() =:= {7, [1, 2, 5, 8, 9], pong, 35}",
            "'Potion.X':demo() =:= {3, {1, {2, 'end'}}, 4, 4, -1, 1}",
            "records:get(next, 'Potion.N':n()) =:= #'Potion.Nest':'Nest'{value = {2, 3}, next = none}",
            "'Potion.Z':round() =:= 9",
            "begin {'EXIT', {{bad_return_type, {erlang, binary_to_term, 1}, <<\"Z.Tree\">>, _}, _}} = \
             (catch 'Potion.Z':read(term_to_binary({node, leaf, 4, {node, {x}, 5, leaf}}))), true end",
        ],
    );
    let errors: &[(&str, &str)] = &[
        ("module U { type Rose<T> = (T, list<Rose<int>>); export function f(r: Rose<int>): int { return 1; } }", "`Rose` must refer to itself as `Rose<T>`"),
        ("module U { type Nest<T> = (T, Nest<(T, T)>) | #none; export function f(n: Nest<int>): int { return 1; } }", "`Nest` must refer to itself as `Nest<T>`"),
        ("module U { type P<A, B> = (A, P<B, A>) | #none; export function f(p: P<int, string>): int { return 1; } }", "`P` must refer to itself as `P<A, B>`"),
        ("module U { type X<T> = (T, Y<T>) | #none; type Y<U> = (U, X<int>); export function f(x: X<int>): int { return 1; } }", "`X` must refer to itself as `X<T>`"),
        ("module U { type A = A | int; export function f(a: A): int { return 1; } }", "type `A` refers to itself with nothing in between"),
        ("module U { type A = B | int; type B = A | #x; export function f(a: A): int { return 1; } }", "refers to itself with nothing in between"),
        ("module U { type Bad = (int, Bad); export function f(b: Bad): int { return 1; } }", "type `Bad` has no values"),
        ("struct Bad(next: Bad);\nmodule U { export function f(b: Bad): int { return 1; } }", "struct `Bad` can never be built"),
        ("module U { type Tree = (#node, Tree, int, Tree) | #leaf; export function f(t: Tree): int { return match (t) { (#node, _, v, _) -> v }; } }", "does not cover `#leaf`"),
        ("module U { type Tree = (#node, Tree, int, Tree) | #leaf; export function f(): Tree { let t: Tree = (#node, #leaf, \"x\", #leaf); return t; } }", "expected `U.Tree`, found `(#node, #leaf, string, #leaf)`"),
        ("module U { type Tree = (#node, Tree, map<string, int>, Tree) | #leaf; export pure function f(t: Tree): int64 { return 1; } }", "cannot use `map<string, int>` in a pure function yet"),
        // The message names the types the call gives (not `void`).
        ("struct Round<T>(rest: U.Bracket<(T, T)>);\nmodule U { export type Bracket<T> = (#final, T, T) | Round<T>; export function f(): Round<string> { return Round((#final, (\"a\", \"b\"), 3)); } }", "expected `(#final, (string, string), (string, string)) | Round<(string, string)>`"),
    ];
    for (src, expected) in errors {
        let message = compile_error(&[("U.potion", src)], &potion::Options::default());
        assert!(message.contains(expected), "{src}: {message}");
    }
    // Generic types of two modules that refer to each other, and literals
    // checked against the recursive type they are given as.
    let a = "module A {\n\
        export type L<T> = (T, B.M<T>) | #none;\n\
        export type Json = int | string | list<Json> | map<string, Json>;\n\
        type Deep = list<Deep>;\n\
        function count(j: Json): int { return match (j) { xs: list<Json> -> List.reduce(xs, 1, (n, x) -> n + count(x)), m: map<string, Json> -> List.reduce(Map.values(m), 1, (n, x) -> n + count(x)), _ -> 1 }; }\n\
        function make(): Deep { return [[], [[]]]; }\n\
        export function f(l: L<int>): int { return match (l) { (n, (m, _)) -> n + m, #none -> 0 }; }\n\
        export function g(): (int, int, int) { let n = 0; for (const x in make()) { n = n + 1; } return (f((1, (2, #none))), count([[1], [\"a\", {[\"k\"]: [2]}]]), n); }\n\
    }\n";
    let b = "module B { export type M<U> = (U, A.L<U>); }\n";
    let dir2 = out_dir("recursive_types_generic");
    build_files(&[("A.potion", a), ("B.potion", b)], &potion::Options::default(), &dir2);
    assert_erlang(&dir2, &["'Potion.A':g() =:= {3, 8, 2}"]);
    let pairs: &[(&str, &str, &str)] = &[
        ("module A { export type L<T> = (T, B.M<T>) | #none; export function f(l: L<int>): int { return 1; } }", "module B { export type M<U> = (U, A.L<int>); }", "`A.L` must refer to itself as `A.L<T>`"),
        ("module A { export type L = (int, B.M); export function f(l: L): int { return 1; } }", "module B { export type M = (int, A.L); }", "type `L` has no values"),
        ("module A { export type E = (#num, int) | (#add, B.E2, B.E2); export function f(): E { let e: E = (#mul, 1); return e; } }", "module B { export type E2 = (#neg, A.E) | A.E; }", "expected `A.E`, found `(#mul, int)`"),
    ];
    for (a, b, expected) in pairs {
        let message = compile_error(&[("A.potion", a), ("B.potion", b)], &potion::Options::default());
        assert!(message.contains(expected), "{a} {b}: {message}");
    }
}

#[test]
fn env_and_dotenv_files() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // The example project: `.env` read by `run`, a machine variable wins.
    let root = out_dir("env_example");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    for f in ["potion.toml", ".env", "src/app.potion"] {
        std::fs::copy(Path::new("examples/settings").join(f), root.join(f)).unwrap();
    }
    let potion = |args: &[&str], env: &[(&str, &str)], unset: &[&str]| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_potion"));
        c.args(args).current_dir(&root);
        for (k, v) in env {
            c.env(k, v);
        }
        for k in ["DB_PASSWORD", "PORT", "GREETING", "SUFFIX"].iter().chain(unset) {
            if !env.iter().any(|(e, _)| e == k) {
                c.env_remove(k);
            }
        }
        c.output().unwrap()
    };
    let text = |o: &std::process::Output| (String::from_utf8_lossy(&o.stdout).trim().to_string(), String::from_utf8_lossy(&o.stderr).to_string());
    let (out, _) = text(&potion(&["run", "Settings", "show"], &[], &[]));
    assert_eq!(out, "{<<\"Hello\">>,4000,true}");
    let (out, _) = text(&potion(&["run", "Settings", "show"], &[("GREETING", "Hi"), ("PORT", "x")], &[]));
    assert_eq!(out, "{<<\"Hi\">>,8080,true}");
    // A later file wins over an earlier one.
    std::fs::write(root.join(".env.local"), "PORT=5000\nSUFFIX='?'\n").unwrap();
    let (out, _) = text(&potion(&["run", "Settings", "show"], &[], &[]));
    assert_eq!(out, "{<<\"Hello?\">>,5000,true}");
    // A missing value of a supervisor entry stops the application.
    std::fs::write(root.join(".env"), "PORT=1\n").unwrap();
    let (_, err) = text(&potion(&["run", "Settings", "show"], &[], &[]));
    assert!(err.contains("application `settings` did not start") && err.contains("missing_env"), "{err}");
    // A malformed line names the file and line.
    std::fs::write(root.join(".env"), "# ok\nnot a setting\n").unwrap();
    let (_, err) = text(&potion(&["run", "Settings", "show"], &[], &[]));
    assert!(err.contains(".env:2: expected `NAME=value`, found `not a setting`"), "{err}");
    // None of the files: one warning (here the application then fails).
    std::fs::remove_file(root.join(".env")).unwrap();
    std::fs::remove_file(root.join(".env.local")).unwrap();
    let (_, err) = text(&potion(&["run", "Settings", "show"], &[("DB_PASSWORD", "p")], &[]));
    assert!(err.contains("warning: none of the [env] files of potion.toml exists"), "{err}");
    // Without `[env]`, no file is read.
    std::fs::write(root.join(".env"), "DB_PASSWORD=from-file\n").unwrap();
    std::fs::write(root.join("potion.toml"), "[project]\nname = \"settings\"\n[application]\nsupervisor = \"App\"\n").unwrap();
    let (_, err) = text(&potion(&["run", "Settings", "show"], &[], &[]));
    assert!(err.contains("missing_env") && !err.contains("warning"), "{err}");

    // `Env` itself: read at every call, `""` for a variable set to nothing.
    let dir = out_dir("env_lib");
    build_files(
        &[("E.potion", "module E { export function f(n: string): Option<string> { return Env.get(n); } \
            export function r(n: string): string { return Env.require(n); } }")],
        &potion::Options::default(),
        &dir,
    );
    assert_erlang(
        &dir,
        &[
            "begin os:unsetenv(\"POTION_T\"), none = 'Potion.E':f(<<\"POTION_T\">>), os:putenv(\"POTION_T\", \"\"), \
             {ok, <<>>} = 'Potion.E':f(<<\"POTION_T\">>), os:putenv(\"POTION_T\", \"é\"), {ok, <<\"é\"/utf8>>} =:= 'Potion.E':f(<<\"POTION_T\">>) end",
            "begin os:unsetenv(\"POTION_T\"), {'EXIT', {{missing_env, <<\"POTION_T\">>}, _}} = (catch 'Potion.E':r(<<\"POTION_T\">>)), true end",
        ],
    );
    let message = compile_error(&[("U.potion", "module U { export pure function f(): int64 { let x = Env.get(\"A\"); return 1; } }")], &potion::Options::default());
    assert!(message.contains("`Env.get` can never be used in a pure function: it has side effects"), "{message}");
}

#[test]
fn release_nodes() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // The nodes example as a release, started as a node on loopback, with a
    // cookie and an epmd of the test's own.
    let root = out_dir("release_nodes");
    copy_dir(Path::new("examples/nodes"), &root);
    let out = Command::new(env!("CARGO_BIN_EXE_potion")).arg("release").current_dir(&root).stdin(std::process::Stdio::null()).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let pkg = root.join("unpacked");
    std::fs::create_dir_all(&pkg).unwrap();
    assert!(Command::new("tar").arg("-xzf").arg(root.join("_build/release/nodes-0.1.0.tar.gz")).arg("-C").arg(&pkg).status().unwrap().success());
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let port = (30000 + std::process::id() % 20000).to_string();
    let shop = format!("shop{}@127.0.0.1", std::process::id());
    let bin = |args: &[&str], home: &Path| {
        let o = Command::new(pkg.join("bin/nodes")).args(args).env("HOME", home).env("ERL_EPMD_PORT", &port).stdin(std::process::Stdio::null()).output().unwrap();
        (o.status.success(), String::from_utf8_lossy(&o.stderr).to_string())
    };
    // No cookie: Erlang would make up one, so it says so.
    let (ok, err) = bin(&["start", "--name", &shop], &home);
    assert!(!ok && err.contains("a node needs the cookie ~/.erlang.cookie"), "{err}");
    std::fs::write(home.join(".erlang.cookie"), format!("potionrel{}", std::process::id())).unwrap();
    Command::new("chmod").arg("400").arg(home.join(".erlang.cookie")).status().unwrap();
    for (args, want) in [
        (vec!["start", "--name", "shop@localhost"], "give the node's name and this machine's IPv4 address"),
        (vec!["start", "--name", "shop@10.0.0.300"], "is not an IPv4 address"),
        (vec!["start", "--port", "9100"], "--port goes with --name"),
        (vec!["start", "--name", "shop@127.0.0.1", "--port", "x"], "give a port number"),
    ] {
        let (ok, err) = bin(&args, &home);
        assert!(!ok && err.contains(want), "{args:?}: {err}");
    }
    struct Stop(std::process::Child, PathBuf, String);
    impl Drop for Stop {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
            let _ = Command::new(&self.1).arg("-kill").env("ERL_EPMD_PORT", &self.2).output();
        }
    }
    let erts = std::fs::read_dir(&pkg).unwrap().flatten().find(|e| e.file_name().to_string_lossy().starts_with("erts-")).unwrap().path();
    let node = Stop(
        Command::new(pkg.join("bin/nodes"))
            .args(["start", "--name", &shop])
            .env("HOME", &home)
            .env("ERL_EPMD_PORT", &port)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap(),
        erts.join("bin/epmd"),
        port.clone(),
    );
    // var/node is written once the node is up.
    for _ in 0..100 {
        if pkg.join("var/node").exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    assert_eq!(std::fs::read_to_string(pkg.join("var/node")).unwrap(), format!("{shop}\n"));
    let office = format!("office{}@127.0.0.1", std::process::id());
    let o = Command::new(env!("CARGO_BIN_EXE_potion"))
        .args(["run", "--name", &office, "Office", "report", &format!("<<\"{shop}\">>")])
        .current_dir(&root)
        .env("HOME", &home)
        .env("ERL_EPMD_PORT", &port)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    drop(node);
    assert_eq!(String::from_utf8_lossy(&o.stdout), format!("<<\"{shop}: 2 orders, 42 in all (this node, {office}: 0)\">>\n"), "{}", String::from_utf8_lossy(&o.stderr));
    // An epmd that runs on loopback only would hide a node of another
    // address: it says so. (192.0.2.1 is a documentation address: nothing
    // answers, and nothing listens there.)
    let epmd = erts.join("bin/epmd");
    assert!(Command::new(&epmd).arg("-daemon").env("ERL_EPMD_PORT", &port).env("ERL_EPMD_ADDRESS", "127.0.0.1").status().unwrap().success());
    std::thread::sleep(std::time::Duration::from_millis(300));
    let (ok, err) = bin(&["start", "--name", "hidden@192.0.2.1"], &home);
    let _ = Command::new(&epmd).arg("-kill").env("ERL_EPMD_PORT", &port).output();
    assert!(!ok && err.contains("does not answer on 192.0.2.1"), "{err}");
}

#[test]
fn release_package() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // The settings example, with a pure function (a NIF in the package).
    let root = out_dir("release");
    copy_dir(Path::new("examples/settings"), &root);
    std::fs::write(
        root.join("src/math.potion"),
        "module Math { export pure function twice(x: float): float { return x * 2.0; } }",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_potion")).arg("release").current_dir(&root).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let tar = root.join("_build/release/settings-0.1.0.tar.gz");
    assert!(String::from_utf8_lossy(&out.stdout).contains("settings-0.1.0.tar.gz"));
    let pkg = root.join("unpacked");
    std::fs::create_dir_all(&pkg).unwrap();
    assert!(Command::new("tar").arg("-xzf").arg(&tar).arg("-C").arg(&pkg).status().unwrap().success());
    // OTP's layout, Erlang included; no `.env` file; potion.toml cut down.
    let env_beam = format!("lib/potion_env-{}/ebin/potion_env.beam", potion::release::POTION_ENV_VSN);
    for p in ["bin/settings", "releases/0.1.0/start.boot", env_beam.as_str()] {
        assert!(pkg.join(p).exists(), "{p}");
    }
    // The native functions' module and library, named after their build.
    let ebin: Vec<String> = std::fs::read_dir(pkg.join("lib/settings-0.1.0/ebin")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
    assert!(ebin.iter().any(|n| n.starts_with("Potion.Math@nif") && n.ends_with(".so")), "{ebin:?}");
    assert!(ebin.iter().any(|n| n.starts_with("Potion.Math@nif") && n.ends_with(".beam")), "{ebin:?}");
    assert!(std::fs::read_dir(&pkg).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with("erts-")));
    assert!(!pkg.join(".env").exists());
    let toml = std::fs::read_to_string(pkg.join("potion.toml")).unwrap();
    assert!(toml.contains("[project]") && toml.contains("files = [\".env\", \".env.local\"]") && !toml.contains("application"), "{toml}");

    let bin = |args: &[&str], env: &[(&str, &str)]| {
        let mut c = Command::new(pkg.join("bin/settings"));
        c.args(args).current_dir(std::env::temp_dir());
        for k in ["DB_PASSWORD", "PORT", "GREETING", "SUFFIX"] {
            c.env_remove(k);
        }
        c.envs(env.iter().copied());
        let o = c.output().unwrap();
        (o.status.success(), String::from_utf8_lossy(&o.stdout).trim().to_string(), String::from_utf8_lossy(&o.stderr).to_string())
    };
    // `.env` files next to the packaged potion.toml, with `potion run`'s rules.
    let (_, _, err) = bin(&["run", "Settings", "show"], &[]);
    assert!(err.contains("warning: none of the [env] files of potion.toml exists"), "{err}");
    assert!(err.contains("error: application `settings` did not start") && err.contains("missing_env"), "{err}");
    std::fs::copy(root.join(".env"), pkg.join(".env")).unwrap();
    std::fs::write(pkg.join(".env.local"), "PORT=5000\n").unwrap();
    let (ok, out, err) = bin(&["run", "Settings", "show"], &[("GREETING", "Hi")]);
    assert!(ok, "{err}");
    assert_eq!(out, "{<<\"Hi\">>,5000,true}");
    let (_, out, _) = bin(&["run", "Math", "twice", "2.5"], &[]);
    assert_eq!(out, "5.0");
    std::fs::write(pkg.join(".env.local"), "not a setting\n").unwrap();
    let (ok, _, err) = bin(&["run", "Settings", "show"], &[]);
    assert!(!ok && err.contains(".env.local:1: expected `NAME=value`, found `not a setting`"), "{err}");
    std::fs::remove_file(pkg.join(".env.local")).unwrap();
    // `start`: the application in the foreground; the VM stops with it.
    std::fs::remove_file(pkg.join(".env")).unwrap();
    let (ok, _, err) = bin(&["start"], &[]);
    assert!(!ok && err.contains("did not start"), "{err}");
    let mut child = Running(Command::new(pkg.join("bin/settings"))
        .arg("start")
        .env("DB_PASSWORD", "p")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap());
    std::thread::sleep(std::time::Duration::from_secs(2));
    assert!(child.try_wait().unwrap().is_none(), "start should keep running");
    child.kill().unwrap();
    let _ = child.wait();
    let (ok, _, err) = bin(&["nope"], &[]);
    assert!(!ok && err.contains("usage: bin/settings start"), "{err}");

    // Without Erlang: no erts; `--target` is refused elsewhere; a library has no `start`.
    let mut toml = std::fs::read_to_string(root.join("potion.toml")).unwrap();
    toml = toml.replace("[application]\nsupervisor = \"App\"", "");
    toml = toml.replace("include_erlang = true", "include_erlang = false");
    std::fs::write(root.join("potion.toml"), toml).unwrap();
    std::fs::remove_file(root.join("src/app.potion")).unwrap();
    std::fs::write(root.join("src/app.potion"), "module Settings { export function show(): string { return \"lib\"; } }").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_potion")).arg("release").current_dir(&root).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let lib = root.join("unpacked-lib");
    std::fs::create_dir_all(&lib).unwrap();
    assert!(Command::new("tar").arg("-xzf").arg(&tar).arg("-C").arg(&lib).status().unwrap().success());
    assert!(!std::fs::read_dir(&lib).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with("erts-")));
    let o = Command::new(lib.join("bin/settings")).args(["run", "Settings", "show"]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "<<\"lib\">>", "{}", String::from_utf8_lossy(&o.stderr));
    let o = Command::new(lib.join("bin/settings")).arg("start").output().unwrap();
    assert!(String::from_utf8_lossy(&o.stderr).contains("is not an application"));
    let o = Command::new(env!("CARGO_BIN_EXE_potion")).args(["build", "--target", "linux-x64"]).current_dir(&root).output().unwrap();
    assert!(String::from_utf8_lossy(&o.stderr).contains("`--target` is an option of `potion release`"));
    let o = Command::new(env!("CARGO_BIN_EXE_potion")).args(["release", "--target", "windows"]).current_dir(&root).output().unwrap();
    assert!(String::from_utf8_lossy(&o.stderr).contains("unknown target `windows`"));
}

#[test]
fn partial_declarations() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let root = out_dir("partial");
    copy_dir(Path::new("examples/partial"), &root);
    let potion = |args: &[&str]| {
        let o = Command::new(env!("CARGO_BIN_EXE_potion")).args(args).current_dir(&root).output().unwrap();
        (String::from_utf8_lossy(&o.stdout).trim().to_string(), String::from_utf8_lossy(&o.stderr).to_string())
    };
    let (out, err) = potion(&["run", "Shop", "demo"]);
    assert_eq!(out, "{<<\"Ada (37)\">>,2}", "{err}");
    assert!(!err.contains("warning"), "{err}");
    // One BEAM module for the declaration.
    assert!(root.join("_build/Potion.User.beam").exists() && !root.join("_build/Potion.User.text.beam").exists());

    let src = root.join("src");
    let check = |file: &str, text: &str| {
        std::fs::write(src.join(file), text).unwrap();
        let (_, err) = potion(&["check"]);
        std::fs::remove_file(src.join(file)).unwrap();
        err
    };
    // The same name in two parts: both places.
    let err = check("user.more.potion", "partial struct User {\n    export function birthday(u: User): User { return u; }\n}\n");
    assert!(err.contains("function `birthday` is also defined in user.potion:3") && err.contains("user.more.potion:2:5"), "{err}");
    // With other arguments it is another function, in any part.
    let err = check("user.more.potion", "partial struct User {\n    export function birthday(u: User, years: int): User { return years == 0 ? u : u.birthday().birthday(years - 1); }\n}\n");
    assert_eq!(err, "");
    // Only the main part has the parentheses; every part has the same kind.
    let err = check("user.more.potion", "partial struct User(x: int) {\n}\n");
    assert!(err.contains("only the part in `user.potion` has the parentheses"), "{err}");
    let err = check("user.more.potion", "partial module User {\n}\n");
    assert!(err.contains("this part of `User` is a module, but the part in user.potion:2 is a struct"), "{err}");
    // A part needs its main part, in the main file; names have one more word.
    let err = check("user.more.potion", "partial module Other {\n}\n");
    assert!(err.contains("`partial module Other` in `user.more.potion` has no matching part in `user.potion`"), "{err}");
    let err = check("user.a.b.potion", "partial struct User {\n}\n");
    assert!(err.contains("goes in `user.potion` or in `user.<part>.potion`"), "{err}");
    let err = check("app.potion", "partial supervisor App { }\n");
    assert!(err.contains("a supervisor cannot be partial") && err.contains("`Payments();`"), "{err}");
    let err = check("solo.potion", "partial module Solo {\n    export function f(): int { return 1; }\n}\n");
    assert!(err.contains("warning: `partial module Solo` has no other part"), "{err}");
    let err = check("shop2.potion", "module Shop2 {\n    partial struct Item(n: int);\n}\n");
    assert!(err.contains("a struct inside a module cannot be partial"), "{err}");
    // Extern blocks and `use` lines count only for their own file.
    let err = check("counter.more.potion", "partial server Counter {\n    export call top(state: Counter): int { return erlang.max(state.count, 1); }\n}\n");
    assert!(err.contains("`erlang.max` is declared in the extern block of counter.ops.potion:2, which counts only for that file"), "{err}");
    std::fs::create_dir_all(src.join("geo")).unwrap();
    std::fs::write(src.join("geo/point.potion"), "namespace Geo;\nstruct Point(x: int) { export function get(p: Point): int { return p.x; } }\n").unwrap();
    std::fs::write(src.join("user.geo.potion"), "use Geo;\npartial struct User {\n    export function px(): int { return Point.get(Point(x: 1)); }\n}\n").unwrap();
    let err = check("user.more.potion", "partial struct User {\n    export function py(): int { return Point.get(Point(x: 2)); }\n}\n");
    assert!(err.contains("unknown module `Point`") && err.contains("user.more.potion:2"), "{err}");
    // Errors name the part's file; so do crash reports.
    let err = check("user.more.potion", "partial struct User {\n    export function n(u: User): int { return u.name; }\n}\n");
    assert!(err.contains("user.more.potion:2:"), "{err}");
    std::fs::write(src.join("user.more.potion"), "partial struct User {\n    export function boom(u: User): int {\n        return 1 / (u.age - u.age);\n    }\n}\n").unwrap();
    std::fs::write(src.join("crash.potion"), "module Crash { export function go(): int { return User.boom(User(name: \"a\", age: 1)); } }\n").unwrap();
    let (_, err) = potion(&["run", "Crash", "go"]);
    assert!(err.contains("user.more.potion\"},{line,3}"), "{err}");

    // Outside a project: the parts are found next to the main file.
    let loose = out_dir("partial_loose");
    std::fs::create_dir_all(&loose).unwrap();
    for f in ["user.potion", "user.text.potion"] {
        std::fs::copy(Path::new("examples/partial/src").join(f), loose.join(f.replacen("user", "User", 1))).unwrap();
    }
    std::fs::write(loose.join("Main.potion"), "module Main { export function go(): string { return User.label(User(name: \"Bo\", age: 9)); } }\n").unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_potion")).args(["run", "Main.potion", "go"]).current_dir(&loose).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "<<\"Bo (9)\">>", "{}", String::from_utf8_lossy(&o.stderr));
    // The editor's check of one part sees the whole declaration.
    let part = loose.join("User.text.potion");
    let text = std::fs::read_to_string(&part).unwrap();
    let m = potion::check_file(&part, &text, &[]).unwrap();
    assert!(m.partial && m.functions.iter().any(|f| f.name == "birthday") && m.parts.len() == 2);
    let bad = text.replace("years(user)", "years(user, 1)");
    let e = potion::check_file(&part, &bad, &[]).unwrap_err();
    assert_eq!(e.span.file, 1, "{e}");
    let e = potion::check_file(&loose.join("User.potion"), &std::fs::read_to_string(loose.join("User.potion")).unwrap().replace("age: int", "age: string"), &[]).unwrap_err();
    assert!(e.message.contains("(in User.potion:") || e.span.file == 0, "{e}");
    // An editor's unsaved text of another part, and an unsaved new part.
    let uses_new = text.replace("years(user)", "shout(user)");
    let index = potion::index_for(&part, &[]).unwrap();
    assert!(potion::check_file_open(&part, &uses_new, &[], &[], &index).is_err());
    let main_text = std::fs::read_to_string(loose.join("User.potion")).unwrap();
    let with_shout = main_text.replace("function years(", "function shout(user: User): string { return user.name; }\n    function years(");
    potion::check_file_open(&part, &uses_new, &[(loose.join("User.potion"), with_shout)], &[], &index).unwrap();
    let new_part = (loose.join("User.loud.potion"), "partial struct User {\n    function shout(user: User): string { return user.name; }\n}\n".to_string());
    potion::check_file_open(&part, &uses_new, &[new_part], &[], &index).unwrap();
}

#[test]
fn migrate_blocks() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let root = out_dir("migrate_blocks");
    let project = |dir: &str, version: &str, src: &str| -> PathBuf {
        let d = root.join(dir);
        std::fs::create_dir_all(d.join("src")).unwrap();
        std::fs::write(d.join("potion.toml"), format!("[project]\nname = \"wallet\"\nversion = \"{version}\"\n")).unwrap();
        std::fs::write(d.join("src/wallet.potion"), src).unwrap();
        d
    };
    let build = |d: &Path| Command::new(env!("CARGO_BIN_EXE_potion")).arg("build").current_dir(d).output().unwrap();
    let v1 = project(
        "v1",
        "0.1",
        "struct Item(name: string, cents: int) { }\n\
         server Wallet(cents: int = 0, items: list<Item> = []) {\n\
             export call get(w: Wallet): int { return w.cents; }\n\
             export cast add(w: Wallet, n: int): Wallet { return {...w, cents: w.cents + n, items: [Item(name: \"x\", cents: n), ...w.items]}; }\n\
         }\n",
    );
    let v2 = project(
        "v2",
        "0.2.0",
        "extern module erlang { function round(x: float): int; }\n\
         struct Item(name: string, euros: float, tag: string = \"none\") {\n\
             migrate 0.1 to 0.2 {\n\
                 upgrade euros(cents: int): float { return cents / 100.0; }\n\
                 downgrade cents(euros: float): int { return erlang.round(euros * 100.0); }\n\
             }\n\
         }\n\
         server Wallet(euros: float = 0.0, items: list<Item> = [], note: string = \"new\") {\n\
             migrate 0.1 to 0.2 {\n\
                 upgrade euros(cents: int): float { return cents / 100.0; }\n\
             }\n\
             export call get(w: Wallet): float { return w.euros; }\n\
         }\n",
    );
    for d in [&v1, &v2] {
        let o = build(d);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }
    // A running server of 0.1 gets the code of 0.2: its state is converted.
    let script = format!(
        "code:add_patha(\"{v1}\"), \
         {{module, _}} = code:ensure_loaded('Potion.Wallet'), \
         P = 'Potion.Wallet':start_detached(#'Potion.Wallet':'Wallet'{{cents = 0, items = []}}), \
         'Potion.Wallet':add(P, 250), 'Potion.Wallet':add(P, 1), \
         251 = 'Potion.Wallet':get(P), \
         code:del_path(\"{v1}\"), code:add_patha(\"{v2}\"), \
         S1 = sys:get_state(P), \
         ok = sys:suspend(P), \
         [begin code:purge(M), {{module, M}} = code:load_file(M) end || M <- ['Potion.Item', 'Potion.Wallet']], \
         ok = sys:change_code(P, 'Potion.Wallet', \"0.1.0\", {{potion, <<\"0.1.0\">>, <<\"0.2.0\">>}}), \
         ok = sys:resume(P), \
         S = sys:get_state(P), \
         io:format(\"~p~n\", ['Potion.Wallet':get(P)]), \
         io:format(\"~w~n\", [[{{records:get(euros, I), records:get(tag, I)}} || I <- records:get(items, S)]]), \
         io:format(\"~p~n\", [records:get(note, S)]), \
         io:format(\"~p~n\", ['Potion.migrate@':plan('Potion.Wallet', up, <<\"0.1.0\">>, <<\"0.2.0\">>, #{{'Potion.Wallet' => {{x, [{{cents, {{default, 0}}, <<\"int\">>}}]}}}}, S1)]), \
         io:format(\"~p~n\", ['Potion.migrate@':plan('Potion.Wallet', up, <<\"0.1.0\">>, <<\"0.2.0\">>, #{{'Potion.Wallet' => {{x, [{{cents, {{default, 0}}, <<\"int\">>}}]}}, 'Potion.Item' => {{x, [{{name, none, <<\"int\">>}}, {{cents, none, <<\"int\">>}}]}}}}, S1)]), \
         io:format(\"~p~n\", ['Potion.migrate@':convert('Potion.Wallet', down, <<\"0.2.0\">>, <<\"0.1.0\">>, S, [{{cents, {{default, 0}}}}])]), \
         io:format(\"~p~n\", ['Potion.migrate@':convert('Potion.Wallet', up, <<\"0.0.9\">>, <<\"0.2.0\">>, S, own)]), \
         io:format(\"~p~n\", ['Potion.migrate@':convert('Potion.Item', down, <<\"0.2.0\">>, <<\"0.1.0\">>, hd(records:get(items, S)), keep)]), \
         halt()",
        v1 = v1.join("_build").display(),
        v2 = v2.join("_build").display()
    );
    let o = Command::new("erl").args(["-noshell", "-eval", &script]).output().unwrap();
    let out = String::from_utf8_lossy(&o.stdout).to_string();
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.first().copied(), Some("2.51"), "{out}{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(lines[1], "[{0.01,<<110,111,110,101>>},{2.5,<<110,111,110,101>>}]", "{out}");
    assert_eq!(lines[2], "<<\"new\">>", "{out}");
    assert_eq!(lines[3], "ok", "{out}");
    // A struct in the state whose field changed type without a block.
    assert!(lines[4].contains("type_changed") && lines[4].contains("Potion.Item"), "{out}");
    // Going back past an `upgrade` without a `downgrade` needs a restart.
    assert!(lines[5].contains("no_way_back"), "{out}");
    assert!(lines[6].contains("unsupported_version"), "{out}");
    assert!(out.contains("cents => 1"), "{out}");

    // Compile errors.
    let errors = [
        ("migrate 0.1 to 0.3 { }", "ends after the project's version, 0.2.0"),
        ("migrate 0.1 to 0.2 { upgrade euros(cents: int): int { return cents; } }", "returns `int`, but field `euros` is a `float`"),
        ("migrate 0.1 to 0.2 { upgrade total(cents: int): int { return cents; } }", "has no field `total`"),
        ("migrate 0.1 to 0.2 { } migrate 0.1.0 to 0.2 { }", "written twice"),
        ("migrate 0.1 to 0.2 { upgrade euros(cents: int): float { let o = Other.start(); let k = o.n(); return k / 100.0; } }", "cannot call a server"),
    ];
    for (block, want) in errors {
        let d = project("bad", "0.2.0", &format!("server Wallet(euros: float = 0.0) {{\n    {block}\n    export call get(w: Wallet): float {{ return w.euros; }}\n}}\nserver Other(n: int = 0) {{ export call n(o: Other): int {{ return o.n; }} }}\n"));
        let o = build(&d);
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(!o.status.success() && err.contains(want), "{block}: {err}");
    }
}

#[test]
fn child_specs_name_their_modules() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // release_handler finds the processes of a module it updates by the
    // `modules` of the child specs, keyed servers included.
    let d = out_dir("child_modules");
    std::fs::create_dir_all(d.join("src")).unwrap();
    std::fs::write(d.join("potion.toml"), "[project]\nname = \"shop\"\nversion = \"0.1.0\"\n").unwrap();
    std::fs::write(
        d.join("src/shop.potion"),
        "server Counter(n: int = 0) { export call get(c: Counter): int { return c.n; } }\n\
         server Cart(user_id: int) { export call user(c: Cart): int { return c.user_id; } }\n\
         supervisor Inner { Counter(); }\n\
         supervisor App { Counter(); Inner() as Sub; Cart(user_id: _); }\n\
         module Shop { export function go(): int { App.start(); return App.Cart(7).user(); } }\n",
    )
    .unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_potion")).arg("build").current_dir(&d).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let script = format!(
        "code:add_patha(\"{}\"), 7 = 'Potion.Shop':go(), \
         Mods = fun(Sup) -> [{{Id, maps:get(modules, element(2, supervisor:get_childspec(Sup, Id)))}} || {{Id, _, _, _}} <- supervisor:which_children(Sup)] end, \
         io:format(\"~p~n\", [Mods('Potion.App')]), \
         [KeySup] = [P || {{K, P, _, _}} <- supervisor:which_children('Potion.App.Cart'), is_integer(K)], \
         io:format(\"~p~n\", [Mods(KeySup)]), halt()",
        d.join("_build").display()
    );
    let o = Command::new("erl").args(["-noshell", "-eval", &script]).output().unwrap();
    let out = String::from_utf8_lossy(&o.stdout).replace(['\n', ' '], "");
    assert!(out.contains("{'Counter',['Potion.Counter']}") && out.contains("{'Sub',['Potion.Inner']}") && out.contains("{'Cart',['Potion.keyed@']}"), "{out}{}", String::from_utf8_lossy(&o.stderr));
    assert!(out.contains("[{server,['Potion.Cart']}]"), "{out}");
}

#[test]
fn native_code_reloads_in_a_running_system() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // Each build of the native code has its own module, so a running system
    // loads the new one next to the old (a NIF library cannot be loaded twice
    // under one module name).
    let (a, b) = (out_dir("native_reload_a"), out_dir("native_reload_b"));
    build_with("Calc", "module Calc { export pure function f(x: int64): int64 { return x + 1; } }", &a, Mode::Native);
    build_with("Calc", "module Calc { export pure function f(x: int64): int64 { return x * 10; } }", &b, Mode::Native);
    let script = format!(
        "code:add_patha(\"{}\"), true = 'Potion.Calc':'$potion_native'(), 2 = 'Potion.Calc':f(1), \
         code:add_patha(\"{}\"), code:purge('Potion.Calc'), {{module, _}} = code:load_file('Potion.Calc'), \
         true = 'Potion.Calc':'$potion_native'(), 10 = 'Potion.Calc':f(1), io:format(\"ok\"), halt()",
        a.display(),
        b.display()
    );
    let o = Command::new("erl").args(["-noshell", "-eval", &script]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&o.stdout), "ok", "{}", String::from_utf8_lossy(&o.stderr));
}

#[test]
fn start_watch_loads_changes() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let d = out_dir("start_watch");
    std::fs::create_dir_all(d.join("src")).unwrap();
    let toml = |v: &str| format!("[project]\nname = \"wt\"\nversion = \"{v}\"\n\n[application]\nsupervisor = \"App\"\n");
    std::fs::write(d.join("potion.toml"), toml("0.1.0")).unwrap();
    let app = "server Counter(n: int = 0) {\n\
                   export call get(c: Counter): int { return c.n; }\n\
                   export cast add(c: Counter, k: int): Counter { return {...c, n: c.n + k}; }\n\
               }\n\
               supervisor App { Counter(); }\n\
               module Ping {\n\
                   export function go(): int { App.Counter.add(5); return App.Counter.get(); }\n\
               }\n";
    std::fs::write(d.join("src/app.potion"), app).unwrap();
    // A node name, to look into the running system from another VM.
    let node = format!("potionwatch{}", std::process::id());
    let wrapper = d.join("erl-named");
    std::fs::write(&wrapper, format!("#!/bin/sh\nexec erl -sname {node} \"$@\"\n")).unwrap();
    Command::new("chmod").arg("+x").arg(&wrapper).status().unwrap();
    let log = d.join("watch.log");
    let mut child = Running(Command::new(env!("CARGO_BIN_EXE_potion"))
        .args(["start", "--watch"])
        .current_dir(&d)
        .env("ERL", &wrapper)
        .stdout(std::fs::File::create(&log).unwrap())
        .stderr(std::fs::File::create(d.join("watch.err")).unwrap())
        .spawn()
        .unwrap());
    let read = || std::fs::read_to_string(&log).unwrap_or_default() + &std::fs::read_to_string(d.join("watch.err")).unwrap_or_default();
    let wait_for = |text: &str, count: usize| {
        for _ in 0..200 {
            if read().matches(text).count() >= count {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
        panic!("no `{text}` in:\n{}", read());
    };
    let host = String::from_utf8(Command::new("hostname").arg("-s").output().unwrap().stdout).unwrap().trim().to_string();
    let probe = |expr: &str| -> String {
        let script = format!("N = list_to_atom(\"{node}@{host}\"), io:format(\"~w\", [{expr}]), halt()");
        let o = Command::new("erl").args(["-noshell", "-sname", &format!("probe{node}"), "-eval", &script]).output().unwrap();
        String::from_utf8_lossy(&o.stdout).to_string()
    };
    wait_for("watching for changes", 1);
    assert_eq!(probe("rpc:call(N, 'Potion.Ping', go, [])"), "5");

    // A new field with a default: the state is kept.
    let app2 = app
        .replace("server Counter(n: int = 0)", "server Counter(n: int = 0, label: string = \"x\")")
        .replace("return c.n; }", "return c.n * 100; }\n    export call label(c: Counter): string { return c.label; }");
    std::fs::write(d.join("src/app.potion"), &app2).unwrap();
    wait_for("updated:", 1);
    assert!(read().contains("Counter: state kept (1 server(s))"), "{}", read());
    assert_eq!(probe("{rpc:call(N, 'Potion.Counter', get, ['Potion.App.Counter']), rpc:call(N, 'Potion.Counter', label, ['Potion.App.Counter'])}"), "{500,<<120>>}");

    // A file that does not compile: the running code stays.
    std::fs::write(d.join("src/broken.potion"), "module Broken { export function f(): int { return \"x\"; } }\n").unwrap();
    wait_for("the running code is unchanged", 1);
    std::fs::remove_file(d.join("src/broken.potion")).unwrap();

    // A new version with a block: it runs. A new child of the supervisor starts.
    let app3 = app2
        .replace("server Counter(n: int = 0, label: string = \"x\") {", "server Counter(n: int = 0, label: string = \"x\") {\n    migrate 0.1 to 0.2 { upgrade n(n: int): int { return n + 1; } }")
        .replace("supervisor App { Counter(); }", "supervisor App { Counter(); Counter() as Second; }");
    std::fs::write(d.join("src/app.potion"), &app3).unwrap();
    std::fs::write(d.join("potion.toml"), toml("0.2.0")).unwrap();
    wait_for("updated:", 2);
    wait_for("started child Second", 1);
    assert_eq!(probe("rpc:call(N, 'Potion.Counter', get, ['Potion.App.Counter'])"), "600");
    assert_eq!(probe("is_pid(rpc:call(N, erlang, whereis, ['Potion.App.Second']))"), "true");

    // A field whose type changed without a block: the server restarts.
    let app4 = app3.replace("label: string = \"x\"", "label: atom = #x").replace("label(c: Counter): string", "label(c: Counter): atom");
    std::fs::write(d.join("src/app.potion"), &app4).unwrap();
    wait_for("updated:", 3);
    assert!(read().contains("restarted 2 server(s) from the initial state (field `label`: its type changed from `string` to `atom`"), "{}", read());
    assert_eq!(probe("rpc:call(N, 'Potion.Counter', get, ['Potion.App.Counter'])"), "0");

    // A changed constant: the modules that copied it are loaded too.
    std::fs::write(d.join("src/limits.potion"), "module Limits { export const MAX = 5; }\n").unwrap();
    let app5 = app4.replace("module Ping {", "module Ping {\n    export function max(): int -> Limits.MAX;\n    export pure function twice(): int -> 2 * Limits.MAX;");
    std::fs::write(d.join("src/app.potion"), &app5).unwrap();
    wait_for("updated:", 4);
    let probe_max = "{rpc:call(N, 'Potion.Ping', max, []), rpc:call(N, 'Potion.Ping', twice, [])}";
    assert_eq!(probe(probe_max), "{5,10}");
    std::fs::write(d.join("src/limits.potion"), "module Limits { export const MAX = 6; }\n").unwrap();
    wait_for("updated:", 5);
    assert_eq!(probe(probe_max), "{6,12}");

    // Stopping `potion` stops the system.
    child.kill().unwrap();
    let _ = child.wait();
    std::thread::sleep(std::time::Duration::from_millis(1500));
    assert_eq!(probe("net_adm:ping(N)"), "pang");
}

/// `potion start --watch` and an extern server: a new entry starts and a
/// removed one stops; a changed argument applies when the library's process
/// starts again; its functions change at once (they run in the caller).
#[test]
fn extern_server_updates() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let d = out_dir("extern_watch");
    std::fs::create_dir_all(d.join("src")).unwrap();
    std::fs::write(d.join("potion.toml"), "[project]\nname = \"xw\"\nversion = \"0.1.0\"\n\n[application]\nsupervisor = \"App\"\n").unwrap();
    // `start` keeps its argument where the functions find it, by name.
    let app = "extern module pg { unchecked function start_link(scope: atom): Result<pid<void>, (#already_started, pid<void>)>; }\n\
               extern module persistent_term {\n\
                   function put(key: atom, value: string): void;\n\
                   unchecked function get(key: atom): string;\n\
               }\n\
               extern server Tagged(label: string) {\n\
                   function start(state: Tagged, name: atom): Result<pid<void>, (#already_started, pid<void>)> {\n\
                       persistent_term.put(name, state.label);\n\
                       return pg.start_link(name);\n\
                   }\n\
                   export function label(tagged: atom): string -> persistent_term.get(tagged);\n\
               }\n\
               supervisor App { Tagged(label: \"one\"); }\n";
    std::fs::write(d.join("src/app.potion"), app).unwrap();
    let node = format!("potionxw{}", std::process::id());
    let wrapper = d.join("erl-named");
    std::fs::write(&wrapper, format!("#!/bin/sh\nexec erl -sname {node} \"$@\"\n")).unwrap();
    Command::new("chmod").arg("+x").arg(&wrapper).status().unwrap();
    let log = d.join("watch.log");
    let mut child = Running(Command::new(env!("CARGO_BIN_EXE_potion"))
        .args(["start", "--watch"])
        .current_dir(&d)
        .env("ERL", &wrapper)
        .stdout(std::fs::File::create(&log).unwrap())
        .stderr(std::fs::File::create(d.join("watch.err")).unwrap())
        .spawn()
        .unwrap());
    let read = || std::fs::read_to_string(&log).unwrap_or_default() + &std::fs::read_to_string(d.join("watch.err")).unwrap_or_default();
    let wait_for = |text: &str, count: usize| {
        for _ in 0..200 {
            if read().matches(text).count() >= count {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
        panic!("no `{text}` in:\n{}", read());
    };
    let host = String::from_utf8(Command::new("hostname").arg("-s").output().unwrap().stdout).unwrap().trim().to_string();
    let probe = |expr: &str| -> String {
        let script = format!("N = list_to_atom(\"{node}@{host}\"), io:format(\"~w\", [{expr}]), halt()");
        let o = Command::new("erl").args(["-noshell", "-sname", &format!("probe{node}"), "-eval", &script]).output().unwrap();
        String::from_utf8_lossy(&o.stdout).to_string()
    };
    // The pid as the running system writes it, and the label by the name.
    let pid = |name: &str| probe(&format!("rpc:call(N, erlang, pid_to_list, [rpc:call(N, erlang, whereis, ['Potion.App.{name}'])])"));
    let label = |name: &str| probe(&format!("binary_to_atom(rpc:call(N, 'Potion.Tagged', label, ['Potion.App.{name}']))"));
    wait_for("watching for changes", 1);
    let first = pid("Tagged");
    assert!(first.starts_with("[60,"), "{first}"); // "<0.123.0>", as character codes
    assert_eq!(label("Tagged"), "one");

    // A changed argument: the running process stays, with the old one.
    let app2 = app.replace("Tagged(label: \"one\")", "Tagged(label: \"two\")");
    std::fs::write(d.join("src/app.potion"), &app2).unwrap();
    wait_for("updated:", 1);
    assert_eq!(pid("Tagged"), first);
    assert_eq!(label("Tagged"), "one");
    // Started again by its supervisor: with the new one.
    probe("rpc:call(N, erlang, exit, [rpc:call(N, erlang, whereis, ['Potion.App.Tagged']), kill])");
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_ne!(pid("Tagged"), first);
    assert_eq!(label("Tagged"), "two");

    // A changed function: at once, the process untouched.
    let second = pid("Tagged");
    let app3 = app2.replace("-> persistent_term.get(tagged);", "-> \"${persistent_term.get(tagged)}!\";");
    std::fs::write(d.join("src/app.potion"), &app3).unwrap();
    wait_for("updated:", 2);
    assert_eq!(label("Tagged"), "'two!'");
    assert_eq!(pid("Tagged"), second);

    // A new entry starts; a removed one stops.
    let app4 = app3.replace("supervisor App { Tagged(label: \"two\"); }", "supervisor App { Tagged(label: \"two\"); Tagged(label: \"x\") as Second; }");
    std::fs::write(d.join("src/app.potion"), &app4).unwrap();
    wait_for("started child Second", 1);
    assert_eq!(label("Second"), "'x!'");
    assert_eq!(pid("Tagged"), second);
    std::fs::write(d.join("src/app.potion"), &app3).unwrap();
    wait_for("stopped child Second", 1);
    assert_eq!(probe("rpc:call(N, erlang, whereis, ['Potion.App.Second'])"), "undefined");

    child.kill().unwrap();
    let _ = child.wait();
}

#[test]
fn migrate_converts_nested_struct_values_once() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // A struct value inside a struct value inside the state: its block runs
    // once, going up and going down. Going down is done as `potion update`
    // does it: the newer code converts, the older code makes the records.
    let root = out_dir("migrate_nested");
    let project = |dir: &str, version: &str, src: &str| -> PathBuf {
        let d = root.join(dir);
        std::fs::create_dir_all(d.join("src")).unwrap();
        std::fs::write(d.join("potion.toml"), format!("[project]\nname = \"wallet\"\nversion = \"{version}\"\n")).unwrap();
        std::fs::write(d.join("src/wallet.potion"), src).unwrap();
        let o = Command::new(env!("CARGO_BIN_EXE_potion")).arg("build").current_dir(&d).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        d.join("_build")
    };
    let v1 = project(
        "v1",
        "0.1",
        "struct Item(name: string, cents: int) { }\n\
         struct Box(item: Item, n: int) { }\n\
         server Wallet(boxes: list<Box> = []) {\n\
             export cast add(w: Wallet, cents: int): Wallet { return {...w, boxes: [Box(item: Item(name: \"x\", cents: cents), n: 1), ...w.boxes]}; }\n\
             export call cents(w: Wallet): list<int> { return List.map(w.boxes, (b) -> b.item.cents); }\n\
         }\n\
         module Main { export function go(): server<Wallet> { return Wallet.start_detached(); } }\n",
    );
    let v2 = project(
        "v2",
        "0.2.0",
        "extern module erlang { function round(x: float): int; }\n\
         struct Item(name: string, euros: float) {\n\
             migrate 0.1 to 0.2 {\n\
                 upgrade euros(cents: int): float { return cents / 100.0; }\n\
                 downgrade cents(euros: float): int { return erlang.round(euros * 100.0); }\n\
             }\n\
         }\n\
         struct Box(item: Item, n: int) { }\n\
         server Wallet(boxes: list<Box> = []) {\n\
             export call euros(w: Wallet): list<float> { return List.map(w.boxes, (b) -> b.item.euros); }\n\
         }\n\
         module Main { export function go(): server<Wallet> { return Wallet.start_detached(); } }\n",
    );
    let load = |path: &Path| {
        format!(
            "code:add_patha(\"{}\"), [begin code:purge(M), {{module, M}} = code:load_file(M) end || M <- ['Potion.Item', 'Potion.Box', 'Potion.Wallet']]",
            path.display()
        )
    };
    let script = format!(
        "code:add_patha(\"{v1}\"), P = 'Potion.Main':go(), ok = 'Potion.Wallet':add(P, 250), \
         ok = sys:suspend(P), code:del_path(\"{v1}\"), {up}, \
         io:format(\"~p~n\", [sys:change_code(P, 'Potion.Wallet', \"0.1.0\", {{potion, <<\"0.1.0\">>, <<\"0.2.0\">>}})]), \
         ok = sys:resume(P), io:format(\"~p~n\", [catch 'Potion.Wallet':euros(P)]), \
         ok = sys:suspend(P), \
         {{ok, Down}} = 'Potion.migrate@':convert('Potion.Wallet', down, <<\"0.2.0\">>, <<\"0.1.0\">>, sys:get_state(P), keep), \
         sys:replace_state(P, fun(_) -> Down end), \
         code:del_path(\"{v2}\"), {down}, \
         io:format(\"~p~n\", [sys:change_code(P, 'Potion.Wallet', undefined, {{potion, <<\"0.1.0\">>, <<\"0.1.0\">>}})]), \
         ok = sys:resume(P), io:format(\"~w~n\", [catch 'Potion.Wallet':cents(P)]), \
         #'Potion.Wallet':'Wallet'{{boxes = [#'Potion.Box':'Box'{{item = I}}]}} = sys:get_state(P), \
         io:format(\"~w~n\", [records:get_field_names(I)]), \
         halt()",
        v1 = v1.display(),
        v2 = v2.display(),
        up = load(&v2),
        down = load(&v1),
    );
    let o = Command::new("erl").args(["-noshell", "-eval", &script]).output().unwrap();
    let out = String::from_utf8_lossy(&o.stdout).to_string();
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines, ["ok", "[2.5]", "ok", "[250]", "[name,cents]"], "{out}{}", String::from_utf8_lossy(&o.stderr));
    // Only a module with blocks has a table of them.
    let script = format!(
        "code:add_patha(\"{}\"), io:format(\"~w\", [[begin code:ensure_loaded(M), erlang:function_exported(M, '$potion_migrations', 0) end || M <- ['Potion.Item', 'Potion.Box', 'Potion.Wallet']]]), halt()",
        v2.display()
    );
    let o = Command::new("erl").args(["-noshell", "-eval", &script]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&o.stdout), "[true,false,false]");
}

#[test]
fn migrate_block_params_come_from_the_older_state() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let root = out_dir("migrate_params");
    // 0.1: Cart(cents); 0.2: owner: atom is new; 0.3: owner became a string.
    let build = |dir: &str, owner_block: &str| -> PathBuf {
        let d = root.join(dir);
        std::fs::create_dir_all(d.join("src")).unwrap();
        std::fs::write(d.join("potion.toml"), "[project]\nname = \"shop\"\nversion = \"0.3.0\"\n").unwrap();
        std::fs::write(
            d.join("src/cart.potion"),
            format!(
                "extern module erlang {{ function atom_to_binary(a: atom): string; }}\n\
                 server Cart(cents: int = 0, owner: string = \"guest\") {{\n\
                     migrate 0.1 to 0.2 {{ {owner_block} }}\n\
                     migrate 0.2 to 0.3 {{ upgrade owner(owner: atom): string {{ return erlang.atom_to_binary(owner); }} }}\n\
                     export call owner(c: Cart): string {{ return c.owner; }}\n\
                 }}\n"
            ),
        )
        .unwrap();
        let o = Command::new(env!("CARGO_BIN_EXE_potion")).arg("build").current_dir(&d).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        d.join("_build")
    };
    // A state of 0.1, which 0.3 code cannot make as a record: as migrations
    // see a struct value, a map of its fields with its module.
    let script = |ebin: &Path| {
        let script = format!(
            "code:add_patha(\"{}\"), \
             S1 = #{{'$potion_struct' => 'Potion.Cart', cents => 5}}, \
             Old = #{{'Potion.Cart' => {{<<\"0.1.0\">>, [{{cents, {{default, 0}}, <<\"int\">>}}]}}}}, \
             io:format(\"~p~n\", ['Potion.migrate@':plan('Potion.Cart', up, <<\"0.1.0\">>, <<\"0.3.0\">>, Old, S1)]), \
             io:format(\"~p~n\", ['Potion.migrate@':convert('Potion.Cart', up, <<\"0.1.0\">>, <<\"0.3.0\">>, S1, own)]), \
             halt()",
            ebin.display()
        );
        let o = Command::new("erl").args(["-noshell", "-eval", &script]).output().unwrap();
        String::from_utf8_lossy(&o.stdout).to_string()
    };
    // No block makes `owner` from a 0.1 state: the 0.2 to 0.3 block has
    // nothing to take, and the plan says so.
    let out = script(&build("without", ""));
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.first().copied(), Some("{restart,{'Potion.Cart',{missing_field,owner}}}"), "{out}");
    assert!(lines[1].contains("{missing_field,owner}"), "{out}");
    // The block of the version that added the field gives its value with no
    // parameters: the later block takes it.
    let out = script(&build("with", "upgrade owner(): atom { return #guest; }"));
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.first().copied(), Some("ok"), "{out}");
    assert!(lines[1].starts_with("{ok,#'Potion.Cart':'Cart'{") && lines[1].contains("owner = <<\"guest\">>"), "{out}");
}

/// Builds `files` with `options`, NIFs included unless `no_nif`.
fn build_bodies(files: &[(&str, &str)], options: &potion::Options, dir: &Path) -> Vec<potion::CompileOutput> {
    let sources = files.iter().map(|(n, t)| (PathBuf::from(n), t.to_string())).collect();
    let outs = potion::compile_sources_with(sources, &[], options).unwrap_or_else(|e| panic!("{}", e.render()));
    for out in &outs {
        let forms = potion::write_forms(out, dir).unwrap();
        potion::erlc(&forms, dir).unwrap();
        if !options.no_nif && out.rust.is_some() {
            build_nif(out, dir);
        }
    }
    outs
}

/// Runs `script` (Erlang, ending without `halt()`), returning its output.
fn erl_output(dir: &Path, script: &str) -> String {
    let output = Command::new("erl")
        .args(["-noshell", "-pa"])
        .arg(dir)
        .args(["-eval", &format!("{script}, timer:sleep(100), halt(0).")])
        .output()
        .unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success(), "erl failed for `{script}`:\n{text}");
    text
}

#[test]
fn rust_bodies() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // The example: the same results with Rust and with the bodies.
    for mode in ALL_MODES {
        let dir = out_dir(&format!("rust-bodies-{mode:?}"));
        build_with("RustBodies.potion", &read_example("RustBodies.potion"), &dir, mode);
        assert_erlang(&dir, &[&mode.probe("RustBodies"), "'Potion.RustBodies':demo() =:= {5.0, 5.0}"]);
    }
    let no_nif = potion::Options { no_nif: true, beam_fallback: true, ..Default::default() };
    let dir = out_dir("rust-bodies-no-nif");
    let outs = build_bodies(&[("RustBodies.potion", &read_example("RustBodies.potion"))], &no_nif, &dir);
    let mut used: Vec<String> = outs.iter().flat_map(|o| o.bodies.clone()).collect();
    used.sort();
    assert_eq!(used, ["F64.hypot", "F64.sqrt"]);
    assert_erlang(&dir, &["not 'Potion.RustBodies':'$potion_native'()", "'Potion.RustBodies':demo() =:= {5.0, 5.0}"]);

    // Rust and the body give different results on purpose; `geo` (a Rust
    // file of the "project") panics on a negative area.
    let rs = std::env::temp_dir().join(format!("potion-test-geo-{}.rs", std::process::id()));
    std::fs::write(&rs, "pub fn side(area: f64) -> f64 { if area < 0.0 { panic!(\"negative area\") } area.sqrt() }\n").unwrap();
    let tell = "extern rust module f64 as F64 {\n\
                    pure function sqrt(x: float): float { return 0.0 - 1.0; }\n\
                }\n\
                extern rust module geo as Geo {\n\
                    pure function side(area: float): float { return 0.0; }\n\
                }\n\
                extern rust module nowhere as Nowhere {\n\
                    pure function twice(x: float): float { return x * 2.0; }\n\
                }\n\
                module Tell {\n\
                    export pure function root(x: float): float { return F64.sqrt(x); }\n\
                    export pure function side(a: float): float { return Geo.side(a); }\n\
                    export pure function twice(x: float): float { return Nowhere.twice(x); }\n\
                    export pure function plain(x: int64): int64 { return x + 1; }\n\
                    export function boxed(x: float): (float,) { return (F64.sqrt(x),); }\n\
                }\n";
    let rust = potion::RustSetup { modules: vec![("geo".into(), rs.clone())], ..Default::default() };
    let panicked = "(try 'Potion.Tell':side(-1.0) catch error:{rust_panic, <<\"negative area\">>} -> raised end) =:= raised";
    // Rust while the NIF is loaded, with or without `beam_fallback`; the
    // module that is not found uses its body in the NIF too.
    for fallback in [false, true] {
        let dir = out_dir(&format!("rust-bodies-tell-{fallback}"));
        let options = potion::Options { beam_fallback: fallback, rust: rust.clone(), ..Default::default() };
        let outs = build_bodies(&[("Tell.potion", tell)], &options, &dir);
        let warnings: Vec<String> = outs.iter().flat_map(|o| o.warnings.iter().map(|w| w.message.clone())).collect();
        assert_eq!(warnings, ["Rust module `nowhere` not found; `twice` uses its Potion body"]);
        assert_erlang(
            &dir,
            &[
                "'Potion.Tell':'$potion_native'()",
                "'Potion.Tell':root(4.0) =:= 2.0",
                "'Potion.Tell':boxed(9.0) =:= {3.0}",
                "'Potion.Tell':side(4.0) =:= 2.0",
                panicked,
                "'Potion.Tell':twice(1.5) =:= 3.0",
                "'Potion.Tell':plain(1) =:= 2",
            ],
        );
        if fallback {
            // The NIF is not there: the BEAM copies, with the bodies, and one
            // log line.
            for so in std::fs::read_dir(&dir).unwrap().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "so")) {
                std::fs::remove_file(so.path()).unwrap();
            }
            let text = erl_output(
                &dir,
                "true = not 'Potion.Tell':'$potion_native'(), -1.0 = 'Potion.Tell':root(4.0), 0.0 = 'Potion.Tell':side(-1.0), \
                 {-1.0} = 'Potion.Tell':boxed(9.0), 2 = 'Potion.Tell':plain(1)",
            );
            assert_eq!(text.matches("the native code did not load").count(), 1, "{text}");
        }
    }
    // `no_nif`: every body, and no log line.
    let dir = out_dir("rust-bodies-tell-no-nif");
    build_bodies(&[("Tell.potion", tell)], &potion::Options { rust: rust.clone(), ..no_nif.clone() }, &dir);
    let text = erl_output(&dir, "true, -1.0 = 'Potion.Tell':root(4.0), 0.0 = 'Potion.Tell':side(-1.0), 3.0 = 'Potion.Tell':twice(1.5)");
    assert!(!text.contains("did not load"), "{text}");
    let _ = std::fs::remove_file(&rs);

    // Errors.
    let err = |src: &str, options: &potion::Options| compile_error(&[("Bad.potion", src)], options);
    let bare = "extern rust module f64 as F64 {\n  pure function sqrt(x: float): float;\n}\n\
                module Bad {\n  export pure function f(x: float): float { return F64.sqrt(x); }\n}\n";
    let e = err(bare, &no_nif);
    assert!(e.contains("`f64::sqrt` is a Rust function, which runs only in the NIF, and `no_nif` (`--no-nif`) is on: give it a Potion body"), "{e}");
    let fallback = potion::Options { beam_fallback: true, ..Default::default() };
    let e = err(bare, &fallback);
    assert!(e.contains("`beam_fallback` (`--beam-fallback`) is on") && e.contains("give it a Potion body"), "{e}");
    let e = err(&bare.replace("f64 as F64", "nowhere as F64").replace("f64::", "nowhere::"), &potion::Options::default());
    assert!(e.contains("unknown Rust crate `nowhere`") && e.contains("or give it a Potion body"), "{e}");
    // Never called: fine.
    let unused = bare.replace("export pure function f(x: float): float { return F64.sqrt(x); }", "export function g(): int { return 1; }");
    let dir = out_dir("rust-bodies-unused");
    build_bodies(&[("Bad.potion", &unused)], &no_nif, &dir);
    let e = err(
        "extern rust module f64 as F64 {\n  pure function sqrt(x: float): float { return helper(x); }\n}\nmodule Bad { }\n",
        &potion::Options::default(),
    );
    assert!(e.contains("`helper` is not a function of this extern block"), "{e}");
    let e = err("extern module math {\n  function sqrt(x: float): float { return x; }\n}\nmodule Bad { }\n", &potion::Options::default());
    assert!(e.contains("only functions of an `extern rust module` may have a Potion body"), "{e}");
    // A body follows the rules of pure functions, even when nothing calls it.
    let e = err(
        "extern rust module f64 as F64 {\n  pure function sqrt(x: float): float { return \"no\"; }\n}\nmodule Bad { }\n",
        &potion::Options::default(),
    );
    assert!(e.contains("string"), "{e}");
}

#[test]
fn counting_loops() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("counting");
    let outs = build_bodies(&[("Counting.potion", &read_example("Counting.potion"))], &potion::Options::default(), &dir);
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    assert_erlang(
        &dir,
        &["'Potion.Counting':demo() =:= {[1,3,6,10], [1,3,7,9], [{1,0},{2,0},{2,1}], 12, [3,7,5], 299, [3,2,1], [10,20,30]}"],
    );
    // Assignments to `let` names in nested blocks and inner loops; an outer
    // name of the same spelling is left alone; the counter's scope ends with
    // its loop; `while (let ...)` names come fresh each round.
    let cases = "module C {\n\
        export function nested(xs: list<int>): list<int> {\n\
            let out: list<int> = [];\n\
            for (let n in xs) {\n\
                if (n < 0) { n = 0; }\n\
                for (const k in [1, 2]) { if (k == 2) { n += 1; } }\n\
                out = [...out, n];\n\
            }\n\
            return out;\n\
        }\n\
        export function shadowed(): (int, int) {\n\
            let n = 100;\n\
            let i = 7;\n\
            let seen = 0;\n\
            for (let n in [1, 2]) { n *= 10; seen += n; }\n\
            for (let i = 0; i < 3; i++) { seen += i; }\n\
            i++;\n\
            n--;\n\
            return (n + i, seen);\n\
        }\n\
        export function rounds(): list<int> {\n\
            let rest = [1, 2, 3];\n\
            let out: list<int> = [];\n\
            while (let [x, ...more] = rest) {\n\
                x += 10;\n\
                if (x == 12) { x = 0; }\n\
                out = [...out, x];\n\
                rest = more;\n\
            }\n\
            return out;\n\
        }\n\
        export function counter_body(): list<int> {\n\
            let out: list<int> = [];\n\
            for (let i = 0; i < 10; i++) {\n\
                out = [...out, i];\n\
                i += 2;\n\
                if (i > 6) { break; }\n\
            }\n\
            return out;\n\
        }\n\
        export function counter_return(): int {\n\
            for (let i = 1; true; i *= 2) {\n\
                if (i > 50) { return i; }\n\
            }\n\
        }\n\
        export function else_if(o: Option<int>, xs: list<int>): int {\n\
            if (const (#ok, n) = o) { return n; } else if (let [a, ..._] = xs) { a -= 1; return a; } else if (List.length(xs) == 0) { return -1; }\n\
            return -2;\n\
        }\n\
        export function tuple_match(a: int, b: int): int { return match (a, b) { (0, y) -> y, (x, _) -> x }; }\n\
    }\n";
    let dir2 = out_dir("counting_cases");
    let outs = build_bodies(&[("C.potion", cases)], &potion::Options::default(), &dir2);
    let others: Vec<_> = outs.iter().flat_map(|o| &o.warnings).filter(|w| !w.message.contains("in a loop copies the whole list")).collect();
    assert!(others.is_empty(), "{others:?}");
    assert_erlang(
        &dir2,
        &[
            "'Potion.C':nested([3, -4]) =:= [4, 1]",
            "'Potion.C':shadowed() =:= {107, 33}",
            "'Potion.C':rounds() =:= [11, 0, 13]",
            "'Potion.C':counter_body() =:= [0, 3, 6]",
            "'Potion.C':counter_return() =:= 64",
            "'Potion.C':else_if({ok, 5}, []) =:= 5",
            "'Potion.C':else_if(none, [3]) =:= 2",
            "'Potion.C':else_if(none, []) =:= -1",
            "'Potion.C':tuple_match(0, 9) =:= 9",
            "'Potion.C':tuple_match(4, 9) =:= 4",
        ],
    );

    // The warning for a `let` never assigned.
    let warned = |src: &str| -> Vec<String> {
        let module = potion::check_file(std::path::Path::new("U.potion"), src, &[]).unwrap_or_else(|e| panic!("{}", e.message));
        potion::typecheck::warnings(&module).into_iter().map(|w| w.message).filter(|m| m.contains("reassigned")).collect()
    };
    let w = warned(
        "module U { export function f(t: (int, int), o: Option<int>, xs: list<int>): int {\n\
            let file = 1;\n\
            let (a, b) = t;\n\
            let (c, d) = t;\n\
            c = 2;\n\
            if (let (#ok, n) = o) { return n; }\n\
            while (let [x, ...more] = xs) { return x; }\n\
            for (let y in xs) { return y; }\n\
            for (let i = 0; i < 2; i++) { }\n\
            let g = (p: int) -> { let q = p; return q; };\n\
            return file + a + b + c + d + g(1);\n\
        } }",
    );
    assert_eq!(
        w,
        [
            "`file` is never reassigned, use `const`",
            "none of `a`, `b` is ever reassigned, use `const`",
            "`n` is never reassigned, use `const`",
            "none of `x`, `more` is ever reassigned, use `const`",
            "`y` is never reassigned, use `const`",
            "`q` is never reassigned, use `const`",
            "`g` is never reassigned, use `const`",
        ]
    );
    // Parameters, and `let`s that are assigned, give none.
    assert!(warned("module U { export function f(n: int, (a, b): (int, int)): int { let m = 0; m += n; return m + a + b; } }").is_empty());

    // Errors.
    let cases: &[(&str, &str)] = &[
        ("if x > 0 { }", "the condition of `if` goes in parentheses: `if (x > 0) { ... }`"),
        ("if (x > 0) { } else if x < 0 { }", "the condition of `if` goes in parentheses"),
        ("if let (#ok, a) = o { }", "the pattern of `if` goes in parentheses: `if (const (#ok, x) = value) { ... }`"),
        ("while x > 0 { }", "the condition of `while` goes in parentheses: `while (x > 0) { ... }`"),
        ("while let [a, ..._] = xs { }", "the pattern of `while` goes in parentheses"),
        ("if (x > 0) || (x < -5) { }", "`{` after `if (...)`: the parentheses hold the whole head"),
        ("let y = match x { _ -> 1 };", "the value of `match` goes in parentheses: `match (x) { ... }`"),
        ("let y = match (x) + 1 { _ -> 1 };", "`{` after `match (...)`"),
        ("for n in xs { }", "the head of `for` goes in parentheses: `for (const x in xs) { ... }`"),
        ("for (n in xs) { }", "`for` declares its names with `const` (or `let`, to assign them in the body): `for (const n in ...)`"),
        ("for (const n in xs, let m in xs) { }", "one `const` or `let` covers all the sources"),
        ("for (const n in xs) { n = 1; }", "`n` is a `const` and cannot be assigned"),
        ("for (;;) { }", "a `for` of three parts needs all three"),
        ("for (let i = 0; ; i++) { }", "a `for` of three parts needs all three"),
        ("for (let i = 0; i < 3; ) { }", "a `for` of three parts needs all three"),
        ("for (const i = 0; i < 3; i++) { }", "the counter of `for (...; ...; ...)` changes, so it is declared with `let`"),
        ("for (let i = 0; i < 3; f(i)) { }", "the step of `for` assigns a variable"),
        ("for (let i = 0; i < 3; i++) { } x = i;", "unknown variable `i`"),
        ("for (let i = 0; g()?; i++) { }", "`?` cannot be used in the head of a `for` or `while`"),
        ("let ys = [for n in xs -> n];", "a comprehension is written without `for`, with `->` before what it makes"),
        ("let m = {for n in xs -> [n]: 1};", "`{(k, v) in m -> [k]: v * 2}`"),
        ("let ys = [const n in xs -> n];", "a comprehension declares its names without `const` or `let`"),
        ("let ys = [n in xs -> n]; for (const z in [n2 in ys -> n2]) { z = 1; }", "`z` is a `const`"),
        ("let a = x++;", "`x++` gives no value: write it as a statement of its own, `x++;`"),
        ("let a = x += 1;", "`+=` gives no value"),
        ("f(x--);", "`x--` gives no value"),
        ("const c = 1; c += 1;", "`c` is a `const` and cannot be assigned"),
        ("let s = \"a\"; s *= 2;", "operator `*`"),
        ("match (o) { (#ok, v) -> { v = 1; }, _ -> {} }", "`v` is bound by a pattern and cannot be assigned"),
    ];
    for (body, expected) in cases {
        let src = format!(
            "struct Point(x: int) {{ }}\nmodule U {{ function f(x: int, xs: list<int>, o: Option<int>) {{ }} function g(): Result<bool, string> {{ return (#ok, true); }}\n export function h(x: int, xs: list<int>, o: Option<int>): Result<int, string> {{ {body} return (#ok, 1); }} }}"
        );
        let message = compile_error(&[("U.potion", &src)], &potion::Options::default());
        assert!(message.contains(expected), "{body}: {message}");
    }
}

#[test]
fn field_and_key_assignment() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("updates");
    let outs = build_bodies(&[("Updates.potion", &read_example("Updates.potion"))], &potion::Options::default(), &dir);
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    assert_erlang(
        &dir,
        &[
            "records:get(age, element(1, 'Potion.Updates':demo())) =:= 10",
            "begin #'Potion.Order':'Order'{user = #'Potion.User':'User'{age = 37}, lines = L} = 'Potion.Updates':order(), L =:= #{<<\"tea\">> => 6, <<\"cake\">> => 1} end",
            "'Potion.Updates':copies() =:= {36, 40}",
            "'Potion.Updates':totals([{<<\"tea\">>, 2}, {<<\"cake\">>, 1}, {<<\"tea\">>, 3}]) =:= #{<<\"tea\">> => 5, <<\"cake\">> => 1}",
            "element(5, 'Potion.Updates':demo()) =:= {2, 1}",
        ],
    );
    // Keys are taken once, left to right; reads along the path raise for a
    // missing key; `=` adds one; a step of `for`.
    let cases = "extern module erlang {\n\
            function put(k: atom, v: int): void;\n\
            function get(k: atom): int;\n\
        }\n\
        struct P(n: int, m: map<string, int>) { }\n\
        module C {\n\
        function tick(k: string): string { erlang.put(#ticks, erlang.get(#ticks) + 1); return k; }\n\
        export function once(): (map<string, int>, int) {\n\
            erlang.put(#ticks, 0);\n\
            let m = {\"a\": 1};\n\
            unchecked m[tick(\"a\")] += 10;\n\
            m[tick(\"b\")] = 5;\n\
            return (m, erlang.get(#ticks));\n\
        }\n\
        export function missing(): map<string, int> { let m = {\"a\": 1}; unchecked m[\"b\"] += 1; return m; }\n\
        export function missing_mid(): map<string, map<string, int>> { let m = {\"x\": {\"y\": 1}}; unchecked m[\"a\"][\"b\"] = 1; return m; }\n\
        export function deep(): map<string, map<string, int>> { let m = {\"x\": {\"y\": 1}}; m[\"x\"][\"z\"] = 2; m[\"x\"][\"y\"]--; return m; }\n\
        export function step(): int {\n\
            let n = 0;\n\
            for (let p = P(n: 0, m: {}); p.n < 4; p.n += 2) { n += p.n; p.m[\"seen\"] = p.n; }\n\
            return n;\n\
        }\n\
        export function ops(): P {\n\
            let p = P(n: 10, m: {\"k\": 2});\n\
            p.n -= 4; p.n *= 3; p.n /= 2; p.n++; p.n--;\n\
            unchecked p.m[\"k\"] *= 5;\n\
            return p;\n\
        }\n\
    }\n";
    let dir2 = out_dir("updates_cases");
    let outs = build_bodies(&[("C.potion", cases)], &potion::Options::default(), &dir2);
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    assert_erlang(
        &dir2,
        &[
            "'Potion.C':once() =:= {#{<<\"a\">> => 11, <<\"b\">> => 5}, 2}",
            "try 'Potion.C':missing() catch error:{badkey, <<\"b\">>} -> true end",
            "try 'Potion.C':missing_mid() catch error:{badkey, <<\"a\">>} -> true end",
            "'Potion.C':deep() =:= #{<<\"x\">> => #{<<\"y\">> => 0, <<\"z\">> => 2}}",
            "'Potion.C':step() =:= 2",
            "begin #'Potion.P':'P'{n = 9, m = #{<<\"k\">> := 10}} = 'Potion.C':ops(), true end",
        ],
    );

    // Warnings: a change nothing reads, and a `call` that keeps its state.
    let warned = |src: &str| -> Vec<(String, usize)> {
        let module = potion::check_file(std::path::Path::new("U.potion"), src, &[]).unwrap_or_else(|e| panic!("{}", e.message));
        potion::typecheck::warnings(&module).into_iter().filter(|w| w.message.contains("change") || w.message.contains("reply")).map(|w| (w.message, w.span.line)).collect()
    };
    let w = warned(
        "struct U(age: int) { }\n\
        module M { export function f(us: list<U>, p: U): int {\n\
            for (let u in us) { u.age += 1; }\n\
            let t = 0;\n\
            for (let u in us) { u.age += 1; t += u.age; }\n\
            let v = U(age: 1);\n\
            while (v.age < 10) { v.age += 1; }\n\
            let w = U(age: 1);\n\
            for (const k in [1, 2]) { w.age += k; }\n\
            let z = U(age: 1);\n\
            if (t > 3) { z.age = 2; }\n\
            let q = U(age: 1);\n\
            q.age = 5;\n\
            q.age = 6;\n\
            let r = U(age: 1);\n\
            const g = (x: int) -> { let y = U(age: x); y.age = 2; return 0; };\n\
            p.age = 3;\n\
            return t + w.age + g(1) + r.age;\n\
        } }",
    );
    let lost = |n: &str| format!("`{n}` is a copy and nothing reads it after this, so the change is lost");
    assert_eq!(w, [(lost("u"), 3), (lost("z"), 11), (lost("q"), 14), (lost("y"), 16), (lost("p"), 17)]);
    let w = warned(
        "server Counter(count: int = 0) {\n\
            export call bump(state: Counter, by: int): int {\n\
                state.count += by;\n\
                return state.count;\n\
            }\n\
            export call ok(state: Counter): (int, Counter) { state.count++; return (state.count, state); }\n\
            export cast put(state: Counter): Counter { state.count = 1; return state; }\n\
        }",
    );
    assert_eq!(
        w,
        [(
            "`bump` returns only its reply, so assigning `state` does not change the server's state: return the new state too, with the type `(int, Counter)` and `return (..., state);`".to_string(),
            3
        )]
    );

    // Errors.
    let cases: &[(&str, &str)] = &[
        ("const ada = User(age: 1); ada.age += 1;", "`ada` is a `const` and cannot be assigned"),
        ("let u = User(age: 1); u.agee = 2;", "struct `User` has no field or function `agee`"),
        ("let u = User(age: 1); u.age = \"x\";", "expected `int`, found `string`"),
        ("let u = User(age: 1); u[\"age\"] = 2;", "replaces fields by name"),
        ("let xs = [1, 2]; xs[0] = 3;", "a list is not changed at a position"),
        ("let xs = [1, 2]; xs[0] += 3;", "a list is not changed at a position"),
        ("let v = either(); v.age = 2;", "take the value apart with `match` first"),
        ("find().age = 5;", "the part assigned must be reached from a variable"),
        ("(1 + 2) = 3;", "only a variable, or a field or key of one, can be assigned"),
        ("let u = User(age: 1); const f = () -> { u.age = 2; };", "a lambda cannot assign `u`, a variable from outside it"),
        ("let u = User(age: 1); const f = () -> u.age; u.age = 3;", "`u` is assigned, so this lambda must say which value it reads: `u as const`"),
        ("let u = User(age: 1); const a = u.age++;", "`u.age++` gives no value: write it as a statement of its own, `u.age++;`"),
        ("let m = {\"a\": 1}; f(m[\"a\"] += 1);", "`+=` gives no value"),
        ("match (o) { (#ok, u) -> { u.age = 1; }, _ -> {} }", "`u` is bound by a pattern and cannot be assigned"),
        ("for (const u in [User(age: 1)]) { u.age = 1; }", "`u` is a `const` and cannot be assigned"),
        ("for (let i = 0; i < 3; find().age++) { }", "the part assigned must be reached from a variable"),
    ];
    for (body, expected) in cases {
        let src = format!(
            "struct User(age: int) {{ }}\nstruct Other(id: int) {{ }}\nmodule U {{ function f(x: int) {{ }} function find(): User {{ return User(age: 1); }} function either(): User | Other {{ return Other(1); }}\n export function h(o: Option<User>) {{ {body} }} }}"
        );
        let message = compile_error(&[("U.potion", &src)], &potion::Options::default());
        assert!(message.contains(expected), "{body}: {message}");
    }
}

#[test]
fn defer_cleanup() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("defer");
    let outs = build_bodies(&[("Defer.potion", &read_example("Defer.potion"))], &potion::Options::default(), &dir);
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    assert_erlang(
        &dir,
        &["'Potion.Defer':demo() =:= {{ok, 42}, {error, <<\"not a number: tea\">>}, {error, <<\"no path\">>}, 2, 3, {error, {error, <<\"something broke\">>}}, \
            [<<\"open 21\">>, <<\"close 21\">>, <<\"open tea\">>, <<\"close tea\">>, <<\"open 1\">>, <<\"close 1\">>, <<\"round done\">>, \
             <<\"open 2\">>, <<\"close 2\">>, <<\"round done\">>, <<\"open stop\">>, <<\"close stop\">>, <<\"round done\">>, \
             <<\"second, step 2\">>, <<\"first, step 1\">>, <<\"cleaned up after the error\">>]}"],
    );
    let cases = "extern module erlang {\n\
            function put(k: atom, v: list<string>): void;\n\
            function get(k: atom): list<string>;\n\
        }\n\
        server Box(owner: pid<#cleaned>, n: int = 0) {\n\
            export call bump(state: Box): (int, Box) {\n\
                const owner = state.owner;\n\
                defer send(owner, #cleaned);\n\
                state.n++;\n\
                return (state.n, state);\n\
            }\n\
        }\n\
        module C {\n\
        function log(s: string) { erlang.put(#log, [...erlang.get(#log), s]); }\n\
        function logged(): list<string> { const l = erlang.get(#log); erlang.put(#log, []); return l; }\n\
        export function loops(): (int, list<string>) {\n\
            erlang.put(#log, []);\n\
            let total = 0;\n\
            outer: for (const row in [[1, 2, 3], [4, 5], [6]]) {\n\
                defer log(\"row\");\n\
                for (const x in row) {\n\
                    defer log(\"x${x}\");\n\
                    if (x == 2) { continue; }\n\
                    if (x == 5) { continue outer; }\n\
                    if (x == 6) { break outer; }\n\
                    total += x;\n\
                }\n\
                total += 100;\n\
            }\n\
            return (total, logged());\n\
        }\n\
        export function counting(): (int, list<string>) {\n\
            erlang.put(#log, []);\n\
            let sum = 0;\n\
            for (let i = 0; i < 5; i++) {\n\
                defer log(\"end ${i}\");\n\
                if (i == 1) { continue; }\n\
                if (i == 3) { break; }\n\
                sum += i;\n\
            }\n\
            let k = 0;\n\
            while (k < 2) {\n\
                defer log(\"w${k as const}\");\n\
                k++;\n\
            }\n\
            return (sum + k, logged());\n\
        }\n\
        export function out_of_block(c: bool): (int, list<string>) {\n\
            erlang.put(#log, []);\n\
            let t = 0;\n\
            if (c) {\n\
                defer log(\"if\");\n\
                t = 5;\n\
                if (t > 1) { defer log(\"inner\"); t += 1; }\n\
                t *= 2;\n\
            }\n\
            t += 1;\n\
            return (t, logged());\n\
        }\n\
        export function value(): (int, list<string>) {\n\
            erlang.put(#log, []);\n\
            const v = compute();\n\
            return (v, logged());\n\
        }\n\
        function compute(): int {\n\
            let n = 10;\n\
            defer log(\"n=${n as const}\");\n\
            n = 20;\n\
            return n + 1;\n\
        }\n\
        export function raises(): list<string> {\n\
            erlang.put(#log, []);\n\
            const r = try boom();\n\
            const tag = match (r) { (#error, (_, text)) -> text, _ -> \"none\" };\n\
            return [...logged(), tag];\n\
        }\n\
        function boom(): int {\n\
            defer log(\"a\");\n\
            defer { log(\"b\"); raise \"cleanup failed\"; }\n\
            raise \"first\";\n\
        }\n\
        export function in_lambda(): (int, list<string>) {\n\
            erlang.put(#log, []);\n\
            const f = (x: int) -> { defer log(\"lambda\"); return x * 2; };\n\
            const v = f(4);\n\
            log(\"after\");\n\
            return (v, logged());\n\
        }\n\
        export function void_end() {\n\
            defer log(\"void\");\n\
            log(\"body\");\n\
        }\n\
        export function server(): (int, bool) receives #cleaned {\n\
            const b = Box.start(owner: self());\n\
            const n = b.bump();\n\
            // The cleanup ran before the reply was sent.\n\
            const first = receive { #cleaned -> true, after 0 -> false };\n\
            return (n, first);\n\
        }\n\
        export function many(n: int): int {\n\
            let t = 0;\n\
            for (const i in 1..n) { defer t2(); t += i; }\n\
            return t;\n\
        }\n\
        function t2() { }\n\
    }\n";
    let dir2 = out_dir("defer_cases");
    let outs = build_bodies(&[("C.potion", cases)], &potion::Options::default(), &dir2);
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    assert_erlang(
        &dir2,
        &[
            "'Potion.C':loops() =:= {108, [<<\"x1\">>,<<\"x2\">>,<<\"x3\">>,<<\"row\">>,<<\"x4\">>,<<\"x5\">>,<<\"row\">>,<<\"x6\">>,<<\"row\">>]}",
            "'Potion.C':counting() =:= {4, [<<\"end 0\">>,<<\"end 1\">>,<<\"end 2\">>,<<\"end 3\">>,<<\"w0\">>,<<\"w1\">>]}",
            "'Potion.C':out_of_block(true) =:= {13, [<<\"inner\">>, <<\"if\">>]}",
            "'Potion.C':out_of_block(false) =:= {1, []}",
            "'Potion.C':value() =:= {21, [<<\"n=10\">>]}",
            "'Potion.C':raises() =:= [<<\"b\">>, <<\"a\">>, <<\"cleanup failed\">>]",
            "'Potion.C':in_lambda() =:= {8, [<<\"lambda\">>, <<\"after\">>]}",
            "begin erlang:put(log, []), ok = 'Potion.C':void_end(), erlang:get(log) =:= [<<\"body\">>, <<\"void\">>] end",
            "'Potion.C':server() =:= {1, true}",
            // Rounds stay in constant stack.
            "'Potion.C':many(1000000) =:= 500000500000",
        ],
    );

    // Errors.
    let cases: &[(&str, &str)] = &[
        ("defer { return; }", "`return` cannot be used in `defer`"),
        ("defer f(g()?);", "`?` cannot be used in `defer`"),
        ("for (const x in [1]) { defer { break; } f(1); }", "`break` cannot leave a `defer` for a loop around it"),
        ("for (const x in [1]) { defer { continue; } f(1); }", "`continue` cannot leave a `defer`"),
        ("let n = 1; defer f(n); n = 2;", "`n` is assigned, so this `defer` must say which value it uses: `n as const`"),
        ("let n = 1; defer { n = 2; } f(1);", "a `defer` cannot assign `n`, a variable from outside it"),
        ("let u = U(a: 1); defer { u.a = 2; } f(1);", "a `defer` cannot assign `u`"),
        ("let m = {\"a\": 1}; defer { m[\"a\"] += 1; } f(1);", "a `defer` cannot assign `m`"),
        ("defer x;", "`defer` takes a call or a block"),
        ("defer U(a: 1).a;", "`defer` takes a call or a block"),
    ];
    for (body, expected) in cases {
        let src = format!(
            "struct U(a: int);\nmodule Q {{ function f(x: int) {{ }} function g(): Result<int, string> {{ return (#ok, 1); }}\n export function h(x: int) {{ {body} }} }}"
        );
        let message = compile_error(&[("Q.potion", &src)], &potion::Options::default());
        assert!(message.contains(expected), "{body}: {message}");
    }
    let src = "module Q { pure function p(x: int64): int64 { defer { const y = x; } return x; } }";
    let message = compile_error(&[("Q.potion", src)], &potion::Options::default());
    assert!(message.contains("cannot use `defer` in a pure function yet"), "{message}");

    // Fine, with no warning: `defer` as a name, `try` and a pipe, `self()`.
    let ok = "module Q { function f(x: int) { } function g(x: int): int { return x; }\n\
        export function h(x: int) receives int {\n\
            const defer = 3; f(defer);\n\
            defer try f(1);\n\
            defer x |> g() |> f();\n\
            defer { const me = self(); send(me, 1); }\n\
            f(2);\n\
        } }";
    let module = potion::check_file(std::path::Path::new("Q.potion"), ok, &[]).unwrap_or_else(|e| panic!("{}", e.message));
    let w: Vec<String> = potion::typecheck::warnings(&module).into_iter().map(|w| w.message).collect();
    assert!(w.is_empty(), "{w:?}");
    // The last statement of its block.
    let last = "module Q { function f(x: int) { }\n export function h(c: bool) {\n if (c) { defer f(1); }\n f(2);\n } }";
    let module = potion::check_file(std::path::Path::new("Q.potion"), last, &[]).unwrap();
    let w: Vec<(String, usize)> = potion::typecheck::warnings(&module).into_iter().map(|w| (w.message, w.span.line)).collect();
    assert_eq!(
        w,
        [("this `defer` is the last statement of its block, so it runs at once: a `defer` runs when its block ends, so put it before the code it cleans up after".to_string(), 3)]
    );
}

#[test]
fn dates_and_times() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("dates");
    let outs = build_bodies(&[("Dates.potion", &read_example("Dates.potion"))], &potion::Options::default(), &dir);
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    assert_erlang(
        &dir,
        &["'Potion.Dates':demo() =:= {{<<\"2027-01-21\">>, 4}, {ok, {<<\"2026-12-23T09:30:00.000Z\">>, <<\"2026-12-23T12:30:00.000+03:00\">>, <<\"2026-12-23\">>}}, none, {ok, #'Potion.Date':'Date'{year = 2028, month = 2, day = 29}}, 10, true}"],
    );
    let src = r#"module M {
    function text(t: Option<DateTime>): string {
        return match (t) {
            (#ok, v) -> v.to_string(),
            #none -> "none",
        };
    }
    export function all(): list<bool> {
        const d = Date(2024, 2, 28);
        const (#ok, t) = DateTime.parse("2026-12-23T04:44:30.5+03:00") else {
            return [false];
        };
        return [
            t.to_string() == "2026-12-23T01:44:30.500Z", t.to_string_at(180) == "2026-12-23T04:44:30.500+03:00",
            t.to_string_at(-90) == "2026-12-23T00:14:30.500-01:30", t.unix_ms == 1797990270500,
            t.add(Duration(hours: 2, minutes: -4)).to_string() == "2026-12-23T03:40:30.500Z",
            t.date() == Date(2026, 12, 23), t.date_at(-300) == Date(2026, 12, 22), t.date_at(1380) == Date(2026, 12, 24),
            t.diff_ms(DateTime(0)) == t.unix_ms, DateTime(0).to_string() == "1970-01-01T00:00:00.000Z",
            text(DateTime.parse("2026-12-23 01:44:30z")) == "2026-12-23T01:44:30.000Z",
            text(DateTime.parse("2026-12-23t03:44:30.123456+0200")) == "2026-12-23T01:44:30.123Z",
            text(DateTime.parse("2026-12-23T03:44:30-02")) == "2026-12-23T05:44:30.000Z",
            DateTime.parse("2026-13-01T00:00:00Z") == #none, DateTime.parse("2026-02-29T00:00:00Z") == #none,
            DateTime.parse("2026-12-23T24:00:00Z") == #none, DateTime.parse("2026-12-23T01:44:30") == #none,
            DateTime.parse("2026-12-23T01:44:30+03:75") == #none, DateTime.parse("yesterday") == #none,
            DateTime.from(Date(2026, 2, 29), 0, 0, 0) == #none, DateTime.from(Date(2026, 1, 1), 0, 60, 0) == #none,
            text(DateTime.from(Date(2026, 1, 1), 23, 59, 59)) == "2026-01-01T23:59:59.000Z",
            DateTime(0).is_before(DateTime(1)), DateTime(1).is_after(DateTime(0)), !DateTime(1).is_after(DateTime(1)),
            DateTime.now().is_after(t), DateTime.now().local_offset() % 15 == 0,
            d.add_days(1) == Date(2024, 2, 29), d.add_days(2) == Date(2024, 3, 1), d.add_days(-59) == Date(2023, 12, 31),
            Date(2026, 1, 1).diff_days(d) == 673, d.diff_days(Date(2026, 1, 1)) == -673,
            Date(2026, 12, 24).day_of_week() == 4, Date(2026, 12, 27).day_of_week() == 7,
            Date.parse("2026-02-29") == #none, Date.parse("2026-02-28") == (#ok, Date(2026, 2, 28)), Date.parse("2026-2-28") == #none,
            Date.new(2024, 2, 29) == (#ok, Date(2024, 2, 29)), Date.new(2026, 0, 1) == #none,
            Date(5, 1, 2).to_string() == "0005-01-02", Date(2026, 1, 2).is_after(Date(2026, 1, 1)), Date(2025, 12, 31).is_before(Date(2026, 1, 1)),
            Date.today() == DateTime.now().date(),
            Duration(days: 1, hours: 1, minutes: 1, seconds: 1, ms: 1).to_ms() == 90061001, Duration().to_ms() == 0, Duration(minutes: -1).to_ms() == -60000,
        ];
    }
}
"#;
    let dir2 = out_dir("dates_more");
    let outs = build_bodies(&[("M.potion", src)], &potion::Options::default(), &dir2);
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    assert_erlang(&dir2, &["lists:all(fun(X) -> X end, 'Potion.M':all())", "length('Potion.M':all()) =:= 46"]);
    // A program's own `Date` replaces the lib's; the lib's `DateTime` needs that.
    let own = "struct Date(text: string) { export function shout(d: Date): string { return \"${d.text}!\"; } }";
    let user = "module U { export function demo(): string { return Date(\"x\").shout(); } }";
    let dir3 = out_dir("dates_own");
    build_bodies(&[("Date.potion", own), ("U.potion", user)], &potion::Options::default(), &dir3);
    assert_erlang(&dir3, &["'Potion.U':demo() =:= <<\"x!\">>"]);
    let user = "module U { export function demo(): string { return DateTime(0).to_string(); } }";
    let message = compile_error(&[("Date.potion", own), ("U.potion", user)], &potion::Options::default());
    assert!(message.contains("the lib's `DateTime` uses the lib's `Date`, which your `Date`"), "{message}");
}

#[test]
fn type_arguments_after_a_call() {
    // They are the outer call's, though both calls start at one place.
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("type_arguments_after_a_call");
    let src = r#"struct Text(s: string) {
    export function read<T: json>(t: Text): Result<T, string> -> Json.decode<T>(t.s);
}
module M {
    function make<T>(x: T, s: string): Text -> Text(s);
    export function f(): (Result<int, string>, Result<bool, string>, Result<int, string>) ->
        (Text("4").read<int>(), make<string>("a", "true").read<bool>(), make(1, "5").read<int>());
}
"#;
    build_bodies(&[("M.potion", src)], &potion::Options::default(), &dir);
    assert_erlang(&dir, &["'Potion.M':f() =:= {{ok, 4}, {ok, true}, {ok, 5}}"]);
}

#[test]
fn json_and_type_arguments() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("json");
    let outs = build_bodies(&[("JsonData.potion", &read_example("JsonData.potion"))], &potion::Options::default(), &dir);
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    assert_erlang(
        &dir,
        &["'Potion.JsonData':demo() =:= {{ok, [<<\"Ada\">>, <<\"Bo\">>]}, <<\"{\\\"name\\\":\\\"Bo\\\",\\\"email\\\":null,\\\"tier\\\":\\\"free\\\",\\\"since\\\":\\\"2025-01-15\\\",\\\"addresses\\\":[],\\\"tags\\\":{}}\">>, {error, <<\"[0].since: expected a date (\\\"2026-12-24\\\"), found \\\"2025-02-30\\\"\">>}, <<\"[1.5,2.0]\">>, 2, none}"],
    );
    let src = r#"struct P(x: float, n: int64 = 1, kind: #a | #b | #null = #null, at: Option<DateTime>) {}
struct Tree(label: string, kids: list<Tree> = []) {}
struct Page<T>(items: list<T>, next: Option<int>) {}
struct Box<T>(item: T) {
    export function get<T>(b: Box<T>): T -> b.item;
}
module M {
    function err<T>(r: Result<T, string>): string;
    function err((#ok, _)) -> "ok";
    function err((#error, e)) -> e;

    function empty<T>(): list<T> -> [];

    export function all(): list<bool> {
        const p = Json.decode<P>("{\"x\": 3, \"kind\": \"b\", \"at\": \"2026-12-24T10:00:00+01:00\", \"extra\": [1]}");
        const t = Json.decode<Tree>("{\"label\": \"a\", \"kids\": [{\"label\": \"b\", \"kids\": []}]}");
        const page = Json.decode<Page<int | string>>("{\"items\": [1, \"two\"], \"next\": 2}");
        const free = Json.decode<Json>(" [1, 2.5, 1e2, null, true, \"s\", {\"k\": {}}] ");
        return [
            p == (#ok, P(x: 3.0, n: 1, kind: #b, at: (#ok, DateTime(1798102800000)))),
            Json.encode(P(x: 1.5, at: #none)) == "{\"x\":1.5,\"n\":1,\"kind\":null,\"at\":null}",
            Json.encode(P(x: 1.0, kind: #a, at: (#ok, DateTime(0)))) == "{\"x\":1.0,\"n\":1,\"kind\":\"a\",\"at\":\"1970-01-01T00:00:00.000Z\"}",
            t == (#ok, Tree(label: "a", kids: [Tree(label: "b")])),
            page == (#ok, Page(items: [1, "two"], next: (#ok, 2))),
            free == (#ok, [1, 2.5, 100.0, #null, true, "s", {"k": {}}]),
            Json.decode<map<string, int>>("{\"a\": 1, \"a\": 2}") == (#ok, {"a": 2}),
            Json.decode<float>("3") == (#ok, 3.0),
            err(Json.decode<int>("3.0")) == "expected int, found float",
            err(Json.decode<int64>("9223372036854775808")) == "expected int64, found a number out of its range",
            err(Json.decode<list<P>>("[{\"x\": 1}, {\"x\": \"no\"}]")) == "[1].x: expected float, found string",
            err(Json.decode<P>("{\"n\": 2}")) == "x: expected float, found nothing (the field is missing)",
            err(Json.decode<P>("{\"x\": 1, \"kind\": \"c\"}")) == "kind: expected \"a\" or \"b\", found \"c\"",
            err(Json.decode<map<string, bool>>("{\"a key\": 1}")) == "[\"a key\"]: expected bool, found int",
            err(Json.decode<int>("[1")) == "invalid JSON: the text ends before the value does",
            err(Json.decode<int>("1 2")) == "invalid JSON: text after the value",
            err(Json.decode<int>("{x}")) == "invalid JSON: unexpected `x`",
            err(Json.decode<Date>("\"2026-02-29\"")) == "expected a date (\"2026-12-24\"), found \"2026-02-29\"",
            Json.decode<Option<int>>("null") == (#ok, #none), Json.decode<int | string>("\"a\"") == (#ok, "a"),
            Json.encode({"b": [1, 2], "a": []}) == "{\"a\":[],\"b\":[1,2]}" || Json.encode({"b": [1, 2], "a": []}) == "{\"b\":[1,2],\"a\":[]}",
            Json.encode("ç\n\"") == "\"ç\\n\\\"\"", Json.encode(Date(2026, 1, 2)) == "\"2026-01-02\"",
            ("{\"x\": 2}" |> Json.decode<P>()) == (#ok, P(x: 2.0, at: #none)), [1] |> List.first<int>() == (#ok, 1),
            List.first<int>([]) == #none, empty<string>() == [], Box(item: 4).get<int>() == 4, List.map<int, float>([1], (n) -> n * 1.5) == [1.5],
        ];
    }
}
"#;
    let dir2 = out_dir("json_more");
    let outs = build_bodies(&[("M.potion", src)], &potion::Options::default(), &dir2);
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    assert_erlang(&dir2, &["lists:all(fun(X) -> X end, 'Potion.M':all())", "length('Potion.M':all()) =:= 29"]);
    let errors = [
        ("function f(x: atom): string -> Json.encode(x);", "reading one would create atoms"),
        ("function f(x: (int, int)): string -> Json.encode(x);", "use a struct"),
        ("function f(x: bytes): string -> Json.encode(x);", "has no JSON form"),
        ("function f(x: Duration): string -> Json.encode(x);", "`d.to_ms()`"),
        ("function f(x: map<int, int>): string -> Json.encode(x);", "keys are strings"),
        ("function f(x: Option<Option<int>>): string -> Json.encode(x);", "`null` would mean two things"),
        ("function f(x: #open | string): string -> Json.encode(x);", "look alike in JSON (both strings)"),
        ("function f(x: Fn<int, int>): string -> Json.encode(x);", "has no JSON form"),
        ("function f(x: regex): string -> Json.encode(x);", "has no JSON form"),
        ("function f<T>(x: T): string -> Json.encode(x);", "cannot read or write a `T`, which may be any type: write `<T: json>`"),
        ("function f(): bool -> Json.decode(\"1\") == (#ok, 1);", "give it by hand, as in `Json.decode<...>(...)`"),
        ("function f(): int -> List.length<int, int>([]);", "takes 1 type argument(s), `<T>`, and 2 were given"),
        ("function f(): int -> Int.abs<int>(1);", "is not generic"),
        ("function f(): bool -> List.first<string>([1]) == #none;", "type mismatch"),
    ];
    for (body, expected) in errors {
        let src = format!("module Q {{ {body}\n export function z(): int {{ return 0; }} }}");
        let message = compile_error(&[("Q.potion", &src)], &potion::Options::default());
        assert!(message.contains(expected), "{body}: {message}");
    }
    // Two structs look alike in JSON, without tags.
    let src = "struct Cat(name: string) {}\nstruct Dog(name: string) {}\nmodule Q { export function f(x: Cat | Dog): string -> Json.encode(x); }";
    let message = compile_error(&[("Q.potion", src)], &potion::Options::default());
    assert!(message.contains("its structs look alike in JSON, and `Cat` has no tag: give each one its own, as in `struct Cat(...): Json.Tagged<#cat>`"), "{message}");
}

#[test]
fn json_tagged_structs() {
    // `Json.Tagged<#say>`: a union of structs is read by its tag, the same
    // in Rust and on the BEAM.
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("json_tagged");
    let outs = build_bodies(&[("JsonTagged.potion", &read_example("JsonTagged.potion"))], &potion::Options::default(), &dir);
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    assert_erlang(
        &dir,
        &[r##"'Potion.JsonTagged':demo() =:= [<<"[{\"type\":\"say\",\"text\":\"hi\",\"to\":null},{\"type\":\"typing\",\"on\":true},{\"type\":\"quit\"}]">>, <<"to Bo: hello">>, <<"not typing">>, <<"bye">>, <<"type: expected \"quit\" or \"say\" or \"typing\", found \"Sya\"">>, <<"type: expected \"quit\" or \"say\" or \"typing\", found nothing (the field is missing)">>, <<"{\"kind\":\"fork\",\"left\":{\"kind\":\"leaf\",\"n\":1},\"right\":{\"kind\":\"fork\",\"left\":{\"kind\":\"leaf\",\"n\":2},\"right\":{\"kind\":\"leaf\",\"n\":3}}}">>, <<"6">>]"##],
    );
    // Each reader twice, and the text it gives back (or its error).
    let readers = [
        ("room", "Room"),
        ("move", "Move"),
        ("quit", "Quit"),
        ("mixed", "list<Say | Quit | int | #idle | #null>"),
        ("wrap", "Wrap<int> | Say"),
    ];
    let mut src = String::from(
        r#"struct Say(text: string, to: Option<string> = #none): Json.Tagged<#say>;
struct Quit(): Json.Tagged<#quit>;
struct Move(@Json.name("x_at") x: int, y: float = 0.5): Json.Tagged<#move>;
struct Wrap<T>(item: T): Json.Tagged<#wrap, #type>;
struct Room(message: Say | Quit, log: list<Say | Quit | int | #idle> = []);
struct Node(v: int, next: Node | #null): Json.Tagged<#node>;
module M {
    export function again<T: json>(x: T): Result<T, string> -> Json.decode<T>(Json.encode(x));
    export function generic(): bool -> again(Say("a")) == (#ok, Say("a")) && again([Quit()]) == (#ok, [Quit()]);
    export function form(): bool -> Json.decode_texts<Say>({"text": ["a"], "type": ["b"]}) == (#ok, Say("a"));
    export function node(t: string): string -> match (Json.decode<Node>(t)) { (#ok, x) -> Json.encode(x), (#error, e) -> e };
"#,
    );
    for (name, t) in readers {
        for (kind, prefix) in [("pure function", "p"), ("function", "b")] {
            src.push_str(&format!("    export {kind} {prefix}_{name}(t: string): string -> match (Json.decode<{t}>(t)) {{ (#ok, x) -> Json.encode(x), (#error, e) -> e }};\n"));
        }
    }
    src.push_str("}\n");
    let dir2 = out_dir("json_tagged_more");
    build_bodies(&[("M.potion", &src)], &potion::Options::default(), &dir2);
    let missing = "found nothing (the field is missing)";
    let cases = [
        ("room", r#"{"message":{"text":"hi","type":"say"}}"#, r#"{"message":{"type":"say","text":"hi","to":null},"log":[]}"#.to_string()),
        ("room", r#"{"message":{"type":"Sya"}}"#, r#"message.type: expected "quit" or "say", found "Sya""#.into()),
        ("room", r#"{"message":{"type":3}}"#, r#"message.type: expected "quit" or "say", found int"#.into()),
        ("room", r#"{"message":{}}"#, format!(r#"message.type: expected "quit" or "say", {missing}"#)),
        ("room", r#"{"message":[]}"#, "message: expected object, found array".into()),
        ("room", r#"{"message":{"type":"say","text":1}}"#, "message.text: expected string, found int".into()),
        (
            "room",
            r#"{"message":{"type":"quit"},"log":[1,"idle",{"type":"quit","more":1},{"type":"say","text":"a","to":"b"}]}"#,
            r#"{"message":{"type":"quit"},"log":[1,"idle",{"type":"quit"},{"type":"say","text":"a","to":"b"}]}"#.into(),
        ),
        ("room", r#"{"message":{"type":"quit"},"log":[true]}"#, r#"log[0]: expected "idle" or int or object, found bool"#.into()),
        ("move", r#"{"x_at":1}"#, format!(r#"type: expected "move", {missing}"#)),
        ("move", r#"{"x_at":1,"type":"move"}"#, r#"{"type":"move","x_at":1,"y":0.5}"#.into()),
        ("move", r#"{"type":"say"}"#, r#"type: expected "move", found "say""#.into()),
        ("quit", r#"{"type":"quit"}"#, r#"{"type":"quit"}"#.into()),
        ("quit", "3", "expected object, found int".into()),
        ("mixed", r#"[null,2,"idle",{"type":"quit"}]"#, r#"[null,2,"idle",{"type":"quit"}]"#.into()),
        ("mixed", "[{}]", format!(r#"[0].type: expected "quit" or "say", {missing}"#)),
        ("wrap", r#"{"item":4,"type":"wrap"}"#, r#"{"type":"wrap","item":4}"#.into()),
    ];
    let quoted = |s: &str| format!("<<\"{}\">>", s.replace('"', "\\\""));
    let mut checks = vec!["'Potion.M':generic()".to_string(), "'Potion.M':form()".to_string()];
    for (name, text, expected) in &cases {
        for prefix in ["p", "b"] {
            checks.push(format!("'Potion.M':{prefix}_{name}({}) =:= {}", quoted(text), quoted(expected)));
        }
    }
    checks.push(format!(
        "'Potion.M':node({}) =:= {}",
        quoted(r#"{"type":"node","v":1,"next":{"v":2,"next":null}}"#),
        quoted(&format!(r#"next.type: expected "node", {missing}"#))
    ));
    assert_erlang(&dir2, &checks.iter().map(String::as_str).collect::<Vec<_>>());

    let union = "module Q { export function f(x: A | B): string -> Json.encode(x); }";
    let errors = [
        (format!("struct A(n: int); struct B(): Json.Tagged<#b>; {union}"), "`A` has no tag"),
        (format!("struct A(): Json.Tagged<#b>; struct B(): Json.Tagged<#b>; {union}"), "`A` and `B` have the same tag, `#b`"),
        (format!("struct A(): Json.Tagged<#a, #kind>; struct B(): Json.Tagged<#b>; {union}"), "the tag of `A` has the key `kind`, and that of `B` the key `type`"),
        ("struct A(type_name: int, @Json.name(\"type\") n: int): Json.Tagged<#a>;".into(), "field `n` has the JSON key `type`, and so has the tag"),
        ("struct A(kind: int): Json.Tagged<#a, #kind>;".into(), "field `kind` has the JSON key `kind`"),
        ("struct A(): Json.Tagged<atom>;".into(), "the tag in `Json.Tagged` is one atom literal, as in `Json.Tagged<#a>`, not `atom`"),
        ("struct A(): Json.Tagged<#a | #b>;".into(), "the tag in `Json.Tagged` is one atom literal"),
        ("struct A(): Json.Tagged<#a, string>;".into(), "the key in `Json.Tagged` is one atom literal"),
        ("struct A(): Json.Tagged;".into(), "takes 1 to 2 type argument(s): `Json.Tagged<Tag, Key = #type>`"),
        ("server A(): Json.Tagged<#a> { }".into(), "a server cannot implement `Json.Tagged`"),
        ("interface I<A = int, B> for T {}".into(), "type parameter `B` needs a default"),
    ];
    for (src, expected) in errors {
        let message = compile_error(&[("Q.potion", &src)], &potion::Options::default());
        assert!(message.contains(expected), "{src}: {message}");
    }
}

#[test]
fn one_arrow() {
    // `->` in lambdas and function types next to the other places it has.
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("one_arrow");
    let src = r#"module M {
    type Step<T> = Fn<T, Option<T>>;
    type Loop = Fn<int, Loop> | #done;
    export function pair(n: int): (int, int) -> (n, n);
    function adder(n: int): Fn<int, int> -> x -> x + n;
    function grouped(n: int): ((int) -> int) -> x -> x + n;
    function later(n: int): Fn<int> -> () -> n;
    function curry(n: int): Fn<int, Fn<int, int>> -> x -> (y: int) -> n + x + y;
    function four(n: int): ((int, int, int, int) -> int) -> (a, b, c, d) -> a + b + c + d + n;
    function same(f: (int) -> int): Core.Fn<int, int> -> f;
    function maybe(f: Fn<int, int> | #none): int -> match (f) { #none -> 0, g: Fn<int, int> -> g(1) };
    function step(s: Step<int>): Option<int> -> s(1);
    function on_pair(f: Fn<(int, int), int>): int -> f((1, 2));
    function run(l: Loop): int -> match (l) { #done -> 1, f -> 1 + run(f(1)) };
    function stop(n: int): Loop -> #done;
    function calls(): list<int> {
        const (a, b, c, d, e, f) = (adder(1), grouped(2), later(3), curry(1), four(1), same(adder(5)));
        const d2 = d(2);
        return [a(1), b(1), c(), d2(1), e(1, 1, 1, 1), f(1)];
    }
    export function values(): list<int> -> [
        ...calls(),
        maybe(#none) + 7, maybe(adder(7)), Option.unwrap_or(step(n -> Ok(n + 8)), 0), on_pair(p -> match (p) { (a, b) -> a + b + 7 }),
        run(stop) + 9,
    ];
    export function guards(n: int, ok: bool, k: int): int -> match (n) {
        1 if ok -> n + 1,
        2 if (ok || k > 1) -> n + 2,
        a if a == k -> a,
        _ -> 0,
    };
    export function picked(n: int): int {
        const f: Fn<int, int> = match (n) { 0 -> (x: int) -> x, _ -> (x: int): int -> { return x * 2; } };
        return f(5);
    }
    export function lists(xs: list<int>, ok: bool): (list<int>, list<int>, list<int>, map<int, int>) -> (
        [n in xs if ok -> n * 2],
        [n in List.map(xs, x -> x + 1) if List.any(xs, x -> x == n) -> n],
        List.map([n in xs -> (x: int) -> x + n], f -> f(1)),
        {n in xs if (n > 1) -> [n]: n},
    );
    export function not_comprehensions(): (int, int) {
        const fs = [(x: int) -> x + 1, (x: int) -> x * 2];
        const m = {a: (x: int) -> x + 3};
        const a = m.a;
        return (List.sum(List.map(fs, f -> f(1))), a(1));
    }
    export function tuples(): (int, int) { const g = (x: int): (int, int) -> (x, x); return g(1); }
    export function piped(xs: list<int>): string -> "${xs |> List.map(x -> x + 1) |> List.sum() |> t -> t * 2}";
}
"#;
    build_bodies(&[("M.potion", src)], &potion::Options::default(), &dir);
    let m = |call: &str, want: &str| format!("'Potion.M':{call} =:= {want}");
    assert_erlang(
        &dir,
        &[
            &m("pair(1)", "{1, 1}"),
            &m("values()", "[2, 3, 3, 4, 5, 6, 7, 8, 9, 10, 11]"),
            &m("guards(1, true, 0)", "2"),
            &m("guards(2, false, 2)", "4"),
            &m("guards(2, false, 0)", "0"),
            &m("guards(3, false, 3)", "3"),
            &m("picked(0)", "5"),
            &m("picked(1)", "10"),
            &m("lists([1, 2], true)", "{[2, 4], [2], [2, 3], #{2 => 2}}"),
            &m("not_comprehensions()", "{4, 4}"),
            &m("tuples()", "{1, 1}"),
            &m("piped([1, 2])", "<<\"10\">>"),
        ],
    );
    for (body, want) in [
        ("f(n: int): (int) -> int -> x -> x + n;", "a function type is written `Fn<int, int>`, or in parentheses: `((int) -> int)` here"),
        ("f(n: int): (int, int) -> int { return (x, y) -> x + n; }", "written `Fn<int, int, int>`, or in parentheses"),
        ("f(n: int): () -> int { return () -> n; }", "written `Fn<int>`, or in parentheses"),
        ("f(g: Fn<int, int> | #none): int -> match (g) { q: (int) -> int -> q(1), #none -> 1 };", "written `Fn<int, int>`, or in parentheses"),
        ("f(g: Fn<int, string, bool, float, int>): int -> 1;", "`Fn` takes at most 3 parameters: give this function type a name of its own, as in `type Handler = (int, string, bool, float) -> int;`"),
        ("f(g: Fn): int -> 1;", "`Fn` needs the types of the function's parameters and, last, of its result: `Fn<Out>`, `Fn<In, Out>`"),
        ("f(g: Fn<void, int>): int -> 1;", "a function cannot take a `void` parameter"),
        ("f(g: Fn<int, ...>): int -> 1;", "its last type is the result"),
        ("f(g: (int, int, int, int) -> int): Fn<int, int> -> g;", "expected `Fn<int, int>`, found `(int, int, int, int) -> int`"),
        ("f(xs: list<int>): list<int> -> List.map(xs, (x) => x);", "`=>` is not used"),
        ("f(xs: list<int>): string -> \"${List.sum(List.map(xs, x => x))}\";", "`=>` is not used"),
    ] {
        let message = compile_error(&[("Q.potion", &format!("module Q {{ export function {body} }}"))], &potion::Options::default());
        assert!(message.contains(want), "{body}: {message}");
    }
}

#[test]
fn functions_of_one_name() {
    // `factorial/1` and `factorial/2`: the number of arguments picks.
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("functions_of_one_name");
    let files = [
        ("SameNames.potion", read_example("SameNames.potion")),
        ("A.potion", r#"module A {
    export function factorial(n: int): int -> factorial(n, 1);

    function factorial(n: int, acc: int): int {
        if (n <= 1) { return acc; }
        return factorial(n - 1, acc * n);
    }

    export function tt(a: int): string -> "int ${a}";
    export function tt(a: string): string -> "string ${a}";
    export function tt(a: int, b: int): int -> a + b;

    export function greet(name: string, by: string = "hi"): string -> "${by} ${name}";
    export function greet(): string -> "nobody";
    export function greet(a: string, b: string, c: string): string -> "${a}${b}${c}";

    export pure function area(a: float): float -> area(a, a);
    export pure function area(a: float, b: float): float -> a * b;
    export pure function gcd(a: int64): int64 -> gcd(a, 12);
    export pure function gcd(a: int64, b: int64): int64 { if (b == 0) { return a; } return gcd(b, a % b); }

    export inline function inl(a: int): int -> inl(a, 1);
    export inline function inl(a: int, b: int): int -> a + b;

    export function id<T>(x: T): T -> x;
    export function id<T>(x: T, y: T): list<T> -> [x, y];
}
"#.to_string()),
        ("Euro.potion", r#"struct Euro(cents: int) {
    export function add(a: Euro, b: Euro): Euro -> Euro(a.cents + b.cents);
    export function add(a: Euro, b: Euro, c: Euro): Euro -> a.add(b).add(c);
    export function add(a: Euro): Euro -> a;
}
"#.to_string()),
        ("Clause.potion", r#"module Clause {
    // A signature and its clauses next to another function of the name, and
    // a definition in full right under the clauses.
    export function fact(n: int): int;
    function fact(0) -> 1;
    function fact(n) -> n * fact(n - 1);
    export function fact(n: int, acc: int): int;
    function fact(0, acc) -> acc;
    function fact(n, acc) -> fact(n - 1, acc * n);
    export function fact(n: int, a: int, b: int): int -> fact(n, a * b);
}
"#.to_string()),
        ("Counter.potion", r#"server Counter(n: int = 0) {
    export call get(state: Counter): int -> state.n;
    export call get(state: Counter, plus: int): int -> get(state) + plus;
    export cast add(state: Counter): Counter -> add(state, 1);
    export cast add(state: Counter, n: int): Counter -> {...state, n: state.n + n};
    export function make(): int -> make(2);
    export function make(n: int): int -> n;
}
"#.to_string()),
        ("Shape.potion", r#"interface Shape for T {
    function area(shape: T): int;
    function area(shape: T, times: int): int { return shape.area() * times; }
    function name(shape: T): string;
    function name(shape: T, before: string): string;
}
"#.to_string()),
        ("Sq.potion", r#"struct Sq(a: int): Shape {
    export function area(s: Sq): int -> s.a * s.a;
    export function name(s: Sq): string -> "sq";
    export function name(s: Sq, before: string): string -> "${before}${s.name()}";
}
"#.to_string()),
        ("Rc.potion", r#"struct Rc(a: int, b: int): Shape {
    export function area(s: Rc): int -> s.a * s.b;
    export function area(s: Rc, times: int): int -> 1000 + times;
    export function name(s: Rc): string -> "rc";
    export function name(s: Rc, before: string): string -> "${before}!";
    export function name(s: Rc, before: string, more: string): string -> "${before}${more}";
}
"#.to_string()),
        ("P.potion", r#"module P {
    export function f(a: int): int -> f(a, 1);
    export function f(a: int, b: int): int -> a + b;
    @deprecated("give a number")
    export function old(): int -> 1;
    export function old(a: int): int -> a;
}
"#.to_string()),
        ("Main.potion", r#"use P.f;
extern module lists { function seq(a: int, b: int): list<int>; function seq(a: int, b: int, step: int): list<int>; }
module Main {
    export function counts(): (int, string, string, int) -> (A.factorial(5), A.tt(1), A.tt("x"), A.tt(1, 2));
    export function defaults(): (string, string, string, string) -> (A.greet(), A.greet("a"), A.greet("a", by: "yo"), A.greet("a", "b", "c"));
    export function passed(): (int, int, list<int>) -> (5 |> A.factorial(), 1 |> A.tt(4), List.map([1, 2, 3], A.factorial));
    export function held(): list<int> {
        const ones: list<Fn<int, int>> = [A.factorial, n -> n + 1];
        const named: map<string, Fn<int, int>> = {"a": A.factorial};
        return [f in [...ones, ...Map.values(named)] -> f(4)];
    }
    export function native(): (float, float, int64, int64) -> (A.area(2.0), A.area(2.0, 3.0), A.gcd(18), A.gcd(18, 27));
    export function inlined(): (int, int) -> (A.inl(3), A.inl(3, 4));
    export function generic(): (int, list<string>) -> (A.id(1), A.id<string>("a", "b"));
    export function externs(): (list<int>, list<int>) -> (lists.seq(1, 3), lists.seq(1, 5, 2));
    export function dots(): (int, int, int, int, list<int>) {
        const e = Euro(1);
        const g: Fn<Euro, Euro, Euro> = e.add;
        return (e.add(Euro(2)).cents, e.add(Euro(2), Euro(3)).cents, e.add().cents, g(Euro(5), Euro(6)).cents, [x in List.map([Euro(1)], e.add) -> x.cents]);
    }
    export function used(): (int, int, int, int) -> (f(1), f(1, 5), P.old(4), Clause.fact(5) + Clause.fact(5, 2));
    export function served(): (int, int, int, int) {
        const c = Counter.start();
        c.add();
        c.add(5);
        return (c.get(), c.get(100), Counter.make(), Counter.make(7));
    }
    function show<T: Shape>(s: T): string -> "${s.area()} ${s.area(3)} ${s.name()} ${s.name("a ")} ${T.area(s, 2)}";
    function dyn(s: Shape): string -> "${s.area()} ${s.area(3)} ${s.name()} ${s.name("a ")} ${Shape.area(s, 2)}";
    export function shapes(): (string, string, string, string, string) -> (show(Sq(3)), show(Rc(3, 4)), dyn(Sq(3)), dyn(Rc(3, 4)), Rc(1, 1).name("a", "b"));
}
"#.to_string()),
    ];
    let files: Vec<(&str, &str)> = files.iter().map(|(n, t)| (*n, t.as_str())).collect();
    let answers = [
        "'Potion.SameNames':demo() =:= {120, [1, 2, 6], [<<\"the number 1\">>, <<\"the text tea\">>, <<\"cups: the number 2\">>], {9.0, 12.0}, 575, {5, 4}, {<<\"255\">>, <<\"FF\">>}}",
        "lists:sort([A || {factorial, A} <- 'Potion.SameNames':module_info(functions)]) =:= [1, 2]",
        "[A || {factorial, A} <- 'Potion.SameNames':module_info(exports)] =:= [1]",
        "lists:sort([A || {greet, A} <- 'Potion.A':module_info(exports)]) =:= [0, 1, 2, 3]",
        "'Potion.Main':counts() =:= {120, <<\"int 1\">>, <<\"string x\">>, 3}",
        "'Potion.Main':defaults() =:= {<<\"nobody\">>, <<\"hi a\">>, <<\"yo a\">>, <<\"abc\">>}",
        "'Potion.Main':passed() =:= {120, 5, [1, 2, 6]}",
        "'Potion.Main':held() =:= [24, 5, 24]",
        "'Potion.Main':native() =:= {4.0, 6.0, 6, 9}",
        "'Potion.Main':inlined() =:= {4, 7}",
        "'Potion.Main':generic() =:= {1, [<<\"a\">>, <<\"b\">>]}",
        "'Potion.Main':externs() =:= {[1, 2, 3], [1, 3, 5]}",
        "'Potion.Main':dots() =:= {3, 6, 1, 12, [2]}",
        "'Potion.Main':used() =:= {2, 6, 4, 360}",
        "'Potion.Clause':fact(3, 2, 5) =:= 60",
        "'Potion.Main':served() =:= {6, 106, 2, 7}",
        "'Potion.Main':shapes() =:= {<<\"9 27 sq a sq 18\">>, <<\"12 1003 rc a ! 1002\">>, <<\"9 27 sq a sq 18\">>, <<\"12 1003 rc a ! 1002\">>, <<\"ab\">>}",
        "'Potion.A':tt(1, 2) =:= 3",
    ];
    for (name, options) in [
        ("native", potion::Options::default()),
        ("fallback", potion::Options { beam_fallback: true, ..potion::Options::default() }),
        ("no_nif", potion::Options { beam_fallback: true, no_nif: true, ..potion::Options::default() }),
    ] {
        let dir = dir.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        build_bodies(&files, &options, &dir);
        assert_erlang(&dir, &answers);
    }
}

#[test]
fn functions_of_one_name_errors() {
    let two = "export function f(a: int): int -> a; export function f(a: int, b: int): int -> a + b;";
    let server = "server Q(n: int) { export call get(s: Q): int -> s.n; export call get(s: Q, a: int): int -> a;";
    let cases = [
        (format!("module Q {{ {two} export function g(): int -> f(1, 2, 3); }}"), "`f` takes 1 or 2 arguments, not 3"),
        (format!("module Q {{ {two} export function g() {{ const h = f; }} }}"), "there are several `f`, with 1 or 2 parameters: use it where the function type is known, or write a lambda, as in `(a) -> f(a)`"),
        ("module Q { export function f(a: int, b: int = 1): int -> a; export function f(a: int): int -> a; }".into(), "`f` with 1 argument is defined twice"),
        ("module Q { export function f(a: int): int -> a; export function g(): int -> 1; export function f(b: int): int -> b; }".into(), "`f` with 1 argument is defined twice"),
        ("module Q { export function f(a: int): int -> a; function f(a: int, b: int): int -> a; }\nstruct R(n: int) { export function g(): int -> Q.f(1, 2); }".into(), "function `f/2` is not exported by module `Q`"),
        ("module Q { export function f(a: int): int; function f(1) -> 1; export function f(a: int, b: int): int -> a; }".into(), "the clauses of `f/1` do not cover `f(_)`"),
        (format!("{server} export function g(s: server<Q>): int -> s.get(1, 2); }}"), "`Q.get` takes 0 or 1 arguments, not 2"),
        (format!("{server} function init(s: Q): Q -> s; function init(s: Q, a: int): Q -> s; }}"), "`init` is a function the server's process calls: there is one of it"),
        ("struct Q(n: int) { export function add(s: Q, a: int): int -> a; export function add(s: Q, a: int, b: int): int -> a; export function g(s: Q): int -> s.add(); }".into(), "`Q.add` takes 2 or 3 arguments, not 1"),
        ("struct Q(add: int) { export function add(s: Q): int -> 1; export function add(s: Q, a: int): int -> a; }".into(), "`add` is both a field and a function of struct `Q`"),
        ("extern module lists { function f(a: int): int; function f(b: int): int; }\nmodule Q { export function g(): int -> lists.f(1); }".into(), "function `f` with 1 argument is declared twice"),
        ("interface I for T { function f(a: T): int; function f(a: T, b: int): int; }\nstruct Q(n: int): I { export function f(a: Q): int -> 1; }".into(), "`Q` implements `I`, so it writes `export function f(a: Q, b: int): int`"),
    ];
    for (src, want) in cases {
        let message = compile_error(&[("Q.potion", src.as_str())], &potion::Options::default());
        assert!(message.contains(want), "{src}: {message}");
        assert!(!message.contains(potion::arity::MARK), "{message}");
    }
}

#[test]
fn json_or_a_struct() {
    // `<T: json | Binary>`, and `Unknown.to<T>` of a `T: json`.
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("json_or_a_struct");
    let example = read_example("JsonOrBytes.potion");
    let src = r##"struct Binary(data: bytes);
struct Text(text: string): Json.Tagged<#text>;
struct Say(text: string, n: int64 = 1);
struct Page<T>(items: list<T>, next: Option<string>);
struct Tree(name: string, kids: list<Tree>);
module Main {
    export type Sent = (#text, string) | (#binary, bytes);
    export function read<In: json | Text | Binary>(frame: Text | Binary): Result<In, string> {
        if (const Ok(m) = Unknown.to<In>(frame)) { return Ok(m); }
        return match (frame) {
            Text(text) -> Json.decode<In>(text),
            Binary(_) -> Error("no binary"),
        };
    }
    export function write<Out: json | Binary>(m: Out): Sent {
        const raw: unknown = m;
        return match (raw) { Binary(data) -> (#binary, data), _ -> (#text, Json.encode(m)) };
    }
    function bad<Out: json | Binary>(m: Out): string -> Json.encode(m);
    function through<A: json | Binary, B: json>(a: A, b: B): (Sent, Sent) -> (write(a), write(b));
    export function is_a<T: json>(v: unknown, like: T): bool -> match (Unknown.to<T>(v)) { Ok(_) -> true, Error(_) -> false };

    export function reads(): (Result<Say, string>, Result<Say | Binary, string>, Result<Binary, string>, Result<Text, string>, Result<Say, string>, Result<Binary, string>, Result<Say | int | Binary, string>) -> (
        read<Say>(Text("{\"text\":\"a\"}")),
        read<Say | Binary>(Binary(String.to_bytes("x"))),
        read<Binary>(Text("a")),
        read<Text>(Text("a")),
        read<Say>(Binary(String.to_bytes("x"))),
        read<Binary>(Binary(String.to_bytes("x"))),
        read<Say | int | Binary>(Text("4"))
    );
    export function writes(): list<Sent> -> [write(Say("a")), write(Binary(String.to_bytes("x"))), write<Say | Binary>(Say("b"))];
    export function thr(): (Sent, Sent) -> through(Binary(String.to_bytes("x")), 5);
    export function raw(): (#ok, Binary) -> (#ok, Binary(String.to_bytes("x")));
    export function boom(): string -> bad(Binary(String.to_bytes("x")));
    export function checks(): list<bool> {
        const strs: unknown = ["a"];
        const ints: unknown = [1, 2];
        const page: unknown = Page([1], #none);
        const tree: unknown = Tree("a", [Tree("b", [])]);
        const some: unknown = {"a": 1};
        return [
            is_a(strs, [1]), is_a(strs, ["x"]), is_a(ints, [1]), is_a(ints, [1.5]),
            is_a(page, Page([1], #none)), is_a(page, Page(["a"], #none)), is_a(tree, Tree("", [])), is_a(page, Tree("", [])),
            is_a(some, {"b": 2}), is_a(some, {"b": "c"}), is_a<Json>(some, 5), is_a<Json>(tree, 5), is_a<Option<int>>((#ok, 1), Ok(1)), is_a<Option<int>>((#ok, "a"), Ok(1)),
            is_a<int64>(9_223_372_036_854_775_808, (int64) 1), is_a<#a | #b>(#c, #a), is_a<#a | #b>(#b, #a), is_a<int | list<int>>(["a"], 1),
        ];
    }
}
"##;
    let outs = build_bodies(&[("JsonOrBytes.potion", &example), ("Main.potion", src)], &potion::Options::default(), &dir);
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    assert_erlang(
        &dir,
        &[
            "begin {[{raw, <<1, 2>>}, {json, <<\"{\\\"item\\\":\\\"tea\\\",\\\"count\\\":2}\">>}], {ok, O}, {ok, P}, {error, <<\"the value is not of the type asked for\">>}} = 'Potion.JsonOrBytes':demo(), {records:get(count, O), records:get(data, P)} end =:= {2, <<1, 2>>}",
            "begin {{ok, S}, {ok, B}, {error, <<\"no JSON is expected here\">>}, {ok, T}, {error, <<\"no binary\">>}, {ok, B}, {ok, 4}} = 'Potion.Main':reads(), {records:get(text, S), records:get(data, B), records:get(text, T)} end =:= {<<\"a\">>, <<\"x\">>, <<\"a\">>}",
            "begin [{text, _}, {binary, <<\"x\">>}, {text, _}] = 'Potion.Main':writes(), true end",
            "'Potion.Main':thr() =:= {{binary, <<\"x\">>}, {text, <<\"5\">>}}",
            // A struct that is never JSON is not written as something else.
            "element(1, element(2, (catch 'Potion.Main':boom()))) =:= {not_json, element(2, 'Potion.Main':raw())}",
            // (Checked all the way down: elements, fields, `null`, ranges.)
            "'Potion.Main':checks() =:= [false, true, true, false, true, false, true, false, true, false, true, false, true, false, false, false, true, false]",
        ],
    );
}

#[test]
fn json_or_a_struct_errors() {
    let cases = [
        ("export function f<T: json | Binary>(x: T): string -> enc(x);", "`enc` cannot take a `T` here: it may be a `Binary`, which is never JSON"),
        ("export function f<T: json | Binary>(x: T): string -> Json.encode([x]);", "`Json.encode` cannot take a `T` here: it may be a `Binary`"),
        ("export function f<T: json | int>(x: T): string -> Json.encode(x);", "`int` cannot stand after `json |`"),
        ("export function f<T: json | G<int>>(x: T): string -> Json.encode(x);", "`G<int>` cannot stand after `json |`"),
        ("export function f<T: json | Binary & I>(x: T): string -> Json.encode(x);", "it cannot be joined with interfaces"),
        ("export function f<T: json | Binary | Binary>(x: T): string -> Json.encode(x);", "`Binary` is listed twice in the constraints of `T`"),
        ("function f<T: json | Binary>(x: T): string -> Json.encode(x); export function g(b: Binary): string -> f([b]);", "`f` takes a `T: json | Binary`"),
        ("function f<T: json | Binary>(x: T): string -> Json.encode(x); export function h<T>(x: T): string -> f(x);", "`f` takes a `T: json | Binary`"),
        ("export function f<T>(x: unknown, y: T): Result<T, string> -> Unknown.to<T>(x);", "check a `T` itself in a function with `<T: json>`"),
        ("export function f<T: json>(x: unknown, y: T): Result<list<T>, string> -> Unknown.to<list<T>>(x);", "`Unknown.to` cannot check a `list<T>`"),
        ("export function f<T: json | Nope>(x: T): string -> Json.encode(x);", "unknown type `Nope`"),
    ];
    for (body, want) in cases {
        let src = format!("struct Binary(data: bytes);\nstruct G<T>(x: T);\ninterface I for T {{ function f(x: T): int; }}\nmodule Q {{ function enc<T: json>(x: T): string -> Json.encode(x); {body} }}");
        let message = compile_error(&[("Q.potion", src.as_str())], &potion::Options::default());
        assert!(message.contains(want), "{body}: {message}");
    }
}

#[test]
fn typed_handlers() {
    // A server's `receive`, `call` and `cast` as several definitions, told
    // apart by the types they take after the state.
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("typed_handlers");
    let example = read_example("TypedHandlers.potion");
    let src = r#"struct Told(who: string);
struct Wrote(who: string);
interface Inbox<In> for server {
    cast received(message: In);
    call ask(message: In): string;
}
server Chat(n: int = 0): Inbox<Told | Wrote> {
    export call x(state: Chat, a: int): (int, Chat) timeout 1000 -> (a, {...state, n: a});
    export call x(state: Chat, a: string): (string, Chat) timeout 1000 -> (a, state);
    // (Another number of arguments is another `call`.)
    export call x(state: Chat): int -> state.n;
    export call both(state: Chat, a: int | string): (int | string, Chat) -> x(state, a);
    export call one(state: Chat): int {
        const (k, s) = x(state, 3);
        return k + s.n;
    }
    export cast put(state: Chat, a: int, b: int): Chat -> {...state, n: a + b};
    export cast put(state: Chat, a: string, _b: string): Chat -> {...state, n: String.length(a)};
    receive(state: Chat, message: int): Chat {
        send(self(), "abc");
        if (message > 3) {
            return state;
        }
        return {...state, n: message};
    }
    receive(state: Chat, message: string): Chat -> {...state, n: state.n + String.length(message)};
    export cast received(state: Chat, message: Wrote): Chat -> {...state, n: state.n + 1};
    export cast received(state: Chat, message: Told): Chat -> {...state, n: state.n + 10};
    export call ask(state: Chat, message: Wrote): string -> message.who;
    export call ask(state: Chat, message: Told): string -> "said ${message.who}";
}
module Main {
    function any(c: server<Chat>, v: int | string): int | string -> c.x(v);
    function tell(b: Inbox<Told | Wrote>): string {
        b.received(Told("a"));
        b.received(Wrote("b"));
        return b.ask(Told("z"));
    }
    export function calls(): (string, int | string, int, int | string, int) {
        const c = Chat.start();
        return (c.x("tea"), c.both("q"), c.one(), any(c, 8), c.x());
    }
    export function casts(): (int, int, string, int) {
        const c = Chat.start();
        c.put(1, 2);
        const three = c.x();
        c.put("ab", "c");
        return (three, c.x(), tell(c), c.x());
    }
    export function sent(): int {
        const c = Chat.start();
        const p: pid<int | string> = c;
        send(p, "four");
        const four = c.x();
        send(c, 2);
        c.x();
        return four * 100 + c.x();
    }
}
"#;
    let outs = build_bodies(&[("TypedHandlers.potion", &example), ("Main.potion", src)], &potion::Options::default(), &dir);
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    assert_erlang(
        &dir,
        &[
            "'Potion.TypedHandlers':demo() =:= {{ok, <<\"ada: now\">>}, [<<\"bob: tea!\">>, <<\"ada: tea?\">>], [], [<<\"ada: now\">>, <<\"bob: tea!\">>], [<<\"bob: tea!\">>]}",
            "'Potion.Main':calls() =:= {<<\"tea\">>, <<\"q\">>, 6, 8, 8}",
            "'Potion.Main':casts() =:= {3, 2, <<\"said z\">>, 13}",
            "'Potion.Main':sent() =:= 405",
        ],
    );
}

#[test]
fn typed_handler_errors() {
    let said = "receive(state: Q, m: Said): Q -> state;";
    let typing = "receive(state: Q, m: Typing): Q -> state;";
    let cases = [
        (format!("{said} receive(state: Q, m: Said): Q -> state;"), "", "this definition of `receive` can never run"),
        (format!("{said} call x(state: Q): int -> 1; {typing}"), "", "`receive` with 1 argument is defined twice: definitions told apart by the types of their parameters stand one right after the other"),
        (format!("{said} receive(state: int, m: Typing): Q -> state;"), "", "every definition of `receive` takes the server's state first, with the same type"),
        (format!("{said} receive(state: Q, m: Typing): int -> 1;"), "", "`receive` takes the state and a message and gives the new state"),
        ("cast x(state: Q, a: int): Q -> state; cast x(state: Q, a: string) { }".into(), "", "a `cast` takes the state first and gives the new state"),
        ("call x(state: Q, a: int): (int, Q) -> (a, state); call x(state: Q, a: string): string -> a;".into(), "", "either every definition of `x` returns the new state too (`(Reply, Q)`), or none does"),
        ("call x(state: Q, a: int): int timeout 100 -> a; call x(state: Q, a: string): string -> a;".into(), "", "every definition of `x` has the same `timeout`"),
        ("export call x(state: Q, a: int): int -> a; call x(state: Q, a: string): string -> a;".into(), "", "`export` goes on every typed clause of `x` or on none"),
        ("call x(state: Q): int -> 1; call x(state: Q): string -> \"a\";".into(), "", "`x` with 0 arguments is defined twice"),
        ("call x(state: Q, a: int): int -> a; cast x(state: Q, a: string): Q -> state;".into(), "", "`x` with 1 argument is defined twice"),
        ("receive(state: Q, m: list<int>): Q -> state; receive(state: Q, m: list<string>): Q -> state;".into(), "", "`list<int>` and `list<string>` cannot be told apart at run time"),
        ("function init(state: Q): Q -> state; function init(state: int): Q -> Q();".into(), "", "`init` takes the first state"),
        ("export call x(state: Q, a: int): int -> 1; export call x(state: Q, a: string): string -> a;".into(), "Q.start().x(#a);", "no definition of `Q.x` takes `(#a)`: its definitions take `(int)`, `(string)`"),
        ("export call x(state: Q, a: int): int -> 1; export call x(state: Q, a: string): string -> a;".into(), "const n: int = Q.start().x(\"a\");", "expected `int`, found `string`"),
        (format!("{said} {typing}"), "send(Q.start(), 5);", "expected `Said | Typing`, found `int`"),
    ];
    for (body, run, want) in cases {
        let src = format!("struct Said(who: string);\nstruct Typing(who: string);\nserver Q(n: int = 0) {{ {body} }}\nmodule M {{ export function g() {{ {run} }} }}");
        let message = compile_error(&[("Q.potion", src.as_str())], &potion::Options::default());
        assert!(message.contains(want), "{src}: {message}");
        assert!(!message.contains(potion::arity::MARK), "{message}");
    }
}

#[test]
fn types_of_one_name() {
    // Told apart by their number of type arguments, in the same module and
    // in another one.
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("types_of_one_name");
    let example = std::fs::read_to_string("examples/TypesOfOneName.potion").unwrap();
    let paging = r#"module Paging {
    export type Page<T> = Page<T, int>;
    export type Page<T, Cursor> = (list<T>, Cursor);
    export type Page = Page<string>;
    export type Tree<T> = (T, list<Tree<T>>);
    export type Tree<K, V> = (K, V, list<Tree<K, V>>, Option<Tree<V>>);
    type Page<A, B, C, D> = (A, B, C, D);
    export function leaves((n, ts): Tree<int>): int -> n + List.sum(List.map(ts, t -> leaves(t)));
    export function deep((_, n, ts, o): Tree<string, int>): int -> n + List.sum(List.map(ts, t -> deep(t))) + match (o) { Ok(t) -> leaves(t), #none -> 0 };
}
"#;
    let user = r#"module Use {
    type R<T, E = string> = Result<T, E>;
    type R = R<int>;
    type Rose<T> = Paging.Tree<T, Rose<T>> | #end;
    type Rose = Rose<int>;
    type Fn<T> = list<T>;
    export function pages(): (Paging.Page, Paging.Page<int>, Paging.Page<int, string>) -> ((["1"], 3), ([1], 2), ([1], "x"));
    export function deep(): int -> Paging.deep(("a", 1, [("b", 2, [], #none)], Ok((3, [(4, [])]))));
    export function results(): (R, R<string>, R<int, #bad>) -> (Ok(1), Error("x"), Error(#bad));
    export function ended(r: Rose): bool -> r == #end;
    export function read(x: unknown): Result<Paging.Tree<string, int>, string> -> Unknown.to<Paging.Tree<string, int>>(x);
    export function own(xs: Fn<int>): int -> List.sum(xs);
}
"#;
    build_files(&[("TypesOfOneName.potion", &example), ("Paging.potion", paging), ("Use.potion", user)], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[
            "'Potion.TypesOfOneName':demo() =:= {{[<<\"black\">>, <<\"green\">>], 2}, {[<<\"black\">>, <<\"green\">>], {ok, <<\"white\">>}}, 3, [<<\"black\">>, <<\"green\">>]}",
            "'Potion.Use':pages() =:= {{[<<\"1\">>], 3}, {[1], 2}, {[1], <<\"x\">>}}",
            "'Potion.Use':deep() =:= 10",
            "'Potion.Use':results() =:= {{ok, 1}, {error, <<\"x\">>}, {error, bad}}",
            "'Potion.Use':ended('end')",
            "'Potion.Use':read({<<\"a\">>, 1, [], none}) =:= {ok, {<<\"a\">>, 1, [], none}}",
            "element(1, 'Potion.Use':read({<<\"a\">>, []})) =:= error",
            "'Potion.Use':own([1, 2]) =:= 3",
        ],
    );
    let error = |body: &str| compile_error(&[("Q.potion", &format!("module Q {{ {body} }}")), ("Paging.potion", paging)], &potion::Options::default());
    for (body, want) in [
        ("type S<T, E = string> = Result<T, E>; type S<T> = list<T>;", "type `S` with 1 type argument is defined twice"),
        ("type S<A, B> = (A, B); type S<C, D> = (D, C);", "type `S` with 2 type arguments is defined twice"),
        ("type S = int; type S = string;", "type `S` is defined twice"),
        ("type S<A> = list<A>; type S<A, B, C = int> = (A, B, C); export function f(s: S): int -> 1;", "`S` needs type arguments: there is `S<A>`, `S<A, B, C = int>`"),
        (
            "type S<A> = list<A>; type S<A, B, C = int> = (A, B, C); export function f(s: S<int, int, int, int>): int -> 1;",
            "`S` does not take 4 type arguments: there is `S<A>`, `S<A, B, C = int>`",
        ),
        (
            "export function f(s: Paging.Page<int, int, int>): int -> 1;",
            "`Paging.Page` does not take 3 type arguments: there is `Paging.Page`, `Paging.Page<T>`, `Paging.Page<T, Cursor>`",
        ),
        ("export function f(s: Paging.Page<int, int, int, int>): int -> 1;", "type `Page` of module `Paging` is not exported"),
        ("type S<A> = S<A, A>; type S<A, B> = S<A>;", "type `S` refers to itself with nothing in between"),
        ("type S<A> = list<S<A>>; type S<A, B> = (A, S<A, B>);", "type `S` has no values"),
        ("export function f(s: Paging.Tree<int, int>): Paging.Tree<int> -> s;", "expected `Paging.Tree<int>`"),
    ] {
        let message = error(body);
        assert!(message.contains(want), "{body}: {message}");
    }
}

#[test]
fn default_type_arguments_of_interfaces() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("interface_type_defaults");
    let src = r#"interface Source<Item, Key = Item> for T {
    function item(s: T): Item;
    function key(s: T): Key;
}
struct One(n: int): Source<int> {
    export function item(s: One): int -> s.n;
    export function key(s: One): int -> s.n + 1;
}
struct Two(n: int): Source<int, string> {
    export function item(s: Two): int -> s.n;
    export function key(s: Two): string -> "k${s.n}";
}
module M {
    function same(s: Source<int>): int -> s.item() + s.key();
    function named(s: Source<int, string>): string -> s.key();
    export function all(): (int, string) -> (same(One(1)), named(Two(2)));
}
"#;
    build_bodies(&[("M.potion", src)], &potion::Options::default(), &dir);
    assert_erlang(&dir, &["'Potion.M':all() =:= {3, <<\"k2\">>}"]);
}

#[test]
fn json_checks_native_and_beam_agree() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // `Page<T>`: annotations next to a type parameter; `Kid`: a struct in a
    // struct, whose errors name both JSON keys; `Limits`: the ends of 64
    // bits, negative and float bounds.
    let extra = r#"use Json.min as least;

struct Pet(@Json.name("petName") @Json.max_length(3) pet_name: string) {}
struct Kid(@Json.name("petName") @Json.max_length(3) pet_name: string, @Json.name("next") @Json.max_length(1) next_pets: list<Pet> = []) {}
struct Limits(
    @Json.min(-9223372036854775808) @Json.max(Bounds.NONE) low: int = 0,
    @Json.max(9_223_372_036_854_775_806) big: int64 = 0,
    @Json.name("a \"ratio\"\n") @Json.min(-1.5) @Json.max(2) ratio: Option<float>,
    @Json.min_length(1) ids: Option<list<int>>,
) {}
struct Bounds(all: bool) {
    export const FIRST = 1;
    export const NONE = -1;
}
struct Page<T>(@Json.name("allItems") @Json.min_length(1) all_items: list<T>, @least(Bounds.FIRST) page: int = 1) {}

module A {
    export pure function kid(t: string): Result<Kid, string> -> Json.decode<Kid>(t);
    export pure function limits(t: string): Result<Limits, string> -> Json.decode<Limits>(t);
    export pure function page(t: string): Result<Page<int>, string> -> Json.decode<Page<int>>(t);
    export pure function kid_text(t: string): string {
        return match (Json.decode<Kid>(t)) {
            (#ok, k) -> Json.encode(k),
            (#error, e) -> e,
        };
    }
    export pure function limits_text(t: string): string {
        return match (Json.decode<Limits>(t)) {
            (#ok, k) -> Json.encode(k),
            (#error, e) -> e,
        };
    }
    export pure function page_text(t: string): string {
        return match (Json.decode<Page<int>>(t)) {
            (#ok, k) -> Json.encode(k),
            (#error, e) -> e,
        };
    }
    export pure function characters(t: string): int -> String.length(t);
    // Encoding checks nothing, and construction neither.
    export pure function encoded(): string -> Json.encode(Page([1], page: -5));
}
"#
    .to_string();
    let cases = [
        ("kid_text", r#"{"petName": "abc"}"#, r#"{"petName":"abc","next":[]}"#),
        ("kid_text", r#"{"petName": "abcd"}"#, "petName: must have a length of at most 3"),
        ("kid_text", r#"{"pet_name": "abc"}"#, "petName: expected string, found nothing (the field is missing)"),
        ("kid_text", r#"{"petName": 1}"#, "petName: expected string, found int"),
        ("kid_text", r#"{"petName": "a", "next": [{"petName": "abcd"}]}"#, "next[0].petName: must have a length of at most 3"),
        ("kid_text", r#"{"petName": "a", "next": [{"petName": "a"}, {"petName": "b"}]}"#, "next: must have a length of at most 1"),
        // The length of a string is its graphemes, as `String.length`.
        ("kid_text", r#"{"petName": "e\u0301e\u0301e\u0301"}"#, "{\"petName\":\"e\u{301}e\u{301}e\u{301}\",\"next\":[]}"),
        ("kid_text", r#"{"petName": "\r\n\r\n\r\n"}"#, r#"{"petName":"\r\n\r\n\r\n","next":[]}"#),
        ("kid_text", r#"{"petName": "çöşü"}"#, "petName: must have a length of at most 3"),
        // A default is not checked.
        ("limits_text", "{}", r#"{"low":0,"big":0,"a \"ratio\"\n":null,"ids":null}"#),
        ("limits_text", r#"{"low": 0}"#, "low: must be at most -1"),
        ("limits_text", r#"{"low": -9223372036854775808}"#, r#"{"low":-9223372036854775808,"big":0,"a \"ratio\"\n":null,"ids":null}"#),
        // Past 64 bits: the BEAM copy.
        ("limits_text", r#"{"low": -9223372036854775809}"#, "low: must be at least -9223372036854775808"),
        ("limits_text", r#"{"big": 9223372036854775807}"#, "big: must be at most 9223372036854775806"),
        ("limits_text", r#"{"a \"ratio\"\n": 2}"#, r#"{"low":0,"big":0,"a \"ratio\"\n":2.0,"ids":null}"#),
        ("limits_text", r#"{"a \"ratio\"\n": 2.5}"#, r#"["a \"ratio\"\n"]: must be at most 2"#),
        ("limits_text", r#"{"a \"ratio\"\n": -1.75}"#, r#"["a \"ratio\"\n"]: must be at least -1.5"#),
        ("limits_text", r#"{"a \"ratio\"\n": "x"}"#, r#"["a \"ratio\"\n"]: expected float or null, found string"#),
        ("limits_text", r#"{"ids": null}"#, r#"{"low":0,"big":0,"a \"ratio\"\n":null,"ids":null}"#),
        ("limits_text", r#"{"ids": []}"#, "ids: must have a length of at least 1"),
        ("limits_text", r#"{"ids": ["x"]}"#, "ids[0]: expected int, found string"),
        ("page_text", r#"{"allItems": [1, 2], "page": 3}"#, r#"{"allItems":[1,2],"page":3}"#),
        ("page_text", r#"{"allItems": []}"#, "allItems: must have a length of at least 1"),
        ("page_text", r#"{"allItems": [1], "page": 0}"#, "page: must be at least 1"),
    ];
    let mut checks: Vec<String> = cases
        .iter()
        .map(|(f, text, out)| {
            let esc = |t: &str| t.replace('\\', "\\\\").replace('"', "\\\"");
            format!("'Potion.A':{f}(<<\"{}\"/utf8>>) =:= <<\"{}\"/utf8>>", esc(text), esc(out))
        })
        .collect();
    checks.push("'Potion.A':encoded() =:= <<\"{\\\"allItems\\\":[1],\\\"page\\\":-5}\">>".into());
    checks.push("length('Potion.JsonChecks':demo()) =:= 4".into());
    checks.push(r#"['Potion.A':characters(T) || T <- [<<>>, <<"abc">>, <<"e\x{301}\x{e9}"/utf8>>, <<"a\r\n">>]] =:= [0, 3, 2, 2]"#.into());
    for mode in ALL_MODES {
        let dir = out_dir(&format!("json-checks-{mode:?}"));
        let options = potion::Options { beam_fallback: mode != Mode::Native, ..Default::default() };
        let sources = vec![(PathBuf::from("JsonChecks.potion"), read_example("JsonChecks.potion")), (PathBuf::from("A.potion"), extra.clone())];
        let outs = potion::compile_sources_with(sources, &[], &options).unwrap_or_else(|e| panic!("{}", e.render()));
        for out in &outs {
            let forms = potion::write_forms(out, &dir).unwrap();
            potion::erlc(&forms, &dir).unwrap();
        }
        if mode.native() {
            for out in outs.iter().filter(|o| o.rust.is_some()) {
                build_nif(out, &dir);
            }
        }
        let mut all = vec![mode.probe("JsonChecks"), mode.probe("A")];
        all.extend(checks.iter().cloned());
        if mode.native() {
            // How often the BEAM copy ran: not for a text that is not ASCII
            // when its bytes tell that its length is fine.
            for (text, count) in [("abc", 0), ("é", 0), ("éa", 0), ("éé", 1)] {
                all.push(format!(
                    "begin code:ensure_loaded('Potion.A'), F = {{'Potion.A', 'kid$beam', 1}}, 1 = erlang:trace_pattern(F, true, [local, call_count]), {{ok, _}} = 'Potion.A':kid(<<\"{{\\\"petName\\\": \\\"{text}\\\"}}\"/utf8>>), erlang:trace_info(F, call_count) =:= {{call_count, {count}}} end"
                ));
            }
        }
        assert_erlang(&dir, &all.iter().map(String::as_str).collect::<Vec<_>>());
    }
}

/// Annotations that give a `Json.Check<T>`: the same on the BEAM and in
/// native code, in lists and structs, for an `Option` and for a value that
/// looks like an empty one.
#[test]
fn json_own_checks_native_and_beam_agree() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let extra = r#"use JsonOwnChecks.even as pair;

struct Seat(@pair row: int, @A.known side: #none | #left, @A.above(1.5) @Json.max(9) width: float = 1.0) {}
struct Plan(@Json.name("allSeats") @A.short(2) seats: list<Seat>, @JsonOwnChecks.one_of([1, 2]) floor: Option<int>) {}

// A name that is free for a program's own type.
struct Check(id: int) {}

module A {
    @annotation<Field>
    export pure function known(): Json.Check<#none | #left> -> (side -> side == #left, "must be left");
    @annotation<Field>
    export pure function above(least: float): Json.Check<float> -> (x -> x > least, "must be above ${least}");
    @annotation<Field>
    export pure function short(most: int): Json.Check<list<Seat>> -> (xs -> List.length(xs) <= most, "at most ${most} seats");

    export pure function plan(t: string): string {
        return match (Json.decode<Plan>(t)) {
            (#ok, p) -> Json.encode(p),
            (#error, e) -> e,
        };
    }
    export function check(): Check -> Check(1);
}
"#
    .to_string();
    let cases = [
        (r#"{"allSeats": [{"row": 2, "side": "left"}]}"#, r#"{"allSeats":[{"row":2,"side":"left","width":1.0}],"floor":null}"#),
        (r#"{"allSeats": [{"row": 2, "side": "left"}, {"row": 3, "side": "left"}]}"#, "allSeats[1].row: must be even"),
        (r#"{"allSeats": [{"row": 2, "side": "none"}]}"#, "allSeats[0].side: must be left"),
        (r#"{"allSeats": [{"row": 2, "side": "left", "width": 1.5}]}"#, "allSeats[0].width: must be above 1.5"),
        (r#"{"allSeats": [{"row": 2, "side": "left", "width": 10}]}"#, "allSeats[0].width: must be at most 9"),
        (r#"{"allSeats": [{"row": "x", "side": "left"}]}"#, "allSeats[0].row: expected int, found string"),
        (r#"{"allSeats": [{"row": 2, "side": "left"}, {"row": 2, "side": "left"}, {"row": 2, "side": "left"}]}"#, "allSeats: at most 2 seats"),
        (r#"{"allSeats": [], "floor": 3}"#, "floor: is not one of the choices"),
        (r#"{"allSeats": [], "floor": 2}"#, r#"{"allSeats":[],"floor":2}"#),
        (r#"{"allSeats": [], "floor": null}"#, r#"{"allSeats":[],"floor":null}"#),
        // Past 64 bits: the BEAM copy.
        (r#"{"allSeats": [{"row": 9223372036854775809, "side": "left"}]}"#, "allSeats[0].row: must be even"),
    ];
    let esc = |t: &str| t.replace('\\', "\\\\").replace('"', "\\\"");
    let mut checks: Vec<String> = cases.iter().map(|(text, out)| format!("'Potion.A':plan(<<\"{}\"/utf8>>) =:= <<\"{}\"/utf8>>", esc(text), esc(out))).collect();
    checks.push(
        r##"'Potion.JsonOwnChecks':demo() =:= {[<<"{\"name\":\"Ada\",\"seats\":2,\"place\":null}">>, <<"name: please write your name">>, <<"seats: must be even">>, <<"seats: must be at least 1">>, <<"place: is not one of the choices">>], {error, #{<<"name">> => <<"please write your name">>, <<"seats">> => <<"must be even">>}}}"##
            .into(),
    );
    for mode in ALL_MODES {
        let dir = out_dir(&format!("json-own-checks-{mode:?}"));
        let options = potion::Options { beam_fallback: mode != Mode::Native, ..Default::default() };
        let sources = vec![(PathBuf::from("JsonOwnChecks.potion"), read_example("JsonOwnChecks.potion")), (PathBuf::from("A.potion"), extra.clone())];
        let outs = potion::compile_sources_with(sources, &[], &options).unwrap_or_else(|e| panic!("{}", e.render()));
        for out in &outs {
            let forms = potion::write_forms(out, &dir).unwrap();
            potion::erlc(&forms, &dir).unwrap();
        }
        if mode.native() {
            for out in outs.iter().filter(|o| o.rust.is_some()) {
                build_nif(out, &dir);
            }
        }
        let mut all = vec![mode.probe("JsonOwnChecks"), mode.probe("A")];
        all.extend(checks.iter().cloned());
        if mode.native() {
            all.push(
                r#"begin F = {'Potion.A', 'plan$beam', 1}, 1 = erlang:trace_pattern(F, true, [local, call_count]), <<"floor: is not one of the choices">> = 'Potion.A':plan(<<"{\"allSeats\": [], \"floor\": 3}">>), erlang:trace_info(F, call_count) =:= {call_count, 0} end"#
                    .into(),
            );
        }
        assert_erlang(&dir, &all.iter().map(String::as_str).collect::<Vec<_>>());
    }
}

#[test]
fn json_own_check_errors() {
    let even = r#"@annotation<Field> export function even(): Json.Check<int> -> (n -> n % 2 == 0, "must be even");"#;
    let errors = [
        ("struct S(@Q.even a: string);", even, "`@Q.even` checks an `int`, and field `a` is a `string`"),
        ("struct S(@Q.even a: list<int>);", even, "`@Q.even` checks an `int`, and field `a` is a `list<int>`"),
        ("struct S(@Q.even a: int);", &format!("{even} export pure function read(t: string): Result<S, string> -> Json.decode<S>(t);"), "cannot call `even` in a pure function: it is not pure"),
        (
            "struct S<T>(@Q.few a: list<T>);",
            "@annotation<Field> export function few(): Json.Check<list<int>> -> (xs -> List.length(xs) < 3, \"too many\"); export function read(t: string): Result<S<string>, string> -> Json.decode<S<string>>(t);",
            "`@Q.few` checks a `list<int>`, and field `a` is a `list<string>`",
        ),
        ("struct S(a: int);", "export function pair(): (Fn<int, bool>, int) -> (n -> n, 1);", "type mismatch"),
        ("struct S(a: int);", "export function any(): Check<int> -> (n -> true, \"\");", "unknown type `Check`"),
    ];
    for (decl, body, expected) in errors {
        let src = format!("{decl}\nmodule Q {{ {body} export function z(): int {{ return 0; }} }}");
        let message = compile_error(&[("Q.potion", &src)], &potion::Options::default());
        assert!(message.contains(expected), "{decl} {body}\n  wanted: {expected}\n  got: {message}");
    }
}

#[test]
fn json_check_errors() {
    let errors = [
        ("struct S(@Json.min(1) a: string);", "`@Json.min` checks a `float | int`, and field `a` is a `string`"),
        ("struct S<T>(@Json.min(1) a: T);", "`@Json.min` checks a `float | int`, and field `a` is a `T`"),
        ("struct S(@Json.min(1) a: int | string);", "`@Json.min` checks a `float | int`, and field `a` is an `int | string`"),
        ("struct S(@Json.min(\"a\") a: int);", "type mismatch: expected `float | int`, found `string`"),
        ("struct S(@Json.max_length(1) a: int);", "`@Json.max_length` checks a `list<int> | string`, and field `a` is an `int`"),
        ("struct S(@Json.min_length(1.5) a: string);", "type mismatch: expected `int`, found `float`"),
        ("use Json.min as least;\nstruct S(@least(1) a: string);", "`@least` checks a `float | int`"),
    ];
    for (decl, expected) in errors {
        let src = format!("{decl}\nmodule Q {{ export function z(): int {{ return 0; }} }}");
        let message = compile_error(&[("Q.potion", &src)], &potion::Options::default());
        assert!(message.contains(expected), "{decl}\n  wanted: {expected}\n  got: {message}");
    }
}

#[test]
fn json_constraint() {
    // `<T: json>`: the call passes how to read and write its `T`, as the
    // last argument.
    let src = r#"
interface Money for T {
    function empty(): T;
    function cents(m: T): int;
}

struct Euro(amount: int): Money {
    export function empty(): Euro -> Euro(0);
    export function cents(e: Euro): int -> e.amount;
}

struct Request(body: string);
struct Response(status: int, body: string);
struct HttpError(status: int, message: string);
struct User(name: string, age: int = 0);
struct Box<A>(label: string, value: Option<A>);
struct Store(name: string) {
    export function put<T: json>(s: Store, value: T): string -> "${s.name}:${Json.encode(value)}";
}

module M {
    type Nested = #null | list<Nested>;

    export function body<T: json>(req: Request): Result<T, HttpError> {
        return match (Json.decode<T>(req.body)) {
            (#ok, value) -> Ok(value),
            (#error, why) -> Error(HttpError(400, why)),
        };
    }

    export function json<T: json>(value: T, status: int = 200): Response -> Response(status, body: Json.encode(value));

    export function write<T: json>(value: T): string -> Json.encode(value);

    // Passed on, in a list and in a struct.
    export function twice<T: json>(value: T): string -> "${write(value)} ${write([value])} ${json(Box("b", Ok(value))).body}";

    export function maybe<T: json>(value: Option<T>): string -> Json.encode(value);

    export function boxed<T: json>(text: string): Result<Box<T>, string> -> Json.decode<Box<T>>(text);

    export function keyed<T: json>(text: string): Result<map<string, list<T>>, string> -> Json.decode<map<string, list<T>>>(text);

    export function numbers<N: number>(xs: list<N>): string -> Json.encode(xs);

    export function zero<T: Money & json>(sample: T): string -> "${Json.encode(T.empty())} ${sample.cents()}";

    export inline function quick<T: json>(value: T): string -> Json.encode([value]);

    // In a loop, a `match` arm, a lambda and a spawn block.
    export function each<T: json>(xs: list<T>): list<string> {
        let out: list<string> = [];
        for (const x in xs) {
            out = [Json.encode(x), ...out];
        }
        return [...out, ...List.map(xs, (x) -> Json.encode([x]))];
    }

    export function pick<T: json>(v: Option<T>, text: string): string {
        return match (v) {
            #none -> match (Json.decode<T>(text)) {
                (#ok, x) -> Json.encode(x),
                (#error, e) -> e,
            },
            (#ok, x) -> Json.encode([x]),
        };
    }

    export function later<T: json>(v: T): string receives string {
        const me = self();
        spawn {
            send(me, Json.encode(v));
        }
        return receive { s -> s };
    }

    export function all(): list<bool> receives string {
        const s = Store("db");
        return [
            body<User>(Request("{\"name\": \"Ada\", \"age\": 36}")) == Ok(User("Ada", 36)),
            body<User>(Request("{\"name\": 3}")) == Error(HttpError(400, "name: expected string, found int")),
            body<list<int>>(Request("[1, 2]")) == Ok([1, 2]),
            json([1, 2]) == Response(200, "[1,2]"),
            json(User("Bo"), 201) == Response(201, "{\"name\":\"Bo\",\"age\":0}"),
            twice(7) == "7 [7] {\"label\":\"b\",\"value\":7}",
            maybe(Ok("x")) == "\"x\"",
            maybe<string>(#none) == "null",
            boxed<int>("{\"label\": \"a\"}") == Ok(Box<int>("a", #none)),
            boxed<int>("{\"label\": \"c\", \"value\": \"no\"}") == Error("value: expected int or null, found string"),
            keyed<float>("{\"a\": [1, 2.5]}") == Ok({"a": [1.0, 2.5]}),
            numbers([1.5, 2.0]) == "[1.5,2.0]",
            numbers<int64>([3]) == "[3]",
            zero(Euro(5)) == "{\"amount\":0} 5",
            quick("q") == "[\"q\"]",
            s.put({"a": true}) == "db:{\"a\":true}",
            List.map([1, 2], write) == ["1", "2"],
            each([1, 2]) == ["2", "1", "[1]", "[2]"],
            pick<int>(#none, "5") == "5",
            pick(Ok("a"), "") == "[\"a\"]",
            later(#null) == "null",
            write<Json>({"k": [1, 2.5, #null]}) == "{\"k\":[1,2.5,null]}",
        ];
    }

    // `null` would mean two things: known when the call runs.
    export function nullable_twice(): string -> maybe<Option<int>>(Ok(#none));

    export function json_twice(): string -> maybe<Json>(Ok(#null));

    export function nested_twice(): string -> maybe<Nested>(Ok(#null));
}
"#;
    let dir = out_dir("json_constraint");
    let outs = build_bodies(&[("M.potion", src)], &potion::Options::default(), &dir);
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    if have_erlang() {
        assert_erlang(
            &dir,
            &[
                "lists:all(fun(X) -> X end, 'Potion.M':all())",
                "length('Potion.M':all()) =:= 22",
                // The description is the last argument, after the defaults.
                "'Potion.M':write([1, 2], {list, int}) =:= <<\"[1,2]\">>",
                "erlang:function_exported('Potion.M', json, 2) andalso erlang:function_exported('Potion.M', json, 3)",
                "try 'Potion.M':nullable_twice() of _ -> false catch error:{json_null_twice, {option, int}} -> true end",
                "try 'Potion.M':json_twice() of _ -> false catch error:{json_null_twice, _} -> true end",
                "try 'Potion.M':nested_twice() of _ -> false catch error:{json_null_twice, _} -> true end",
            ],
        );
    }
    let errors = [
        // At the call: types with no JSON form.
        ("function w<T: json>(v: T): string -> Json.encode(v);\nfunction f(p: pid<int>): string -> w(p);", "`w` cannot read or write a `pid<int>`: it has no JSON form (`w` takes a `T: json`)"),
        ("function w<T: json>(v: T): string -> Json.encode(v);\nfunction f(p: pid<int>): string -> w<pid<int>>(p);", "cannot read or write a `pid<int>`"),
        ("function w<T: json>(v: T): string -> Json.encode(v);\nfunction f(xs: Iterable<int>): string -> w(xs);", "cannot read or write an `Iterable<int>`: it may be a stream"),
        ("function w<T: json>(v: T): string -> Json.encode(v);\nfunction f(x: atom): string -> w(x);", "cannot read or write an `atom`"),
        ("function w<T: json>(v: T): string -> Json.encode(v);\nfunction f(): string -> w([]);", "cannot tell what `T` is in this call of `w`: it is `list<?>`"),
        ("function r<T: json>(t: string): Result<T, string> -> Json.decode<T>(t);\nfunction f(): bool -> r(\"1\") == Ok(1);", "cannot tell what `T` is in this call of `r`"),
        // Passed on, a `T` needs the constraint too.
        ("function w<T: json>(v: T): string -> Json.encode(v);\nfunction f<U>(v: U): string -> w(v);", "`w` cannot read or write a `U`, which may be any type: write `<U: json>`"),
        ("function f<T>(v: list<T>): string -> Json.encode(v);", "cannot read or write a `T`, which may be any type: write `<T: json>`"),
        // The constraint itself.
        ("function f<T: number & json>(v: T): string -> Json.encode(v);", "`number` is `int`, `int64` or `float`, which have a JSON form already: write `<T: number>`"),
        ("function f<T: json & json>(v: T): string -> Json.encode(v);", "`json` is listed twice in the constraints of `T`"),
        ("function f<T: json>(v: T): int -> T.size(v);", "`T: json` says only that a `T` has a JSON form, so it has no functions"),
        ("function f<T: json>(v: T): int -> v.size();", "`.size(...)` calls a function of a struct, and `T` is not one"),
    ];
    for (body, expected) in errors {
        let src = format!("module Q {{ {body}\n export function z(): int {{ return 0; }} }}");
        let message = compile_error(&[("Q.potion", &src)], &potion::Options::default());
        assert!(message.contains(expected), "{body}\n  wanted: {expected}\n  got: {message}");
    }
    // An extern struct lists only some of its fields.
    let src = "extern elixir module Foo.Bar { struct Baz(a: int); }\nmodule Q { function w<T: json>(v: T): string -> Json.encode(v);\n export function f(b: Baz): string -> w(b); }";
    let message = compile_error(&[("Q.potion", src)], &potion::Options::default());
    assert!(message.contains("an extern struct lists only some of its fields"), "{message}");
    // A call through an interface checks no constraint and passes none of
    // the arguments `json` and `number` take (it crashed with `undef`).
    for bound in ["json", "number"] {
        let src = format!(
            "interface Dump for T {{ function dump<X>(d: T, x: X): string; }}\nstruct D(n: int): Dump {{ export function dump<X: {bound}>(d: D, x: X): string -> \"d\"; }}"
        );
        let message = compile_error(&[("D.potion", &src)], &potion::Options::default());
        let want = format!("`dump` implements `Dump`, whose `dump` has no constraints: a call through `Dump` checks none, so `X` cannot have one here (`<X: {bound}>`)");
        assert!(message.contains(&want), "{message}");
    }
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // From another file: the call there builds the description.
    let http = "struct Request(body: string);\nstruct Response(status: int, body: string);\nmodule Http {\n export function body<T: json>(req: Request): Result<T, string> -> Json.decode<T>(req.body);\n export function json<T: json>(value: T, status: int = 200): Response -> Response(status, body: Json.encode(value));\n}";
    let app = "struct User(name: string);\nmodule App {\n export function run(): (Result<User, string>, Response, Response) -> (Http.body<User>(Request(\"{\\\"name\\\": \\\"Ada\\\"}\")), Http.json([User(\"Bo\")]), Http.json(#none |> Option.unwrap_or(1), 202));\n}";
    let dir = out_dir("json_two_files");
    let outs = build_bodies(&[("Http.potion", http), ("App.potion", app)], &potion::Options::default(), &dir);
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    assert_erlang(
        &dir,
        &["'Potion.App':run() =:= {{ok, #'Potion.User':'User'{name = <<\"Ada\">>}}, #'Potion.Response':'Response'{status = 200, body = <<\"[{\\\"name\\\":\\\"Bo\\\"}]\">>}, #'Potion.Response':'Response'{status = 202, body = <<\"1\">>}}"],
    );
    // The example.
    let dir = out_dir("json_bodies");
    let outs = build_bodies(&[("JsonBodies.potion", &read_example("JsonBodies.potion"))], &potion::Options::default(), &dir);
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    assert_erlang(
        &dir,
        &[
            "'Potion.JsonBodies':demo() =:= [<<\"201 {\\\"name\\\":\\\"Ada\\\",\\\"email\\\":\\\"ada@example.com\\\",\\\"plan\\\":\\\"free\\\"}\">>, <<\"400 {\\\"status\\\":400,\\\"message\\\":\\\"/signup: email: expected string, found nothing (the field is missing)\\\"}\">>, <<\"200 {\\\"items\\\":[{\\\"name\\\":\\\"tea\\\",\\\"price\\\":2.5},{\\\"name\\\":\\\"cake\\\",\\\"price\\\":4.0}],\\\"next\\\":2}\">>, <<\"200 {\\\"items\\\":[\\\"a\\\",\\\"b\\\"],\\\"next\\\":null}\">>, <<\"200 3\">>, <<\"404 null\">>]",
        ],
    );
}

#[test]
fn method_calls_on_values_that_are_not_structs() {
    // On a union the error says how to pick the member (it said "unknown
    // module `s`").
    let shape = "interface Shape for T { function area(s: T): float; }\nstruct Circle(r: float): Shape { export function area(c: Circle): float -> 3.0 * c.r * c.r; }\n";
    let cases = [
        (
            format!("{shape}module U {{ export function f(v: Shape | #none): float -> match (v) {{ #none if 1 > 2 -> 0.0, s -> s.area() }}; }}"),
            "`.area(...)` calls a function of a struct, and `#none | Shape` is not one: pick the `Shape` with a typed pattern first, as in `s: Shape -> s.area(...)`",
        ),
        (format!("{shape}struct Order(shape: Shape | #none);\nmodule U {{ export function f(o: Order): float -> o.shape.area(); }}"), "as in `x: Shape -> x.area(...)`"),
        ("module U { export function f(n: int): int -> n.foo(); }".to_string(), "`.foo(...)` calls a function of a struct, and `int` is not one"),
        ("module U { export function f(): int -> nothing.here(1); }".to_string(), "unknown module `nothing` (no `nothing.potion` found)"),
    ];
    for (src, want) in &cases {
        let got = compile_error(&[("U.potion", src.as_str())], &potion::Options::default());
        assert!(got.contains(want), "{src}\n  wanted: {want}\n  got: {got}");
    }
    // A module of the variable's name still wins, and a typed name works.
    let src = format!(
        "{shape}extern module lists {{ function reverse(xs: list<int>): list<int>; }}\n\
         module U {{\n\
             export function f(): list<int> {{ const lists = [1]; return lists.reverse(lists); }}\n\
             export function g(v: Shape | #none): float -> match (v) {{ #none -> 0.0, s: Shape -> s.area() }};\n\
             export function h(v: Shape | #none): float -> match (v) {{ #none -> 0.0, s -> s.area() }};\n\
         }}"
    );
    potion::compile_sources_with(vec![(PathBuf::from("U.potion"), src)], &[], &potion::Options::default()).unwrap_or_else(|e| panic!("{}", e.render()));
}

#[test]
fn iterables() {
    // What the type checker refuses.
    let page = "struct Page(rows: list<int>): Iterable<int> { export function iterate(p: Page): stream<int> -> Stream.from(p.rows); }\n";
    let cases: &[(&str, &str)] = &[
        ("struct Box(v: int);\nmodule U { export function f(b: Box): int { let n = 0; for (const x in b) { n += x; } return n; } }", "or an `Iterable` (a struct that implements it), not `Box`"),
        ("server Rows(rows: list<int> = []): Iterable<int> { export call iterate(s: Rows): stream<int> -> Stream.from(s.rows); }", "a server cannot implement `Iterable`"),
        ("module U { export function f(x: Iterable<int> | list<string>): int -> 1; }", "`Iterable<int>` and `list<string>` cannot be told apart at run time"),
        ("module U { export function f(x: Iterable<int> | stream<string>): int -> 1; }", "`Iterable<int>` and `stream<string>` cannot be told apart at run time"),
        ("module U { export function f(x: Iterable<int> | Fn<int>): int -> 1; }", "`Fn<int>` and `Iterable<int>` cannot be told apart at run time"),
        ("module U { export function f(a: Iterable<int>, b: Iterable<int>): bool -> a == b; }", "`Iterable` values cannot be compared with `==`"),
        ("interface Iterable<X> for T { function iterate(c: T): list<X>; }", "`Iterable` is the lib's interface that `for` goes over"),
        ("struct Iterable(n: int);", "give this struct another name, or put it in a namespace"),
        ("module U { export function count<T: Iterable<string>>(xs: T): int -> 1; export function g(): int -> count([1, 2]); }", "`count` needs `T` to implement `Iterable<string>`, and a `list<int>` is an `Iterable<int>`"),
        ("module U { export function count<T: Iterable<int>>(xs: T): int -> 1; export function g(): int -> count({1: 2}); }", "and a `map<int, int>` is an `Iterable<(int, int)>`"),
        ("interface Money for T { function empty(): T; }\nmodule U { export function count<T: Iterable<int> & Money>(xs: T): int -> 1; export function g(): int -> count([1]); }", "a list, a map or a stream implements only `Iterable`"),
        ("extern module lists { function sum(xs: Iterable<int>): int; }\nmodule U { export function g(): int -> lists.sum([1]); }", "cannot use an `Iterable` in an `extern` declaration yet (`sum`)"),
        ("module U { export function f(): stream<int> -> [1, 2].iterate(); }", "`.iterate(...)` calls a function of a struct, and `list<int>` is not one"),
        ("struct Box(items: Iterable<int>);\nmodule U { export function f(b: Box): string -> Json.encode(b); }", "`Json.encode` cannot read or write an `Iterable<int>`: it may be a stream"),
        // An extern block of that name would hide the lib's.
        ("extern module lists as Iterable { function reverse(xs: list<int>): list<int>; }\nmodule U { export function f(): list<int> -> Iterable.reverse([1]); }", "call `lists` by another name (`as ...`)"),
        ("extern elixir module Foo.Bar { struct Iterable(a: int); }\nmodule U { export function f(): int -> 1; }", "(lib/Iterable.potion): give this struct another name"),
        // A `match` picks structs, not lists, maps or streams.
        ("module U { export function f(xs: Iterable<int>): int -> match (xs) { l: list<int> -> 1, _ -> 2 }; }", "`list<int>` cannot be checked against `Iterable<int>` at run time"),
    ];
    for (src, want) in cases {
        let got = compile_error(&[("U.potion", src)], &potion::Options::default());
        assert!(got.contains(want), "{src}\n  wanted: {want}\n  got: {got}");
    }
    let pure = format!("{page}pure module U {{ export function f(p: Page): int {{ let n = 0; for (const x in p) {{ n += x; }} return n; }} }}");
    let got = compile_error(&[("U.potion", &pure)], &potion::Options::default());
    assert!(got.contains("cannot call `Page.iterate` in a pure function: it is not pure"), "{got}");
    // Every struct that implements it is not all of it: a `_` takes the rest.
    let picks = format!("{page}module U {{ export function f(xs: Iterable<int>): int -> match (xs) {{ _: Page -> 1 }}; }}");
    let got = compile_error(&[("U.potion", &picks)], &potion::Options::default());
    assert!(got.contains("this `match` does not cover `_: Iterable<int>`"), "{got}");
    // One in a namespace is an ordinary interface: `for` does not go over it.
    let own = "namespace App;\ninterface Iterable<X> for T { function iterate(c: T): list<X>; }\n\
               struct Bag(xs: list<int>): Iterable<int> { export function iterate(b: Bag): list<int> -> b.xs; }\n\
               module U { export function f(b: Bag): int { let n = 0; for (const x in b) { n += x; } return n; } }";
    let got = compile_error(&[("U.potion", own)], &potion::Options::default());
    assert!(got.contains("it implements `App.Iterable`, not the lib's `Iterable`"), "{got}");
    // A list's own `for` goes over it directly; a struct's calls its `iterate`.
    let plain = format!("{page}module P {{ export function f(xs: list<int>, p: Page): int {{ let n = 0; for (const x in xs) {{ n += x; }} return n; }} export function g(p: Page): list<int> -> [x in p -> x]; }}");
    let outs = potion::compile_sources_with(vec![(PathBuf::from("P.potion"), plain)], &[], &potion::Options::default()).unwrap_or_else(|e| panic!("{}", e.render()));
    let p = outs.iter().find(|o| o.module == "P").unwrap();
    let function = |name: &str| p.forms.split("{function,").find(|f| f.contains(&format!(",'{name}',"))).unwrap_or_default();
    assert!(!function("f").contains("iterate"), "{}", function("f"));
    assert!(function("g").contains("{remote,2,{atom,2,'Potion.Page'},{atom,2,'iterate'}}"), "{}", function("g"));
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("iterables");
    let outs = build_bodies(&[("Iterables.potion", &read_example("Iterables.potion"))], &potion::Options::default(), &dir);
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    assert_erlang(
        &dir,
        &[
            "'Potion.Iterables':demo() =:= {[<<\"TEA\">>, <<\"COFFEE\">>], #{<<\"tea\">> => 3, <<\"coffee\">> => 6}, <<\"3...2...1...\">>, [6, 55, 10, 11], 3, [<<\"milk=1\">>, <<\"tea=3\">>], [<<\"sugar=2\">>], 64}",
            // From Erlang, through the interface's module.
            "'Potion.Iterables':total([1, 2]) =:= 3",
            "'Potion.Iterables':total(#'Potion.Countdown':'Countdown'{from = 3}) =:= 6",
            "is_function('Potion.Iterable':iterate([1]), 0)",
        ],
    );
    let edge = "extern module erlang {
            unchecked function get(k: atom): int;
            unchecked function put(k: atom, v: int): void;
        }
        struct Naturals(from: int): Iterable<int> {
            export function iterate(n: Naturals): stream<int> -> Stream.iterate(n.from, (k) -> k + 1);
        }
        // Counts the calls of its `iterate`.
        struct Counted(xs: list<int>): Iterable<int> {
            export function iterate(c: Counted): stream<int> {
                erlang.put(#calls, erlang.get(#calls) + 1);
                return Stream.from(c.xs);
            }
        }
        interface Summed for T {
            function items(s: T): Iterable<int>;
            function total(s: T): int {
                let n = 0;
                for (const x in s.items()) {
                    n += x;
                }
                return n;
            }
        }
        struct Listed(xs: list<int>): Summed {
            export function items(l: Listed): Iterable<int> -> l.xs;
        }
        struct Counting(c: Counted): Summed {
            export function items(c: Counting): Iterable<int> -> c.c;
        }
        module Edge {
            export function to_list<A>(xs: Iterable<A>): list<A> -> [x in xs -> x];
            export function maybe(v: Iterable<int> | #none): int {
                return match (v) {
                    #none -> -1,
                    xs: Iterable<int> -> List.length(to_list(xs)),
                };
            }
            export function first_over(limit: int): int {
                for (const n in Naturals(1)) {
                    if (n * n > limit) {
                        return n;
                    }
                }
                return 0;
            }
            export function calls(): (int, int, list<int>) {
                erlang.put(#calls, 0);
                const c = Counted([1, 2, 3]);
                let sum = 0;
                for (const x in c) {
                    sum += x;
                }
                const after_for = erlang.get(#calls);
                const squares = [x in c -> x * x];
                return (after_for, erlang.get(#calls), squares);
            }
            export function order(): bool {
                const m = {\"z\": 1, \"a\": 2, \"m\": 3};
                return [p in m -> p] == to_list(m);
            }
            export function streams(): list<list<int>> {
                const its: list<Iterable<int>> = [[1, 2], Stream.range(1, 3), Naturals(7) |> Iterable.iterate() |> Stream.take(1), []];
                return List.map(its, Iterable.iterate) |> List.map((s) -> Stream.to_list(s));
            }
            // Structs and Iterable values among several sources: each
            // `iterate` runs when its source is evaluated.
            export function sources(): (list<(int, int)>, int, list<(int, int)>, int, list<(int, int)>, int) {
                erlang.put(#calls, 0);
                let pairs: list<(int, int)> = [];
                outer: for (const n in [1, 2, 3], x in Counted([n, n * 10])) {
                    if (n == 3) {
                        break outer;
                    }
                    pairs = [...pairs, (n, x)];
                }
                const later = erlang.get(#calls);
                erlang.put(#calls, 0);
                const first = [x in Counted([1, 2]), s in [5, 6] -> (x, s)];
                const first_calls = erlang.get(#calls);
                erlang.put(#calls, 0);
                const ranged = [i in 1..3, x in Counted([i * 100]) -> (i, x)];
                return (pairs, later, first, first_calls, ranged, erlang.get(#calls));
            }
            export function nested(its: list<Iterable<int>>): list<int> {
                erlang.put(#calls, 0);
                return [it in its, x in it -> x];
            }
            export function kind(xs: Iterable<int>): string {
                return match (xs) {
                    _: Naturals -> \"naturals\",
                    _ -> \"other\",
                };
            }
            export function kinds(): list<string> -> [kind([1]), kind(Naturals(1)), kind(Stream.from([1])), kind(Counted([]))];
            export function summed(): (int, int) {
                erlang.put(#calls, 0);
                return (Listed([1, 2]).total(), Counting(Counted([3, 4])).total());
            }
            export function demo(): (list<int>, list<string>, list<(string, int)>, int, int, int, int, int, (int, int, list<int>), bool) {
                return (to_list([3, 4]), to_list(Stream.from([\"a\"])), to_list({\"k\": 1}), maybe(#none), maybe([1, 2, 3]), maybe(Naturals(5) |> Iterable.iterate() |> Stream.take(2)), maybe([]), first_over(50), calls(), order());
            }
        }";
    let edge_dir = out_dir("iterables-edge");
    build_bodies(&[("Edge.potion", edge)], &potion::Options::default(), &edge_dir);
    assert_erlang(
        &edge_dir,
        &[
            "'Potion.Edge':demo() =:= {[3, 4], [<<\"a\">>], [{<<\"k\">>, 1}], -1, 3, 2, 0, 8, {1, 2, [1, 4, 9]}, true}",
            "'Potion.Edge':streams() =:= [[1, 2], [1, 2, 3], [7], []]",
            "'Potion.Edge':summed() =:= {3, 7}",
            "'Potion.Edge':sources() =:= {[{1, 1}, {1, 10}, {2, 2}, {2, 20}], 3, [{1, 5}, {1, 6}, {2, 5}, {2, 6}], 1, [{1, 100}, {2, 200}, {3, 300}], 3}",
            "'Potion.Edge':nested([[1, 2], 'Potion.Stream':range(3, 4), #'Potion.Counted':'Counted'{xs = [5]}]) =:= [1, 2, 3, 4, 5]",
            "'Potion.Edge':kinds() =:= [<<\"other\">>, <<\"naturals\">>, <<\"other\">>, <<\"other\">>]",
        ],
    );
    // In a project, with the struct in another file; the editor check agrees.
    let root = dir.join("proj");
    write_project(
        &root,
        &[
            ("src/Page.potion", "struct Page<A>(rows: list<A>, number: int): Iterable<A> {\n    export function iterate<A>(p: Page<A>): stream<A> -> Stream.from(p.rows);\n}\n"),
            ("src/Report.potion", "module Report {\n    export function rows(p: Page<string>): list<string> -> [r in p -> r];\n\n    export function total<T: Iterable<int>>(xs: T): int {\n        let n = 0;\n        for (const x in xs) {\n            n += x;\n        }\n        return n;\n    }\n\n    export function demo(): (list<string>, int, int) -> (rows(Page([\"a\"], 1)), total(Page([1, 2], 2)), total([3]));\n}\n"),
        ],
    );
    let project = potion::project::Project::find(&root.join("src/Report.potion")).unwrap().unwrap();
    let outs = potion::compile_project(&project, &potion::Options::default()).unwrap_or_else(|e| panic!("{}", e.render()));
    for f in ["src/Page.potion", "src/Report.potion"] {
        let path = root.join(f);
        potion::check_file(&path, &std::fs::read_to_string(&path).unwrap(), &[]).unwrap_or_else(|e| panic!("{f}: {}", e.message));
    }
    for o in outs.iter().filter(|o| !o.extern_only) {
        let forms = potion::write_forms(o, &project.output).unwrap();
        potion::erlc(&forms, &project.output).unwrap();
    }
    assert_erlang(&project.output, &["'Potion.Report':demo() =:= {[<<\"a\">>], 3, 3}"]);
}

#[test]
fn interfaces() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("interfaces");
    let outs = build_bodies(&[("Interfaces.potion", &read_example("Interfaces.potion"))], &potion::Options::default(), &dir);
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    assert_erlang(
        &dir,
        &[
            "'Potion.Interfaces':demo() =:= {9.14, [<<\"circle of area 3.14\">>, <<\"a 2.0 by 3.0 rectangle\">>], [0, 4], 2, 10}",
            // The interface's module passes calls on, for Erlang and Elixir too.
            "'Potion.Shape':area(#'Potion.Circle':'Circle'{radius = 2.0}) =:= 12.56",
        ],
    );
    // Interfaces in other files, generic ones, values and patterns.
    let money = "interface Money for T {\n\
        function empty(): T;\n\
        function add(a: T, b: T): T;\n\
        function total(a: T): int;\n\
        function is_more(a: T, other: Money): bool;\n\
        function label(a: T): string -> \"money\";\n\
        function describe(a: T): string;\n\
        function describe(a) -> \"${a.label()}: ${a.total()}\";\n\
    }\n";
    let shop = "struct Euro(cents: int): Money {\n\
        export function empty(): Euro -> Euro(0);\n\
        export function add(a: Euro, b: Euro): Euro -> Euro(a.cents + b.cents);\n\
        export function total(a: Euro): int -> a.cents;\n\
        export function is_more(a: Euro, other: Money): bool -> a.cents > other.total();\n\
        export function label(a: Euro): string -> \"euro\";\n\
    }\n\
    struct Lira(kurus: int): Money {\n\
        export function empty(): Lira -> Lira(0);\n\
        export function add(a: Lira, b: Lira): Lira -> Lira(a.kurus + b.kurus);\n\
        export function total(a: Lira): int -> a.kurus / 30;\n\
        export function is_more(a: Lira, other: Money): bool -> a.total() > other.total();\n\
    }\n\
    interface Container<Item> for T {\n\
        function items(c: T): list<Item>;\n\
        function size(c: T): int -> List.length(c.items());\n\
    }\n\
    struct Page<A>(rows: list<A>): Container<A> {\n\
        export function items<A>(p: Page<A>): list<A> -> p.rows;\n\
    }\n\
    module Shop {\n\
        function name(m: Money): string;\n\
        function name(e: Euro) -> \"E${e.cents}\";\n\
        function name(Lira(kurus)) -> \"L${kurus}\";\n\
        function name(_) -> \"?\";\n\
        function pages(cs: list<Container<int>>): int -> List.reduce(cs, 0, (n, c) -> n + c.size());\n\
        function kind(m: Money): int -> match (m) { _: Euro -> 1, other: Money -> 2 };\n\
        export function demo(): (list<string>, list<int>, bool, list<string>, Option<Money>, int, list<int>) {\n\
            const ms: list<Money> = [Euro(150), Lira(900)];\n\
            const first: Option<Money> = List.first(ms);\n\
            const c: Container<int> = Page(rows: [4, 5]);\n\
            const size = c.size;\n\
            return (List.map(ms, Money.label), List.map(ms, kind), Euro(5).is_more(Lira(30)), [...List.map(ms, Money.describe), ...List.map(ms, name)], first, pages([Page(rows: [1]), c]) + size(), Page(rows: [7]).items());\n\
        }\n\
    }\n";
    let dir2 = out_dir("interfaces_more");
    let outs = build_bodies(&[("Money.potion", money), ("Shop.potion", shop)], &potion::Options::default(), &dir2);
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    assert_erlang(
        &dir2,
        &["'Potion.Shop':demo() =:= {[<<\"euro\">>, <<\"money\">>], [1, 2], true, [<<\"euro: 150\">>, <<\"money: 30\">>, <<\"E150\">>, <<\"L900\">>], {ok, #'Potion.Euro':'Euro'{cents = 150}}, 5, [7]}"],
    );
    let errors = [
        ("module Q { export function f(m: Money, n: Money): Money -> m.add(n); }", "`Money.add` cannot be called on a `Money` value: its parameter `b` is a `T` too"),
        ("module Q { export function f(): Money -> Money.empty(); }", "`Money.empty` cannot be called on a `Money` value: its first parameter is not the `T`"),
        ("module Q { export function f(m: Money | Euro): int -> 0; }", "cannot be told apart at run time"),
        ("module Q { export function f(m: Money | map<string, int>): int -> 0; }", "cannot be told apart at run time"),
        ("module Q { export function f(m: Money): string -> Json.encode(m); }", "its structs differ"),
        ("module Q { export function f(m: Money): int -> match (m) { e: Euro -> 1 }; }", "does not cover `_: Money`"),
        ("struct X(a: int) {}\nmodule Q { export function f(m: Money): int -> match (m) { e: X -> 1, _ -> 0 }; }", "`X` does not implement `Money`"),
        ("struct X(a: int): Money {}\nmodule Q { export function f(): int -> 0; }", "`X` implements `Money`, so it writes `export function add(a: X, b: X): X`"),
        ("struct X(a: int): Money { export function empty(): X -> X(0); export function add(a: X, b: int): X -> a; export function total(a: X): int -> 0; export function is_more(a: X, o: Money): bool -> true; }\nmodule Q { export function f(): int -> 0; }", "its signature is `function add(a: X, b: X): X`, and here it is `function add(a: X, b: int): X`"),
        ("struct X(a: int): Money { export function empty(): X -> X(0); export function add(a: X, b: X): X -> a; function total(a: X): int -> 0; export function is_more(a: X, o: Money): bool -> true; }\nmodule Q { export function f(): int -> 0; }", "`total` implements `Money`, so it is exported"),
        ("struct X(a: int): Money, Money {}\nmodule Q { export function f(): int -> 0; }", "`Money` is listed twice"),
        ("module Q: Money { export function f(): int -> 0; }", "a module does not implement interfaces"),
        ("struct X(a: int): Euro {}\nmodule Q { export function f(): int -> 0; }", "`Euro` is not an interface"),
        ("module Q { export pure function f(m: Money): int64 -> 0; }", "cannot use `Money` in a pure function yet"),
        ("module Q { export function f(m: Money): string -> m.nope(); }", "interface `Money` has no function `nope`"),
        ("interface Bad for T { function n(a: T): int; function twice(a: T): string -> a.n() + 1; }\nstruct X(a: int): Bad { export function n(x: X): int -> 1; }\nmodule Q { export function f(): int -> 0; }", "the default body of `Bad.twice` does not fit `X`"),
        ("interface W for T { export function g(a: T): int; }\nmodule Q { export function f(): int -> 0; }", "an interface's functions are not marked `export`"),
        ("interface W for T { function g(a: T): int -> 1; function g(b: string): int -> 2; }\nmodule Q { export function f(): int -> 0; }", "typed clauses"),
        ("struct X(): Money { }\nmodule Q { export function f(): int -> 0; }", "so it writes"),
        ("struct X() { }\nmodule Q { export function f(): int -> 0; }", "a struct has at least one field"),
        ("module Q { export function f(m: Money | pid<int>): int -> 0; }", "cannot be told apart at run time"),
        ("server S() { export call ping(s: S): int -> 1; }\nmodule Q { export function f(m: Money | server<S>): int -> 0; }", "cannot be told apart at run time"),
        ("interface D for T { function d(s: T, prefix: string = \"a\"): string; }\nstruct X(): D { export function d(s: X, prefix: string = \"b\"): string -> prefix; }\nmodule Q { export function f(): int -> 0; }", "parameter `prefix` of `d` must have the same default as in `D`"),
        ("module Q { export function f(m: Container<Nope>): int -> 0; }", "unknown type `Nope`"),
    ];
    let euro = "struct Euro(cents: int): Money {\n export function empty(): Euro -> Euro(0);\n export function add(a: Euro, b: Euro): Euro -> Euro(a.cents + b.cents);\n export function total(a: Euro): int -> a.cents;\n export function is_more(a: Euro, other: Money): bool -> a.cents > other.total();\n}\n";
    for (body, expected) in errors {
        let message = compile_error(&[("Q.potion", body), ("Money.potion", money), ("Euro.potion", euro)], &potion::Options::default());
        assert!(message.contains(expected), "{body}: {message}");
    }
}

#[test]
fn constraints() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("constraints");
    let outs = build_bodies(&[("Constraints.potion", &read_example("Constraints.potion"))], &potion::Options::default(), &dir);
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    assert_erlang(
        &dir,
        &[
            "'Potion.Constraints':demo() =:= {6, 4.0, 9, 1.5, 9, #'Potion.Euro':'Euro'{amount = 400}, <<\"3 euro\">>, <<\"30 lira\">>}",
            // What `T` is comes last: `0`, `0.0`, `int64`, or the struct.
            "'Potion.Constraints':sum([1, 2], 0) =:= 3",
            "'Potion.Constraints':sum([1, 2], 0.0) =:= 3.0",
            "'Potion.Constraints':larger(1, 2, 0) =:= 2",
            "'Potion.Constraints':total([#'Potion.Euro':'Euro'{amount = 4}], 'Potion.Euro') =:= #'Potion.Euro':'Euro'{amount = 4}",
            "lists:member({total, 2}, 'Potion.Constraints':module_info(exports)) andalso lists:member({larger, 3}, 'Potion.Constraints':module_info(exports))",
            "try 'Potion.Constraints':sum([9223372036854775807, 1], int64) of _ -> false catch error:int_overflow -> true end",
        ],
    );
    // Defaults, casts, unary minus, a lambda value, `T` passed on, `T`
    // inferred from what a struct implements, and an interface that every
    // function can be called on as `T` itself.
    let src = "interface Shape for T { function area(s: T): float; }\n\
        struct Sq(side: float): Shape { export function area(s: Sq): float -> s.side * s.side; }\n\
        interface Bag<Item> for T { function items(b: T): list<Item>; }\n\
        struct Box(xs: list<int>): Bag<int> { export function items(b: Box): list<int> -> b.xs; }\n\
        module More {\n\
            export function sum<T: number>(xs: list<T>, start: int = 0): T {\n\
                let r: T = (T) start;\n\
                for (const x in xs) { r = r + x; }\n\
                return r;\n\
            }\n\
            export function half<T: number>(x: T): T -> -(x / 2) * -1;\n\
            function twice<T: number>(x: T): T -> sum([x, x]);\n\
            export function larger<T: Shape>(a: T, b: T): T -> a.area() > b.area() ? a : b;\n\
            export function first<T: Bag<A>, A>(b: T): Option<A> -> List.first(b.items());\n\
            export function areas<T: Shape>(xs: list<T>): list<float> -> List.map(xs, (x) -> Shape.area(x));\n\
            export function demo(): (int, float, int, float, list<int>, int64, Shape, Option<int>, list<float>, int) {\n\
                const a: Shape = Sq(side: 5.0);\n\
                return (sum([1, 2]), sum([1.5], start: 2), half(5), half(5.0), List.map([1, 2], twice), sum<int64>([1, 2], 3), larger(a, Sq(side: 1.0)), first(Box(xs: [7])), areas([Sq(side: 2.0)]), (int) half(7.0));\n\
            }\n\
        }\n";
    let dir2 = out_dir("constraints_more");
    let outs = build_bodies(&[("More.potion", src)], &potion::Options::default(), &dir2);
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    assert_erlang(
        &dir2,
        &[
            "'Potion.More':demo() =:= {3, 3.5, 2, 2.5, [2, 4], 6, #'Potion.Sq':'Sq'{side = 5.0}, {ok, 7}, [4.0], 3}",
            "'Potion.More':sum([1], 0) =:= 1 andalso 'Potion.More':sum([1], 5, 0) =:= 6",
        ],
    );
    // Across files (the caller never names `Money`), clauses, guards,
    // `inline`, function values, and `T.empty()` in a default body.
    let pot = "interface Pot for T {\n\
        function empty(): T;\n\
        function add(a: T, b: T): T;\n\
        function twice(a: T): T -> T.add(a, a);\n\
        function fresh(a: T): T -> T.empty();\n\
    }\n\
    struct Jar(n: int): Pot {\n\
        export function empty(): Jar -> Jar(0);\n\
        export function add(a: Jar, b: Jar): Jar -> Jar(a.n + b.n);\n\
    }\n";
    let totals = "module Totals {\n\
        export function total<T: Pot>(xs: list<T>): T {\n\
            let r = T.empty();\n\
            for (const x in xs) { r = r.add(x); }\n\
            return r;\n\
        }\n\
    }\n";
    let jars = "module Jars { export function some(): list<Jar> -> [Jar(1), Jar(2)]; }\n";
    let main = "module Main {\n\
        function sum<T: number>(xs: list<T>): T;\n\
        function sum([]) -> 0;\n\
        function sum([x, ...rest]) -> x + sum(rest);\n\
        function big<T: number>(x: T): bool;\n\
        function big(x) if (x > 10) -> true;\n\
        function big(_) -> false;\n\
        inline function twice<T: number>(x: T): T -> x + x;\n\
        export function demo(): (int, float, bool, bool, int, int, list<int>, int, int) {\n\
            const all = List.map([Jars.some(), [Jar(5)]], Totals.total);\n\
            return (sum([1, 2]), sum([1.5]), big(30), big(3.0), twice(4), Totals.total(Jars.some()).n, List.map(all, (j) -> j.n), Jar(2).twice().n, Jar(5).fresh().n);\n\
        }\n\
    }\n";
    let dir3 = out_dir("constraints_files");
    let outs = build_bodies(&[("Pot.potion", pot), ("Totals.potion", totals), ("Jars.potion", jars), ("Main.potion", main)], &potion::Options::default(), &dir3);
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    assert_erlang(&dir3, &["'Potion.Main':demo() =:= {3, 1.5, true, false, 8, 3, [3, 5], 4, 0}"]);
    let errors = [
        ("module Q { function big<T: number>(x: T): bool; function big(x) if (x * 2 > 10) -> true; function big(_) -> false; export function f(): bool -> big(3); }", "a guard cannot use arithmetic on a `T` of `<T: number>`"),
        ("interface Sc for T { function scale<N: number>(s: T, by: N): T; }\nmodule Q { export function f(): int -> 0; }", "`scale`: a function of an interface has no constraints yet"),
        ("module Q { export function f(): string -> Constraints.sum([\"a\"]); }", "`Constraints.sum` needs `T` to be a number (`int`, `int64` or `float`), and here it is `string`"),
        ("struct L(k: int) {}\nmodule Q { export function f(): L -> Constraints.total([L(1)]); }", "`Constraints.total` needs `T` to implement `Money`, and `L` does not"),
        ("module Q { export function f(ms: list<Money>): Money -> Constraints.total(ms); }", "`T` of `Constraints.total` cannot be `Money` itself"),
        ("module Q { export function f<T: Euro>(x: T): T -> x; }", "`Euro` is not an interface"),
        ("module Q { export function f<T: number & Money>(x: T): T -> x; }", "`number` is `int`, `int64` or `float`"),
        ("module Q { export function f<T: Money>(x: T): T -> T.nope(); }", "`T` has no function `nope`: its constraints are `Money`"),
        ("module Q { export function f<T: Money>(x: T): T -> x.empty(); }", "the first parameter of `empty` is not a `T`: call it as `T.empty(...)`"),
        ("module Q { export function f<T: number>(x: T): T -> x % x; }", "`%` is for integers"),
        ("module Q { export function f<T: number>(x: T): T { let r: T = 1.5; return r; } }", "expected `T`, found `float`"),
        ("module Q { export function g<T>(x: T): T -> Constraints.larger(x, x); }", "`Constraints.larger` needs `T` to be a number, and `T` may be any type: write `<T: number>`"),
        ("interface Sh for T { function a(s: T): int; }\nmodule Q { export function g<T: Sh>(x: list<T>): T -> Constraints.total(x); }", "`Constraints.total` needs `T` to implement `Money`: write `<T: Money>`"),
        ("struct S<T: number>(x: T) {}\nmodule Q { export function f(): int -> 1; }", "only a function's type parameters have constraints"),
        ("module Q { export function f<T: number>(x: T): T -> T.zero(); }", "`T` is a number (`int`, `int64` or `float`): it has no functions"),
        ("module Q { export function f<T: number>(x: T, n: int): T -> x + n; }", "operator `+` cannot be applied to `T` and `int`"),
        ("module Q { export function f<T>(x: T): T -> x + x; }", "operator `+` cannot be applied"),
        ("module Q { export function f<U: number>(x: int): int -> x; }", "type parameter `U` of `f` is not used"),
    ];
    let example = read_example("Constraints.potion");
    for (body, expected) in errors {
        let message = compile_error(&[("Q.potion", body), ("Constraints.potion", &example)], &potion::Options::default());
        assert!(message.contains(expected), "{body}: {message}");
    }
}

#[test]
fn server_interfaces() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("server_interfaces");
    let outs = build_bodies(&[("ServerInterfaces.potion", &read_example("ServerInterfaces.potion"))], &potion::Options::default(), &dir);
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    assert_erlang(
        &dir,
        &[
            "'Potion.ServerInterfaces':demo() =:= {{ok, <<\"1\">>}, 2, [<<\"note: hi\">>, <<\"a store of 2\">>], [<<\"a store of 2\">>]}",
            // The interface's module sends the call on, also from Erlang.
            "begin P = 'Potion.MemoryStore':start_detached(#'Potion.MemoryStore':'MemoryStore'{items = #{}}), ok = 'Potion.Store':put(P, <<\"k\">>, <<\"v\">>), {ok, <<\"v\">>} = 'Potion.Store':get(P, <<\"k\">>), 'Potion.Describe':describe(P) =:= <<\"a store of 1\">> end",
        ],
    );
    // A registered name and a key's `{via, ...}` handle, through an interface.
    let src = "interface Counter for server { call bump(by: int): int; }\n\
        server Tally(n: int = 0): Counter {\n\
            export call bump(state: Tally, by: int): (int, Tally) -> (state.n + by, {...state, n: state.n + by});\n\
        }\n\
        server Cart(user_id: int, n: int = 0): Counter {\n\
            export call bump(state: Cart, by: int): (int, Cart) -> (state.n + by * 10, {...state, n: state.n + by * 10});\n\
        }\n\
        supervisor App(strategy: #one_for_one) {\n\
            Tally();\n\
            Cart(user_id: _);\n\
        }\n\
        module Shop {\n\
            function twice(c: Counter): int {\n\
                c.bump(1);\n\
                return c.bump(1);\n\
            }\n\
            export function demo(): list<int> {\n\
                App.start();\n\
                const cs: list<Counter> = [App.Tally, App.Cart(7)];\n\
                const first = List.map(cs, twice);\n\
                return [...first, twice(App.Cart(7))];\n\
            }\n\
        }\n";
    let dir2 = out_dir("server_interfaces_names");
    let outs = build_bodies(&[("Shop.potion", src)], &potion::Options::default(), &dir2);
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    assert_erlang(&dir2, &["'Potion.Shop':demo() =:= [2, 20, 40]"]);
    let example = read_example("ServerInterfaces.potion");
    let errors = [
        ("struct X(a: int): Store { }\nmodule Q { export function f(): int -> 0; }", "`Store` is an interface `for server`: only a server implements it, and `X` is a struct"),
        ("interface Money for T { function empty(): T; }\nserver X(a: int): Money { export call empty(state: X): X -> state; }\nmodule Q { export function f(): int -> 0; }", "a server implements `Money` only if each of its functions takes the `T` first and only there"),
        ("server X(a: int): Store { export call get(state: X, key: string): Option<string> -> #none; export cast put(state: X, key: string, value: string): X -> state; }\nmodule Q { export function f(): int -> 0; }", "`X` implements `Store`, so it writes `export call size(state: X): int`"),
        ("server X(a: int): Store { export call get(state: X, key: string): string -> \"\"; export cast put(state: X, key: string, value: string): X -> state; export call size(state: X): int -> 0; }\nmodule Q { export function f(): int -> 0; }", "`get` implements `Store`, so it is `export call get(state: X, key: string): "),
        ("server X(a: int): Store { export call get(state: X, key: string): Option<string> -> #none; export call put(state: X, key: string, value: string): X -> state; export call size(state: X): int -> 0; }\nmodule Q { export function f(): int -> 0; }", "`put` implements `Store`, so it is `export cast put(state: X, key: string, value: string): X`"),
        ("server X(a: int): Describe { export cast describe(state: X): X -> state; }\nmodule Q { export function f(): int -> 0; }", "`describe` implements `Describe`, so it is `export call describe(state: X): string`"),
        ("server X(a: int): Describe { call describe(state: X): string -> \"\"; }\nmodule Q { export function f(): int -> 0; }", "`describe` implements `Describe`, so it is exported"),
        ("interface B for server { function f(): int; }\nmodule Q { export function f(): int -> 0; }", "expected `call` or `cast`"),
        ("interface B for server { call f(): int -> 1; }\nmodule Q { export function f(): int -> 0; }", "an interface `for server` has no default bodies"),
        ("module Q { export function f(s: Store): int -> match (s) { m: server<MemoryStore> -> 1, _ -> 0 }; }", "a `match` cannot tell servers apart"),
        ("module Q { export function f(s: Store | pid<int>): int -> 0; }", "cannot be told apart at run time"),
        ("module Q { export function f(n: Note): Store -> n; }", "type mismatch"),
    ];
    for (body, expected) in errors {
        let message = compile_error(&[("Q.potion", body), ("ServerInterfaces.potion", &example)], &potion::Options::default());
        assert!(message.contains(expected), "{body}: {message}");
    }
}

#[test]
fn interfaces_from_elixir() {
    let elixir = potion::deps::elixir_paths();
    if !have_erlang() || elixir.is_empty() {
        eprintln!("skipping: erl or elixir not found");
        return;
    }
    let dir = out_dir("interfaces_elixir");
    let sources = vec![
        (PathBuf::from("Constraints.potion"), read_example("Constraints.potion")),
        (PathBuf::from("ServerInterfaces.potion"), read_example("ServerInterfaces.potion")),
    ];
    let outs = potion::compile_sources_with(sources, &[], &potion::Options::default()).unwrap_or_else(|e| panic!("{}", e.render()));
    for out in &outs {
        potion::erlc(&potion::write_forms(out, &dir).unwrap(), &dir).unwrap();
        if out.bridge.is_empty() {
            continue;
        }
        let bridge = dir.join(format!("{}.abstr", potion::codegen::bridge_module(&out.module)));
        std::fs::write(&bridge, &out.bridge).unwrap();
        potion::erlc(&bridge, &dir).unwrap();
    }
    // `Potion.Money.cents(euro)` passes the call on to the struct, and a
    // constrained function takes the struct last (its Elixir module will
    // do: it has the struct's functions).
    let code = r#"400 = Potion.Money.cents(Potion.Euro.new(amount: 400)); "euro" = Potion.Named.name(Potion.Euro.new(amount: 1)); %{amount: 3} = Potion.Euro.to_map(Potion.Constraints.total([Potion.Euro.new(amount: 1), Potion.Euro.new(amount: 2)], Potion.Euro)); 3 = Potion.Constraints.sum([1, 2], 0); p = :"Potion.MemoryStore".start_detached(Potion.MemoryStore.new([])); :ok = Potion.Store.put(p, "k", "v"); {:ok, "v"} = Potion.Store.get(p, "k"); IO.write("ok")"#;
    let out = Command::new("elixir").args(["-pa"]).arg(&dir).args(["-e", &format!("Code.eval_string(~S|{code}|)")]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "ok", "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn regexes() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("regexes");
    let outs = build_bodies(&[("Regexes.potion", &read_example("Regexes.potion"))], &potion::Options::default(), &dir);
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    assert_erlang(
        &dir,
        &["'Potion.Regexes':demo() =:= {true, [<<\"Çay\"/utf8>>, <<\"ve\">>, <<\"kahve\">>], {ok, {2025, 3, 14}}, <<\"Tea at [4], coffee at [10]. TEA again!\">>, [<<\"a\">>, <<\"b\">>, <<\"c\">>], 2, {ok, <<\"line two\">>}}"],
    );
    let src = r#"struct Rule(name: string, pattern: regex = r"^\d+$") {}
module M {
    export function all(): list<bool> {
        const date = r"(\d{4})-(\d{2})(x)?";
        const quoted = r"say \"hi\"";
        const (#ok, p) = Regex.parse("ğ+", "i") else {
            return [false];
        };
        const rule = Rule(name: "digits");
        return [
            Regex.matches("Hello", r"^hello"i), !Regex.matches("Hello", r"^hello"),
            Regex.matches("a\nb", r"^b$"m), !Regex.matches("a\nb", r"^b$"),
            Regex.matches("a\nb", r"a.b"s), !Regex.matches("a\nb", r"a.b"),
            Regex.find("a 12 b 345", r"\d+") == (#ok, "12"), Regex.find("ab", r"\d") == #none,
            Regex.find_all("a 12 b 345", r"\d+") == ["12", "345"], Regex.find_all("ab", r"\d") == [],
            Regex.replace("a 12 b & 3", r"(\d)(\d*)", "<$2$1|$0|$$|\\|$x>") == "a <21|12|$|\\|$x> b & <3|3|$|\\|$x>",
            Regex.split("a, b,,c", r",\s*") == ["a", "b", "", "c"], Regex.split("a1b", r"(\d)") == ["a", "b"],
            Regex.split("abc", r"x") == ["abc"],
            Regex.captures("on 2024-05!", date) == (#ok, ["2024", "05", ""]), Regex.captures("none", date) == #none,
            Regex.captures("abc", r"b") == (#ok, []),
            Regex.matches("say \"hi\"", quoted),
            Regex.find("aĞğb", p) == (#ok, "Ğğ"), Regex.find_all("çay ÇAY", r"\w+") == ["çay", "ÇAY"],
            Regex.parse("a(") == #none, Regex.parse("a", "ix") == #none, Regex.parse("a", "ii") == #none,
            Regex.parse("a", "ims") != #none,
            Regex.matches("2024", rule.pattern), !Regex.matches("20x", rule.pattern),
            Regex.matches("x", r"(?i)X"),
        ];
    }
}
"#;
    let dir2 = out_dir("regexes_more");
    let outs = build_bodies(&[("M.potion", src)], &potion::Options::default(), &dir2);
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    assert_erlang(&dir2, &["lists:all(fun(X) -> X end, 'Potion.M':all())", "length('Potion.M':all()) =:= 27"]);
    // `split` and `replace` take time in proportion to the parts and to the
    // length of `with`: 100,000 parts or characters take well under a
    // second here (adding each one at the end took over ten).
    let big = out_dir("regexes_big");
    build_files(
        &[(
            "Big.potion",
            "module Big {\n    export function parts(text: string): int {\n        return List.length(Regex.split(text, r\",\"));\n    }\n\n    export function replace(with: string): string {\n        return Regex.replace(\"ab\", r\"(b)\", with);\n    }\n}\n",
        )],
        &potion::Options::default(),
        &big,
    );
    assert_erlang(
        &big,
        &[
            "begin Text = binary:copy(<<\"a,\">>, 100000), {Us, N} = timer:tc(fun() -> 'Potion.Big':parts(Text) end), {N, Us < 5000000} =:= {100001, true} end",
            "begin With = binary:copy(<<\"x$1&\">>, 25000), {Us2, R} = timer:tc(fun() -> 'Potion.Big':replace(With) end), {R =:= <<\"a\", (binary:copy(<<\"xb&\">>, 25000))/binary>>, Us2 < 5000000} =:= {true, true} end",
        ],
    );
    // Bad literals are errors at build time, at their place in the pattern.
    for (body, expected, col) in [
        (r#"return Regex.matches("a", r"ğğa(");"#, "this regex is not valid: missing closing parenthesis", 40),
        (r#"return Regex.matches("a", r"a)b");"#, "unmatched closing parenthesis", 38),
        (r#"return Regex.matches("a", r"x"q);"#, "unknown regex flag `q`", 39),
        (r#"return Regex.matches("a", r"x"ii);"#, "regex flag `i` is written twice", 40),
        (r#"return r"a" == r"a";"#, "regexes cannot be compared", 16),
        (r#"return match ("a") { r"a" -> true, _ -> false };"#, "a regex is not a pattern", 30),
    ] {
        let src = format!("module Q {{\n    export function z(): bool {{\n        {body}\n    }}\n}}\n");
        let sources = vec![(PathBuf::from("Q.potion"), src.clone())];
        let e = potion::compile_sources_with(sources, &[], &potion::Options::default()).err().unwrap_or_else(|| panic!("expected an error: {body}"));
        assert!(e.error.message.contains(expected), "{body}: {}", e.error.message);
        assert_eq!((e.error.span.line, e.error.span.col), (3, col), "{body}");
    }
    let src = "module Q { pure function z(x: int64): bool { const r = r\"a\"; return true; } }";
    let message = compile_error(&[("Q.potion", src)], &potion::Options::default());
    assert!(message.contains("cannot use a regex"), "{message}");
}

#[test]
fn defaults_and_named_arguments() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("arguments");
    let outs = build_bodies(&[("Arguments.potion", &read_example("Arguments.potion"))], &potion::Options::default(), &dir);
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    assert_erlang(
        &dir,
        &[
            "'Potion.Arguments':demo() =:= {[<<\"Hello, Ada!\">>, <<\"Hi, Ada!\">>, <<\"Hello, Ada?\">>, <<\"Hello, Bo.\">>, <<\"Hey, Cy!\">>, <<\"Welcome, Di!\">>], [<<\"Hello, Ed!\">>, <<\"Hello, Flo!\">>], #'Potion.Point':'Point'{x = 1, y = 7}, {ok, 9}, 11}",
            // The shorter forms, for Erlang and Elixir.
            "'Potion.Arguments':greet(<<\"Ada\">>) =:= <<\"Hello, Ada!\">>",
            "'Potion.Arguments':greet(<<\"Ada\">>, <<\"Hi\">>) =:= <<\"Hi, Ada!\">>",
            "lists:sort([A || {nth, A} <- 'Potion.Arguments':module_info(exports)]) =:= [1, 2]",
            "lists:sort([A || {add, A} <- 'Potion.Counter':module_info(exports)]) =:= [1, 2]",
        ],
    );
    // Order of evaluation, `pure` and `inline` functions, int to float,
    // extern names, a function value expecting all parameters.
    let src = "extern module lists { function seq(from: int, to: int): list<int>; }\n\
        module M {\n\
        function mark(s: string): string receives string {\n\
            send(self(), s);\n\
            return s;\n\
        }\n\
        function join3(a: string, b: string = \"-\", c: string = \"-\"): string { return \"${a}${b}${c}\"; }\n\
        pure function times(x: int64, by: int64 = 2): int64 { return x * by; }\n\
        inline function wrap(s: string, left: string = \"[\", right: string = \"]\"): string { return \"${left}${s}${right}\"; }\n\
        function scale(x: float, by: float = 2): float { return x * by; }\n\
        export function run(): (string, list<string>, int64, int64, string, float, list<int>, string) receives string {\n\
            const r = join3(c: mark(\"c\"), b: mark(\"b\"), a: mark(\"a\"));\n\
            const order = [receive { m -> m }, receive { m -> m }, receive { m -> m }];\n\
            const f: Fn<string, string, string, string> = join3;\n\
            return (r, order, times(4), times(by: 3, x: 4), wrap(\"x\", right: \">\"), scale(3), lists.seq(to: 3, from: 1), f(\"x\", \"y\", \"z\"));\n\
        }\n\
    }\n";
    let dir2 = out_dir("arguments_more");
    let outs = build_bodies(&[("M.potion", src)], &potion::Options::default(), &dir2);
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    assert_erlang(&dir2, &["'Potion.M':run() =:= {<<\"abc\">>, [<<\"c\">>, <<\"b\">>, <<\"a\">>], 8, 12, <<\"[x>\">>, 6.0, [1, 2, 3], <<\"xyz\">>}"]);
    let g = "function g(name: string, greeting: string = \"Hello\"): string { return greeting; }";
    let errors = [
        ("function f(a: int = 1, b: int): int { return a; }".to_string(), "parameter `b` needs a default, as `a` before it has one"),
        ("function f((x, y): (int, int) = (1, 2)): int { return x; }".into(), "a parameter that is a pattern has no default"),
        ("function f(a: int = g()): int { return a; } function g(): int { return 1; }".into(), "a parameter's default is a constant"),
        ("function f(a: int = \"x\"): int { return a; }".into(), "expected `int`, found `string`"),
        ("function f<T>(a: T = 1): int { return 0; }".into(), "has the type of type parameter `T`"),
        ("function f(): void { const h = (s: string = \"a\") -> s; }".into(), "a lambda's parameters have no defaults"),
        (format!("{g} function f(): string {{ return g(\"a\", nme: \"x\"); }}"), "`g` has no parameter `nme`: it has the parameters `name`, `greeting`"),
        (format!("{g} function f(): string {{ return g(\"a\", name: \"x\"); }}"), "parameter `name` of `g` is given twice (by position and by name)"),
        (format!("{g} function f(): string {{ return g(name: \"a\", name: \"b\"); }}"), "parameter `name` of `g` is given twice"),
        (format!("{g} function f(): string {{ return g(greeting: \"x\", \"a\"); }}"), "arguments by position come before named ones"),
        (format!("{g} function f(): string {{ return g(greeting: \"x\"); }}"), "`g` needs a value for `name` (no default)"),
        (format!("{g} function f(): string {{ return g(\"a\", \"b\", \"c\"); }}"), "`g` takes 2 argument(s) but 3 were given"),
        (format!("{g} function f(): string {{ return \"a\" |> g(name: \"b\"); }}"), "given twice (by position and by name)"),
        ("function f(): string { const h = (s: string) -> s; return h(s: \"x\"); }".into(), "a function value takes its arguments by position"),
    ];
    for (body, expected) in errors {
        let src = format!("module Q {{ {body}\n export function z(): int {{ return 0; }} }}");
        let message = compile_error(&[("Q.potion", &src)], &potion::Options::default());
        assert!(message.contains(expected), "{body}: {message}");
    }
    for (src, expected) in [
        ("extern module lists { function reverse(l: list<int> = []): list<int>; }\nmodule Q { export function z(): int { return 0; } }", "an extern function's parameters have no defaults"),
        ("server S(n: int = 0) { receive(state: S, m: int = 1): S { return state; } }", "`receive` has no parameter defaults"),
        ("server S(n: int = 0) { function init(state: S, x: int = 1): S { return state; } }", "`init` has no parameter defaults"),
    ] {
        let message = compile_error(&[("Q.potion", src)], &potion::Options::default());
        assert!(message.contains(expected), "{src}: {message}");
    }
}

#[test]
fn clauses() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("clauses");
    let outs = build_bodies(&[("Clauses.potion", &read_example("Clauses.potion"))], &potion::Options::default(), &dir);
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    assert_erlang(
        &dir,
        &["'Potion.Clauses':demo() =:= {[zero, digit, other], [{ok, <<\"c\">>}, {ok, <<\"a\">>}, none], [<<\"got 1\">>, <<\"failed: no\">>], true, [flat, square, oblong], 5, {6, 3.0, <<\"abab\">>}, [2, 4]}"],
    );
    // `inline`, `void`, `receives`, a server's `receive`, a typed pattern, assigning a clause's name, `?` and `raise` after `->`,
    // `-> match`, typed clauses with several parameters and a union.
    let src = r#"server Ticker(n: int = 0) {
    receive(state: Ticker, message: #tick | #reset): Ticker;
    receive(state, #tick) -> {...state, n: state.n + 1};
    receive(state, #reset) -> {...state, n: 0};

    export call count(state: Ticker): (int, Ticker) -> (state.n, state);
}
module M {
    inline function double(n: int): int;
    function double(x) -> x * 2;

    function tell(n: int) receives string;
    function tell(0) -> send(self(), "zero");
    function tell(n) {
        send(self(), "other ${n}");
    }

    export function pick(a: int, b: int): int;
    function pick(1, x) -> x;
    function pick(x, 1) -> x;
    function pick(a: int, b) -> a + b;

    function bump(n: int): int;
    function bump(n) {
        n += 1;
        return n;
    }

    function parse(text: string): Option<int>;
    function parse("") -> #none;
    function parse(text) -> (#ok, Int.parse(text)? * 10);

    function must(x: Option<int>): int;
    function must((#ok, n)) -> n;
    function must(#none) -> raise "missing";

    function sign(n: int): atom -> match (n) { 0 -> #zero, _ -> n > 0 ? #plus : #minus };

    function join(a: int, b: int): string -> "ints";
    function join(a: string, b: string): string -> "${a}${b}";
    function join(a: string, b: int): int -> b;

    function size(x: int | string): int -> 1;

    function wide(n: int): int -> n;
    function wide(x: float): float -> x;
    function wide(s: string): string -> s;

    function half(x: float): float -> x / 2.0;
    function half(s: string): string -> s;

    export function run(): (int, list<int>, list<string>, int, list<Option<int>>, int, list<atom>, int, bool, float) receives string {
        tell(0);
        tell(3);
        const got = [receive { m -> m }, receive { m -> m }];
        const t = Ticker.start();
        send(t, #tick);
        send(t, #tick);
        send(t, #reset);
        send(t, #tick);
        const v: int | float = got == [] ? 1 : 2.5;
        const w: int | float = wide(v);
        return (
            double(4), [pick(1, 7), pick(7, 1), pick(2, 3)], got, bump(1),
            [parse(""), parse("4"), parse("x")], must((#ok, 2)), [sign(0), sign(5), sign(-5)],
            t.count(), join("a", "b") == "ab" && join(1, 2) == "ints" && join("a", 3) == 3 && size(1) == 1,
            half(3),
        );
    }
}
"#;
    let dir2 = out_dir("clauses_more");
    let outs = build_bodies(&[("M.potion", src)], &potion::Options::default(), &dir2);
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    assert_erlang(
        &dir2,
        &["'Potion.M':run() =:= {8, [7, 7, 5], [<<\"zero\">>, <<\"other 3\">>], 2, [none, {ok, 40}, none], 2, [zero, plus, minus], 1, true, 1.5}"],
    );
    // Return types that cannot be told apart are fine for calls that take
    // one definition; editors learn which one each call took.
    let src = "module W {\n\
        function wrap(n: int): list<int> -> [n];\n\
        function wrap(s: string): list<string> -> [s];\n\
        function wrap(x: float): float -> x;\n\
        export function demo(): (list<int>, list<string>, list<list<int>>, int | float) {\n\
            const v: int | float = 1;\n\
            return (wrap(1), wrap(\"a\"), List.map([1, 2], wrap), v == 1 ? 1 : 2.5);\n\
        }\n\
        export function both(v: float | string): float | list<string> -> wrap(v);\n\
    }\n";
    let dir3 = out_dir("clauses_returns");
    build_bodies(&[("W.potion", src)], &potion::Options::default(), &dir3);
    assert_erlang(&dir3, &["'Potion.W':demo() =:= {[1], [<<\"a\">>], [[1], [2]], 1.0}", "'Potion.W':both(<<\"b\">>) =:= [<<\"b\">>]"]);
    let (checked, picks) = potion::typecheck::with_clause_picks(|| potion::check_file(Path::new("W.potion"), src, &[]));
    checked.unwrap();
    let mut got: Vec<(usize, usize, Vec<usize>, String)> = picks.iter().map(|p| (p.span.line, p.span.col, p.clauses.clone(), p.ty.to_string())).collect();
    got.sort();
    assert_eq!(
        got,
        [
            (7, 9, vec![0], "list<int>".to_string()),
            (7, 18, vec![1], "list<string>".to_string()),
            (7, 46, vec![0], "list<int>".to_string()),
            (9, 66, vec![1, 2], "float | list<string>".to_string()),
        ]
    );
    let errors = [
        ("function f(a: int, b: int): int match { _ -> 0 }", "no longer `match { ... }`"),
        ("function f(a: int, b: int): int;\nfunction f(1, 2, 3) -> 1;", "this clause has 3 pattern(s) for the 2 parameter(s) of `f` (a, b)"),
        ("function f(a: int): int;\nexport function f(1) -> 1;", "`export` stands only in the signature"),
        ("function f(a: int): int;\nfunction f(x): int -> 1;", "the return type stands only in the signature"),
        ("function f(a: int): int;\nfunction f(x = 1) -> 1;", "defaults stand only in the signature"),
        ("function f(a: int): int;\nfunction f<T>(x) -> 1;", "type parameters stand only in the signature"),
        ("function f(a: int): int;\nfunction g(a: int): int -> 1;", "has no clauses"),
        ("function f(a: int): int;", "has no clauses"),
        ("function f(0) -> 1;", "write a signature ending in `;` right above them"),
        ("function f(a: int): int;\nfunction f(0) -> 1;\nfunction g(): int -> 2;\nfunction f(_) -> 3;", "write a signature ending in `;`"),
        ("function f(): int;\nfunction f() -> 1;", "has no parameters"),
        ("function f((a, b): (int, int)): int;\nfunction f(_) -> 1;", "a signature names its parameters"),
        ("function f(a: int): int;\nfunction f(1) -> 1;", "the clauses of `f` do not cover `f(_)`"),
        ("function f(a: int, b: int): int;\nfunction f(1, _) -> 1;", "do not cover `f(_, _)`"),
        ("function f(a: int): int;\nfunction f(_) -> 1;\nfunction f(2) -> 2;", "this clause of `f` can never run"),
        ("function f(a: int, b: int): bool;\nfunction f(_, ==a) -> true;\nfunction f(_, _) -> false;", "compare in a guard, as in `function f(a, b) if (a == b)"),
        ("function f(a: int): int;\nfunction f(x) if x > 0 -> 1;\nfunction f(_) -> 0;", "the guard of a clause goes in parentheses"),
        ("function f(a: int): int;\nfunction f(x) -> a;", "unknown"),
        ("function f(a: int): int;\nfunction f(_) 1;", "`->` and a value"),
        ("function f(a: int): int -> 1", "`;` after the value of `->`"),
        ("function f(a: int): map<atom, int> -> {};", "`-> ({});` for an empty map"),
        ("function f(a: int): int -> { return a; };", "not a block"),
        ("function f(a: int): int -> 1;\nfunction f(b: int): int -> 2;", "can never run: the ones before it take every argument"),
        ("function f(a: list<int>): int -> 1;\nfunction f(b: list<string>): int -> 2;", "cannot be told apart"),
        ("function f(a: int): int -> 1;\nexport function f(b: string): int -> 2;", "`export` goes on every typed clause"),
        ("function f(a: int = 1): int -> 1;\nfunction f(b: string): int -> 2;", "cannot have defaults"),
        ("function f<T>(a: T): int -> 1;\nfunction f(b: string): int -> 2;", "cannot take type parameters"),
        ("function f(a: int, b: int): int -> 1;\nfunction f(a: string, b: string): int -> 2;\nfunction g(): int { return f(1, \"a\"); }", "no definition of `f` takes `(int, string)`"),
        ("function f(a: int): int -> 1;\nfunction f(b: string): int -> 2;\nfunction g(): int { return f(a: 1); }", "takes no named arguments"),
        ("function f(a: int): int -> 1;\nfunction f(b: string): int -> 2;\nfunction g(): int { const h = f; return 0; }", "has several definitions"),
        ("function f(a: int): list<int> -> [1];\nfunction f(b: string): list<string> -> [\"a\"];\nfunction g(x: int | string): int { const w = f(x); return 0; }", "the definitions of `f` this call can take return types that cannot be told apart at run time: `list<int>`, `list<string>`"),
    ];
    for (body, expected) in errors {
        let src = format!("module Q {{ {body}\n export function z(): int {{ return 0; }} }}");
        let message = compile_error(&[("Q.potion", &src)], &potion::Options::default());
        assert!(message.contains(expected), "{body}: {message}");
    }
}

#[test]
fn file_and_path() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("files");
    let outs = build_bodies(&[("Files.potion", &read_example("Files.potion"))], &potion::Options::default(), &dir);
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    let cwd = format!("ok =:= file:set_cwd(\"{}\")", dir.display());
    assert_erlang(
        &dir,
        &[
            &cwd,
            "'Potion.Files':demo() =:= {ok, {3, <<\"tea: 110\\ncake: 275\\nnotes\">>, [<<\"prices.txt\">>], <<\"no such file\">>, false}}",
        ],
    );
    // Names with letters beyond ASCII and spaces, every function and error.
    let cases = "module C {\n\
        export function all(root: string): list<bool> {\n\
            const dir = Path.join(root, \"ğü ş/alt klasör\");\n\
            const made = File.make_dir(dir);\n\
            const again = File.make_dir(dir);\n\
            const p = Path.join(dir, \"ä b.txt\");\n\
            const w = File.write(p, \"merhaba ğ\\n\");\n\
            const a = File.append(p, \"ikinci\");\n\
            const text = File.read(p);\n\
            const names = File.list(dir);\n\
            const missing = File.read(Path.join(dir, \"yok.txt\"));\n\
            const dir_del = File.delete(dir);\n\
            const c = File.copy(p, Path.join(dir, \"kopya.txt\"));\n\
            const r = File.rename(Path.join(dir, \"kopya.txt\"), Path.join(dir, \"b.txt\"));\n\
            const names2 = File.list(dir);\n\
            const wb = File.write_bytes(Path.join(dir, \"x.bin\"), bytes[0xff, 0xfe]);\n\
            const not_text = File.read(Path.join(dir, \"x.bin\"));\n\
            const rb = File.read_bytes(Path.join(dir, \"x.bin\"));\n\
            const no_dir = File.write(Path.join(root, \"nope/a.txt\"), \"x\");\n\
            const over_file = File.make_dir(p);\n\
            const not_dir = File.list(p);\n\
            const read_dir = File.read(dir);\n\
            const del = File.delete(p);\n\
            const del_again = File.delete(p);\n\
            return [made == #ok, again == #ok, w == #ok, a == #ok, text == (#ok, \"merhaba ğ\\nikinci\"),\n\
                names == (#ok, [\"ä b.txt\"]), missing == (#error, #not_found), dir_del == (#error, #is_directory),\n\
                c == #ok, r == #ok, names2 == (#ok, [\"b.txt\", \"ä b.txt\"]), wb == #ok, not_text == (#error, #not_text),\n\
                rb == (#ok, bytes[0xff, 0xfe]), no_dir == (#error, #not_found), over_file == (#error, #exists),\n\
                not_dir == (#error, #not_directory), read_dir == (#error, #is_directory), del == #ok,\n\
                del_again == (#error, #not_found), !File.exists(p), File.exists(dir),\n\
                File.list(Path.join(root, \"none\")) == (#error, #not_found)];\n\
        }\n\
        export function paths(): list<bool> {\n\
            return [Path.join(\"docs\", \"a.txt\") == \"docs/a.txt\", Path.join(\"docs\", \"/tmp\") == \"/tmp\",\n\
                Path.name(\"docs/ğ ü.txt\") == \"ğ ü.txt\", Path.extension(\"a/b.tar.gz\") == \".gz\", Path.extension(\"Makefile\") == \"\",\n\
                Path.extension(\".bashrc\") == \"\", Path.parent(\"docs/a.txt\") == \"docs\", Path.parent(\"a.txt\") == \".\",\n\
                \"docs\" |> Path.join(\"a.txt\") |> Path.extension() == \".txt\"];\n\
        }\n\
    }\n";
    let dir2 = out_dir("files_cases");
    let outs = build_bodies(&[("C.potion", cases)], &potion::Options::default(), &dir2);
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    let root = format!("lists:all(fun(X) -> X end, 'Potion.C':all(<<\"{}\">>))", dir2.join("root").display());
    assert_erlang(&dir2, &[&root, "lists:all(fun(X) -> X end, 'Potion.C':paths())"]);
    // A program's own `File` and `Path` replace the lib's.
    let own = "module File { export function read(path: string): string { return \"mine ${path}\"; } }";
    let user = "module U { export function demo(): (string, string) { return (File.read(\"x\"), Path.name(\"a/b.txt\")); } }";
    let dir3 = out_dir("files_own");
    build_bodies(&[("File.potion", own), ("U.potion", user)], &potion::Options::default(), &dir3);
    assert_erlang(&dir3, &["'Potion.U':demo() =:= {<<\"mine x\">>, <<\"b.txt\">>}"]);
    // Not in pure functions.
    let src = "module Q { pure function p(x: int64): bool { return File.exists(\"a\"); } }";
    let message = compile_error(&[("Q.potion", src)], &potion::Options::default());
    assert!(message.contains("`File.exists` can never be used in a pure function: it has side effects"), "{message}");
}

#[test]
fn default_operator() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let shared = r#"
    export PURE function limit(n: int | #none): int -> n ?? 100;
    export PURE function mix(n: int | string | #none): int | string -> n ?? "no";
    export PURE function first(a: Option<int>, b: Option<int>): Option<int> -> a ?? b;
    export PURE function deep(a: Option<int>, b: Result<int, string>, c: int | #none): int -> a ?? b ?? c ?? 0 > 3 ? 1 : 2;
    export PURE function must(a: Option<float>): float -> a ?? raise "none";
    export PURE function wide(a: Option<float>): float -> a ?? 0;
    export PURE function lists(a: Option<list<int>>): list<int> { const xs = a ?? []; return [9, ...xs]; }
    export PURE function either<T>(a: Option<T>, b: T): T -> a ?? b;
    export PURE function used(a: Option<int>, b: Option<string>): (int, string) -> (either(a, 1), either(b, "b"));
    export PURE function each(xs: list<Option<int>>): list<int> -> List.map(xs, (x) -> x ?? -1);
    export PURE function tried(x: Result<Option<int>, string>): Result<int, string> { const n = x? ?? 5; return Ok(n + (1)); }
    export PURE function big(a: Option<int>): int -> (a ?? 3) * 4611686018427387904;
    export PURE function text(n: Option<string>, m:int|#none): string -> "Hi ${n??"guest"} ${m??0}";
    export PURE function falsy(a: bool | #none, b: Option<string>): (bool, string) -> (a ?? true, b ?? "x");
"#;
    let calls = [
        ("limit", "[none]"), ("limit", "[0]"), ("mix", "[none]"), ("mix", "[4]"), ("mix", "[<<\"a\">>]"),
        ("first", "[none, {ok, 1}]"), ("first", "[{ok, 2}, none]"), ("first", "[none, none]"),
        ("deep", "[none, {error, <<>>}, 7]"), ("deep", "[none, {error, <<>>}, none]"), ("deep", "[none, {ok, 9}, none]"), ("deep", "[{ok, 1}, {ok, 9}, 9]"),
        ("must", "[{ok, 1.5}]"), ("must", "[none]"), ("wide", "[none]"), ("lists", "[none]"), ("lists", "[{ok, [1]}]"),
        ("used", "[none, none]"), ("used", "[{ok, 4}, {ok, <<\"c\">>}]"), ("each", "[[none, {ok, 3}]]"),
        ("tried", "[{ok, none}]"), ("tried", "[{ok, {ok, 1}}]"), ("tried", "[{error, <<\"e\">>}]"),
        ("big", "[none]"), ("big", "[{ok, 1 bsl 70}]"), ("text", "[none, none]"), ("text", "[{ok, <<\"A\">>}, 3]"), ("falsy", "[false, {ok, <<>>}]"),
    ];
    let calls = calls.iter().map(|(f, a)| format!("{{'{f}', {a}}}")).collect::<Vec<_>>().join(", ");
    let same = format!(
        "begin [] = [{{F, A, X, Y}} || {{F, A}} <- [{calls}], R <- [fun(M) -> try apply(M, F, A) catch C:E -> {{C, E}} end end], X <- [R('Potion.DefP')], Y <- [R('Potion.DefB')], X =/= Y], true end"
    );
    let source = |name: &str, pure: &str| format!("module {name} {{ {} }}", shared.replace("PURE ", pure));
    let ordinary = "module DefO {\n\
        function price(n: int): int -> n > 3 ? raise \"x\" : n;\n\
        export function tried(n: int): int -> try price(n) ?? 0;\n\
        export function checked(a: Option<int>): int { same(a) ?? raise \"no\"; return a??3; }\n\
        function same(a: Option<int>): Option<int> -> a;\n\
        inline function or_one(a: Option<int>): int -> a ?? 1;\n\
        export function inlined(a: Option<int>, b: Option<int>): int -> b ?? or_one(a);\n\
        export function lazy(a: Option<int>): int -> a ?? price(9);\n\
        export function named(m: map<string, string>): string | #anonymous { const who = Map.get(m, \"name\") ?? #anonymous; return who; }\n\
        export function called(f: Option<Fn<int, int>>): int { const g = f ?? (x) -> x + 1; return g(1); }\n\
        export function piped(s: string): int -> s |> Int.parse() ?? -1;\n\
        export function assigned(a: int | #none): int { let port = a; port = port ?? 80; return port ?? 1; }\n\
    }\n";
    for mode in ALL_MODES {
        let dir = out_dir(&format!("default-{mode:?}"));
        let options = potion::Options { beam_fallback: mode != Mode::Native, no_nif: mode == Mode::BeamOnly, ..Default::default() };
        build_bodies(&[("DefP.potion", &source("DefP", "pure "))], &options, &dir);
        build_bodies(&[("DefB.potion", &source("DefB", "")), ("DefO.potion", ordinary), ("Fallbacks.potion", &read_example("Fallbacks.potion"))], &options, &dir);
        assert_erlang(
            &dir,
            &[
                &same,
                "'Potion.DefP':falsy(false, {ok, <<>>}) =:= {false, <<>>}",
                "'Potion.DefP':first(none, {ok, 1}) =:= {ok, 1}",
                "'Potion.DefP':deep(none, {error, <<>>}, 7) =:= 1",
                "['Potion.DefO':tried(N) || N <- [2, 9]] =:= [2, 0]",
                "'Potion.DefO':checked({ok, 1}) =:= 1",
                "(try 'Potion.DefO':checked(none) catch error:E -> E end) =:= <<\"no\">>",
                "['Potion.DefO':inlined(A, B) || {A, B} <- [{none, none}, {{ok, 5}, none}, {{ok, 5}, {ok, 6}}]] =:= [1, 5, 6]",
                "'Potion.DefO':lazy({ok, 1}) =:= 1",
                "'Potion.DefO':named(#{}) =:= anonymous",
                "'Potion.DefO':called(none) =:= 2",
                "['Potion.DefO':piped(S) || S <- [<<\"7\">>, <<\"x\">>]] =:= [7, -1]",
                "'Potion.DefO':assigned(none) =:= 80",
                "'Potion.Fallbacks':demo() =:= [<<\"port 4000, 80, 8080\">>, <<\"ace, Ada, guest\">>, <<\"limit 100, 0\">>, <<\"tea 2.5, cola 0.0\">>, <<\"found coffee, nothing\">>, <<\"free delivery\">>, <<\"45 with delivery, code TEA10\">>, <<\"5 with delivery, code none\">>]",
            ],
        );
    }
}

#[test]
fn default_operator_errors() {
    let mut wrong = Vec::new();
    for (code, want) in [
        ("function f(m: map<string, int>): int -> m[\"tea\"] ?? 0;", "write `Map.get(m, \"tea\") ?? 0`"),
        ("function f(m: map<atom, map<atom, int>>): int -> m.tea.cup ?? 0;", "write `Map.get(m.tea, #cup) ?? 0`"),
        ("function f(m: int): int -> m ?? 0;", "the right side of this `??` can never run: `int` has no `#none` or `Ok(...)` member"),
        ("function f(m: #ok | (#error, string)): int -> m ?? 0;", "has no `#none` or `Ok(...)` member"),
        ("function f(m: #none): int -> m ?? 1;", "never has a value: it is `#none`"),
        ("function f(m: Option<int>): int { let x = g(m)??; return 1; }", "`??` needs a value after it, the one to use when there is none on its left: `g(m) ?? 0` (to unwrap twice, write `(g(m)?)?`)"),
        ("function f(m: int | #none): int { let port = m; const n = port ??= 80; return 1; }", "`??=` gives no value: write it as a statement of its own, `port ??= ...;`, and use `port` after it"),
        ("function f(m: int | #none): int { return m ?? return 3; }", "to leave the function, write `let Ok(x) = ... else"),
        ("function f(m: Option<int>, n: Option<int>): Option<int> { return Ok(m ?? n?); }", "`?` cannot be used here (on the right of `&&`, `||` or `??`"),
        ("function f(count: Option<int>): int -> count ?? 0 + 1;", "`+` after `??` needs parentheses: write `(count ?? 0) + 1` or `count ?? (0 + 1)`"),
        ("function f(m: Option<int>): int -> m ?? 1 |> Int.abs();", "write `(m ?? 1) |> Int.abs()` or `m ?? (1 |> Int.abs())`"),
        ("function f(m: Option<int>): int -> m ?? 1 << 2;", "`<<` after `??` needs parentheses"),
        ("function f(m: Option<int>): int { m ?? 1; return 1; }", "`a ?? b` gives a value, and this one is not used"),
        ("function f(xs: Option<list<int>>): list<int> { const a = xs ?? [\"a\"]; return []; }", "the two sides of this `??` give values of types that cannot be told apart at run time: `list<int>`, `list<string>`"),
        ("function f(m: Option<int>): int -> match (m) { Ok(n) if (m ?? 0) > 1 -> 1, _ -> 2 };", "a guard cannot use `??`"),
        ("function f(m: Option<int>): int -> m ?? IO.println(\"x\");", "gives no value (`void`)"),
        ("function f(): int -> A; const A = #none ?? 3;", "a constant's value cannot use `??`"),
    ] {
        let message = compile_error(&[("M.potion", &format!("module M {{ export {code} }}"))], &potion::Options::default());
        if !message.contains(want) {
            wrong.push(format!("{code}\n  {message}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn conditional_example() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // `clamp` is pure: natively and on the BEAM.
    for mode in ALL_MODES {
        let dir = out_dir(&format!("conditional-{mode:?}"));
        build_with("Conditional.potion", &read_example("Conditional.potion"), &dir, mode);
        assert_erlang(
            &dir,
            &[
                &mode.probe("Conditional"),
                "'Potion.Conditional':demo() =:= {big, <<\"B\">>, 24.9, {ok, <<\"not positive\">>}, [<<\"1 is odd\">>, <<\"2 is even\">>], 10}",
                "'Potion.Conditional':size(5) =:= small",
                "[ 'Potion.Conditional':grade(N) || N <- [95, 75, 10] ] =:= [<<\"A\">>, <<\"C\">>, <<\"F\">>]",
                "'Potion.Conditional':shipping(60.0) =:= 60.0",
                "'Potion.Conditional':percent(40) =:= 40",
                "(try 'Potion.Conditional':percent(140) catch error:E -> E end) =/= 140",
                "'Potion.Conditional':sign(<<\"5\">>) =:= {ok, <<\"positive\">>}",
                "element(1, 'Potion.Conditional':sign(<<\"x\">>)) =:= error",
                "[ 'Potion.Conditional':clamp(X, 0, 10) || X <- [-5, 4, 99] ] =:= [0, 4, 10]",
            ],
        );
    }
    let dir = out_dir("conditional");
    let extra = "module Lazy {\n\
                     function boom(): int { raise \"boom\"; }\n\
                     export function pick(c: bool): int { return c ? 1 : boom(); }\n\
                     export function mixed(c: bool): float { let v = c ? 1 : 2.5; return v; }\n\
                     export function nested(c: bool, x: int): int {\n\
                         return c ? match (x) { n -> n } : match (x) { n -> n + 1 };\n\
                     }\n\
                 }\n";
    build_files(&[("Lazy.potion", extra)], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[
            // Only the chosen side runs.
            "'Potion.Lazy':pick(true) =:= 1",
            "'Potion.Lazy':mixed(true) =:= 1.0",
            "'Potion.Lazy':nested(true, 1) + 'Potion.Lazy':nested(false, 1) =:= 3",
        ],
    );
    let err = |body: &str| {
        let src = format!(
            "module Bad {{\n  function find(x: int): Result<int, string> {{ return (#ok, x); }}\n  function hi(): void {{ }}\n  \
             export function f(c: bool, x: int): Result<int, string> {{\n    {body}\n    return (#ok, 0);\n  }}\n}}\n"
        );
        compile_error(&[("Bad.potion", &src)], &potion::Options::default())
    };
    for (body, want) in [
        ("let a = x ? 1 : 2;", "the condition of `c ? a : b` must be a `bool`, found `int`"),
        ("let a = c ? #big :small;", "unknown variable `small` (for the atom, write `#small`)"),
        ("let a = c ? hi() : 1;", "this side of `c ? a : b` gives no value (`void`)"),
        ("let a = c ? find(x)? : 0;", "in a side of `c ? a : b`"),
        ("let a = c ? 1 : \"one\"; let b: int = a;", "expected `int`"),
        ("let a = match (x) { n if (n > 0 ? true : false) -> 1, _ -> 2 };", "a guard cannot use `c ? a : b`"),
        ("c ? 1 : 2;", "write `if (c) { ... } else { ... }`"),
    ] {
        let e = err(body);
        assert!(e.contains(want), "{body}: {e}");
    }
    let pure = "module P {\n  export pure function f(c: bool, s: string): int64 { return c ? 1 : raise s; }\n}\n";
    potion::compile_sources(vec![(PathBuf::from("P.potion"), pure.to_string())], &[]).unwrap_or_else(|e| panic!("{}", e.render()));
}

#[test]
fn atoms_example() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("atoms");
    let extra = "module Long {\n\
                     export function made(text: string): Result<atom, Failure> { return try Atom.to_atom(text); }\n\
                     export function existing(text: string): Option<atom> { return Atom.to_existing_atom(text); }\n\
                 }\n";
    build_files(&[("Atoms.potion", &read_example("Atoms.potion")), ("Long.potion", extra)], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[
            "'Potion.Atoms':demo() =:= {<<\"guest\">>, active, unknown, slot_3}",
            // `to_existing_atom` makes no atom.
            "'Potion.Atoms':status(<<\"potion_never_made_this\">>) =:= unknown andalso \
             (try binary_to_existing_atom(<<\"potion_never_made_this\">>) of _ -> false catch error:badarg -> true end)",
            // More than 255 characters.
            "element(1, 'Potion.Long':made(binary:copy(<<\"a\">>, 256))) =:= error",
            "'Potion.Long':existing(binary:copy(<<\"a\">>, 256)) =:= none",
            "'Potion.Long':existing(<<\"ok\">>) =:= {ok, ok}",
            "'Potion.Atoms':spelled() =:= [ok, not_found, 'valid?', 'two words', module]",
            "'Potion.Atoms':stock(coffee) =:= {7, 4} andalso 'Potion.Atoms':stock(cake) =:= {7, none}",
        ],
    );
}

#[test]
fn atom_spelling() {
    // `#ok`; written as atoms were before, `:ok`, it says how.
    let src = "module M {\n  export function f(m: map<atom, int>): (list<atom>, int, int | #none, map<atom, int>) {\n    \
               return ([#ok, #\"two words\", #module, #true, #valid?], unchecked m[#tea] + unchecked m.tea, #none, {#tea: 1, coffee: 2});\n  }\n}\n";
    potion::compile_sources(vec![(PathBuf::from("M.potion"), src.to_string())], &[]).unwrap_or_else(|e| panic!("{}", e.render()));
    let err = |body: &str| {
        let src = format!("module Bad {{\n  struct User(email: atom) {{}}\n  export function f(c: bool, m: map<atom, int>): atom {{\n    {body}\n  }}\n}}\n");
        compile_error(&[("Bad.potion", &src)], &potion::Options::default())
    };
    for (body, want) in [
        ("return :ok;", "atoms are written with `#`: `#ok`, not `:ok`"),
        ("return :\"two words\";", "atoms are written with `#`: `#\"two words\"`, not `:\"two words\"`"),
        ("return :module;", "`#module`, not `:module`"),
        ("let x: int | :none = 1; return #ok;", "`#none`, not `:none`"),
        ("return match (m) { :none -> #a, _ -> #b };", "`#none`, not `:none`"),
        ("let n = {:tea: 3}; return #ok;", "`#tea`, not `:tea`"),
        ("let n = m[:tea]; return #ok;", "`#tea`, not `:tea`"),
        ("let u = User(email: :none); return #ok;", "`#none`, not `:none`"),
        ("let o = [port: 1, :inet]; return #ok;", "`#inet`, not `:inet`"),
        ("return c ? :big : :small;", "`#big`, not `:big`"),
        ("return c ? #big :small;", "unknown variable `small` (for the atom, write `#small`)"),
        ("return # ok;", "`#` starts an atom, with its name right after it"),
        ("return #\"a ${c}\";", "an atom's name is fixed: `#\"...\"` cannot hold `${...}`"),
    ] {
        let e = err(body);
        assert!(e.contains(want), "{body}: {e}");
    }
    let sup = compile_error(&[("App.potion", "supervisor App(strategy: :one_for_one) { }\n")], &potion::Options::default());
    assert!(sup.contains("`#one_for_one`, not `:one_for_one`"), "{sup}");
}

#[test]
fn release_update() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let root = out_dir("release_update");
    let name = format!("upd{}", std::process::id());
    let project = |dir: &str, version: &str, src: &str| -> PathBuf {
        let d = root.join(dir);
        std::fs::create_dir_all(d.join("src")).unwrap();
        std::fs::write(
            d.join("potion.toml"),
            // 0.2 reads a `.env` file: from the start after the update on.
            format!(
                "[project]\nname = \"{name}\"\nversion = \"{version}\"\n\n[application]\nsupervisor = \"App\"\n{}",
                if version == "0.2.0" { "\n[env]\nfiles = [\".env.v2\"]\n" } else { "" }
            ),
        )
        .unwrap();
        std::fs::write(d.join("src/app.potion"), src).unwrap();
        // The same in both versions: a block calls it.
        std::fs::write(d.join("src/helper.potion"), "module Helper { export function times(x: int, k: int): int { return x * k; } }\n").unwrap();
        let o = Command::new(env!("CARGO_BIN_EXE_potion")).arg("release").current_dir(&d).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        d.join(format!("_build/release/{name}-{version}.tar.gz"))
    };
    // 0.2: Cart gets `count` from a block (no `downgrade`); Counter's
    // `count` became `total` both ways (with a function of an unchanged
    // module); Meter's block raises on its state; Cache's `n` became a
    // string with no block. The tags tell the code apart.
    // 0.2 also has an extern server: its child starts, its modules
    // (and the run time's) come in with the update.
    let common = |tag: &str, extra_child: &str| {
        format!(
            "module Trial {{\n\
                 export function fill(): int {{ App.Cart(1).add(\"tea\"); return App.Cart(1).add(\"milk\"); }}\n\
                 export function tag(): (string, string) {{ return (App.Counter.tag(), App.Cart(1).tag()); }}\n\
                 export function cache(): int {{ let c = Cache.start(); return 1; }}\n\
                 export function bump(): int {{ App.Counter.add(5); return App.Counter.value(); }}\n\
                 export function value(): int {{ return App.Counter.value(); }}\n\
                 export function version(): string {{ return \"{tag}\"; }}\n\
                 export function setting(): Option<string> {{ return Env.get(\"UPD_SETTING\"); }}\n\
                 export function wait() receives int {{ receive {{ _ -> {{ wait(); }} }} }}\n\
             }}\n\
             supervisor App {{ Counter(); Meter(); Cart(user_id: _);{extra_child} }}\n"
        )
    };
    let v1 = project(
        "v1",
        "0.1.0",
        &(common("v1", "")
            + "server Cart(user_id: int, items: list<string> = []) {\n\
                   export call add(c: Cart, item: string): (int, Cart) { let items = [item, ...c.items]; return (List.length(items), {...c, items: items}); }\n\
                   export call tag(c: Cart): string { return \"v1\"; }\n\
               }\n\
               server Cache(n: int = 7) { export call n(c: Cache): int { return c.n; } }\n\
               server Counter(count: int = 0) {\n\
                   export call tag(c: Counter): string { return \"v1\"; }\n\
                   export cast add(c: Counter, k: int): Counter { return {...c, count: c.count + k}; }\n\
                   export call value(c: Counter): int { return c.count; }\n\
               }\n\
               server Meter(n: int = 1) { export call n(m: Meter): int { return m.n; } }\n"),
    );
    let v2 = project(
        "v2",
        "0.2.0",
        &(common("v2", " Groups();")
            + "extern module pg {\n\
                   unchecked function start_link(scope: atom): Result<pid<void>, (#already_started, pid<void>)>;\n\
                   unchecked function get_members(scope: atom, group: string): list<pid<string>>;\n\
               }\n\
               extern server Groups() {\n\
                   function start(state: Groups, name: atom): Result<pid<void>, (#already_started, pid<void>)> -> pg.start_link(name);\n\
                   export function members(groups: atom, group: string): list<pid<string>> -> pg.get_members(groups, group);\n\
               }\n\
               server Cart(user_id: int, items: list<string> = [], count: int = 0) {\n\
                   migrate 0.1 to 0.2 { upgrade count(items: list<string>): int { return List.length(items); } }\n\
                   export call add(c: Cart, item: string): (int, Cart) { let items = [item, ...c.items]; return (List.length(items), {...c, items: items, count: c.count + 1}); }\n\
                   export call tag(c: Cart): string { return \"v2\"; }\n\
                   export call count(c: Cart): int { return c.count; }\n\
               }\n\
               server Cache(n: string = \"seven\") { export call n(c: Cache): string { return c.n; } }\n\
               server Counter(total: int = 0) {\n\
                   migrate 0.1 to 0.2 {\n\
                       upgrade total(count: int): int { return Helper.times(count, 10); }\n\
                       downgrade count(total: int): int { return total / 10; }\n\
                   }\n\
                   export call tag(c: Counter): string { return \"v2\"; }\n\
                   export cast add(c: Counter, k: int): Counter { return {...c, total: c.total + k}; }\n\
                   export call value(c: Counter): int { return c.total; }\n\
               }\n\
               server Meter(n: int = 1) {\n\
                   migrate 0.1 to 0.2 { upgrade n(n: int): int { return 10 / (n - 1); } }\n\
                   export call n(m: Meter): int { return m.n; }\n\
               }\n"),
    );
    let pkg = root.join("installed");
    std::fs::create_dir_all(&pkg).unwrap();
    assert!(Command::new("tar").arg("-xzf").arg(&v1).arg("-C").arg(&pkg).status().unwrap().success());
    let bin = pkg.join("bin").join(&name);
    let update_with = |args: &[&str], env: &[(&str, &str)]| {
        let log = root.join("update.log");
        let mut child = Running(Command::new(&bin)
            .arg("update")
            .args(args)
            .envs(env.iter().copied())
            .stdout(std::fs::File::create(&log).unwrap())
            .stderr(std::process::Stdio::from(std::fs::OpenOptions::new().append(true).open(&log).unwrap()))
            .spawn()
            .unwrap());
        for _ in 0..1200 {
            if let Some(status) = child.try_wait().unwrap() {
                return (status.success(), std::fs::read_to_string(&log).unwrap());
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let _ = child.kill();
        panic!("`update {args:?}` did not finish: {}", std::fs::read_to_string(&log).unwrap());
    };
    let update = |args: &[&str]| update_with(args, &[]);
    let (ok, out) = update(&[v2.to_str().unwrap()]);
    assert!(!ok && out.contains("has not been started here"), "{out}");
    let start = || {
        Command::new(&bin)
            .arg("start")
            .stdout(std::fs::File::create(root.join("start.log")).unwrap())
            .stderr(std::fs::File::create(root.join("start.err")).unwrap())
            .spawn()
            .unwrap()
    };
    // Stopped however the test ends.
    struct Stop(std::process::Child);
    impl Drop for Stop {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let node = Stop(start());
    let var = pkg.join("var");
    // An Erlang call in the running system, from a hidden node with its cookie.
    let call = |expr: &str| -> String {
        let script = format!("N = '{name}@localhost', io:format(\"~w\", [{expr}]), halt().");
        let o = Command::new("erl")
            .args(["-noshell", "-hidden", "-sname", &format!("probe{name}@localhost"), "-eval", &script])
            .env("HOME", &var)
            .output()
            .unwrap();
        String::from_utf8_lossy(&o.stdout).to_string()
    };
    let wait_up = || {
        for _ in 0..100 {
            if call("net_adm:ping(N)") == "pong" {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        panic!("the system did not start: {}", std::fs::read_to_string(root.join("start.err")).unwrap_or_default());
    };
    wait_up();
    // The cookie: private, never on a command line; the node only on loopback.
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(var.join(".erlang.cookie")).unwrap().permissions().mode() & 0o777, 0o400);
    let lsof = Command::new("lsof").args(["-nP", "-a", "-iTCP", "-sTCP:LISTEN", "-p", &node.0.id().to_string()]).output();
    if let Ok(o) = lsof {
        let text = String::from_utf8_lossy(&o.stdout).to_string();
        assert!(text.lines().skip(1).all(|l| l.contains("127.0.0.1:")), "{text}");
    }
    let (ok, out) = {
        let o = Command::new(&bin).arg("start").output().unwrap();
        (o.status.success(), String::from_utf8_lossy(&o.stderr).to_string())
    };
    assert!(!ok && out.contains(&format!("error: {name} is already running on this machine")), "{out}");

    assert_eq!(call("rpc:call(N, 'Potion.Trial', fill, [])"), "2");
    assert_eq!(call("rpc:call(N, 'Potion.Trial', bump, [])"), "5");
    let os_pid = call("rpc:call(N, os, getpid, [])");
    // Cache, started by a process of its own (an rpc's process exits abnormally).
    assert!(call("is_pid(rpc:call(N, erlang, spawn, [fun() -> 'Potion.Trial':cache(), receive stop -> ok end end]))") == "true");
    std::thread::sleep(std::time::Duration::from_millis(300));
    let tree = || {
        let mut files: Vec<String> = Vec::new();
        for dir in ["lib", "releases"] {
            let o = Command::new("find").arg(pkg.join(dir)).output().unwrap();
            files.extend(String::from_utf8_lossy(&o.stdout).lines().map(String::from));
        }
        files.sort();
        files
    };
    let before = tree();
    // Other Erlang or Hex packages: a full restart, nothing touched.
    let other = root.join("other");
    std::fs::create_dir_all(&other).unwrap();
    assert!(Command::new("tar").arg("-xzf").arg(&v2).arg("-C").arg(&other).status().unwrap().success());
    let rel = other.join(format!("releases/0.2.0/{name}.rel"));
    let text = std::fs::read_to_string(&rel).unwrap();
    let stdlib = text.find("{stdlib,\"").unwrap() + "{stdlib,\"".len();
    std::fs::write(&rel, format!("{}99.{}", &text[..stdlib], &text[stdlib..])).unwrap();
    let other_tar = root.join("other.tar.gz");
    assert!(Command::new("tar").arg("-czf").arg(&other_tar).arg("-C").arg(&other).arg("lib").arg("releases").status().unwrap().success());
    let (ok, out) = update(&[other_tar.to_str().unwrap(), "--allow-restart"]);
    assert!(!ok && out.contains("the Erlang or Hex packages changed (stdlib 99.") && out.contains("a full restart is needed (nothing was changed)"), "{out}");
    assert_eq!(tree(), before);
    // A package made by a Potion whose values differ (potion_env 1.0.0:
    // struct values were maps): a full restart, nothing touched.
    let text = std::fs::read_to_string(&rel).unwrap().replace("{stdlib,\"99.", "{stdlib,\"");
    let env = format!("{{potion_env,\"{}\"}}", potion::release::POTION_ENV_VSN);
    assert!(text.contains(&env), "{text}");
    std::fs::write(&rel, text.replace(&env, "{potion_env,\"1.0.0\"}")).unwrap();
    assert!(Command::new("tar").arg("-czf").arg(&other_tar).arg("-C").arg(&other).arg("lib").arg("releases").status().unwrap().success());
    let (ok, out) = update(&[other_tar.to_str().unwrap(), "--allow-restart"]);
    assert!(
        !ok && out.contains(&format!("the package was made by a Potion whose values differ from the running system's (its potion_env is 1.0.0, the system's {}", potion::release::POTION_ENV_VSN))
            && out.contains("a full restart is needed (nothing was changed)"),
        "{out}"
    );
    assert_eq!(tree(), before);
    // --check: the plan only.
    let (ok, out) = update(&[v2.to_str().unwrap(), "--check"]);
    assert!(ok, "{out}");
    assert!(out.contains(&format!("{name} 0.1.0 -> 0.2.0")), "{out}");
    assert!(out.contains("Cart: state kept (1 server(s))") && out.contains("Counter: state kept (1 server(s))"), "{out}");
    assert!(out.contains("Cache: 1 server(s) would start again from the initial state (field `n`: its type changed from `int` to `string`"), "{out}");
    assert!(out.contains("Meter: 1 server(s) would start again from the initial state (its conversion failed when tried on a copy"), "{out}");
    assert_eq!(tree(), before);
    // A server that would lose its state stops the update.
    let (ok, out) = update(&[v2.to_str().unwrap()]);
    assert!(!ok && out.contains("would start again from the initial state and lose their state; nothing was changed"), "{out}");
    assert_eq!(tree(), before);
    assert_eq!(call("rpc:call(N, 'Potion.Trial', tag, [])"), "{<<118,49>>,<<118,49>>}");
    // With --allow-restart: the states are converted, Cache stops.
    let (ok, out) = update(&[v2.to_str().unwrap(), "--allow-restart"]);
    assert!(ok, "{out}");
    assert!(out.contains(&format!("{name} is now 0.2.0")) && out.contains("Cache") && out.contains("stopped"), "{out}");
    assert_eq!(call("rpc:call(N, 'Potion.Trial', tag, [])"), "{<<118,50>>,<<118,50>>}");
    assert!(out.contains("Meter: restarted 1 server(s)"), "{out}");
    assert_eq!(call("rpc:call(N, 'Potion.Trial', value, [])"), "50");
    assert!(out.contains("started child Groups"), "{out}");
    assert_eq!(call("rpc:call(N, 'Potion.Groups', members, ['Potion.App.Groups', <<\"x\">>])"), "[]");
    assert_eq!(call("rpc:call(N, os, getpid, [])"), os_pid);
    assert_eq!(call("records:get(count, sys:get_state(rpc:call(N, 'Potion.keyed@', 'lookup@', [{'Potion.App.Cart', 1}])))"), "2");
    assert_eq!(std::fs::read_to_string(pkg.join("releases/start_erl.data")).unwrap().split_whitespace().nth(1), Some("0.2.0"));
    // The same version again.
    let (ok, out) = update(&[v2.to_str().unwrap()]);
    assert!(!ok && out.contains("is the version running already"), "{out}");

    // Back with the older package: Cart's block has no `downgrade`.
    let holder = call("rpc:call(N, erlang, spawn, ['Potion.Trial', wait, []])");
    let (ok, out) = update(&[v1.to_str().unwrap()]);
    assert!(!ok && out.contains("Cart: 1 server(s) would start again") && out.contains("has no `downgrade`"), "{out}");
    // An install that fails after the states went down: they are put back.
    let (ok, out) = update_with(&[v1.to_str().unwrap(), "--allow-restart"], &[("POTION_TEST_INSTALL_FAILS", "1")]);
    assert!(!ok && out.contains("test_install_failed"), "{out}");
    assert_eq!(call("rpc:call(N, 'Potion.Trial', value, [])"), "50");
    assert_eq!(call("rpc:call(N, 'Potion.Trial', tag, [])"), "{<<118,50>>,<<118,50>>}");
    let (ok, out) = update(&[v1.to_str().unwrap(), "--allow-restart"]);
    assert!(ok, "{out}");
    assert_eq!(call("rpc:call(N, 'Potion.Trial', tag, [])"), "{<<118,49>>,<<118,49>>}");
    // The extern server's child stopped, its module gone.
    assert!(out.contains("stopped child Groups"), "{out}");
    assert_eq!(call("{rpc:call(N, erlang, whereis, ['Potion.App.Groups']), rpc:call(N, code, is_loaded, ['Potion.Groups'])}"), "{undefined,false}");
    // Counter's state went back with its `downgrade`.
    assert_eq!(call("rpc:call(N, 'Potion.Trial', value, [])"), "5");
    // The spawned process still runs 0.2's code: the next update stops.
    let (ok, out) = update(&[v2.to_str().unwrap(), "--allow-restart"]);
    assert!(!ok && out.contains("still run code from the update before"), "{out}");
    // Without it: up again, the state converted again.
    assert!(holder.starts_with('<'), "{holder}");
    assert_eq!(
        call("length([exit(P, kill) || P <- rpc:call(N, erlang, processes, []), rpc:call(N, erlang, process_info, [P, initial_call]) =:= {initial_call, {'Potion.Trial', wait, 0}}])"),
        "1"
    );
    let (ok, out) = update(&[v2.to_str().unwrap(), "--allow-restart"]);
    assert!(ok, "{out}");
    assert_eq!(call("rpc:call(N, 'Potion.Trial', value, [])"), "50");

    // Started again: the version made permanent.
    drop(node);
    std::thread::sleep(std::time::Duration::from_millis(500));
    std::fs::write(pkg.join(".env.v2"), "UPD_SETTING=two\n").unwrap();
    let _node = Stop(start());
    wait_up();
    assert_eq!(call("rpc:call(N, 'Potion.Trial', tag, [])"), "{<<118,50>>,<<118,50>>}");
    // 0.2's potion.toml, with its `[env]`.
    assert_eq!(call("rpc:call(N, 'Potion.Trial', setting, [])"), "{ok,<<116,119,111>>}");
}

/// `///` documentation and `potion doc`.
#[test]
fn potion_doc() {
    let root = out_dir("potion-doc");
    copy_dir(Path::new("examples/geo_tools"), &root);
    let _ = std::fs::remove_dir_all(root.join("doc"));
    let potion = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_potion")).args(args).current_dir(&root).output().unwrap();
        (out.status.code(), String::from_utf8_lossy(&out.stdout).to_string(), String::from_utf8_lossy(&out.stderr).to_string())
    };
    let (code, stdout, stderr) = potion(&["doc"]);
    assert_eq!(code, Some(0), "{stdout}{stderr}");
    assert!(stdout.contains("doc/index.html (6 declarations)"), "{stdout}");
    assert!(!stderr.contains("warning"), "{stderr}");
    let read = |f: &str| std::fs::read_to_string(root.join("doc").join(f)).unwrap();
    // The README is the front page, with every declaration and its summary.
    let index = read("index.html");
    assert!(index.contains("<h1>GeoTools</h1>") && index.contains("Areas and distances of simple shapes"), "{index}");
    assert!(index.contains("<a href=\"GeoTools.Area.html\"><code>GeoTools.Area</code></a>"), "{index}");
    assert!(index.contains("<a href=\"GeoTools.Shapes.Rect.html\">GeoTools.Shapes.Rect</a> <span class=\"kind\">struct</span></dt><dd>A rectangle; see also GeoTools.Area.rectangle.</dd>"), "{index}");
    // A page: signatures in Potion, the exported items only, links.
    let area = read("GeoTools.Area.html");
    assert!(area.contains("<span class=\"k\">function</span> square(side: int): int"), "{area}");
    assert!(area.contains("The area of a square with sides of <code>side</code>: <code>square(4)</code> is <code>16</code>."), "{area}");
    assert!(area.contains("of_size(size: <a href=\"GeoTools.Area.html#type.Size\">Size</a>): float"), "{area}");
    assert!(area.contains("<a href=\"GeoTools.Shapes.Circle.html\"><code>Shapes.Circle</code></a>"), "{area}");
    assert!(area.contains("as <a href=\"#rectangle\"><code>rectangle</code></a> gives it"), "{area}");
    assert!(!area.contains("half") && !area.contains("Not exported"), "{area}");
    assert!(area.contains("<span class=\"k\">function</span> double(x: float): float"), "{area}");
    let ruler = read("GeoTools.Ruler.html");
    assert!(ruler.contains("<span class=\"k\">server</span> <span class=\"t\">Ruler</span>(longest: float = 0.0)"), "{ruler}");
    assert!(ruler.contains("<span class=\"k\">cast</span> reset(r: <span class=\"t\">Ruler</span>): <span class=\"t\">Ruler</span>"), "{ruler}");
    let tools = read("GeoTools.Tools.html");
    assert!(tools.contains("<span class=\"k\">supervisor</span> <span class=\"t\">Tools</span> {\n    <a href=\"GeoTools.Ruler.html\">Ruler</a>();\n}"), "{tools}");
    let shape = read("GeoTools.Shapes.Shape.html");
    assert!(shape.contains("<span class=\"k\">function</span> describe(s: <span class=\"t\">T</span>): string"), "{shape}");
    let search = read("search-index.js");
    assert!(search.contains(r#"{"k":"function","n":"GeoTools.Area.square","s":"The area of a square with sides of side: square(4) is 16.","u":"GeoTools.Area.html#square"}"#), "{search}");

    // Partial parts' texts are joined; clauses: above the first one; a
    // stray `///` is a warning; test files are left out; `-o`.
    std::fs::write(
        root.join("src/notes.potion"),
        "namespace GeoTools;\n\n/// Notes, first part.\npartial module Notes {\n    /// Says what `n` is.\n    export function kind(n: int): atom;\n    function kind(0) -> #zero;\n    function kind(_) -> #other;\n\n    /// A note and its number.\n    export pattern Note(n: int) -> (#note, n);\n    pattern Hidden(n: int) -> (#hidden, n);\n\n    /// How long.\n    export const MAX = 0x10;\n    export const LINE = \"a; ${MAX}${SECRET}\";\n    const SECRET = \"!\";\n}\n",
    )
    .unwrap();
    std::fs::write(
        root.join("src/notes.more.potion"),
        "namespace GeoTools;\n\n/// Second part.\npartial module Notes {\n    /// The text.\n    export function text(): string {\n        /// stray\n        return \"notes\";\n    }\n}\n",
    )
    .unwrap();
    std::fs::write(root.join("src/notes.test.potion"), "namespace GeoTools;\n\npartial module Notes {\n    test \"kinds\" {\n        assert kind(0) == #zero;\n    }\n}\n").unwrap();
    let (code, stdout, stderr) = potion(&["doc", "-o", "pages"]);
    assert_eq!(code, Some(0), "{stdout}{stderr}");
    assert!(stderr.contains("warning: `///` documents the module, struct, server, supervisor, interface, function, `type`, `pattern` or constant right below it, and there is none here") && stderr.contains("notes.more.potion:7:9"), "{stderr}");
    let notes = std::fs::read_to_string(root.join("pages/GeoTools.Notes.html")).unwrap();
    assert!(notes.contains("<p>Notes, first part.</p>\n<p>Second part.</p>"), "{notes}");
    assert!(notes.contains("<span class=\"k\">function</span> kind(n: int): atom</code>"), "{notes}");
    assert!(notes.contains("Says what <code>n</code> is.") && notes.contains("The text."), "{notes}");
    assert!(!notes.contains("kinds"), "{notes}");
    // Exported patterns, with their shapes.
    assert!(notes.contains("<h2>Patterns</h2>") && notes.contains("id=\"pattern.Note\"") && notes.contains("A note and its number."), "{notes}");
    assert!(notes.contains("<span class=\"k\">pattern</span> <a href=\"GeoTools.Notes.html#pattern.Note\">Note</a>(n: int) -&gt; (#note, n)") && !notes.contains("Hidden"), "{notes}");
    // Exported constants, with their values.
    assert!(notes.contains("<h2>Constants</h2>") && notes.contains("<span class=\"k\">const</span> <a href=\"GeoTools.Notes.html#constant.MAX\">MAX</a> = 0x10</code>") && notes.contains("How long."), "{notes}");
    assert!(notes.contains(" // &quot;a; 16!&quot;</code>") && !notes.contains("id=\"constant.SECRET\"") && !notes.contains("id=\"MAX\""), "{notes}");
    // The editor's check keeps the documentation.
    let path = root.join("src/area.potion");
    let m = potion::check_file(&path, &std::fs::read_to_string(&path).unwrap(), &[]).unwrap();
    let half = m.functions.iter().find(|f| f.name == "half").unwrap();
    assert_eq!(m.doc(half.span), None);
    let square = m.functions.iter().find(|f| f.name == "square").unwrap();
    assert_eq!(m.doc(square.span).as_deref(), Some("The area of a square with sides of `side`: `square(4)` is `16`."));
    assert!(m.doc(m.span).unwrap().starts_with("Areas of plane figures, from their sizes.\n\nEvery function"));
}

/// A package named `potion_x` has namespace `X`: an extern server named `X`
/// beside `namespace X;` modules, reached from a project without `use`;
/// namespaces that meet are errors.
#[test]
fn package_namespaces() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let base = out_dir("package-namespaces");
    let _ = std::fs::remove_dir_all(&base);
    let write = |path: &str, text: &str| {
        let path = base.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    let package = |name: &str| format!("[project]\nname = \"{name}\"\nversion = \"0.1.0\"\n\n[package]\ndescription = \"x\"\nlicenses = [\"Apache-2.0\"]\n");
    write("potion_pool/potion.toml", &package("potion_pool"));
    write(
        "potion_pool/src/Pool.potion",
        "extern module pg {\n    unchecked function start_link(scope: atom): Result<pid<void>, (#already_started, pid<void>)>;\n    unchecked function which_groups(scope: atom): list<string>;\n}\n\nextern server Pool(size: int = 1) {\n    function start(state: Pool, name: atom): Result<pid<void>, (#already_started, pid<void>)> -> pg.start_link(name);\n    export function groups(pool: atom): int -> List.length(pg.which_groups(pool));\n}\n",
    );
    write("potion_pool/src/Pool/Query.potion", "namespace Pool;\n\nmodule Query {\n    export function text(): string -> \"select 1\";\n}\n");
    write("app/potion.toml", "[project]\nname = \"app\"\n\n[dependencies]\npotion_pool = { path = \"../potion_pool\" }\n");
    write(
        "app/src/App.potion",
        "supervisor App {\n    Pool(size: 2) as Db;\n}\n\nmodule Main {\n    export function run(): (string, int) {\n        App.start();\n        return (Pool.Query.text(), App.Db.groups());\n    }\n}\n",
    );
    let potion = |dir: &str, args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_potion")).args(args).current_dir(base.join(dir)).stdin(std::process::Stdio::null()).output().unwrap();
        (out.status.code(), String::from_utf8_lossy(&out.stdout).to_string(), String::from_utf8_lossy(&out.stderr).to_string())
    };
    let (code, stdout, stderr) = potion("app", &["run", "Main", "run"]);
    assert_eq!((code, stdout.trim()), (Some(0), r#"{<<"select 1">>,0}"#), "{stderr}");
    // The project's own declarations stay out of the package's namespace.
    write("app/src/Mine.potion", "namespace Pool;\n\nmodule Mine {\n    export function f(): int -> 1;\n}\n");
    let (code, _, stderr) = potion("app", &["check"]);
    assert_eq!(code, Some(1));
    assert!(stderr.contains("`Pool.Mine` is in namespace `Pool`, which is package `potion_pool`'s: give it another namespace"), "{stderr}");
    std::fs::remove_file(base.join("app/src/Mine.potion")).unwrap();
    // Two packages in one namespace.
    write("pool/potion.toml", &package("pool"));
    write("pool/src/Pool/Other.potion", "namespace Pool;\n\nmodule Other {\n    export function f(): int -> 1;\n}\n");
    write("app/potion.toml", "[project]\nname = \"app\"\n\n[dependencies]\npotion_pool = { path = \"../potion_pool\" }\npool = { path = \"../pool\" }\n");
    let (code, _, stderr) = potion("app", &["check"]);
    assert_eq!(code, Some(1));
    assert!(stderr.contains("packages `pool` and `potion_pool` both have namespace `Pool`: one of them must be renamed"), "{stderr}");
    // The rule itself.
    assert_eq!(potion::project::namespace_of("potion_postgres"), "Postgres");
    assert_eq!(potion::project::namespace_of("potion_web"), "Web");
    assert_eq!(potion::project::namespace_of("geo_tools"), "GeoTools");
    assert_eq!(potion::project::namespace_of("potion_"), "Potion");
    assert_eq!(potion::project::namespace_of("potion"), "Potion");
    assert_eq!(potion::project::namespace_of("potion_lib"), "PotionLib");
}

/// Potion packages: a folder dependency compiled from its sources, the
/// namespace rule, `potion package` (and `--lib`) for Erlang users, the
/// Potion a package needs, fetched Hex packages.
#[test]
fn potion_packages() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let base = out_dir("potion-packages");
    let lib_dir = base.join("geo_tools");
    let app = base.join("geo_app");
    copy_dir(Path::new("examples/geo_tools"), &lib_dir);
    copy_dir(Path::new("examples/geo_app"), &app);
    for d in [&lib_dir, &app] {
        let _ = std::fs::remove_dir_all(d.join("_build"));
        let _ = std::fs::remove_dir_all(d.join("doc"));
    }
    let potion = |dir: &Path, args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_potion")).args(args).current_dir(dir).output().unwrap();
        (out.status.code(), String::from_utf8_lossy(&out.stdout).to_string(), String::from_utf8_lossy(&out.stderr).to_string())
    };
    // The project calls the package without `extern`, its types too; the
    // package's pure function is native code.
    let (code, stdout, stderr) = potion(&app, &["run", "Plan", "demo"]);
    assert_eq!(code, Some(0), "{stdout}{stderr}");
    assert_eq!(stdout.trim(), r#"{16,6.0,16,<<"circle of area 0.7853975">>}"#);
    let built: Vec<String> = std::fs::read_dir(app.join("_build")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
    assert!(built.iter().any(|f| f.starts_with("Potion.GeoTools.Area@nif") && f.ends_with(".so")), "{built:?}");
    // `check` and `doc` are about the project's own declarations.
    let (_, stdout, _) = potion(&app, &["check"]);
    assert_eq!(stdout, "ok: module Plan\n");
    let (code, _, _) = potion(&app, &["doc"]);
    assert_eq!(code, Some(0));
    assert!(!app.join("doc/GeoTools.Area.html").exists() && app.join("doc/Plan.html").exists());
    // The editor finds the package's modules.
    let plan = app.join("src/plan.potion");
    potion::check_file(&plan, &std::fs::read_to_string(&plan).unwrap(), &[]).unwrap();
    // The package's shared externs are its own; its warnings are not shown.
    std::fs::write(app.join("src/bad.potion"), "module Bad {\n    export function f(): float -> math.sqrt(4.0);\n}\n").unwrap();
    let (code, _, stderr) = potion(&app, &["check"]);
    assert_eq!(code, Some(1));
    assert!(stderr.contains("unknown module `math`"), "{stderr}");
    std::fs::remove_file(app.join("src/bad.potion")).unwrap();
    std::fs::write(lib_dir.join("src/unused.potion"), "namespace GeoTools;\n\nmodule Unused {\n    function never(): int -> 1;\n}\n").unwrap();
    let (code, _, stderr) = potion(&app, &["check"]);
    assert_eq!(code, Some(0), "{stderr}");
    assert!(!stderr.contains("warning"), "{stderr}");
    std::fs::remove_file(lib_dir.join("src/unused.potion")).unwrap();
    // A package's extern blocks and its uses of `Error(...)` are its own:
    // the project's module `Places` and struct `Error` do not meet them.
    let find = "namespace GeoTools;\n\nextern module re as Places {\n    function run(text: string, pattern: string, options: list<atom>): (#match, list<list<(int, int)>>) | #nomatch;\n}\n\nmodule Find {\n    export function at(text: string, word: string): Result<int, string> -> match (Places.run(text, word, [#global])) {\n        (#match, [[(at, _), ..._], ..._]) -> Ok(at),\n        _ -> Error(\"not found\"),\n    };\n}\n";
    std::fs::write(lib_dir.join("src/find.potion"), find).unwrap();
    std::fs::write(app.join("src/places.potion"), "module Places {\n    export function at(text: string): Result<int, string> -> GeoTools.Find.at(text, \"b\");\n}\n").unwrap();
    std::fs::write(app.join("src/error.potion"), "struct Error(code: int) {}\n").unwrap();
    let (code, stdout, stderr) = potion(&app, &["run", "Places", "at", "<<\"abc\">>"]);
    assert_eq!((code, stdout.trim()), (Some(0), "{ok,1}"), "{stderr}");
    for f in [lib_dir.join("src/find.potion"), app.join("src/places.potion"), app.join("src/error.potion")] {
        std::fs::remove_file(f).unwrap();
    }
    // A package's declarations are in its namespace.
    std::fs::write(lib_dir.join("src/lone.potion"), "module Lone {\n    export function f(): int -> 1;\n}\n").unwrap();
    for dir in [&lib_dir, &app] {
        let (code, _, stderr) = potion(dir, &["check"]);
        assert_eq!(code, Some(1));
        assert!(stderr.contains("error: `Lone` is outside the namespace of package `geo_tools`: its declarations are in `namespace GeoTools;` or below it"), "{stderr}");
    }
    // The editor's check, on the declaration's name.
    let lone = lib_dir.join("src/lone.potion");
    let source = "/// Alone.\nstruct Lone(n: int) {}\n";
    let e = potion::check_file(&lone, source, &[]).unwrap_err();
    assert!(e.message.contains("`Lone` is outside the namespace of package `geo_tools`"), "{}", e.message);
    assert_eq!((e.span.line, e.span.col), (2, 8));
    std::fs::write(lib_dir.join("src/lone.potion"), "module GeoTools {\n    export function version(): string -> \"0.1.0\";\n}\n").unwrap();
    let (code, _, stderr) = potion(&lib_dir, &["check"]);
    assert_eq!(code, Some(0), "{stderr}");
    std::fs::remove_file(lib_dir.join("src/lone.potion")).unwrap();

    // The package: sources, generated Erlang, .app.src, rebar.config.
    let (code, stdout, stderr) = potion(&lib_dir, &["package"]);
    assert_eq!(code, Some(0), "{stdout}{stderr}");
    let pkg = lib_dir.join("_build/package/geo_tools-0.1.0");
    for f in ["potion.toml", "README.md", "rebar.config", "src/area.potion", "src/math.potion", "src/geo_tools.app.src", "src/Potion.GeoTools.Area.erl", "src/Elixir.Potion.GeoTools.Area.erl", "src/Potion.GeoTools.Tools.erl"] {
        assert!(stdout.contains(&format!("\n  {f}\n")), "{f}: {stdout}");
    }
    assert!(stdout.contains("\n  src/Potion.GeoTools.Area@nif"), "{stdout}");
    assert!(!stdout.contains("Potion.List") && !stdout.contains("keyed@"), "{stdout}");
    let toml = std::fs::read_to_string(pkg.join("potion.toml")).unwrap();
    assert!(toml.contains("[package]\n") && toml.contains(&format!("potion = \"{}\"\n", env!("CARGO_PKG_VERSION"))), "{toml}");
    let app_src = std::fs::read_to_string(pkg.join("src/geo_tools.app.src")).unwrap();
    assert!(app_src.contains("{applications, [kernel, stdlib, potion_lib]}") && app_src.contains("{licenses, [\"Apache-2.0\"]}"), "{app_src}");
    let rebar = std::fs::read_to_string(pkg.join("rebar.config")).unwrap();
    assert!(rebar.contains(&format!("{{deps, [{{potion_lib, \"~> {}\"}}]}}.", env!("CARGO_PKG_VERSION"))), "{rebar}");
    // On an older Erlang, rebar3 says which OTP the code needs.
    assert!(rebar.contains(&format!("{{minimum_otp_vsn, \"{}\"}}.", potion::MIN_OTP)), "{rebar}");
    let erl = std::fs::read_to_string(pkg.join("src/Potion.GeoTools.Area.erl")).unwrap();
    assert!(erl.contains("-file(\"src/area.potion\", 1).") && !erl.contains(&*base.to_string_lossy()), "{erl}");
    // `potion_lib`: the lib and the run time, Apache-2.0.
    let potion_lib = base.join("potion_lib");
    let (code, stdout, stderr) = potion(&base, &["package", "--lib", "-o", "potion_lib"]);
    assert_eq!(code, Some(0), "{stdout}{stderr}");
    for f in ["LICENSE", "src/potion_lib.app.src", "src/List.potion", "src/Core.potion", "src/Potion.List.erl", "src/Potion.Math.erl", "src/Potion.keyed@.erl", "src/Potion.task@.erl", "src/Potion.extern@.erl"] {
        assert!(potion_lib.join(f).is_file(), "{f}: {stdout}");
    }
    assert!(std::fs::read_to_string(potion_lib.join("LICENSE")).unwrap().contains("Apache License"));
    // Where it comes from, and the Erlang it needs.
    let lib_app = std::fs::read_to_string(potion_lib.join("src/potion_lib.app.src")).unwrap();
    assert!(lib_app.contains("{links, [{\"GitHub\", \"https://github.com/Fabsolute/potion\"}]}"), "{lib_app}");
    let readme = std::fs::read_to_string(potion_lib.join("README.md")).unwrap();
    assert!(readme.contains(&format!("It needs Erlang/OTP {} or newer", potion::MIN_OTP)) && readme.contains("https://github.com/Fabsolute/potion"), "{readme}");
    let lib_rebar = std::fs::read_to_string(potion_lib.join("rebar.config")).unwrap();
    assert!(lib_rebar.contains(&format!("{{minimum_otp_vsn, \"{}\"}}.", potion::MIN_OTP)), "{lib_rebar}");
    // Erlang code that runs without Potion: both packages built by erlc.
    let ebin = base.join("ebin");
    std::fs::create_dir_all(&ebin).unwrap();
    for src in [pkg.join("src"), potion_lib.join("src")] {
        let files: Vec<PathBuf> = std::fs::read_dir(&src).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "erl")).collect();
        let out = Command::new("erlc").arg("-o").arg(&ebin).args(&files).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }
    let out = Command::new("erl")
        .args(["-noshell", "-pa"])
        .arg(&ebin)
        .args(["-eval", "io:format(\"~p ~p ~p\", ['Potion.GeoTools.Area':square(4), 'Potion.GeoTools.Area':perimeter(4), 'Potion.GeoTools.Area':of_size({2.0, 3.0})]), halt()."])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "16 16 6.0", "{}", String::from_utf8_lossy(&out.stderr));

    // What publishing needs.
    let original = std::fs::read_to_string(lib_dir.join("potion.toml")).unwrap();
    std::fs::write(lib_dir.join("potion.toml"), original.replace("description = \"Areas and distances of simple shapes.\"\n", "")).unwrap();
    let (code, _, stderr) = potion(&lib_dir, &["package"]);
    assert_eq!(code, Some(1));
    assert!(stderr.contains("error: [package] needs `description = \"...\"` to publish"), "{stderr}");
    // The Potion a package needs.
    std::fs::write(lib_dir.join("potion.toml"), original.replace("[package]\n", "[package]\npotion = \"99.0\"\nsomething_new = 1\n")).unwrap();
    let (code, _, stderr) = potion(&app, &["check"]);
    assert_eq!(code, Some(1));
    assert!(stderr.contains(&format!("`geo_tools` needs Potion 99.0 or newer, and this is Potion {}: update Potion", env!("CARGO_PKG_VERSION"))), "{stderr}");
    std::fs::write(lib_dir.join("potion.toml"), &original).unwrap();

    // A Potion package fetched from Hex (as `potion deps` leaves it): read
    // from its sources; its Erlang copy and `potion_lib` are never loaded.
    let hex = base.join("hex_app");
    copy_dir(&app.join("src"), &hex.join("src"));
    std::fs::write(hex.join("potion.toml"), "[project]\nname = \"hex_app\"\n\n[dependencies]\ngeo_tools = \"~> 0.1\"\n").unwrap();
    let (code, _, stderr) = potion(&hex, &["check"]);
    assert_eq!(code, Some(1));
    assert!(stderr.contains("(the Hex dependencies are not fetched yet: run `potion deps`)"), "{stderr}");
    copy_dir(&pkg, &hex.join("_build/deps/deps/geo_tools"));
    let (code, stdout, stderr) = potion(&hex, &["check"]);
    assert_eq!(code, Some(0), "{stdout}{stderr}");
    for app in ["geo_tools", "potion_lib", "jason"] {
        std::fs::create_dir_all(hex.join("_build/deps/_build/prod/lib").join(app).join("ebin")).unwrap();
    }
    let project = potion::project::Project::find(&hex).unwrap().unwrap();
    let paths = potion::deps::code_paths(&project).unwrap();
    let names: Vec<String> = paths.iter().filter(|p| p.to_string_lossy().contains("_build/deps/_build/prod/lib")).map(|p| p.parent().unwrap().file_name().unwrap().to_string_lossy().to_string()).collect();
    assert_eq!(names, ["jason"]);

    // An `extern rust` function: a package needs its Potion body.
    let fast = base.join("fast_math");
    std::fs::create_dir_all(fast.join("src")).unwrap();
    std::fs::write(fast.join("potion.toml"), "[project]\nname = \"fast_math\"\n\n[build]\nrust = true\n\n[package]\ndescription = \"Fast.\"\nlicenses = [\"MIT\"]\n").unwrap();
    std::fs::write(fast.join("src/fastm.rs"), "pub fn twice(n: i64) -> i64 {\n    n * 2\n}\n").unwrap();
    let source = "namespace FastMath;\n\nextern rust module fastm {\n    pure function twice(n: int64): int64;\n}\n\nmodule Ops {\n    export pure function twice(n: int64): int64 -> fastm.twice(n);\n}\n";
    std::fs::write(fast.join("src/ops.potion"), source).unwrap();
    let (code, _, stderr) = potion(&fast, &["package"]);
    assert_eq!(code, Some(1));
    assert!(stderr.contains("a package's Erlang code (for Erlang and Elixir projects) runs without Rust: give it a Potion body"), "{stderr}");
    std::fs::write(fast.join("src/ops.potion"), source.replace("int64;\n}", "int64 {\n        return n * 2;\n    }\n}")).unwrap();
    let (code, stdout, stderr) = potion(&fast, &["package"]);
    assert_eq!(code, Some(0), "{stderr}");
    assert!(stdout.contains("\n  src/fastm.rs\n") && stdout.contains("\n  src/ops.potion\n"), "{stdout}");
}

/// A package's `extern rust` calls run its own `.rs` files and crates, also
/// where its pure and inline functions are copied into another package's NIF.
#[test]
fn rust_code_of_packages() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let base = out_dir("rust-packages");
    let potion = |dir: &Path, args: &[&str]| {
        let o = Command::new(env!("CARGO_BIN_EXE_potion")).args(args).current_dir(dir).stdin(std::process::Stdio::null()).output().unwrap();
        (o.status.code(), String::from_utf8_lossy(&o.stdout).to_string(), String::from_utf8_lossy(&o.stderr).to_string())
    };
    let project = |name: &str, toml: &str, files: &[(&str, &str)]| {
        std::fs::create_dir_all(base.join(name).join("src")).unwrap();
        let package = if name == "app" { "" } else { "[package]\ndescription = \"x\"\nlicenses = [\"MIT\"]\n" };
        std::fs::write(base.join(name).join("potion.toml"), format!("[project]\nname = \"{name}\"\nversion = \"0.1.0\"\n[build]\nrust = true\n{package}{toml}")).unwrap();
        for (file, text) in files {
            std::fs::write(base.join(name).join("src").join(file), text).unwrap();
        }
    };
    project(
        "one",
        "[rust-dependencies]\nlibm = \"0.2\"\n",
        &[
            ("twice.rs", "pub fn twice(n: i64) -> i64 { n * 2 }\n"),
            (
                "One.potion",
                "extern rust module twice as Twice { pure function twice(n: int64): int64; }\n\
                 extern rust module libm as Libm { pure function cbrt(x: float): float; }\n\
                 extern rust module i64 as I { pure function abs(n: int64): int64; }\n\
                 module One {\n\
                     export function on_beam(n: int64): int64 -> Twice.twice(n);\n\
                     export pure function next(n: int64): int64 -> Twice.twice(I.abs(n)) + 1;\n\
                     export inline function thrice(n: int64): int64 -> Twice.twice(n) + n;\n\
                     export pure function root(x: float): float -> Libm.cbrt(x);\n\
                 }\n",
            ),
        ],
    );
    project(
        "two",
        "",
        &[
            ("half.rs", "pub fn half(n: i64) -> i64 { n / 2 }\n"),
            (
                "Two.potion",
                "extern rust module half as Half { pure function half(n: int64): int64; }\n\
                 module Two { export pure function half(n: int64): int64 -> Half.half(n); }\n",
            ),
        ],
    );
    let main = "extern rust module own as Own { pure function minus(n: int64): int64; }\n\
                module Main {\n\
                    export function calls(): list<int64> -> [One.on_beam(4), One.next(-4), One.thrice(4), Two.half(4), all(4)];\n\
                    export pure function all(n: int64): int64 -> Own.minus(One.next(n)) + Two.half(n);\n\
                    export pure function root(x: float): float -> One.root(x);\n\
                }\n";
    let deps = "[dependencies]\none = { path = \"../one\" }\ntwo = { path = \"../two\" }\n";
    project("app", deps, &[("own.rs", "pub fn minus(n: i64) -> i64 { -n }\n"), ("Main.potion", main)]);
    let (code, stdout, stderr) = potion(&base.join("app"), &["run", "Main", "calls"]);
    assert_eq!((code, stdout.trim()), (Some(0), "[8,9,12,2,-7]"), "{stderr}");
    let (code, stdout, stderr) = potion(&base.join("app"), &["run", "Main", "root", "27.0"]);
    assert_eq!((code, stdout.trim()), (Some(0), "3.0"), "{stderr}");
    // The crate's version is pinned by the package that asks for it.
    assert!(std::fs::read_to_string(base.join("one/potion.lock")).unwrap().contains("name = \"libm\""));

    // The program does not get a package's Rust code, and one NIF cannot
    // have two modules of one name.
    std::fs::write(base.join("app/src/Main.potion"), format!("extern rust module half as H {{ pure function half(n: int64): int64; }}\n{}", main.replace("Own.minus(One.next(n))", "H.half(n)"))).unwrap();
    let (code, _, stderr) = potion(&base.join("app"), &["check"]);
    assert!(code == Some(1) && stderr.contains("unknown Rust crate `half`"), "{stderr}");
    std::fs::write(base.join("app/src/Main.potion"), main).unwrap();
    std::fs::write(base.join("app/src/half.rs"), "").unwrap();
    let (code, _, stderr) = potion(&base.join("app"), &["check"]);
    assert!(code == Some(1) && stderr.contains("module `Main` calls Rust code of several packages: ") && stderr.contains(" are both Rust module `half`"), "{stderr}");
}

/// `potion deps` fetches the Hex packages of a path package too.
#[test]
fn deps_of_a_path_package() {
    let base = out_dir("deps-path-package");
    std::fs::create_dir_all(base.join("lib/src")).unwrap();
    std::fs::create_dir_all(base.join("app/src")).unwrap();
    std::fs::write(base.join("lib/potion.toml"), "[project]\nname = \"lib\"\nversion = \"0.1.0\"\n[package]\ndescription = \"x\"\nlicenses = [\"MIT\"]\n[dependencies]\njason = \"~> 1.4\"\n").unwrap();
    std::fs::write(base.join("lib/src/Lib.potion"), "namespace Lib;\n\nmodule Lib {\n    export function one(): int -> 1;\n}\n").unwrap();
    std::fs::write(base.join("app/potion.toml"), "[project]\nname = \"app\"\n[dependencies]\nlib = { path = \"../lib\" }\n").unwrap();
    std::fs::write(base.join("app/src/Main.potion"), "module Main {\n    export function go(): int -> Lib.one();\n}\n").unwrap();
    let log = base.join("mix.log");
    let fake = base.join("fake-mix");
    std::fs::write(&fake, format!("#!/bin/sh\necho \"$*\" >> '{}'\nexit 0\n", log.display())).unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_potion")).arg("deps").current_dir(base.join("app")).env("MIX", &fake).stdin(std::process::Stdio::null()).output().unwrap();
    let stdout = String::from_utf8_lossy(&o.stdout);
    assert!(!stdout.contains("no dependencies"), "{stdout}");
    assert!(std::fs::read_to_string(&log).unwrap_or_default().contains("\ndeps.get\n"), "{stdout}{}", String::from_utf8_lossy(&o.stderr));
    assert!(std::fs::read_to_string(base.join("app/_build/deps/mix.exs")).unwrap().contains("{:jason, \"~> 1.4\"}"));
}

/// `potion publish`: the contents and a yes before Mix uploads; `--dry-run`
/// builds the Hex tarball and sends nothing; `potion_lib` missing on Hex.
/// Mix never reaches Hex here: a stand-in records what it was asked, and
/// the dry run's real Mix is offline, with an unreachable Hex address.
#[test]
fn potion_publish() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let base = out_dir("potion-publish");
    let pkg = base.join("geo_tools");
    copy_dir(Path::new("examples/geo_tools"), &pkg);
    let _ = std::fs::remove_dir_all(pkg.join("_build"));
    let _ = std::fs::remove_dir_all(pkg.join("doc"));
    let hex_home = base.join("hex_home");
    let publish = |args: &[&str], mix: &str, input: &str| {
        use std::io::Write as _;
        let mut child = Command::new(env!("CARGO_BIN_EXE_potion"))
            .arg("publish")
            .args(args)
            .current_dir(&pkg)
            .env("MIX", mix)
            .env("HEX_HOME", &hex_home)
            .env("HEX_API_URL", "http://127.0.0.1:9/api")
            .env("HEX_MIRROR", "http://127.0.0.1:9")
            .env_remove("HEX_API_KEY")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        (out.status.code(), String::from_utf8_lossy(&out.stdout).to_string(), String::from_utf8_lossy(&out.stderr).to_string())
    };
    // The stand-in for Mix: it writes down its arguments; `deps.get` fails as
    // Hex does for a missing package when `missing` exists.
    let log = base.join("mix.log");
    let fake = base.join("fake-mix");
    std::fs::write(
        &fake,
        format!(
            "#!/bin/sh\necho \"$*\" >> '{log}'\nif [ \"$1\" = deps.get ] && [ -f '{missing}' ]; then\n  echo 'Failed to fetch record for potion_lib from registry'\n  echo '** (Mix) No package with name potion_lib (from: mix.exs) in registry' >&2\n  exit 1\nfi\nexit 0\n",
            log = log.display(),
            missing = base.join("missing").display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let fake = fake.to_string_lossy().to_string();
    let logged = || std::fs::read_to_string(&log).unwrap_or_default();

    // No yes, or no answer: nothing happens.
    for input in ["", "n\n", "maybe\n"] {
        let (code, stdout, stderr) = publish(&[], &fake, input);
        assert_eq!(code, Some(0), "{stderr}");
        assert!(stdout.contains("package geo_tools 0.1.0:") && stdout.contains("\n  src/area.potion\n") && stdout.contains("  description: Areas and distances of simple shapes.\n"), "{stdout}");
        assert!(stdout.contains("  depends on: potion_lib ~> ") && stdout.contains("Publish geo_tools 0.1.0 to Hex? [y/N] ") && stdout.contains("nothing was published"), "{stdout}");
        assert_eq!(logged(), "");
    }
    // A yes: Mix fetches the dependencies, then uploads with the docs.
    let (code, stdout, stderr) = publish(&[], &fake, "y\n");
    assert_eq!(code, Some(0), "{stderr}");
    assert!(stdout.ends_with("published geo_tools 0.1.0\n"), "{stdout}");
    assert_eq!(logged(), "deps.get\nhex.publish --yes\n");
    let built = pkg.join("_build/package/geo_tools-0.1.0");
    let exs = std::fs::read_to_string(built.join("mix.exs")).unwrap();
    assert!(exs.contains("app: :geo_tools,") && exs.contains("\"potion.toml\"") && exs.contains("\"rebar.config\"") && exs.contains("build_tools: [\"rebar3\"]"), "{exs}");
    assert!(exs.contains("deps: [{:potion_lib, \"~> ") && !exs.contains("\"mix.exs\"") && !exs.contains("\"doc"), "{exs}");
    assert!(built.join("doc/index.html").is_file() && built.join("doc/GeoTools.Area.html").is_file());
    // `potion_lib` not on Hex: said plainly, and nothing is uploaded.
    std::fs::write(&log, "").unwrap();
    std::fs::write(base.join("missing"), "").unwrap();
    let (code, _, stderr) = publish(&[], &fake, "yes\n");
    assert_eq!(code, Some(1));
    assert!(stderr.contains("error: potion_lib is not on Hex yet, and every package written in Potion depends on it: publish it first, with `potion publish --lib`"), "{stderr}");
    assert_eq!(logged(), "deps.get\n");
    std::fs::remove_file(base.join("missing")).unwrap();
    // potion_lib itself: no documentation.
    std::fs::write(&log, "").unwrap();
    let (code, _, stderr) = publish(&["--lib"], &fake, "y\n");
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(logged(), "deps.get\nhex.publish package --yes\n");
    let lib_exs = std::fs::read_to_string(pkg.join(format!("_build/package/potion_lib-{}/mix.exs", env!("CARGO_PKG_VERSION")))).unwrap();
    assert!(lib_exs.contains("links: %{\"GitHub\" => \"https://github.com/Fabsolute/potion\"}") && lib_exs.contains("licenses: [\"Apache-2.0\"]"), "{lib_exs}");
    // A dry run asks nothing and runs Mix only to build the tarball.
    std::fs::write(&log, "").unwrap();
    let (code, stdout, stderr) = publish(&["--dry-run"], &fake, "");
    assert_eq!(code, Some(0), "{stderr}");
    assert!(!stdout.contains("[y/N]") && stdout.contains("nothing was sent to Hex"), "{stdout}");
    assert!(logged().starts_with("hex.build --output ") && !logged().contains("hex.publish"), "{}", logged());
    let (code, _, stderr) = publish(&["--wat"], &fake, "");
    assert_eq!(code, Some(1));
    assert!(stderr.contains("error: `publish` takes `--lib` and `--dry-run`, not `--wat`"), "{stderr}");

    // With Elixir's own Mix (offline): the tarball holds what was shown.
    if Command::new("mix").arg("--version").output().is_err() {
        eprintln!("skipping the tarball: mix not found");
        return;
    }
    let (code, stdout, stderr) = publish(&["--dry-run"], "mix", "");
    assert_eq!(code, Some(0), "{stdout}{stderr}");
    let tar = pkg.join("_build/package/geo_tools-0.1.0.tar");
    let unpacked = base.join("unpacked");
    std::fs::create_dir_all(unpacked.join("contents")).unwrap();
    assert!(Command::new("tar").arg("-xf").arg(&tar).arg("-C").arg(&unpacked).status().unwrap().success());
    assert!(Command::new("tar").arg("-xzf").arg(unpacked.join("contents.tar.gz")).arg("-C").arg(unpacked.join("contents")).status().unwrap().success());
    let metadata = std::fs::read_to_string(unpacked.join("metadata.config")).unwrap();
    assert!(metadata.contains("<<\"build_tools\">>,[<<\"rebar3\">>]") && metadata.contains("<<\"potion_lib\">>"), "{metadata}");
    let contents = unpacked.join("contents");
    for f in ["potion.toml", "rebar.config", "README.md", "src/area.potion", "src/geo_tools.app.src", "src/Potion.GeoTools.Area.erl"] {
        assert!(contents.join(f).is_file(), "{f}");
    }
    assert!(!contents.join("mix.exs").exists() && !contents.join("doc").exists());
    // As a project fetches it from Hex: a Potion package, from its sources.
    let app = base.join("hex_app");
    copy_dir(Path::new("examples/geo_app/src"), &app.join("src"));
    std::fs::write(app.join("potion.toml"), "[project]\nname = \"hex_app\"\n\n[dependencies]\ngeo_tools = \"~> 0.1\"\n").unwrap();
    copy_dir(&contents, &app.join("_build/deps/deps/geo_tools"));
    let out = Command::new(env!("CARGO_BIN_EXE_potion")).arg("check").current_dir(&app).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

/// `potion repl` with its input from a pipe, in `dir`; `steps` are written
/// one after another, each followed by the lines of output it waits for;
/// a `None` step sends Ctrl-C (SIGINT). Returns standard output and standard error.
fn repl(dir: &Path, args: &[&str], steps: &[(Option<&str>, usize)]) -> (String, String) {
    use std::io::{BufRead, Write};
    let mut child = Running(Command::new(env!("CARGO_BIN_EXE_potion"))
        .arg("repl")
        .args(args)
        .current_dir(dir)
        .env("POTION_HISTORY", "")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap());
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut stderr = child.stderr.take().unwrap();
    let err = std::thread::spawn(move || {
        let mut s = String::new();
        std::io::Read::read_to_string(&mut stderr, &mut s).unwrap();
        s
    });
    let mut out = String::new();
    for (step, wait) in steps {
        match step {
            Some(text) => stdin.write_all(text.as_bytes()).unwrap(),
            None => {
                std::thread::sleep(std::time::Duration::from_millis(200));
                Command::new("kill").args(["-INT", &child.id().to_string()]).status().unwrap();
            }
        }
        stdin.flush().unwrap();
        for _ in 0..*wait {
            let mut line = String::new();
            stdout.read_line(&mut line).unwrap();
            out.push_str(&line);
        }
    }
    drop(stdin);
    std::io::Read::read_to_string(&mut stdout, &mut out).unwrap();
    assert!(child.wait().unwrap().success(), "{out}");
    (out, err.join().unwrap())
}

/// `potion repl`: values with their types, variables that live on (a new
/// `let` replaces one), declarations, errors after which all stays, the
/// commands, Ctrl-C, and a project's application with `/reload`.
#[test]
fn potion_repl() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let base = out_dir("potion-repl");
    std::fs::create_dir_all(&base).unwrap();
    let input = r#"1 + 2
let n = 40;
n + 2
// A comment is skipped.
let n = n + 1; let m = n * 2; (n, m)
let m = m + 1; m > 0 ? m : 0
let ok = 1
let ok = ok + 1; (#ok, ok)
let n = "now a string ${n}"
const c = (1, [#ok, #"hi there"], {"tea": 3})
c = c
n
function sq(x: int): int -> x * x;
sq(7)
function sq(x: int): int -> x * x * x;
sq(2)
struct User(name: string, age: int = 36) {}
let u = User(name: "Ada")
u.age = u.age + 1
u
List.map([1, 2, 3], (x) -> x * 10)
let f = () -> u.age
1 / 0
f()
if (true) {
    io.format("printed~n");
}
extern module io { function format(text: string): void; }
for (const i in 1..2) {
    io.format("line~n");
}
"çay ☕ ${sq(3)}"
(true, bytes[1, 255], (1,))
self()
return 1
pure function tri(n: int64): int64 -> n * (n + 1) / 2;
tri(10)
/type tri
/type n
/nope
spawn_link { raise "boom"; }
let t = Task.start(() -> 6 * 7)
Task.await(t)
/help
"#;
    let (out, err) = repl(&base, &[], &[(Some(input), 0)]);
    let expected = [
        "3 : int",
        "40 : int",
        "42 : int",
        "(41, 82) : (int, int)",
        "83 : int",
        "(#ok, 2) : (#ok, int)",
        "\"now a string 41\" : string",
        "(1, [#ok, #\"hi there\"], {\"tea\": 3}) : (int, list<atom>, map<string, int>)",
        "\"now a string 41\" : string",
        "49 : int",
        "8 : int",
        "User(name: \"Ada\", age: 36) : User",
        "User(name: \"Ada\", age: 37) : User",
        "[10, 20, 30] : list<int>",
        "<function> : Fn<int>",
        "37 : int",
        "line\nline",
        "\"çay ☕ 27\" : string",
        "(true, bytes[1, 255], (1,)) : (bool, bytes, (int,))",
        "55 : int64",
        "Fn<int64, int64>\nstring",
        "42 : int",
    ];
    let mut rest = out.as_str();
    for e in expected {
        let at = rest.find(e).unwrap_or_else(|| panic!("`{e}` (in order) not in:\n{out}"));
        rest = &rest[at + e.len()..];
    }
    assert!(out.contains("a linked process <pid ") && out.contains("> ended: boom\n"), "{out}");
    assert!(out.contains("/type <expr>   the type of an expression"), "{out}");
    assert!(!out.contains("printed"), "{out}");
    for e in [
        "error: `c` is a `const` and cannot be assigned",
        "error: badarith",
        "error: unknown module `io`",
        "error: `self()` and `receive` are not available at the prompt: use them inside `spawn { }`\n  |\n1 | self();\n  | ^\n",
        "error: `return` has no function to leave at the prompt",
        "error: unknown command `/nope`",
    ] {
        assert!(err.contains(e), "{e}: {err}");
    }
    assert!(!err.contains("-->") && !err.contains("PotionRepl"), "{err}");

    // An input that runs on: Ctrl-C stops it, and only it.
    let steps = [
        (Some("let n = 5\nextern module timer { function sleep(ms: int): atom; }\nextern module io { function format(text: string): void; }\n"), 1),
        // Ctrl-C once the input says it runs.
        (Some("io.format(\"sleeping~n\"); timer.sleep(60000)\n"), 1),
        (None, 0),
        (Some("n + 1\n"), 1),
    ];
    let (out, err) = repl(&base, &[], &steps);
    assert_eq!(out, "5 : int\nsleeping\n6 : int\n");
    assert_eq!(err, "interrupted\n");

    // A project: its application runs; `/reload` loads a change, keeps the
    // servers' state and drops a variable whose struct changed.
    let app = base.join("app");
    copy_dir(Path::new("examples/application"), &app);
    let _ = std::fs::remove_dir_all(app.join("_build"));
    let (out, _) = repl(&app, &["--no-start"], &[(Some("App.Visits.get()\n"), 0)]);
    assert_eq!(out, "");
    let source = std::fs::read_to_string(app.join("src/app.potion")).unwrap();
    let edited = source.replace("return state.count;", "return state.count * 10;").replace("server Counter(count: int = 0)", "server Counter(count: int = 0, label: string = \"\")");
    // The change is made between the first answers and `/reload`.
    let (out, err) = {
        use std::io::{BufRead, Write};
        let mut child = Command::new(env!("CARGO_BIN_EXE_potion"))
            .arg("repl")
            .current_dir(&app)
            .env("POTION_HISTORY", "")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = std::io::BufReader::new(child.stdout.take().unwrap());
        let mut out = String::new();
        stdin.write_all(b"Visits.today()\nlet c = Counter(count: 4)\nlet n = 7\n").unwrap();
        stdin.flush().unwrap();
        for _ in 0..3 {
            stdout.read_line(&mut out).unwrap();
        }
        std::fs::write(app.join("src/app.potion"), &edited).unwrap();
        stdin.write_all(b"/reload\nApp.Visits.get()\nn\nc\n").unwrap();
        drop(stdin);
        std::io::Read::read_to_string(&mut stdout, &mut out).unwrap();
        let o = child.wait_with_output().unwrap();
        (out, String::from_utf8_lossy(&o.stderr).to_string())
    };
    assert_eq!(out, "(3, 1003) : (int, int)\nCounter(count: 4) : Counter\n7 : int\n30 : int\n7 : int\n", "{err}");
    assert!(err.contains("Counter: state kept") && err.contains("dropped `c`: struct `Counter` changed") && err.contains("error: unknown variable `c`"), "{err}");

    // Outside a project, with a file.
    let (out, _) = repl(Path::new("examples"), &["Math.potion"], &[(Some("Math.fact(5)\n"), 0)]);
    assert_eq!(out, "120 : int\n");
}

/// Keyword lists: `[port: 4000, #inet]` and the type `[port: int, #inet]`,
/// keys as in maps, patterns, spreads that take the expected type, and the
/// errors.
#[test]
fn keyword_lists() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = out_dir("keyword-lists");
    let out = Command::new(env!("CARGO_BIN_EXE_potion"))
        .args(["run", "examples/KeywordLists.potion", "demo", "-o"])
        .arg(&dir)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).split_whitespace().collect::<String>();
    assert_eq!(
        text,
        r#"{<<"port4000first,then3more">>,[{name,<<"web">>},{port,4000},inet,{<<"x-request-id">>,<<"a1">>},{port,4001},verbose],true,[name,port,inet,verbose,<<"x-request-id">>],{4000,2,true}}"#,
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let options = potion::Options::default();
    let module = |body: &str| format!("module K {{\n    type Opts = [port: int, startup_log: bool, #inet];\n{body}\n}}\n");
    let same = module(
        "    export function a(on: bool): list<(#port, int) | (#startup_log, bool) | #inet> {\n        const o: Opts = [#inet, ...(on ? [port: 1] : []), ...(on ? [(#port, 2)] : [])];\n        return o;\n    }",
    );
    potion::compile_sources_with(vec![(PathBuf::from("K.potion"), same)], &[], &options).unwrap_or_else(|e| panic!("{}", e.render()));
    for (body, error) in [
        ("    export function a(): Opts { return [prot: 1]; }", "`prot` is not a key of this keyword list: its keys are `port`, `startup_log`, and the atom `#inet`"),
        ("    export function a(): Opts { return [port: \"x\"]; }", "found `(#port, string)`"),
        ("    export function a(): Opts { return [#inet, ...[port: true]]; }", "found `(#port, bool)`"),
        ("    export function a(o: Opts): int { return match (o) { [port: int] -> 1, _ -> 0 }; }", "in a list pattern `x: int` is a keyword entry: to check the type of an element write `(x: int)`"),
        ("    export function a(): list<int> { return []; }\n    type Bad = [];", "a keyword list type names its entries"),
        ("    export function a(o: Opts): int { return Keyword.get(o, #prot) |> Option.unwrap_or(1); }", "a `list<(#port, int) | (#startup_log, bool) | #inet>` has no key `#prot`: it has `#port`, `#startup_log`"),
        ("    export function a(o: Opts): bool { return Keyword.has(o, #x); }", "holds neither `#x` nor `(#x, ...)`: it has `#port`, `#startup_log`, `#inet`"),
        ("    export function a(o: Opts): int { const k = #port; return Keyword.get(o, k) |> Option.unwrap_or(1); }", "the key of `Keyword.get` is written as an atom"),
        ("    export function a(o: Opts): bool { return Keyword.get(o, #inet) == #none; }", "`#inet` is there as an atom: `Keyword.has(options, #inet)` tells if it is"),
        ("    export function a(o: Opts): string { return Keyword.get(o, #port) |> Option.unwrap_or(\"x\"); }", "mismatch"),
    ] {
        let e = compile_error(&[("K.potion", &module(body))], &options);
        assert!(e.contains(error), "{body}: {e}");
    }
    // `[k]: m` on a list with string keys too, and the arms after it.
    let pins = out_dir("keyword-pins");
    build_files(
        &[(
            "P.potion",
            "module P {\n    export function f(xs: [a: int, b: int, \"y\": int]): int {\n        const k = #b;\n        return match (xs) {\n            [a: n, [k]: m, \"y\": z, ...rest] -> n + m + z + List.length(rest),\n            _ -> 0,\n        };\n    }\n}\n",
        )],
        &options,
        &pins,
    );
    assert_erlang(
        &pins,
        &[
            "'Potion.P':f([{a, 1}, {b, 2}, {<<\"y\">>, 3}, {a, 9}]) =:= 7",
            "'Potion.P':f([{b, 2}, {a, 1}]) =:= 0",
            "'Potion.P':f([]) =:= 0",
        ],
    );
    // Without a written type a literal's keys are `atom`s: a key may pick
    // an entry of each value type, and the result's type has them all.
    let loose = out_dir("keyword-loose");
    build_files(
        &[(
            "L.potion",
            "module L {\n    export function a(): (Option<int | string>, list<int | string>, Option<float | int>, Option<int | string>) {\n        const o = [port: 4000, name: \"shop\"];\n        const f = [a: 1, b: 2.5];\n        return (Keyword.get(o, #name), Keyword.get_all(o, #name), Keyword.get(f, #b), Keyword.get(o, #prot));\n    }\n}\n",
        )],
        &options,
        &loose,
    );
    assert_erlang(&loose, &["'Potion.L':a() =:= {{ok, <<\"shop\">>}, [<<\"shop\">>], {ok, 2.5}, none}"]);
    for body in [
        "    export function a(): int { const o = [port: 4000, name: \"shop\"]; return Keyword.get(o, #name) |> Option.unwrap_or(1); }",
        "    export function a(): list<string> { const o = [port: 4000, name: \"shop\"]; return Keyword.get_all(o, #name); }",
    ] {
        let e = compile_error(&[("K.potion", &module(body))], &options);
        assert!(e.contains("int | string"), "{body}: {e}");
    }
}

#[test]
fn config_block() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // The example: the block runs after the `.env` files, before the
    // application starts, and wins over sys.config.
    let root = out_dir("config_example");
    copy_dir(Path::new("examples/config"), &root);
    let _ = std::fs::remove_dir_all(root.join("_build"));
    let potion = |dir: &Path, args: &[&str], env: &[(&str, &str)]| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_potion"));
        c.args(args).current_dir(dir).env_remove("DB_URL").stdin(std::process::Stdio::null());
        c.envs(env.iter().copied());
        let o = c.output().unwrap();
        (o.status.success(), String::from_utf8_lossy(&o.stdout).trim().to_string(), String::from_utf8_lossy(&o.stderr).to_string())
    };
    let (ok, out, err) = potion(&root, &["run", "Shop", "settings"], &[]);
    assert!(ok, "{err}");
    assert_eq!(out, "{eur,<<\"postgres://localhost/shop_dev\">>,5,warning}");
    let (_, out, _) = potion(&root, &["run", "Shop", "settings"], &[("DB_URL", "postgres://db/live")]);
    assert_eq!(out, "{eur,<<\"postgres://db/live\">>,5,warning}");
    // `potion test` runs it too.
    std::fs::create_dir_all(root.join("test")).unwrap();
    std::fs::write(
        root.join("test/settings.test.potion"),
        "module SettingsTest {\n    test \"reads the config\" {\n        assert Shop.setting(#pool_size) == 5;\n    }\n}\n",
    )
    .unwrap();
    let (ok, out, err) = potion(&root, &["test"], &[]);
    assert!(ok && out.contains("all passed"), "{out}{err}");
    // A missing `Env.require` stops the start with one line.
    std::fs::remove_file(root.join(".env")).unwrap();
    let (ok, _, err) = potion(&root, &["run", "Shop", "settings"], &[]);
    assert!(!ok && err.contains("error: the config block failed: the environment variable DB_URL is not set"), "{err}");
    // A missing sys.config is named.
    std::fs::write(root.join(".env"), "DB_URL=x\n").unwrap();
    std::fs::rename(root.join("config/sys.config"), root.join("config/old.config")).unwrap();
    let (ok, _, err) = potion(&root, &["run", "Shop", "settings"], &[]);
    assert!(!ok && err.contains("sys.config (`sys_config` in potion.toml) is not there"), "{err}");
    std::fs::rename(root.join("config/old.config"), root.join("config/sys.config")).unwrap();
    // One block in a program.
    std::fs::write(root.join("src/again.potion"), "config {\n    shop: [pool_size: 1],\n}\n").unwrap();
    let (ok, _, err) = potion(&root, &["build"], &[]);
    assert!(!ok && err.contains("a program has one `config` block, and") && err.contains("has one too"), "{err}");
    std::fs::remove_file(root.join("src/again.potion")).unwrap();
    let message = compile_error(&[("C.potion", "config {\n    shop: [a: 1],\n    shop: [b: 2],\n}\nmodule C {}\n")], &potion::Options::default());
    assert!(message.contains("`shop` is set twice in `config`"), "{message}");

    // The release: sys.config is packed, the block runs at start.
    let (ok, _, err) = potion(&root, &["release"], &[]);
    assert!(ok, "{err}");
    let pkg = root.join("unpacked");
    std::fs::create_dir_all(&pkg).unwrap();
    assert!(Command::new("tar").arg("-xzf").arg(root.join("_build/release/shop-0.1.0.tar.gz")).arg("-C").arg(&pkg).status().unwrap().success());
    assert!(pkg.join("releases/0.1.0/sys.config").is_file());
    let bin = |env: &[(&str, &str)]| {
        let o = Command::new(pkg.join("bin/shop")).args(["run", "Shop", "settings"]).current_dir(std::env::temp_dir()).env_remove("DB_URL").envs(env.iter().copied()).output().unwrap();
        (String::from_utf8_lossy(&o.stdout).trim().to_string(), String::from_utf8_lossy(&o.stderr).to_string())
    };
    let (out, err) = bin(&[("DB_URL", "postgres://db/live")]);
    assert_eq!(out, "{eur,<<\"postgres://db/live\">>,5,warning}", "{err}");
    let (_, err) = bin(&[]);
    assert!(err.contains("the environment variable DB_URL is not set"), "{err}");

    // A package's block is not the program's.
    let base = out_dir("config_package");
    let lib_dir = base.join("geo_tools");
    let app = base.join("geo_app");
    copy_dir(Path::new("examples/geo_tools"), &lib_dir);
    copy_dir(Path::new("examples/geo_app"), &app);
    for d in [&lib_dir, &app] {
        let _ = std::fs::remove_dir_all(d.join("_build"));
    }
    std::fs::write(lib_dir.join("src/config.potion"), "config {\n    geo_tools: [from: #package],\n}\n").unwrap();
    std::fs::write(
        app.join("src/config.potion"),
        "extern module application {\n    unchecked function get_env(app: atom, key: atom): Option<atom>;\n}\n\nconfig {\n    geo_tools: [from: #program],\n}\n\nmodule Settings {\n    export function from(): Option<atom> -> application.get_env(#geo_tools, #from);\n}\n",
    )
    .unwrap();
    let (ok, out, err) = potion(&app, &["run", "Settings", "from"], &[]);
    assert!(ok, "{err}");
    assert_eq!(out, "{ok,program}");
    std::fs::remove_file(app.join("src/config.potion")).unwrap();
    let (ok, out, err) = potion(&app, &["run", "Plan", "demo"], &[]);
    assert!(ok && !out.is_empty(), "{err}");
    let _ = std::fs::remove_dir_all(&base);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn config_block_watch() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    use std::io::BufRead;
    // `potion start --watch`: a changed block starts the program again;
    // other code in its file does not; a failed start waits for a save.
    let root = out_dir("config_watch");
    copy_dir(Path::new("examples/config"), &root);
    let _ = std::fs::remove_dir_all(root.join("_build"));
    let mut child = Running(Command::new(env!("CARGO_BIN_EXE_potion"))
        .args(["start", "--watch"])
        .current_dir(&root)
        .env_remove("DB_URL")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap());
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    for stream in [Box::new(child.stdout.take().unwrap()) as Box<dyn std::io::Read + Send>, Box::new(child.stderr.take().unwrap())] {
        let tx = tx.clone();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stream).lines().map_while(Result::ok) {
                let _ = tx.send(line);
            }
        });
    }
    let mut seen: Vec<String> = Vec::new();
    let mut wait = |text: &str| {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while std::time::Instant::now() < end {
            if let Ok(line) = rx.recv_timeout(std::time::Duration::from_millis(200)) {
                seen.push(line.clone());
                if line.contains(text) {
                    return seen.clone();
                }
            }
        }
        panic!("no `{text}` in {seen:#?}");
    };
    let file = root.join("src/Config.potion");
    let source = std::fs::read_to_string(&file).unwrap();
    let save = |text: &str| {
        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::write(&file, text).unwrap();
    };
    wait("watching for changes");
    save(&format!("{source}// a note\n"));
    std::thread::sleep(std::time::Duration::from_secs(3));
    save(&source.replace("pool_size: 5", "pool_size: 6"));
    let lines = wait("the config block changed: starting the program again");
    assert_eq!(lines.iter().filter(|l| l.contains("starting the program again")).count(), 1, "{lines:#?}");
    wait("watching for changes");
    save(&source.replace("Env.require(\"DB_URL\")", "Env.require(\"POTION_NOPE\")"));
    wait("the environment variable POTION_NOPE is not set");
    wait("the program stopped: it starts again at the next save");
    // Setting the variable in `.env` starts it again.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    std::fs::write(root.join(".env"), "DB_URL=x\nPOTION_NOPE=y\n").unwrap();
    wait("watching for changes");
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn bit_operations() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // Each `p...` function is the pure copy of the one before it.
    let src = r#"
struct Flags(mode: int, wide: int64);

module Bit {
    export function ops(a: int, b: int, n: int): (int, int, int, int, int, int) -> (a & b, a | b, a ^ b, ~a, a << n, a >> n);
    export pure function pops(a: int, b: int, n: int): (int, int, int, int, int, int) -> (a & b, a | b, a ^ b, ~a, a << n, a >> n);
    export function ops64(a: int64, b: int64): (int64, int64, int64, int64) -> (a & b, a | b, a ^ b, ~a);
    export pure function pops64(a: int64, b: int64): (int64, int64, int64, int64) -> (a & b, a | b, a ^ b, ~a);
    export function shl64(a: int64, n: int): int64 -> a << n;
    export pure function pshl64(a: int64, n: int64): int64 -> a << n;
    export function shr64(a: int64, n: int): int64 -> a >> n;
    export pure function pshr64(a: int64, n: int64): int64 -> a >> n;
    export function mixed(a: int64, b: int): int -> a & b | a ^ b;
    export pure function pmixed(a: int64, b: int): int -> a & b | a ^ b;
    export function lit64(a: int64): int64 -> a & 0xFF | 0b1_0000_0000;
    export function prec(r: int, g: int, b: int, m: int): (int, bool, int, int, bool) -> (r << 16 | g << 8 | b, m & 4 != 0, 1 | 6 ^ 3 & 5, 2 + 3 << 1, m |> Int.abs() == 5);
    export pure function pprec(r: int, g: int, b: int, m: int): (int, bool, int, int) -> (r << 16 | g << 8 | b, m & 4 != 0, 1 | 6 ^ 3 & 5, 2 + 3 << 1);
    export function hash(xs: list<int>): int {
        let h = 0;
        for (const c in xs) {
            h = (h * 31 + c) & 0xFFFF_FFFF;
        }
        return h;
    }
    export pure function phash(xs: list<int>): int {
        let h = 0;
        for (const c in xs) {
            h = (h * 31 + c) & 0xFFFF_FFFF;
        }
        return h;
    }
    export pure function pfnv(xs: list<int>): int {
        let h = 0x811C_9DC5;
        for (const c in xs) {
            h = (h ^ c) * 16777619 & 0xFFFF_FFFF;
        }
        return h;
    }
    export function masked(a: int, n: int): int -> ((a << n) + ~a - a * a) & 0xFF;
    export pure function pmasked(a: int, n: int): int -> ((a << n) + ~a - a * a) & 0xFF;
    export pure function pdeep(a: int, n: int): int -> (a << n) / 3 & 0xFF;
    export function guard(n: int, k: int): atom -> match (n) {
        x if x << k > 4 -> #big,
        x if x >> k == 0 -> #zero,
        _ -> #small,
    };
    export pure function pguard(n: int, k: int): atom -> match (n) {
        x if x << k > 4 -> #big,
        x if x >> k == 0 -> #zero,
        _ -> #small,
    };
    export function guard64(n: int64, k: int): bool -> match (n) {
        x if x << k > 0 -> true,
        _ -> false,
    };
    export function assign(f: Flags, k: string): (Flags, map<string, int>, int) {
        let g = f;
        g.mode |= 0b110;
        g.mode &= ~1;
        g.mode ^= 0b1000;
        g.mode <<= 2;
        g.mode >>= 1;
        g.wide <<= 3;
        g.wide &= ~0b1000;
        let m = {[k]: 0b1111};
        m[k] &= 0b0101;
        m[k] <<= 4;
        m[k] >>= 2;
        m[k] ^= 1;
        m[k] |= 0b1000_0000;
        let x = 1;
        x <<= 10;
        x |= 3;
        x &= 0xF0F;
        x ^= 0xFFF;
        x >>= 2;
        return (g, m, x);
    }
    export function flags(mode: int, wide: int64): Flags -> Flags(mode, wide);
    // A literal after `~` takes the `int64` type, as one after `-` does.
    export function flags64(x: int64): int64 {
        let y = x;
        y &= ~0b001;
        y |= 0b100;
        y |= (int64) 1 << 3;
        return y;
    }
    export function steps(n: int): list<int> {
        let out: list<int> = [];
        for (let i = 1; i < n; i <<= 1) {
            out = [...out, i];
        }
        return out;
    }
    function cl(x: int, k: int): atom;
    function cl(x, k) if (x >> k == 0) -> #zero;
    function cl(_, _) -> #other;
    export function clauses(k: int): list<atom> -> [cl(1, k), cl(4, k)];
    pure function pcl(x: int, k: int): atom;
    function pcl(x, k) if (x >> k == 0) -> #zero;
    function pcl(_, _) -> #other;
    export pure function pclauses(k: int): list<atom> -> [pcl(1, k), pcl(4, k)];
    // `|` in patterns: alternatives.
    export function alt(n: int, a: int): atom -> match (n) {
        ==a | 7 -> #a_or_7,
        -0b1 | 0x10 -> #minus_one_or_16,
        1..9 | 20..29 -> #small,
        _ -> #other,
    };
    // Function values keep one parameter (`base` has a default).
    export function refs(): (list<string>, list<Option<int>>) -> ([1, 2] |> List.map(Int.to_string), List.map(["1", "x"], Int.parse));
    export pure function passign(a: int): int {
        let x = a;
        x <<= 10;
        x |= 3;
        x &= 0xF0F;
        x ^= 0xFFF;
        x >>= 2;
        return x;
    }
    export function pat(n: int): atom -> match (n) {
        0b0 -> #zero,
        0b1_0 -> #two,
        -0b1 -> #minus_one,
        0xFF -> #ff,
        _ -> #other,
    };
    export function packet(n: int): bytes -> bytes[0b1010_0001, u8(n), 0B11];
    export function texts(n: int): (string, string, string, Option<int>, Option<int>, Option<int>, Option<int>, Option<int>, Option<int>, Option<int>) -> (Int.to_string(n, base: 2), Int.to_string(n, base: 16), Int.to_string(-n, base: 36), Int.parse("ff", base: 16), Int.parse("FF", base: 16), Int.parse("0xff", base: 16), Int.parse("-101", base: 2), Int.parse("2", base: 2), Int.parse(""), Int.parse("+z", base: 36));
    export pure function ptexts(n: int): (string, string, string, Option<int>, Option<int>, Option<int>, Option<int>, Option<int>, Option<int>, Option<int>) -> (Int.to_string(n, base: 2), Int.to_string(n, base: 16), Int.to_string(-n, base: 36), Int.parse("ff", base: 16), Int.parse("FF", base: 16), Int.parse("0xff", base: 16), Int.parse("-101", base: 2), Int.parse("2", base: 2), Int.parse(""), Int.parse("+z", base: 36));
    export function base_of(n: int, base: int): string -> Int.to_string(n, base: base);
    export pure function pbase_of(n: int, base: int): string -> Int.to_string(n, base: base);
    export function parse_in(s: string, base: int): Option<int> -> Int.parse(s, base: base);
    export pure function pparse_in(s: string, base: int): Option<int> -> Int.parse(s, base: base);
    export function lazy(n: int): list<int> {
        let out: list<int> = [];
        for (const i in 0..(1 << n)) {
            out = [...out, i & 1];
        }
        return out;
    }
}
"#;
    let pairs = [
        ("ops(12, 10, 3)", "{8, 14, 6, -13, 96, 1}"),
        ("ops(-5, 255, 100)", "{251, -1, -252, 4, -5 bsl 100, -1}"),
        ("ops(1, 0, 64)", "{0, 1, 1, -2, 18446744073709551616, 0}"),
        ("ops(1 bsl 70 + 5, 3, 2)", "{1, (1 bsl 70) + 7, (1 bsl 70) + 6, -(1 bsl 70) - 6, (1 bsl 72) + 20, (1 bsl 68) + 1}"),
        ("ops64(-5, 255)", "{251, -1, -252, 4}"),
        ("ops64(-9223372036854775808, 9223372036854775807)", "{0, -1, -1, 9223372036854775807}"),
        ("shl64(-1, 63)", "-9223372036854775808"),
        ("shl64(1, 62)", "4611686018427387904"),
        ("shl64(0, 1000)", "0"),
        ("shr64(5, 64)", "0"),
        ("shr64(-5, 64)", "-1"),
        ("shr64(-5, 1000)", "-1"),
        ("shr64(9223372036854775807, 62)", "1"),
        ("mixed(12, 10)", "14"),
        ("mixed(-1, 1 bsl 80)", "-1"),
        ("prec(16#12, 16#34, 16#56, 5)", "{16#123456, true, 7, 10, true}"),
        ("masked(123456789123, 100)", "115"),
        ("masked(-77, 3)", "187"),
        ("masked(1 bsl 80, 3)", "((((1 bsl 80) bsl 3) + (bnot (1 bsl 80))) - (1 bsl 80) * (1 bsl 80)) band 255"),
        ("guard(3, 1)", "big"),
        ("guard(1, 1)", "zero"),
        ("guard(5, -1)", "small"),
        ("texts(10)", "{<<\"1010\">>, <<\"A\">>, <<\"-A\">>, {ok, 255}, {ok, 255}, none, {ok, -5}, none, none, {ok, 35}}"),
        ("base_of(255, 16)", "<<\"FF\">>"),
        ("base_of(-255, 2)", "<<\"-11111111\">>"),
        ("base_of(1 bsl 70, 36)", "integer_to_binary(1 bsl 70, 36)"),
        ("base_of(-9223372036854775808, 2)", "integer_to_binary(-9223372036854775808, 2)"),
        ("parse_in(<<\"zz\">>, 36)", "{ok, 1295}"),
        ("parse_in(<<\"12\">>, 2)", "none"),
        ("parse_in(<<\"9223372036854775808\">>, 10)", "{ok, 9223372036854775808}"),
        ("parse_in(<<\"-8000000000000000\">>, 16)", "{ok, -9223372036854775808}"),
    ];
    let mut checks: Vec<String> = Vec::new();
    for (call, want) in pairs {
        checks.push(format!("'Potion.Bit':{call} =:= ({want})"));
        // The pure copy gives the same, natively or in its BEAM copy.
        let pure = format!("p{call}");
        let has_pure = src.contains(&format!("pure function p{}(", call.split('(').next().unwrap()));
        if has_pure && !call.starts_with("prec") {
            checks.push(format!("'Potion.Bit':{pure} =:= ({want})"));
        }
    }
    let raises = |call: &str, reason: &str| format!("try 'Potion.Bit':{call} of _ -> false catch error:{reason} -> true end");
    checks.extend([
        "'Potion.Bit':pprec(16#12, 16#34, 16#56, 5) =:= {16#123456, true, 7, 10}".to_string(),
        "'Potion.Bit':pguard(3, 1) =:= big andalso 'Potion.Bit':pguard(1, 1) =:= zero andalso 'Potion.Bit':pguard(5, -1) =:= small".to_string(),
        "'Potion.Bit':pdeep(5, 70) =:= ((5 bsl 70) div 3) band 255".to_string(),
        // Masked hashes: the same as Erlang's.
        "begin L = lists:seq(1, 300), 'Potion.Bit':phash(L) =:= lists:foldl(fun(C, H) -> (H * 31 + C) band 16#FFFFFFFF end, 0, L) end".to_string(),
        "begin L = lists:seq(1, 300), 'Potion.Bit':hash(L) =:= 'Potion.Bit':phash(L) end".to_string(),
        "'Potion.Bit':pfnv(\"hello\") =:= 16#4F9F2CAB".to_string(),
        // int64 `<<` that does not fit.
        raises("shl64(1, 63)", "int_overflow"),
        raises("pshl64(1, 63)", "int_overflow"),
        raises("shl64(3, 62)", "int_overflow"),
        raises("pshl64(3, 62)", "int_overflow"),
        raises("shl64(-1, 200)", "int_overflow"),
        raises("pshl64(-1, 200)", "int_overflow"),
        // A negative count.
        raises("ops(1, 1, -1)", "{negative_shift, -1}"),
        raises("pops(1, 1, -1)", "{negative_shift, -1}"),
        raises("shr64(8, -3)", "{negative_shift, -3}"),
        raises("pshr64(8, -3)", "{negative_shift, -3}"),
        // A base outside 2..36.
        raises("base_of(1, 37)", "badarg"),
        raises("pbase_of(1, 37)", "badarg"),
        raises("base_of(1, 1)", "badarg"),
        raises("pbase_of(1, 1)", "badarg"),
        raises("parse_in(<<\"1\">>, 37)", "badarg"),
        raises("pparse_in(<<\"1\">>, 37)", "badarg"),
        raises("parse_in(<<\"1\">>, 0)", "badarg"),
        raises("pparse_in(<<\"1\">>, 0)", "badarg"),
        // Guards: no overflow check for int64, a negative count is false.
        "'Potion.Bit':guard64(1, 63) andalso not 'Potion.Bit':guard64(1, -1)".to_string(),
        "'Potion.Bit':lit64(16#1FF) =:= 16#1FF".to_string(),
        "case 'Potion.Bit':assign('Potion.Bit':flags(5, 7), <<\"k\">>) of {#'Potion.Flags':'Flags'{mode = 28, wide = 48}, #{<<\"k\">> := 149}, 767} -> true; _ -> false end".to_string(),
        "'Potion.Bit':flags64(7) =:= 14".to_string(),
        "'Potion.Bit':steps(40) =:= [1, 2, 4, 8, 16, 32]".to_string(),
        "'Potion.Bit':clauses(1) =:= [zero, other] andalso 'Potion.Bit':clauses(-1) =:= [other, other]".to_string(),
        "'Potion.Bit':pclauses(1) =:= [zero, other] andalso 'Potion.Bit':pclauses(-1) =:= [other, other]".to_string(),
        "['Potion.Bit':alt(N, 3) || N <- [3, 7, -1, 16, 5, 25, 15]] =:= [a_or_7, a_or_7, minus_one_or_16, minus_one_or_16, small, small, other]".to_string(),
        "'Potion.Bit':refs() =:= {[<<\"1\">>, <<\"2\">>], [{ok, 1}, none]}".to_string(),
        "'Potion.Bit':passign(1) =:= 767".to_string(),
        "['Potion.Bit':pat(N) || N <- [0, 2, -1, 255, 7]] =:= [zero, two, minus_one, ff, other]".to_string(),
        "'Potion.Bit':packet(7) =:= <<161, 7, 3>>".to_string(),
        "'Potion.Bit':lazy(3) =:= [0, 1, 0, 1, 0, 1, 0, 1, 0]".to_string(),
    ]);
    for mode in ALL_MODES {
        let dir = out_dir(&format!("bits-{mode:?}"));
        let options = potion::Options { beam_fallback: mode != Mode::Native, no_nif: mode == Mode::BeamOnly, ..Default::default() };
        build_bodies(&[("Bit.potion", src)], &options, &dir);
        let mut all = vec![mode.probe("Bit")];
        all.extend(checks.iter().cloned());
        assert_erlang(&dir, &all.iter().map(String::as_str).collect::<Vec<_>>());
    }

    // The example.
    let dir = out_dir("bits-example");
    build_bodies(&[("Bits.potion", &read_example("Bits.potion"))], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[
            "'Potion.Bits':demo() =:= [<<\"color 1234AB: 18 52 171, darker 91A55\">>, <<\"mode 0b111: 3 flags, editable_program; 0b100: data\">>, <<\"change(0b101) is 0b10\">>, <<\"fnv1a(hello) is 4F9F2CAB\">>, <<\"ones(255) is 8, ones(0b1010) is 2\">>, <<\"~5 is -6, -8 >> 1 is -4, -5 & 0xFF is 251\">>, <<\"1 << 100 is 1267650600228229401496703205376; as an int64, 1 << 62 is 4611686018427387904, 1 << 63 raises int_overflow\">>, <<\"Int.parse(\\\"ff\\\", base: 16) is 255\">>]",
        ],
    );

    // Errors.
    let cases: &[(&str, &str)] = &[
        ("function f(a: bool, b: bool): bool -> a & b;", "`&` works on the bits of integers: for `bool` values, write `&&`"),
        ("function f(a: bool, b: bool): bool -> a | b;", "`|` works on the bits of integers: for `bool` values, write `||`"),
        ("function f(a: bool, b: bool): bool -> a ^ b;", "`^` works on the bits of integers: for `bool` values, write `!=`"),
        ("function f(a: bool): bool -> ~a;", "`~` flips the bits of an integer: for a `bool`, write `!`"),
        ("function f(a: float): float -> a & 1;", "`&` is for `int` and `int64`, and this is a `float`"),
        ("function f(a: float): float -> ~a;", "`~` is for `int` and `int64`, and this is a `float`"),
        ("function f(a: string): int -> a | 1;", "`|` is for `int` and `int64`, and this is a `string`"),
        ("function f<T: number>(a: T): T -> a ^ a;", "`^` is for `int` and `int64`, and `T` may be a `float`"),
        ("function f(a: int, b: float): int -> a << b;", "`<<` is for `int` and `int64`, and this is a `float`"),
        ("function f(a: float): float -> a >> 1;", "`>>` is for `int` and `int64`, and this is a `float`"),
        ("function f(a: int): int -> a << -2;", "a shift count is not negative: write `a >> 2`"),
        ("function f(a: int): int -> a >> -2;", "a shift count is not negative: write `a << 2`"),
        ("function f(a: int64, b: int): int64 -> a & b;", "expected `int64`, found `int`"),
        ("function f(a: int): int { const b = a <<= 1; return b; }", "`<<=` gives no value"),
        ("function f(a: int): bool -> a > > 1;", "expected an expression, found `>`"),
        ("function f(m: map<string, int>): map<string, int> -> {m | a: 1};", "a map update is written `{...m, key: value}`"),
        ("function f(): int -> 0b102;", "a binary number has the digits 0 and 1"),
        ("function f(): int -> 0b1_;", "`_` in a number goes between two digits, as in `0b1010_0001`"),
    ];
    for (body, want) in cases {
        let src = format!("module M {{ {body} export function g(): int -> 0; }}");
        let err = compile_error(&[("M.potion", &src)], &potion::Options::default());
        assert!(err.contains(want), "{body}: {err}");
    }
}

#[test]
fn unknown_values() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let example = read_example("Unknowns.potion");
    let extra = r#"struct Pair(a: int, b: string);
struct Box<T>(v: T);

module K {
    type Tree = list<Tree> | int;

    export function wrap(n: int, xs: list<int>, m: map<string, int>): (unknown, list<unknown>, map<unknown, unknown>, (unknown, unknown)) {
        return (n, xs, m, (n, "x"));
    }

    export function same(a: unknown, b: unknown): bool -> a == b && !(a != b);

    export function pick(c: bool, v: unknown): unknown -> c ? 1 : v;

    export function kind(v: unknown): atom {
        return match (v) {
            1 | 2 -> #small,
            3..9 -> #digit,
            "GET " + path -> #get,
            f: float -> #float,
            b: bool -> #bool,
            a: atom -> #atom,
            s: string -> #string,
            Pair(a, _) -> #pair,
            [] -> #empty,
            [x, ...rest] -> #list,
            m: map<unknown, unknown> -> #map,
            p: pid<void> -> #pid,
            (a, b) -> #two,
            _ -> #other,
        };
    }

    export function parts(v: unknown): unknown {
        return match (v) {
            (#ok, inner) -> inner,
            [first, ..._] -> first,
            _ -> #none,
        };
    }

    // Two `bytes[...]` patterns: neither covers the other.
    export function size(v: unknown): int {
        return match (v) {
            bytes[u8(c)] -> 1,
            bytes[u8(c), ...rest] -> 2,
            _ -> 0,
        };
    }

    export function to_int(v: unknown): Result<int, string> -> Unknown.to<int>(v);
    export function to_int64(v: unknown): Result<int64, string> -> Unknown.to<int64>(v);
    export function to_float(v: unknown): Result<float, string> -> Unknown.to<float>(v);
    export function to_pairs(v: unknown): Result<list<Pair>, string> -> Unknown.to<list<Pair>>(v);
    export function to_box(v: unknown): Result<Box<list<int>>, string> -> Unknown.to<Box<list<int>>>(v);
    export function to_tree(v: unknown): Result<Tree, string> -> Unknown.to<Tree>(v);
    export function to_map(v: unknown): Result<map<string, Option<int>>, string> -> Unknown.to<map<string, Option<int>>>(v);
    export function to_json(v: unknown): Result<Json, string> -> Unknown.to<Json>(v);
    export function to_any(v: unknown): Result<unknown, string> -> Unknown.to<unknown>(v);
    export function generic<T>(x: T): unknown -> x;
    export function box(n: int): Box<int> -> Box(n);
    export function pair(): Pair -> Pair(1, "b");
}
"#;
    let dir = out_dir("unknown_values");
    build_files(&[("Unknowns.potion", &example), ("K.potion", extra)], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[
            "'Potion.Unknowns':demo() =:= {[<<\"the int 7\">>, <<\"the string tea\">>, <<\"a point at 1, 2\">>, <<\"an addition of two values\">>, <<\"a list of 3\">>, <<\"something else\">>], {ok, [1, 2, 3]}, {error, <<\"the value is not of type `list<int>`\">>}, {ok, #'Potion.Tagged':'Tagged'{tag = <<\"price\">>, value = 2.5}}}",
            "'Potion.K':wrap(1, [2], #{<<\"a\">> => 3}) =:= {1, [2], #{<<\"a\">> => 3}, {1, <<\"x\">>}}",
            "'Potion.K':same([1, {a}], [1, {a}]) andalso not 'Potion.K':same(1, 1.0)",
            "'Potion.K':pick(true, x) =:= 1 andalso 'Potion.K':pick(false, x) =:= x",
            "[small, digit, get, float, bool, atom, string, pair, empty, list, map, pid, two, other] =:= [ 'Potion.K':kind(V) || V <- [2, 5, <<\"GET /\">>, 1.5, true, ok, <<\"tea\">>, 'Potion.K':pair(), [], [1], #{}, self(), {1, 2}, {1, 2, 3}]]",
            "'Potion.K':parts({ok, 5}) =:= 5 andalso 'Potion.K':parts([a, b]) =:= a andalso 'Potion.K':parts(7) =:= none",
            "[1, 2, 0, 0] =:= [ 'Potion.K':size(V) || V <- [<<1>>, <<1, 2>>, <<>>, 1]]",
            "'Potion.K':to_int(5) =:= {ok, 5} andalso 'Potion.K':to_int(5.0) =:= {error, <<\"the value is not of type `int`\">>}",
            "'Potion.K':to_int64(1 bsl 63) =:= {error, <<\"the value is not of type `int64`\">>} andalso 'Potion.K':to_int64(-1) =:= {ok, -1}",
            "'Potion.K':to_float(1) =:= {error, <<\"the value is not of type `float`\">>}",
            "'Potion.K':to_pairs(['Potion.K':pair()]) =:= {ok, ['Potion.K':pair()]} andalso element(1, 'Potion.K':to_pairs([1])) =:= error",
            "'Potion.K':to_box('Potion.K':generic(#'Potion.Box':'Box'{v = [1, 2]})) =:= {ok, #'Potion.Box':'Box'{v = [1, 2]}}",
            "element(1, 'Potion.K':to_box('Potion.K':box(1))) =:= error",
            "'Potion.K':to_tree([1, [2, [3]]]) =:= {ok, [1, [2, [3]]]} andalso element(1, 'Potion.K':to_tree([1, a])) =:= error",
            "'Potion.K':to_map(#{<<\"a\">> => {ok, 1}, <<\"b\">> => none}) =:= {ok, #{<<\"a\">> => {ok, 1}, <<\"b\">> => none}}",
            "element(1, 'Potion.K':to_map(#{<<\"a\">> => 1})) =:= error",
            "element(1, 'Potion.K':to_json(#{<<\"a\">> => [1, true, null]})) =:= ok",
            "'Potion.K':to_any(self()) =:= {ok, self()}",
        ],
    );
    let lost = "a typed pattern on an `unknown` names a type that can be checked whole when the program runs";
    let cases: &[(&str, &str)] = &[
        ("module U { export function f(v: unknown): int -> match (v) { n: int -> n }; }", "this `match` does not cover every `unknown`: add a `_ -> ...` arm"),
        ("module U { export function f(v: unknown): int -> match (v) { xs: list<int> -> 1, _ -> 0 }; }", lost),
        ("module U { export function f(v: unknown): int -> match (v) { n: int64 -> 1, _ -> 0 }; }", "a guard does not check its range"),
        ("module U { export function f(v: unknown): int -> match (v) { t: (int, int) -> 1, _ -> 0 }; }", lost),
        ("module U { export function f(v: unknown): int -> match (v) { p: pid<int> -> 1, _ -> 0 }; }", "the messages a process takes cannot be checked"),
        ("struct B<T>(v: T); module U { export function f(v: unknown): int -> match (v) { b: B<int> -> 1, _ -> 0 }; }", "its fields are not checked"),
        ("struct B<T>(v: T); module U { export function f(v: unknown): int -> match (v) { B(x) -> 1, _ -> 0 }; }", "`B` is generic, and what its fields hold cannot be checked from an `unknown`"),
        ("module U { export function f(v: unknown): int -> match (v) { n: int -> n, n: int -> 2, _ -> 0 }; }", "this arm can never run"),
        ("module U { export function f(v: unknown): int -> v + 1; }", "operator `+` cannot be applied to `unknown` and `int`"),
        ("module U { export function f(v: unknown): string -> \"${v}\"; }", "`${...}` cannot put a `unknown` into a string"),
        ("module U { export function f(v: unknown): int -> match (v) { (a, b) -> a, _ -> 0 }; }", "expected `int`, found `unknown`"),
        ("module U { export function f(v: unknown | int) {} }", "`unknown` is already any value, so it cannot form a union (`unknown | int`)"),
        ("module U { export function f(): unknown { return IO.println(\"x\"); } }", "expected `unknown`, found `void`"),
        ("module U { export function f(v: pid<int>): pid<unknown> -> v; }", "expected `pid<unknown>`, found `pid<int>`"),
        ("module U { export function f(v: unknown): Option<int> -> v; }", "found `unknown`"),
        ("module U { export function g<T: number>(x: T): T -> x; export function f(v: unknown): unknown -> g(v); }", "here it is `unknown`"),
        ("module U { export function g<T: json>(x: T): string -> Json.encode(x); export function f(v: unknown): string -> g(v); }", "it has no JSON form"),
        ("module U { export function f(v: unknown): string -> Json.encode(v); }", "check it first, as in `Unknown.to<Json>(value)`"),
        ("module U { export function f(v: unknown): Result<Fn<int, int>, string> -> Unknown.to<Fn<int, int>>(v); }", "`Unknown.to` cannot check a `Fn<int, int>`: what a function takes and gives cannot be checked"),
        ("module U { export function f(v: unknown): Result<list<pid<int>>, string> -> Unknown.to<list<pid<int>>>(v); }", "what a process takes cannot be checked"),
        ("module U { export function f(v: unknown): Result<ref<#timer>, string> -> Unknown.to<ref<#timer>>(v); }", "what a `ref` is about cannot be checked"),
        ("module U { export function f(v: unknown): Result<task<int>, string> -> Unknown.to<task<int>>(v); }", "what a `task` is about cannot be checked"),
        ("module U { export function f(v: unknown): Result<stream<int>, string> -> Unknown.to<stream<int>>(v); }", "what a `stream` is about cannot be checked"),
        ("module U { export function f<T>(v: unknown): Result<T, string> -> Unknown.to<T>(v); }", "the type parameter `T` is not known when the program runs"),
        ("module U { export function f(v: unknown): Result<int, string> -> Unknown.to(v); }", "cannot tell what `T` is in this call of `Unknown.to`"),
        ("module U { export pure function f(v: unknown): int -> 1; }", "cannot use `unknown` in a pure function"),
        ("extern rust module std::cmp as Cmp { pure function max(a: unknown, b: int64): int64; } module U {}", "not `unknown`"),
        ("module U { export function f(): void receives unknown { receive { n: int -> IO.println(\"int\") } } }", "this `receive` does not cover every `unknown`"),
    ];
    for (src, expected) in cases {
        let message = compile_error(&[("U.potion", src)], &potion::Options::default());
        assert!(message.contains(expected), "{src}: {message}");
    }
}

#[test]
fn runtime_modules_compile_alone() {
    // What `potion repl` loads next to its own code, with nothing that
    // calls it.
    let outputs = potion::runtime_modules(&["monitor@"]).unwrap();
    let mut names: Vec<String> = outputs.iter().map(|o| o.beam()).collect();
    names.sort();
    assert_eq!(names, ["Potion.erlang@", "Potion.monitor@"]);
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let dir = std::env::temp_dir().join(format!("potion_runtime_alone_{}", std::process::id()));
    potion::write_runtime_modules(&["monitor@"], &dir, &dir).unwrap();
    let out = Command::new("erl")
        .args(["-noshell", "-pa"])
        .arg(&dir)
        .args(["-eval", "io:put_chars(['Potion.monitor@':text(<<\"boom\">>), $\\s, 'Potion.monitor@':text({badarg, [{m, f, 1, []}]})]), halt()."])
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "boom badarg");
}

/// Every shape of loop, and of an `if` or `match` with code after it.
#[test]
fn loops_and_branches() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let cases = std::fs::read_to_string("tests/loop_cases.potion").unwrap();
    // 300 variables read by a loop: more than a function has parameters.
    let vars: Vec<String> = (0..300).map(|i| format!("a{i}")).collect();
    let consts: String = vars.iter().enumerate().map(|(i, v)| format!("const {v} = n + {i};\n")).collect();
    let (some, others) = vars.split_at(150);
    let many = format!(
        "module Many {{\nexport function sum(n: int): int {{\n{consts}let t = 0;\nfor (const i in 1..2) {{ t += {}; t += {}; }}\nreturn t;\n}}\n}}\n",
        some.join(" + "),
        others.join(" + ")
    );
    let dir = out_dir("loops_and_branches");
    // (A debug build needs more stack for so many statements in a row.)
    let to = dir.clone();
    let build = move || build_bodies(&[("C.potion", &cases), ("Many.potion", &many)], &potion::Options::default(), &to);
    let outs = std::thread::Builder::new().stack_size(64 << 20).spawn(build).unwrap().join().unwrap();
    assert!(outs.iter().all(|o| o.warnings.is_empty()), "{:?}", outs.iter().flat_map(|o| &o.warnings).collect::<Vec<_>>());
    assert_erlang(
        &dir,
        &[
            "'Potion.C':seq([1,11,12]) =:= 23",
            "'Potion.C':guardy([1,2,3,4,6],2) =:= 10",
            "'Potion.C':filt([[1],[1,2]]) =:= 1",
            "'Potion.C':pat([{ok,1},none,{ok,3}]) =:= 4",
            "'Potion.C':strs([#{<<\"tea\">> => 1},#{},#{<<\"tea\">> => 4}]) =:= 5",
            "'Potion.C':rest([#{<<\"tea\">> => 1},#{},#{<<\"a\">> => 1,<<\"tea\">> => 4}]) =:= 4",
            "'Potion.C':pin([{1,2},{2,3},{1,5}],1) =:= 7",
            "'Potion.C':map(#{<<\"a\">> => 1,<<\"b\">> => 2}) =:= 3",
            "'Potion.C':range(2,5) =:= [5,4,3,2]",
            "'Potion.C':range(5,2) =:= []",
            "'Potion.C':skip(1,4) =:= 4",
            "'Potion.C':rlit(7) =:= 1",
            "'Potion.C':rlit(2) =:= 0",
            "'Potion.C':rfilter(6) =:= 18",
            "'Potion.C':two([1,2,3],[1,2]) =:= [{3,2},{3,1},{2,1},{1,2}]",
            "'Potion.C':two2(9) =:= 14",
            "'Potion.C':two3(3) =:= 74",
            "'Potion.C':called([1,2,3]) =:= [{2,4},{2,2},{1,3},{1,2},{1,1}]",
            "'Potion.C':stream(100) =:= 127",
            "'Potion.C':streams([1,2,3,4]) =:= 58",
            "'Potion.C':sfilter(10) =:= 18",
            "'Potion.C':find([1,2,3],3) =:= 2",
            "'Potion.C':find([1,2,3],4) =:= -1",
            "'Potion.C':labels(2) =:= 8",
            "'Potion.C':labels(3) =:= 11",
            "'Potion.C':labels(5) =:= 11",
            "'Potion.C':chain(0) =:= 9006",
            "'Potion.C':chain(1) =:= 9006",
            "'Potion.C':chain(2) =:= 10007",
            "'Potion.C':chain(3) =:= 100",
            "'Potion.C':chain(4) =:= 11002",
            "'Potion.C':chain(5) =:= 9002",
            "'Potion.C':chain(6) =:= 9003",
            "'Potion.C':chain(7) =:= 2",
            "'Potion.C':chain(8) =:= 2",
            "'Potion.C':tail(1000001,0) =:= 1000003",
            "'Potion.C':m(1) =:= 7",
            "'Potion.C':m(2) =:= 7",
            "'Potion.C':m(3) =:= 33",
            "'Potion.C':m(5) =:= 6",
            "'Potion.C':m(6) =:= 6",
            "'Potion.C':lm(1) =:= 11",
            "'Potion.C':lm(2) =:= 22",
            "'Potion.C':lm(3) =:= 0",
            "'Potion.C':lm(4) =:= 5",
            "'Potion.C':lm(5) =:= 6",
            "'Potion.C':inloop(0) =:= 0",
            "'Potion.C':inloop(3) =:= 3034",
            "'Potion.C':inloop(6) =:= 5149",
            "'Potion.C':inloop(12) =:= 6252",
            "'Potion.C':deferred([1,2,3]) =:= 6",
            "'Potion.C':deferred([1,9,3]) =:= 10",
            "'Potion.C':lam([1,2,3],10) =:= [15,13,10]",
            "'Potion.C':tries([<<\"1\">>,<<\"2\">>]) =:= {ok,3}",
            "'Potion.C':tries([<<\"9\">>,<<\"x\">>]) =:= none",
            "'Potion.C':rebound(5) =:= [2,5,1,5]",
            "'Potion.C':raised([1,2]) =:= 15",
            "'Potion.C':spawned(5) =:= [14,9,5,2,0]",
            "'Potion.C':bytes([<<1,2,3>>,<<4>>,<<5,6,7>>],2) =:= 6",
            "(catch 'Potion.C':m(4)) =/= 0",
            "'Potion.Many':sum(1) =:= 90300",
            // The loop has a name in a crash's stack trace.
            "try 'Potion.C':raised([1, 0]) catch error:badarith:S -> element(2, lists:nth(2, S)) =:= 'raised$loop1' end",
        ],
    );
}

/// The code after an `if` is compiled once: in a row, they once doubled it
/// each (22 made 940 MB).
#[test]
fn branches_do_not_multiply_code() {
    // (With the stack the program gives itself.)
    std::thread::Builder::new().stack_size(256 << 20).spawn(branches_in_a_row).unwrap().join().unwrap();
}

fn branches_in_a_row() {
    let size = |n: usize, one: &dyn Fn(usize) -> String| {
        let ifs: String = (0..n).map(one).collect();
        let src = format!("module M {{\nexport function f(x: int): int {{\nlet t = 0;\nlet u = 0;\n{ifs}return t + u;\n}}\n}}\n");
        let outs = potion::compile_sources_with(vec![(PathBuf::from("M.potion"), src)], &[], &potion::Options::default()).unwrap_or_else(|e| panic!("{}", e.render()));
        outs.iter().map(|o| o.forms.len()).sum::<usize>()
    };
    let shapes: [(&str, &dyn Fn(usize) -> String); 6] = [
        ("if", &|i| format!("if (x > {i}) {{ t += 1; }}\n")),
        ("if, two variables", &|i| format!("if (x > {i}) {{ t += 1; u += t; }} else {{ u += 1; }}\n")),
        ("if, some paths return", &|i| format!("if (x > {i}) {{ if (t > 90) {{ return {i}; }} t += 1; }}\n")),
        ("match", &|i| format!("match (x) {{ {i} -> {{ t += 1; }}, 100 | 101 -> {{ u += 1; }}, _ -> {{ t += 2; }} }}\n")),
        ("match, some arms return", &|i| format!("match (x) {{ {i} -> {{ t += 1; }}, 100 -> {{ return t; }}, _ -> {{ t += 2; }} }}\n")),
        ("let from a match", &|i| format!("const v{i} = match (x) {{ {i} -> 1, 100 -> {{ return t; }}, _ -> 2 }};\nt += v{i};\n")),
    ];
    for (name, one) in shapes {
        let (few, many) = (size(10, one), size(40, one));
        assert!(many < few * 6, "{name}: {few} bytes for 10, {many} for 40");
    }
}

/// `const READ = 0b100;` in a module, struct or server.
#[test]
fn module_constants() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let limits = r#"
namespace Sys;
module Limits {
    export const MAX = 9;
    export const HALF = MAX / 2;
    export const SECOND = 1000;
    export const ORIGIN = Spot(1, y: Knob.STEP);
    export const FOUND = Ok(MAX);
    const HIDDEN = 5;
    export inline function hidden(x: int): int -> x + HIDDEN;
    export pure function ported(x: int): int -> x + HIDDEN;
}
struct Spot(x: int, y: int = Limits.MAX) {
    export const ONE = 1;
    export function sum(p: Spot): int -> p.x + p.y;
}
server Knob(at: int = START) {
    const START = 7;
    export const STEP = 2;
    export call turn(k: Knob): (int, Knob) -> (k.at + STEP, {...k, at: k.at + STEP});
}
"#;
    let main = r#"
use Sys;
use Sys.Limits as L;
module Con {
    export const ALL = READ | WRITE;
    export const READ = 0b100;
    export const WRITE = 0b010;
    export const MENU = {tea: 3, coffee: 5 * 2 - 1};
    export const LABEL = "v${ALL}-${TENTH}-${#ok}-${true}";
    const TENTH: float = 1 / 10.0;
    const BIG = 1 << 200;
    const WORD = r"^\d+$";
    const NONE = #none;
    const NAMES = ["read", ...["w"], ...(READ > WRITE ? ["x"] : [])];

    export function name(mode: int): string -> match (mode) {
        READ -> "read",
        WRITE | 1 -> "write",
        5..Limits.MAX -> "range",
        n if n == BIG -> "big",
        _ -> "other",
    };
    export pure function native(mode: int64): string -> match (mode) {
        READ -> "read",
        5..Limits.MAX -> "range",
        n if n < WRITE -> "small",
        _ -> LABEL,
    };
    export pure function native_menu(): list<string> -> NAMES;
    export pure function native_sum(): int -> L.ORIGIN.x + L.ORIGIN.y + Limits.ported(1);
    export pure function native_float(x: float): float -> x * TENTH + Math.PI;
    export function full(o: Option<int>): string -> match (o) { NONE -> "none", Limits.FOUND -> "found", Ok(n) -> "${n}" };
    export function wait(ms: int = 5 * L.SECOND, at: Spot = L.ORIGIN): int -> ms + at.y;
    export function late(): atom receives int { return receive { _ -> #got, after L.HALF -> #late }; }
    export function spots(): (int, int, int, int) -> (L.ORIGIN.sum(), Spot(0).y, Sys.Spot.ONE, L.hidden(1));
    export function local(x: int): bool { const LOCAL = 3; return match (x) { ==LOCAL -> true, _ -> false }; }
    export function rest(): (list<string>, bool, int) -> (NAMES, Regex.matches("12", WORD), BIG);
    export function turn(): (int, int) { const k = Knob.start(); return (k.turn(), k.turn()); }
}
"#;
    let checks = [
        "[ 'Potion.Con':name(N) || N <- [4, 2, 1, 5, 9, 10, 1 bsl 200]] =:= [<<\"read\">>, <<\"write\">>, <<\"write\">>, <<\"range\">>, <<\"range\">>, <<\"other\">>, <<\"big\">>]",
        "[ 'Potion.Con':native(N) || N <- [4, 9, 1, 10]] =:= [<<\"read\">>, <<\"range\">>, <<\"small\">>, <<\"v6-0.1-ok-true\">>]",
        "'Potion.Con':native_menu() =:= [<<\"read\">>, <<\"w\">>, <<\"x\">>]",
        "'Potion.Con':native_sum() =:= 9",
        "'Potion.Con':native_float(10.0) =:= 1.0 + math:pi()",
        "['Potion.Con':full(O) || O <- [none, {ok, 9}, {ok, 8}]] =:= [<<\"none\">>, <<\"found\">>, <<\"8\">>]",
        "{'Potion.Con':wait(), 'Potion.Con':wait(1)} =:= {5002, 3}",
        "'Potion.Con':late() =:= late",
        "'Potion.Con':spots() =:= {3, 9, 1, 6}",
        "{'Potion.Con':local(3), 'Potion.Con':local(4)} =:= {true, false}",
        "'Potion.Con':rest() =:= {[<<\"read\">>, <<\"w\">>, <<\"x\">>], true, 1 bsl 200}",
        "'Potion.Con':turn() =:= {9, 11}",
        // For Erlang, functions; those that are not exported are not there.
        "{'Potion.Con':'READ'(), 'Potion.Con':'ALL'(), 'Potion.Con':'MENU'(), 'Potion.Con':'LABEL'()} =:= {4, 6, #{tea => 3, coffee => 9}, <<\"v6-0.1-ok-true\">>}",
        "'Potion.Sys.Limits':'ORIGIN'() =:= 'Potion.Sys.Spot':'$potion_new'(1, 2)",
        "{'Potion.Sys.Spot':'ONE'(), 'Potion.Sys.Knob':'STEP'(), 'Potion.Sys.Limits':'FOUND'()} =:= {1, 2, {ok, 9}}",
        "{erlang:function_exported('Potion.Con', 'TENTH', 0), erlang:function_exported('Potion.Con', 'READ', 0)} =:= {false, true}",
    ];
    for mode in ALL_MODES {
        let dir = out_dir(&format!("consts-{mode:?}"));
        let options = potion::Options { beam_fallback: mode != Mode::Native, no_nif: mode == Mode::BeamOnly, ..Default::default() };
        build_bodies(&[("Limits.potion", limits), ("Con.potion", main)], &options, &dir);
        let mut all = vec![mode.probe("Con")];
        all.extend(checks.iter().map(|c| c.to_string()));
        assert_erlang(&dir, &all.iter().map(String::as_str).collect::<Vec<_>>());
    }

    // The example.
    let dir = out_dir("consts-example");
    build_bodies(&[("Constants.potion", &read_example("Constants.potion"))], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &["'Potion.Constants':demo() =:= {[<<\"read\">>, <<\"write or run\">>, <<\"all\">>, <<\"other\">>], [{error, <<\"no name\">>}, {ok, 8}, {error, <<\"longer than 10\">>}], #{1 => <<\"run\">>, 2 => <<\"write\">>, 4 => <<\"read\">>}, true, 150000.0, gone, <<\"0, 0\">>}"],
    );
}

/// A constant's value is what the program would compute.
#[test]
fn constants_compute_as_the_program() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    // (type of a and b, their values, the result's type, expressions)
    let ints = ["a + b", "a - b", "a * b", "a / b", "a % b", "a & b", "a | b", "a ^ b", "~a", "-a", "a << 3", "a >> 2", "b >> 70"];
    let floats = ["a + b", "a - b", "a * b", "a / b", "-a"];
    let mut table: Vec<(&str, String, String, &str, String)> = Vec::new();
    for (a, b) in [("7", "2"), ("-7", "2"), ("7", "-2"), ("-9", "-4"), ("123456789012345678901234567890", "-98765432109876543210"), ("-9223372036854775808", "3")] {
        ints.iter().for_each(|e| table.push(("int", a.into(), b.into(), "int", e.to_string())));
        ["a < b", "a >= b", "a == b", "a != b && !(a > b)", "a == 7 || b == 0"].iter().for_each(|e| table.push(("int", a.into(), b.into(), "bool", e.to_string())));
        table.push(("int", a.into(), b.into(), "float", "(float) a / b".into()));
        table.push(("int", a.into(), b.into(), "string", "\"${a}:${b}\"".into()));
    }
    for (a, b) in [("7", "2"), ("-7", "2"), ("4611686018427387904", "-1")] {
        ints.iter().filter(|e| **e != "a << 3" || a.len() < 3).for_each(|e| table.push(("int64", a.into(), b.into(), "int64", e.to_string())));
    }
    for (a, b) in [
        ("0.1", "0.2"),
        ("1.0e22", "3.0"),
        ("5.0e-324", "2.0"),
        ("1.7976931348623157e308", "3.0"),
        ("123456789.125", "-0.001"),
        ("9007199254740992.0", "1.0"),
        ("9007199254740991.0", "10.0"),
        ("0.0001", "1.0e-5"),
        ("-0.0", "1.0e15"),
        ("4.35", "100.0"),
        ("1.0e23", "9.5367431640625e-7"),
    ] {
        floats.iter().filter(|e| !(a.starts_with("1.79") && **e == "a * b")).for_each(|e| table.push(("float", a.into(), b.into(), "float", e.to_string())));
        table.push(("float", a.into(), b.into(), "string", "\"${a} ${b} ${a / b}\"".into()));
        table.push(("float", a.into(), b.into(), "bool", "a < b".into()));
        table.push(("float", a.into(), b.into(), "int", "(int) a".into()));
    }
    let mut src = String::from("module Fold {\n");
    let mut names = Vec::new();
    for (i, (ty, a, b, ret, e)) in table.iter().enumerate() {
        let whole_word = |e: &str, name: &str, to: &str| -> String {
            let cs: Vec<char> = e.chars().collect();
            let word = |i: Option<usize>| i.and_then(|i| cs.get(i)).is_some_and(|c| c.is_alphanumeric());
            cs.iter().enumerate().map(|(k, c)| if c.to_string() == name && !word(k.checked_sub(1)) && !word(Some(k + 1)) { to.to_string() } else { c.to_string() }).collect()
        };
        let folded = whole_word(&whole_word(e, "a", &format!("A{i}")), "b", &format!("B{i}"));
        src.push_str(&format!("    export const A{i}: {ty} = {a};\n    export const B{i}: {ty} = {b};\n    export const C{i}: {ret} = {folded};\n    export const D{i} = {folded};\n"));
        src.push_str(&format!("    export function f{i}(a: {ty}, b: {ty}): {ret} -> {e};\n"));
        names.push(format!("{{'C{i}', 'D{i}', f{i}, 'A{i}', 'B{i}'}}"));
    }
    src.push('}');
    let dir = out_dir("consts-fold");
    build_bodies(&[("Fold.potion", &src)], &potion::Options::default(), &dir);
    let check = format!(
        "[] =:= [{{F, R, M:C(), M:D()}} || M <- ['Potion.Fold'], {{C, D, F, A, B}} <- [{}], R <- [M:F(M:A(), M:B())], R =/= M:C() orelse R =/= M:D()]",
        names.join(", ")
    );
    assert_erlang(&dir, &[&check]);
}

/// The errors and warnings of constants.
#[test]
fn constant_errors() {
    let cases: &[(&str, &str)] = &[
        ("module M { const Read = 1; }", "a constant's name is in capitals, digits and `_`: `READ`"),
        ("module M { const READ = 1; const READ = 2; }", "constant `READ` is also at line 1"),
        ("module M { export const A = B; export const B = C; export const C = A; }", "a constant needs its own value: `A` -> `B` -> `C` -> `A`"),
        ("module M { export const KEY = Env.get(\"KEY\"); }", "a constant's value is computed when compiling, so it cannot call `Env.get`: write a function that gives the value"),
        ("module M { export const KEY = foo(); function foo(): int -> 1; }", "a constant's value is computed when compiling, so it cannot call `foo`: write a function that gives the value"),
        ("module M { export const F = (x: int) -> x; }", "a constant cannot hold a function: write a function"),
        ("module M { export const D = 1 / 0; }", "this divides by zero"),
        ("module M { export const D: int64 = 9223372036854775807; export const E = D + 1; }", "the result, 9223372036854775808, does not fit in an `int64`"),
        ("module M { export const D: int64 = 9223372036854775808; }", "the value of constant `D` does not fit in an `int64`"),
        ("module M { export const D: string = 5; }", "the value of constant `D` is an `int`, not a `string`"),
        ("module M { export const D: list<float> = [1, \"a\"]; }", "the value of constant `D` is a `string`, not a `float`"),
        ("module M { export const D = \"a\" + 1; }", "operator `+` cannot be applied to a `string` and an `int`"),
        ("module M { export const D = XX; }", "no constant `XX` here (it has: `D`)"),
        ("module M { export const T = Math.pi(); }", "cannot call `Math.pi`"),
        ("module M { export function f(): float -> Math.pi(); }", "it is a constant, `Math.PI`"),
        ("struct A(b: B | #none = B()); struct B(a: A = A()); module M { export function f(): A -> A(); }", "without an end"),
        ("module M { export const D = Files.READ; }", "unknown module `Files` in `Files.READ`"),
        ("module M { export const RED = 1; export function f(x: int): int -> match (x) { RAED -> 1, _ -> 2 }; }", "no constant `RAED` here (it has: `RED`): a name in capitals in a pattern is a constant, and a variable starts with a small letter"),
        ("module M { export function f(x: int): int { const MAX = 5; return match (x) { MAX -> 1, _ -> 2 }; } }", "`MAX`, in capitals, is a constant of the module in a pattern, and here it is a variable of the function: write `==MAX` to compare with it"),
        ("module M { const MAX = 5; export function f(x: int): int { const MAX = 5; return x + MAX; } }", "`MAX` is a constant of this module (line 1): give the variable another name"),
        ("module M { const MAX = 5; export function f(MAX: int): int -> MAX; }", "`MAX` is a constant of this module (line 1): give the variable another name"),
        ("module M { const P = {a: 1}; export function f(x: map<atom, int>): int -> match (x) { P -> 1, _ -> 2 }; }", "`P` is or holds a map, which cannot be a pattern: compare it in a guard (`x if x == P`)"),
        ("module M { const P = Q(1); export function f(x: Q): int -> match (x) { P -> 1, _ -> 2 }; } struct Q(a: int);", "`P` is or holds a struct, which cannot be a pattern: compare it with `if (x == P) { ... }`"),
        ("module M { const P = Q(1); export function f(x: Q): int -> match (x) { y if y == P -> 1, _ -> 2 }; } struct Q(a: int);", "a guard cannot use a new struct: guards may only compare, compute and read map keys; compute the value before the `match`, or test it inside the arm"),
        ("module M { const P = 1; export function f(x: int): int { P = 2; return P(); } }", "`P` is a constant of this module: it has one value"),
        ("module M { const P = 1; export function f(x: int): int { return P(); } }", "`P` is a constant, not a function: write it without `(...)`"),
        ("module M { export function f(x: #a | #b): int -> match (x) { A -> 1 }; const A = #a; }", "this `match` does not cover `#b`: add an arm for it, or `_ -> ...`"),
        ("module M { export function f(x: int): int -> match (x) { M.Z -> 1, _ -> 2 }; const A = #a; }", "module `M` has no constant `Z` (it has: `A`)"),
        ("module M { export function f(x: int): int -> match (x) { A..B -> 1, _ -> 2 }; const A = 1; const B = \"x\"; }", "the ends of a range are numbers, and this constant is a `string`"),
        ("const X = 1;", "a constant goes in the body of a `module`, `struct` or `server`: `module Limits { export const MAX = 100; }`, used as `Limits.MAX`"),
        ("module M { const S = struct_x; export function f(): int -> 1; }", "`struct_x` is not a constant: a constant's value is made of literals and other constants"),
        ("module M { struct P(x: int); export const O = P(1); }", "struct `P` is private to module `M`, so exported constant `O` cannot use it (declare the struct outside the module to share it)"),
        ("module M { export const O = Z(1); }", "unknown function `Z`"),
        ("struct A(a: A = O) { export const O = A(); }", "struct `A` can never be built: every value would need another `A` inside; let a field also be something else (`next: A | #none = #none`) or hold a list (`list<A>`)"),
        ("module M { const O = 1; export function O(): int -> 1; }", "`O` is both a constant and a function of this module: give one of them another name"),
        ("module M { export function f(x: int = g()): int -> x; function g(): int -> 1; }", "a parameter's default is a constant (a number, string, atom, `true`/`false`, a list, tuple, map or struct of those, or a value computed from those and constants such as `Files.READ`)"),
        ("module M { export function f(x: int = 1 / 0): int -> x; }", "this divides by zero"),
        ("module M { const R = r\"(\"; export function f(s: string): bool -> Regex.matches(s, R); }", "this regex is not valid: missing closing parenthesis"),
        ("module M { export const X = Q.A; } struct Q(a: int) { const A = 1; }", "constant `A` of `Q` is not exported (mark it `export const`)"),
        ("module M { export const X = Q.A; } struct Q(a: int) { export const A = 1 / 0; }", "constant `Q.A`, line 1: this divides by zero"),
        ("module M { export const X = Q.A; } struct Q(a: int) { export const A = M.X; }", "a constant needs its own value: `M.X` -> `Q.A` -> `M.X`"),
        ("module M { export function f(xs: list<int>): int { const [A, b] = xs; return b; } }", "no constant `A` here: a name in capitals in a pattern is a constant, and a variable starts with a small letter"),
        ("module M { export function f(xs: list<int>): int -> List.sum([N in xs -> N]); }", "no constant `N` here: a name in capitals in a pattern is a constant, and a variable starts with a small letter"),
        ("module M { const O = {x: 1}; const P = O.x; export function f(): int -> P; }", "a constant's value cannot read a part of a value: give the part a constant of its own"),
        ("struct A(a: A | #none = O) { const O = A(); export function f(): A -> A(); }", "the default of field `a` of `A` builds another one, whose default builds another, without an end"),
    ];
    for (src, want) in cases {
        let err = compile_error(&[("M.potion", src)], &potion::Options::default());
        assert!(err.contains(want), "{src}: {err}");
    }
    let warnings = |src: &str| -> Vec<String> {
        let outs = potion::compile_sources_with(vec![(PathBuf::from("M.potion"), src.to_string())], &[], &potion::Options::default()).unwrap_or_else(|e| panic!("{src}: {}", e.render()));
        outs.iter().flat_map(|o| o.warnings.iter().map(|w| w.message.clone())).collect()
    };
    assert_eq!(warnings("module M { const N = 3; const L = N; }"), ["constant `N` is never used (it is not exported)", "constant `L` is never used (it is not exported)"]);
    for fine in [
        "module M { const N = 3; export const L = N; }",
        "module M { export function f(x: #a | #b): int -> match (x) { A -> 1, B -> 2 }; const A = #a; const B = #b; }",
        "module M { struct P(x: int); const O = P(1); export function f(): int -> O.x; }",
        "module M { export function f(x: float = 2 * M.TWO): float -> x; const TWO = 2; }",
        "module M { const N = 3; export pure function f(x: int64): int64 -> match (x) { N -> 1, _ -> x + N }; }",
        "module M { export const E = []; }",
    ] {
        assert_eq!(warnings(fine), Vec::<String>::new(), "{fine}");
    }
}

/// Lambdas and function values in pure functions: each gives what the same
/// functions without `pure` give.
#[test]
fn lambdas_in_pure_functions() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let shared = r#"
struct Op(name: string, run: Fn<int, int>);
struct Box<T>(value: T, show: Fn<T, string>);
struct Scale(by: int) { export PURE function times(s: Scale, x: int): int -> x * s.by; }
module NAME {
    type Tree = #leaf | (Tree, int, Tree);
    type Step = #done | (#more, Fn<int, Step>);
    export pure function map_add(xs: list<int>, by: int): list<int> -> List.map(xs, (x) -> x * by + 1);
    export pure function sum_even(xs: list<int>): int -> xs |> List.filter((x) -> x % 2 == 0) |> List.reduce(0, (a, x) -> a + x);
    export pure function apply(xs: list<int>, f: Fn<int, int>): list<int> {
        let out: list<int> = [];
        for (const x in xs) { out = [f(x), ...out]; }
        return List.reverse(out);
    }
    export pure function adder(n: int): Fn<int, int> -> (x) -> x + n;
    export pure function named(xs: list<int>): list<string> -> List.map(List.map(apply(xs, adder(10)), twice), Int.to_string);
    pure function twice(x: int): int -> x * 2;
    export pure function deep(n: int): int {
        let f: Fn<int, int> = (x) -> x;
        for (const i in 1..n) { const g = f; f = (x) -> g(x) + i; }
        return f(0);
    }
    export pure function ops(x: int): list<(string, int)> {
        const all = [Op("add", (n) -> n + 1), Op("big", (n) -> n * 9_000_000_000), Op("adder", adder(5))];
        return [o in all -> (o.name, o.run(x))];
    }
    export pure function texts(xs: list<string>): (list<string>, bool, bool, Option<string>, list<string>) ->
        (List.sort_by(xs, (s) -> Bytes.size(String.to_bytes(s))), List.any(xs, (s) -> s == "b"), List.all(xs, (s) -> s != ""), List.find(xs, (s) -> s != "ccc"), List.flat_map(xs, (s) -> [s, s]));
    export pure function options(o: Option<int>, r: Result<int, string>): (Option<float>, Result<int, string>, Result<int, int>) ->
        (Option.map(o, (n) -> n / 2.0), Result.map(r, (n) -> n + 1), Result.map_error(r, (_) -> 7));
    export pure function piped(x: float): float -> x |> ((y) -> y * 2.0);
    export pure function count(n: int, f: Fn<int, bool>): int { if (n == 0) { return 0; } return count(n - 1, f) + (f(n) ? 1 : 0); }
    export pure function counted(n: int): int -> count(n, (x) -> x % 3 == 0);
    export pure function captured(xs: list<string>, p: string): list<string> {
        let k = 0;
        k += 2;
        const f = (s: string): string -> { let t = "${p}${s}"; for (const i in 1..(k as const)) { t = "${t}${i}"; } return t; };
        k += 1;
        return List.map([...xs, "${k}"], f);
    }
    // `return` and `?` leave only the lambda; labels and blocks inside it.
    export pure function inner(xs: list<int>): list<Result<int, string>> {
        const check = (n: int): Result<int, string> -> n > 2 ? Error("${n}") : Ok(n);
        return List.map(xs, (n: int): Result<int, string> -> {
            const m = check(n)?;
            outer: for (const i in 1..5) {
                for (const j in 1..5) {
                    if (i * j == 6 + m) { return Ok(i * 10 + j); }
                    if (j > i) { continue outer; }
                    if (i > 4) { break outer; }
                }
            }
            return Ok(match (m) { 0 -> 100, k if k > 1 -> k * 7, _ -> 1 });
        });
    }
    export pure function raises(xs: list<int>): list<int> -> List.map(xs, (x) -> { if (x == 3) { raise "three"; } return 10 / x; });
    // A lambda in a lambda, names that hide others, and what a pattern binds.
    export pure function nested(xs: list<(int, string)>): list<string> -> List.flat_map(xs, ((pair) -> {
        const (x, s) = pair;
        const more = (s: string) -> List.map([x, x + 1], (x) -> "${s}${x}");
        return more("${s}-");
    }));
    // A lambda whose places give narrower types than its own, and one whose
    // type is written another way (`Tree` and its definition).
    export pure function wide(xs: list<int>): list<atom | int> {
        const g: Fn<int, atom | int> = (n) -> n % 2 == 0 ? #even : n;
        return List.map(xs, g);
    }
    export pure function trees(xs: list<int>): list<Tree> {
        const leaf = (n: int): (Tree, int, Tree) | #leaf -> (#leaf, n, #leaf);
        const make: Fn<int, Tree> = leaf;
        return List.map(xs, make);
    }
    // In a union, a recursive type and a generic struct.
    export pure function maybe(x: int, on: bool): int {
        const f: Option<Fn<int, int>> = on ? Ok(adder(x)) : #none;
        return match (f) { Ok(g) -> g(g(1)), #none -> 0 };
    }
    pure function countdown(n: int): Step -> n == 0 ? #done : (#more, (k: int): Step -> countdown(n - k));
    export pure function steps(n: int, by: int): int {
        let s = countdown(n);
        let i = 0;
        while (const (#more, next) = s) { s = next(by); i += 1; }
        return i;
    }
    export pure function boxed(x: int): string { const b = Box(x, (n) -> "<${n}>"); const show = b.show; return show(b.value); }
    pure function fold(t: Tree, start: int, f: Fn<int, int, int>): int -> match (t) { #leaf -> start, (l, n, r) -> fold(r, f(fold(l, start, f), n), f) };
    export pure function folded(t: Tree): (int, int) -> (fold(t, 0, (a, n) -> a + n), fold(t, 1, (a, n) -> a * n));
    // int64 arithmetic in a lambda overflows as anywhere.
    export pure function narrow(xs: list<int64>): list<int64> -> List.map(xs, (x) -> x * x);
    export pure function floats(xs: list<float>): (float, list<float>) -> (List.reduce(xs, 0.0, (a, x) -> a + x), List.map(xs, Math.sqrt));
    // A loop that calls itself, with the function going along.
    export pure function until(x: int, f: Fn<int, int>, stop: Fn<int, bool>): int { if (stop(x)) { return x; } return until(f(x), f, stop); }
    export pure function doubled(limit: int): int -> until(1, (x) -> x * 2, (x) -> x >= limit);
    // `each` is there for what stops it.
    export pure function checked(xs: list<int>): int {
        List.each(xs, (x) -> { if (x < 0) { raise "negative ${x}"; } });
        return List.length(xs);
    }
    // A struct's function as a value, and a named one in a list.
    export pure function scaled(xs: list<int>, by: int): list<int> {
        const s = Scale(by);
        const all = [s.times, twice, Int.abs];
        return List.flat_map(all, (f) -> List.map(xs, f));
    }
    export pure function later(n: int): int {
        const fs = [k in 1..n -> (x: int) -> x * k];
        let total = 0;
        for (const f in fs) { total += f(2); }
        return total;
    }
}
"#;
    let other = r#"
module Other {
    export pure function far(xs: list<int>): list<int> { const one = Pure.adder(1); return Pure.apply(xs, (x) -> x - one(0)); }
    export pure function big(xs: list<int>): list<int> -> Pure.apply(xs, (x) -> x * 4_611_686_018_427_387_904);
}
"#;
    let calls = [
        ("map_add", "[[1, 2, 3], 5]"),
        ("map_add", "[[1, 1 bsl 62], 5]"),
        ("sum_even", "[lists:seq(1, 100000)]"),
        ("sum_even", "[[1 bsl 63, 2, 3]]"),
        ("apply", "[[1, 2], fun(X) -> X - 1 end]"),
        ("named", "[[1, 2, 1 bsl 70]]"),
        ("deep", "[10]"),
        ("deep", "[399]"),
        ("deep", "[400]"),
        ("deep", "[401]"),
        ("deep", "[50000]"),
        ("ops", "[1]"),
        ("ops", "[1 bsl 40]"),
        ("texts", "[[<<\"ccc\">>, <<\"b\">>, <<\"a\">>]]"),
        ("texts", "[[]]"),
        ("options", "[{ok, 3}, {error, <<\"x\">>}]"),
        ("options", "[none, {ok, 2}]"),
        ("piped", "[1.5]"),
        ("count", "[9, fun(X) -> X > 4 end]"),
        ("counted", "[5000]"),
        ("captured", "[[<<\"q\">>], <<\"p\">>]"),
        ("inner", "[[0, 1, 2, 3]]"),
        ("raises", "[[1, 2]]"),
        ("raises", "[[1, 2, 3, 0]]"),
        ("raises", "[[0, 3]]"),
        ("nested", "[[{1, <<\"a\">>}, {5, <<\"b\">>}]]"),
        ("wide", "[[1, 2]]"),
        ("trees", "[[1, 2]]"),
        ("maybe", "[5, true]"),
        ("maybe", "[5, false]"),
        ("steps", "[10, 2]"),
        ("steps", "[100000, 1]"),
        ("boxed", "[7]"),
        ("folded", "[{{leaf, 2, leaf}, 3, {leaf, 4, leaf}}]"),
        ("folded", "[{leaf, 1 bsl 64, leaf}]"),
        ("narrow", "[[3, -4]]"),
        ("narrow", "[[1 bsl 40]]"),
        ("floats", "[[1.0, 4.0]]"),
        ("floats", "[[-1.0]]"),
        ("floats", "[[1.7e308, 1.7e308]]"),
        ("until", "[1, fun(X) -> X * 3 end, fun(X) -> X > 100 end]"),
        ("doubled", "[1000]"),
        ("doubled", "[1 bsl 90]"),
        ("checked", "[[1, 2]]"),
        ("checked", "[[1, -2]]"),
        ("scaled", "[[1, -2], 10]"),
        ("scaled", "[[1 bsl 62], 4]"),
        ("later", "[100]"),
    ];
    let calls: Vec<String> = calls.iter().map(|(f, a)| format!("{{'{f}', {a}}}")).collect();
    let same = format!(
        "begin [] = [{{F, A, X, Y}} || {{F, A}} <- [{}], R <- [fun(M) -> try apply(M, F, A) catch C:E -> {{C, E}} end end], X <- [R('Potion.Pure')], Y <- [R('Potion.Plain')], X =/= Y], true end",
        calls.join(", ")
    );
    let (head, body) = shared.split_once("module NAME").unwrap();
    for mode in ALL_MODES {
        let dir = out_dir(&format!("pure-lambdas-{mode:?}"));
        let options = potion::Options { beam_fallback: mode != Mode::Native, no_nif: mode == Mode::BeamOnly, ..Default::default() };
        let pure = format!("{}module Pure{body}", head.replace("PURE", "pure"));
        let plain = format!("{}module Plain{}", head.replace("PURE", ""), body.replace("pure function", "function"));
        build_bodies(&[("Pure.potion", &pure), ("Other.potion", other)], &options, &dir);
        build_bodies(&[("Plain.potion", &plain)], &options, &dir);
        assert_erlang(
            &dir,
            &[
                &mode.probe("Pure"),
                &same,
                "'Potion.Other':far([1, 2]) =:= [0, 1]",
                "'Potion.Other':big([1, 2]) =:= [1 bsl 62, 1 bsl 63]",
                "('Potion.Pure':adder(3))(4) =:= 7",
                // No NIF for a function that takes or gives one.
                "[] =:= [F || {F, _} <- 'Potion.Pure':module_info(functions), F =:= 'apply$nif' orelse F =:= 'adder$nif']",
            ],
        );
    }
}

/// What a lambda or a function value cannot do in a pure function.
#[test]
fn lambdas_in_pure_functions_errors() {
    let mut wrong = Vec::new();
    for (src, want) in [
        ("export pure function f(xs: list<int>): list<int> -> List.map(xs, (x) -> g(x)); function g(x: int): int -> x;", "cannot call `g` in a pure function"),
        ("export pure function f(xs: list<int>): list<int> -> List.map(xs, g); function g(x: int): int -> x;", "cannot call `g` in a pure function"),
        ("export pure function f(xs: list<list<int>>): list<int> -> List.map(xs, List.sum);", "in a pure function"),
        ("export pure function f(xs: list<string>): list<string> -> List.map(xs, (s) -> String.upper(s));", "cannot use `String.upper` in a pure function yet"),
        ("export pure function f(xs: list<string>): list<string> -> List.map(xs, String.upper);", "in a pure function"),
        ("export pure function f(xs: list<int>): int { List.each(xs, (x) -> IO.println(\"${x}\")); return 1; }", "in a pure function"),
        ("export pure function f(g: Fn<map<int, int>, int>): int -> 1;", "cannot use `map<int, int>` in a pure function yet"),
        ("struct Op(run: Fn<int, int>) {} module M { export pure function f(a: Op, b: Op): bool -> a == b; }", "cannot compare `Op` values in a pure function: they hold functions"),
        ("struct Op(run: Fn<int, int>) {} module M { export pure function f(a: Op, b: Op): int -> match (a) { ==b -> 1, _ -> 2 }; }", "functions"),
        ("struct Op(run: Fn<int, int>) {} module M { export pure function f(a: list<Op>): list<Op> -> List.unique(a); }", "cannot look for equal elements in a `list<Op>` in a pure function: its elements hold functions"),
        ("struct Op(run: Fn<int, int>) {} module M { export pure function f(a: list<Op>): list<Op> -> List.sort(a); }", "cannot sort a `list<Op>` in a pure function: its elements hold functions"),
        ("export pure function f(a: list<atom>): list<atom> -> List.sort_by(a, (x) -> x);", "cannot sort a list by `atom` keys in a pure function yet: they hold `atom` values"),
        ("export pure function f(g: Fn<int, int>): int -> E.f(g); } extern rust module x as E { pure function f(g: Fn<int, int>): int64;", "Fn<int, int>"),
        ("export pure function f(xs: list<int>): list<int> { let n = 1; n += 1; return List.map(xs, (x) -> x + n); }", "n as const"),
    ] {
        let src = if src.contains("module M") { src.to_string() } else { format!("module M {{ {src} }}") };
        let message = compile_error(&[("M.potion", &src)], &potion::Options::default());
        if !message.contains(want) {
            wrong.push(format!("{src}: {message}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The example, and `extern rust` functions as values (their Potion bodies
/// where there is no Rust).
#[test]
fn pure_lambdas_example_and_rust_functions() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let roots = r#"
extern rust module f64 as F64 {
    pure function sqrt(x: float): float { return x / 2.0; }
}
module Roots {
    export pure function roots(xs: list<float>): list<float> -> List.map(xs, F64.sqrt);
    export pure function with(f: Fn<float, float>, x: float): float -> f(F64.sqrt(x));
    export pure function twice(x: float): float -> with((y) -> F64.sqrt(y), x);
}
"#;
    for mode in ALL_MODES {
        let dir = out_dir(&format!("pure-lambdas-example-{mode:?}"));
        let options = potion::Options { beam_fallback: mode != Mode::Native, no_nif: mode == Mode::BeamOnly, ..Default::default() };
        build_bodies(&[("PureLambdas.potion", &read_example("PureLambdas.potion")), ("Roots.potion", roots)], &options, &dir);
        let rooted = match mode {
            Mode::BeamOnly => [
                "'Potion.Roots':roots([16.0]) =:= [8.0]",
                "'Potion.Roots':with(fun(X) -> X + 1.0 end, 16.0) =:= 9.0",
                "'Potion.Roots':twice(16.0) =:= 4.0",
            ],
            _ => [
                "'Potion.Roots':roots([16.0]) =:= [4.0]",
                "'Potion.Roots':with(fun(X) -> X + 1.0 end, 16.0) =:= 5.0",
                "'Potion.Roots':twice(16.0) =:= 2.0",
            ],
        };
        let mut all = vec![
            mode.probe("PureLambdas"),
            "'Potion.PureLambdas':discounted([100, 50], 10) =:= [90, 45]".into(),
            "'Potion.PureLambdas':total_over([1, 5, 9], 4) =:= 14".into(),
            "'Potion.PureLambdas':count_even([1, 2, 4]) =:= 2".into(),
            "'Potion.PureLambdas':count_if([1, 2, 4], fun(X) -> self() ! X, X > 3 end) =:= 1".into(),
            "'Potion.PureLambdas':shares([1, 2]) =:= [<<\"4\">>, <<\"7\">>]".into(),
            "'Potion.PureLambdas':broken(101) =:= [<<\"even\">>, <<\"small\">>]".into(),
            "'Potion.PureLambdas':powers([<<\"2\">>, <<\"x\">>, <<\"9\">>]) =:= [{ok, 1 bsl 32}, none, {ok, 3433683820292512484657849089281}]".into(),
            "'Potion.PureLambdas':noisy([1, 2]) =:= 1".into(),
        ];
        all.extend(rooted.iter().map(|c| c.to_string()));
        let all: Vec<&str> = all.iter().map(|s| s.as_str()).collect();
        assert_erlang(&dir, &all);
    }
}

/// Constants in the head of function clauses: the module's own and another
/// module's, alone, inside other patterns and as the ends of a range.
#[test]
fn constants_in_clauses() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let sizes = r#"module Sizes { export const SMALL = 1; export const LARGE = 10; export const NAME = "xl"; }"#;
    let clauses = r#"
struct Box(size: int);
module Clauses {
    const MID = 5;
    export pure function describe(n: int): string;
    function describe(Sizes.LARGE) -> "the largest";
    function describe(MID) -> "middle";
    function describe(Sizes.SMALL..MID) -> "small";
    function describe(6..Sizes.LARGE) -> "big";
    function describe(_) -> "other";

    export function within(b: (Option<int>, list<int>, string)): int;
    function within((Ok(Sizes.LARGE), _, _)) -> 1;
    function within((_, [Sizes.SMALL | MID, ..._], _)) -> 2;
    function within((_, _, Sizes.NAME)) -> 3;
    function within(_) -> 4;

    export function boxed(size: int): bool -> large(Box(size));
    function large(b: Box): bool;
    function large(Box(Sizes.LARGE)) -> true;
    function large(_) -> false;
}
"#;
    for mode in ALL_MODES {
        let dir = out_dir(&format!("constants-in-clauses-{mode:?}"));
        let options = potion::Options { beam_fallback: mode != Mode::Native, no_nif: mode == Mode::BeamOnly, ..Default::default() };
        build_bodies(&[("Sizes.potion", sizes), ("Clauses.potion", clauses)], &options, &dir);
        assert_erlang(
            &dir,
            &[
                "['Potion.Clauses':describe(N) || N <- [10, 5, 1, 4, 6, 9, 11, 0]] =:= \
                 [<<\"the largest\">>, <<\"middle\">>, <<\"small\">>, <<\"small\">>, <<\"big\">>, <<\"big\">>, <<\"other\">>, <<\"other\">>]",
                "['Potion.Clauses':within(X) || X <- [{{ok, 10}, [], <<>>}, {none, [1], <<>>}, {none, [5, 2], <<>>}, {{ok, 1}, [2], <<\"xl\">>}, {none, [], <<>>}]] =:= [1, 2, 2, 3, 4]",
                "['Potion.Clauses':boxed(N) || N <- [10, 1]] =:= [true, false]",
            ],
        );
    }
    for (pattern, want) in [
        ("==n", "`==` does not go in a clause's patterns"),
        ("Ok(==n)", "`==` does not go in a clause's patterns"),
        ("Sizes.HUGE", "module `Sizes` has no constant `HUGE`"),
    ] {
        let src = format!("module V {{ export function f(a: Option<int>, n: int): int; function f({pattern}, _) -> 1; function f(_, _) -> 2; }}");
        let message = compile_error(&[("Sizes.potion", sizes), ("V.potion", &src)], &potion::Options::default());
        assert!(message.contains(want), "{src}: {message}");
    }
}

/// Lists in native code are made of pieces (one or many elements each):
/// taking them apart, building on a part and going over them agree with the
/// BEAM, and so does arithmetic that needs 128 bits on the way or not.
#[test]
fn pieces_of_lists_and_wide_arithmetic() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let body = r#"{
    export PURE function parts(xs: list<int>): list<list<int>> {
        const out = match (xs) {
            [a, b, ...rest] -> [rest, [a, ...rest], [0, 1, ...rest], [...rest, ...xs], [...xs, ...rest], List.reverse([b, ...rest]), List.drop(rest, 1), List.take([9, ...xs], 3)],
            [a, ...rest] -> [rest, [a, ...rest], [...rest, ...rest]],
            [] -> [[], [1, ...xs], [1, 2, ...xs]],
        };
        return out;
    }
    export PURE function walk(n: int): (int, int, list<int>, bool) {
        let xs: list<int> = [];
        for (const i in 1..n) { xs = i % 3 == 0 ? [i, -i, ...xs] : [i, ...xs]; }
        let total = 0;
        let rest = [...xs, ...xs];
        while (const [x, ...more] = rest) { total += x; rest = more; }
        for (const x in [7, ...xs]) { total += x; }
        return (total, List.length([0, ...xs]), List.take(xs, 4), xs == [...xs, ...rest]);
    }
    export PURE function texts(xs: list<string>): list<list<string>> {
        let out: list<list<string>> = [];
        let rest = xs;
        while (const [x, ...more] = rest) { out = [[x, ...more], ...out]; rest = more; }
        return out;
    }
    export PURE function wide(a: int, b: int, m: int): (int, int, bool, bool, bool) ->
        (a * b % m, (a * b - 1) / m, a * b > m, -a - b <= m * 2, (a + b) * 3 == m);
}
"#;
    for mode in ALL_MODES {
        let dir = out_dir(&format!("list-pieces-{mode:?}"));
        let options = potion::Options { beam_fallback: mode != Mode::Native, no_nif: mode == Mode::BeamOnly, ..Default::default() };
        let pure = format!("module Pure {}", body.replace("PURE", "pure"));
        let plain = format!("module Plain {}", body.replace("PURE ", ""));
        build_bodies(&[("Pure.potion", &pure), ("Plain.potion", &plain)], &options, &dir);
        assert_erlang(
            &dir,
            &[
                &mode.probe("Pure"),
                "begin [] = [{F, A, X, Y} || {F, A} <- [{parts, [lists:seq(1, N)]} || N <- lists:seq(0, 6)] ++ \
                 [{walk, [N]} || N <- [0, 1, 2, 3, 10, 100000]] ++ \
                 [{texts, [[<<\"a\">>, <<\"b\">>, <<\"c\">>]]}, {texts, [[]]}] ++ \
                 [{wide, [A, B, M]} || A <- [0, 7, -7, 1 bsl 32, (1 bsl 63) - 1, -(1 bsl 63), 1 bsl 63], B <- [3, -1, 1 bsl 31, (1 bsl 63) - 1, -(1 bsl 63)], M <- [1, -1, 10, 0, (1 bsl 61) - 1]], \
                 R <- [fun(M) -> try apply(M, F, A) catch C:E -> {C, E} end end], X <- [R('Potion.Pure')], Y <- [R('Potion.Plain')], X =/= Y], true end",
            ],
        );
    }
}

/// Generic pure functions: called from pure code they run in Rust, one copy
/// for each set of types; ordinary code runs their BEAM copy with any types.
#[test]
fn generic_pure_functions() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let body = r#"
struct NAMEBox<T>(value: T, tag: string) {
    export PURE function put<T>(b: NAMEBox<T>, value: T): NAMEBox<T> -> {...b, value: value};
    export PURE function same<T>(a: NAMEBox<T>, b: NAMEBox<T>): bool -> a.value == b.value;
}
module NAME {
    type Tree<T> = #leaf | (Tree<T>, T, Tree<T>);

    export PURE function count_if<T>(xs: list<T>, test: Fn<T, bool>): int {
        let n = 0;
        for (const x in xs) { if (test(x)) { n += 1; } }
        return n;
    }
    export PURE function counts(xs: list<int>, ws: list<string>): (int, int, int) ->
        (count_if(xs, (x) -> x > 1), count_if(ws, (w) -> w == "b"), count_if([1.5, 2.5], (f) -> f > 2.0));

    // No function type: generic is enough.
    export PURE function pair_up<A, B>(a: A, b: B): list<(A, B)> -> [(a, b), (a, b)];
    export PURE function swap<A, B>(p: (A, B)): (B, A) { const (a, b) = p; return (b, a); }
    export PURE function pairs(x: int, s: string): (list<(int, string)>, (string, int), ((bool, int), string)) ->
        (pair_up(x, s), swap((x, s)), swap((s, swap((x, x > 1)))));

    // Recursion, on itself and on another.
    export PURE function last<T>(xs: list<T>, or: T): T -> match (xs) { [] -> or, [x] -> x, [_, ...rest] -> last(rest, or) };
    PURE function evens<T>(xs: list<T>): list<T> -> match (xs) { [] -> [], [x, ...rest] -> [x, ...odds(rest)] };
    PURE function odds<T>(xs: list<T>): list<T> -> match (xs) { [] -> [], [_, ...rest] -> evens(rest) };
    export PURE function every_other(xs: list<int>, fs: list<float>): (list<int>, list<float>, int, float) ->
        (evens(xs), odds(fs), last(xs, -1), last(fs, 0.5));

    PURE function insert<T>(t: Tree<T>, x: T, less: Fn<T, T, bool>): Tree<T> -> match (t) {
        #leaf -> (#leaf, x, #leaf),
        (l, y, r) -> less(x, y) ? (insert(l, x, less), y, r) : (l, y, insert(r, x, less)),
    };
    PURE function flat<T>(t: Tree<T>, rest: list<T>): list<T> -> match (t) { #leaf -> rest, (l, x, r) -> flat(l, [x, ...flat(r, rest)]) };
    export PURE function tree_sort<T>(xs: list<T>, less: Fn<T, T, bool>): list<T> {
        let t: Tree<T> = #leaf;
        for (const x in xs) { t = insert(t, x, less); }
        return flat(t, []);
    }
    export PURE function sorted(xs: list<int>, fs: list<float>): (list<int>, list<float>) ->
        (tree_sort(xs, (a, b) -> a < b), tree_sort(fs, (a, b) -> a > b));

    // The wider of the types a parameter is given.
    PURE function same<T>(a: T, b: T): bool -> a == b;
    PURE function either<T>(a: T, b: T, first: bool): T -> first ? a : b;
    export PURE function mixed(x: int | string, n: int): (bool, bool, int | string, list<atom | int>) ->
        (same(n, x), same(x, x), either(n, x, n > 1), [either(#none, n, false), either(#none, 1, true)]);

    // Named generic functions as values, and `Option` of `T`.
    export PURE function firsts(xss: list<list<int>>): (list<Option<int>>, list<int>) -> (List.map(xss, head), List.map(xss, List.length));
    export PURE function head<T>(xs: list<T>): Option<T> -> match (xs) { [x, ..._] -> Ok(x), [] -> #none };

    PURE function compose<A, B, C>(f: Fn<A, B>, g: Fn<B, C>): Fn<A, C> -> (x) -> g(f(x));
    export PURE function composed(x: int): string { const f = compose((n: int) -> n * 2.5, Float.to_string); return f(x); }

    export PURE function boxes(x: int): (string, bool, int) {
        const b = NAMEBox(x, "t");
        const c = b.put(x + 1);
        return (c.tag, b.same(c), c.value);
    }
    // Wider type arguments.
    PURE function tagged(b: NAMEBox<int | string>): string -> b.tag;
    export PURE function wider(x: int, b: NAMEBox<int | string>): (string, NAMEBox<int | string>, bool) ->
        (tagged(NAMEBox(x, "w")), b.put(x), NAMEBox(x, "t") == b);
    export PURE function compared(xs: list<int>, ys: list<int | string>, o: Option<int | string>): (bool, bool) {
        const first: Option<int> = head(xs);
        return (xs == ys, first == o);
    }
    // `int` past 64 bits, where only the caller, or only the callee, has one.
    PURE function twice<T>(x: T, f: Fn<T, T>): T -> f(f(x));
    export PURE function grown(x: int): int -> twice(x, (n) -> n * n);
    PURE function size<T>(xs: list<T>): int64 { let n: int64 = 0; for (const _ in xs) { n += 1; } return n; }
    export PURE function sizes(xs: list<string>): int64 -> size(xs) + size([xs, xs]);
    export PURE function sorts(xs: list<string>): list<string> -> order(xs);
    export PURE function order<T>(xs: list<T>): list<T> -> List.unique(List.sort(xs));
    export PURE function defaults<T>(x: T, times: int = 2): list<T> -> [_ in 1..times -> x];
    // A call of itself with other types is not a round of its loop.
    PURE function laps<A, B>(a: A, b: B, sa: Fn<A, string>, sb: Fn<B, string>, n: int, out: string): string ->
        n == 0 ? out : laps(b, a, sb, sa, n - 1, "${out}${sa(a)}");
    PURE function turns<A, B>(a: A, b: B, sa: Fn<A, string>, sb: Fn<B, string>, n: int, out: string): string {
        if (n == 0) { return out; }
        if (n > 5) { return turns(a, b, sa, sb, n - 1, "${out}."); }
        return turns(b, a, sb, sa, n - 1, "${out}${sa(a)}");
    }
    export PURE function lapped(x: int, f: float): (string, string) ->
        (laps(x, f, Int.to_string, Float.to_string, 5, ""), turns(x, f, Int.to_string, Float.to_string, 8, ""));
}
"#;
    let other = r#"
module Other {
    export pure function far(xs: list<string>): (int, string, list<string>) ->
        (Pure.count_if(xs, (x) -> x != ""), Pure.last(xs, "none"), Pure.defaults("x"));
    export function ordinary(pids: list<pid<int>>): int -> Pure.count_if(pids, (p) -> { send(p, 1); return true; });
    export function sorted(xs: list<atom>): list<atom> -> Pure.order(xs);
    export function wider(x: int): (string, bool, int | string) { const (t, b, same) = Pure.wider(x, PureBox(7, "t")); return (t, same, b.value); }
}
"#;
    let calls = [
        ("counts", "[[1, 2, 3], [<<\"a\">>, <<\"b\">>]]"),
        ("count_if", "[[a, {b}], fun(X) -> X =:= a end]"),
        ("pairs", "[1, <<\"s\">>]"),
        ("pair_up", "[#{}, self()]"),
        ("every_other", "[[1, 2, 3], [1.0, 2.0]]"),
        ("every_other", "[lists:seq(1, 5000), []]"),
        ("every_other", "[[1 bsl 80, 2, 3], []]"),
        ("sorted", "[[3, 1, 2], [1.5, 2.5]]"),
        ("sorted", "[lists:seq(1, 600), [1.0]]"),
        ("tree_sort", "[[c, a, b], fun(A, B) -> A < B end]"),
        ("mixed", "[1, 1]"),
        ("mixed", "[<<\"x\">>, 2]"),
        ("firsts", "[[[1, 2], [], [3]]]"),
        ("composed", "[3]"),
        ("boxes", "[3]"),
        ("compared", "[[1], [1], {ok, 1}]"),
        ("compared", "[[1], [1, <<\"a\">>], {ok, <<\"a\">>}]"),
        ("grown", "[3]"),
        ("grown", "[1 bsl 40]"),
        ("sizes", "[[<<\"a\">>]]"),
        ("sorts", "[[<<\"b\">>, <<\"a\">>, <<\"b\">>]]"),
        ("defaults", "[x]"),
        ("defaults", "[x, 3]"),
        ("lapped", "[7, 1.5]"),
    ];
    let calls: Vec<String> = calls.iter().map(|(f, a)| format!("{{'{f}', {a}}}")).collect();
    let same = format!(
        "begin [] = [{{F, A, X, Y}} || {{F, A}} <- [{}], R <- [fun(M) -> try apply(M, F, A) catch C:E -> {{C, E}} end end], X <- [R('Potion.Pure')], Y <- [R('Potion.Plain')], X =/= Y], true end",
        calls.join(", ")
    );
    for mode in ALL_MODES {
        let dir = out_dir(&format!("generic-pure-{mode:?}"));
        let options = potion::Options { beam_fallback: mode != Mode::Native, no_nif: mode == Mode::BeamOnly, ..Default::default() };
        let pure = body.replace("NAME", "Pure").replace("PURE", "pure");
        let plain = body.replace("NAME", "Plain").replace("PURE ", "");
        build_bodies(&[("Pure.potion", &pure), ("Other.potion", other)], &options, &dir);
        build_bodies(&[("Plain.potion", &plain)], &options, &dir);
        assert_erlang(
            &dir,
            &[
                &mode.probe("Pure"),
                &same,
                "'Potion.Other':far([<<\"a\">>, <<>>]) =:= {1, <<>>, [<<\"x\">>, <<\"x\">>]}",
                "'Potion.Other':wider(7) =:= {<<\"w\">>, true, 7}",
                "'Potion.Other':ordinary([self()]) =:= 1",
                "'Potion.Other':sorted([b, a, b]) =:= [a, b]",
            ],
        );
    }
}

/// examples/PureGenerics.potion.
#[test]
fn pure_generics_example() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    for mode in ALL_MODES {
        let dir = out_dir(&format!("pure-generics-example-{mode:?}"));
        let options = potion::Options { beam_fallback: mode != Mode::Native, no_nif: mode == Mode::BeamOnly, ..Default::default() };
        build_bodies(&[("PureGenerics.potion", &read_example("PureGenerics.potion"))], &options, &dir);
        assert_erlang(
            &dir,
            &[
                &mode.probe("PureGenerics"),
                "'Potion.PureGenerics':high_scores([5, 200, 100]) =:= {[200, 100, 5], 2}",
                "'Potion.PureGenerics':by_price([{<<\"Sencha\">>, 2.0}, {<<\"Assam\">>, 1.0}]) =:= [<<\"Assam!\">>, <<\"Sencha!\">>]",
                "'Potion.PureGenerics':sorted([b, c, a], fun(A, B) -> A < B end) =:= [a, b, c]",
                "('Potion.PureGenerics':compose(fun(X) -> [X] end, fun length/1))(a) =:= 1",
            ],
        );
    }
}

/// `stream<T>`, `Stream` and `for` over them and over structs with a pure
/// `iterate`: the same values as in ordinary functions.
#[test]
fn streams_in_pure_functions() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let body = r#"
struct NAMEPage<A>(rows: list<A>, number: int): Iterable<A> {
    export PURE function iterate<A>(p: NAMEPage<A>): stream<A> -> Stream.from(p.rows);
}
struct NAMEDown(from: int): Iterable<int> {
    export PURE function iterate(d: NAMEDown): stream<int> ->
        Stream.iterate(d.from, (n) -> n - 1) |> Stream.take_while((n) -> n > 0);
}
module NAME {
    export PURE function evens(n: int): list<int> ->
        Stream.range(1, n) |> Stream.filter((x) -> x % 2 == 0) |> Stream.map((x) -> x * x) |> Stream.to_list();
    export PURE function every(xs: list<int>, n: int): list<list<int>> {
        const s = Stream.from(xs);
        return [
            s |> Stream.take(n) |> Stream.to_list(),
            s |> Stream.drop(n) |> Stream.to_list(),
            s |> Stream.take_while((x) -> x < n) |> Stream.to_list(),
            s |> Stream.drop_while((x) -> x < n) |> Stream.to_list(),
            s |> Stream.flat_map((x) -> [x, x + n]) |> Stream.to_list(),
            Stream.unfold(n, (i) -> i > 0 ? Ok((i, i - 2)) : #none) |> Stream.to_list(),
        ];
    }
    export PURE function zips(xs: list<int>, ws: list<string>): (list<(int, string)>, Option<(int, string)>, Option<string>, int) {
        const z = Stream.zip(Stream.from(xs), Stream.from(ws));
        return (Stream.to_list(z), Stream.first(z), Stream.find(Stream.from(ws), (w) -> w == "b"), Stream.reduce(z, 0, (sum, p) -> { const (a, _) = p; return sum + a; }));
    }
    export PURE function chunks(xs: list<int>, n: int): list<list<int>> -> Stream.from(xs) |> Stream.chunk(n) |> Stream.to_list();
    export PURE function loops(n: int): (int, list<int>, list<string>) {
        let sum = 0;
        outer: for (const x in Stream.iterate(1, (x) -> x * 2), y in [x, x + 1]) {
            if (y > n) { break outer; }
            if (y % 3 == 0) { continue; }
            sum += y;
        }
        return (sum, [a in Stream.range(1, 3), b in Stream.range(a, 3) if a != b -> a * b], [p in NAMEPage(["a", "b"], 1) -> p]);
    }
    export PURE function structs(n: int): (int, list<int>) {
        let product = 1;
        for (const x in NAMEDown(n)) { product *= x; }
        const page = NAMEPage([n, n + 1], 2);
        return (product, [x in page -> x + 1]);
    }
    export PURE function long(n: int): (int, int, Option<int>) {
        let sum = 0;
        for (const x in Stream.range(1, n) |> Stream.map((x) -> x + 1)) { sum += x; }
        return (sum, List.length(Stream.to_list(Stream.range(1, n))), Stream.range(1, n) |> Stream.drop(n - 1) |> Stream.find((x) -> x > 0));
    }
    export PURE function widened(n: int): list<int | string> {
        const s: stream<int | string> = n > 2 ? Stream.from([1, "a"]) : Stream.range(1, n);
        return Stream.to_list(s);
    }
    export PURE function given(s: stream<int>): int -> Stream.reduce(s, 0, (a, b) -> a + b);
    export PURE function made(n: int): stream<int> -> Stream.range(1, n);
    export PURE function through(n: int): int -> given(made(n) |> Stream.take(3));
    export PURE function held(n: int): Option<int> {
        const all = [Stream.range(1, n), Stream.from([7])];
        return match (List.last(all)) { Ok(s) -> Stream.first(s), #none -> #none };
    }
    export PURE function later(xs: list<int>, n: int): list<int> {
        let out: list<int> = [];
        let ys = xs;
        for (const x in Stream.range(1, n), y in ys) {
            out = [x * 10 + y, ...out];
            ys = [y];
        }
        return out;
    }
    export PURE function none(n: int): list<int> { for (const x in Stream.iterate(n, (x) -> x + 1)) { if (x > 5) { return [x]; } } return []; }
    export PURE function last_of(xs: list<int>, or: int): int -> match (xs) {
        [] -> or,
        [x] -> x + 1,
        [_, ...rest] -> last_of(rest, or),
    };
    export PURE function mixed(n: int): (list<int>, list<(int, int)>) {
        const p: list<(int, int)> = [a in 1..n, b in Stream.range(a, n) -> (a, b)];
        return ([x in Stream.from([1, 2, 3]) if x != 2 -> x], p);
    }
}
"#;
    let calls = [
        ("evens", "[20]"),
        ("evens", "[0]"),
        ("every", "[[1, 2, 3, 4, 5], 3]"),
        ("every", "[[], 3]"),
        ("every", "[[5, 1], 0]"),
        ("every", "[[1 bsl 70], 1]"),
        ("zips", "[[1, 2, 3], [<<\"a\">>, <<\"b\">>]]"),
        ("zips", "[[], []]"),
        ("chunks", "[[1, 2, 3, 4, 5], 2]"),
        ("chunks", "[[1, 2], 2]"),
        ("chunks", "[[1], 0]"),
        ("chunks", "[[], 1]"),
        ("loops", "[100]"),
        ("loops", "[1 bsl 80]"),
        ("structs", "[6]"),
        ("structs", "[30]"),
        ("long", "[10]"),
        ("long", "[200000]"),
        ("widened", "[2]"),
        ("widened", "[3]"),
        ("through", "[9]"),
        ("held", "[1]"),
        ("later", "[[1, 2, 3], 3]"),
        ("none", "[1]"),
        ("none", "[1 bsl 66]"),
        ("mixed", "[3]"),
        ("last_of", "[lists:seq(1, 200000), 0]"),
        ("last_of", "[[1, 2, 1 bsl 70], 0]"),
    ];
    let calls: Vec<String> = calls.iter().map(|(f, a)| format!("{{{f}, {a}}}")).collect();
    let same = format!(
        "begin [] = [{{F, A, X, Y}} || {{F, A}} <- [{}], R <- [fun(M) -> try apply(M, F, A) catch C:E -> {{C, E}} end end], X <- [R('Potion.Pure')], Y <- [R('Potion.Plain')], X =/= Y], true end",
        calls.join(", ")
    );
    for mode in ALL_MODES {
        let dir = out_dir(&format!("pure-streams-{mode:?}"));
        let options = potion::Options { beam_fallback: mode != Mode::Native, no_nif: mode == Mode::BeamOnly, ..Default::default() };
        build_bodies(&[("Pure.potion", &body.replace("NAME", "Pure").replace("PURE", "pure"))], &options, &dir);
        build_bodies(&[("Plain.potion", &body.replace("NAME", "Plain").replace("PURE ", ""))], &options, &dir);
        build_bodies(&[("PureStreams.potion", &read_example("PureStreams.potion"))], &options, &dir);
        assert_erlang(
            &dir,
            &[
                &mode.probe("Pure"),
                &same,
                // With a stream in the signature: BEAM code for the BEAM.
                "'Potion.Pure':given(fun() -> {5, fun() -> done end} end) =:= 5",
                "begin {1, Rest} = ('Potion.Pure':made(2))(), {2, _} = Rest(), true end",
                "'Potion.PureStreams':first_primes(5) =:= [2, 3, 5, 7, 11]",
                "'Potion.PureStreams':longest_below(20) =:= {18, 21}",
                "'Potion.PureStreams':batches([3, 4, 5, 6, 7], 2) =:= [7, 11, 7]",
                "'Potion.PureStreams':total(('Potion.Stream':range(1, 4))) =:= 10",
            ],
        );
    }
}

/// What streams cannot do in pure functions.
#[test]
fn streams_in_pure_functions_errors() {
    let up = "struct Up(n: int): Iterable<int> { export function iterate(u: Up): stream<int> -> Stream.range(1, u.n); }\n";
    for (src, want) in [
        (format!("{up}module M {{ export pure function f(n: int): int {{ let s = 0; for (const x in Up(n)) {{ s += x; }} return s; }} }}"), "cannot call `Up.iterate` in a pure function: it is not pure"),
        ("module M { export pure function f(xs: Iterable<int>): int { return 1; } }".into(), "cannot use `Iterable<int>` in a pure function yet"),
        ("module M { export pure function f(n: int): bool { const a = [Stream.range(1, n)]; return a == a; } }".into(), "cannot compare `list<stream<int>>` values in a pure function: they hold functions"),
        ("module M { export pure function f(n: int): int { return List.length(List.unique([Stream.range(1, n)])); } }".into(), "cannot look for equal elements in a `list<stream<int>>` in a pure function"),
    ] {
        let error = potion::compile_to_forms(&src).err().unwrap_or_else(|| panic!("compiled: {src}")).to_string();
        assert!(error.contains(want), "{src}\n{error}");
    }
}

/// What a generic pure function cannot do.
#[test]
fn generic_pure_functions_errors() {
    let mut wrong = Vec::new();
    for (src, want) in [
        ("export pure function f<T: number>(x: T): T -> x;", "a pure function cannot have constraints on its type parameters yet"),
        ("export pure function f<T: json>(x: T): string -> Json.encode(x);", "a pure function cannot have constraints on its type parameters yet"),
        ("export pure function f<T>(x: T): T -> g(x); function g<T>(x: T): T -> x;", "cannot call `g` in a pure function"),
        ("export pure function f<T>(x: T, n: int): int -> n == 0 ? 0 : f([x], n - 1);", "`f` calls itself with ever larger types (`T` = `T`, then `T` = `list<T>`, ...)"),
        ("export pure function f<T>(x: T, n: int): int -> g((x, x), n); pure function g<T>(x: T, n: int): int -> n == 0 ? 0 : f(x, n - 1);", "with ever larger types"),
        ("pure function eq<T>(a: T, b: T): bool -> a == b; export pure function f(): bool { const g = (x: int) -> x; return eq(g, g); }", "cannot call `M.eq` with `T` = `Fn<int, int>` in a pure function: it compares"),
        ("pure function top<T>(xs: list<T>): list<T> -> List.sort(xs); export pure function f(xs: list<atom>): list<atom> -> top(xs);", "cannot call `M.top` with `T` = `atom` in a pure function yet: it sorts `atom` values"),
        ("pure function a<T>(xs: list<T>): Option<T> -> b(xs); pure function b<T>(xs: list<T>): Option<T> -> List.max(xs); export pure function f(xs: list<(atom, int)>): int -> match (a(xs)) { Ok(_) -> 1, _ -> 0 };", "in a pure function yet: it compares `(atom, int)` values (in `"),
    ] {
        let src = format!("module M {{ {src} }}");
        let message = compile_error(&[("M.potion", &src)], &potion::Options::default());
        if !message.contains(want) {
            wrong.push(format!("{src}: {message}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // Handing types round comes to an end, and so do larger types that no
    // call goes on with.
    let fine = "module M { \
        export pure function turn<A, B, C>(a: A, b: B, c: C, n: int): int -> n == 0 ? 0 : turn(b, c, [1], n - 1); \
        pure function wrap<T>(x: T): list<list<T>> -> [[x]]; \
        export pure function f(): int -> List.length(wrap(wrap(wrap(1)))) + turn(1, \"a\", 2.0, 5); }";
    potion::compile_sources_with(vec![(PathBuf::from("M.potion"), fine.to_string())], &[], &potion::Options::default()).unwrap_or_else(|e| panic!("{}", e.error.message));
}

/// `"""..."""` and `html"..."`: the examples, and values by their places.
#[test]
fn html_pages() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let cases = r####"
struct Box(content: Html, note: string) {}
module M {
    function show(h: Html): string -> Html.to_string(h);
    function maybe(n: int): Option<int> -> n > 0 ? Ok(n) : #none;
    export function text(s: string, x: float, a: atom, u: string | int | #none): string -> show(html"<p>${s}|${x}|${a}|${u}|${5}|${true}</p>");
    export function parts(xs: list<int>): string {
        return show(html"<ul>${[x in xs -> x > 1 ? html"<li>${x}</li>" : #none]}</ul>${[]}${xs == [] ? "none" : [html"<b>1</b>", html"<i></i>"]}");
    }
    export function attributes(b: bool, n: int, s: string): string {
        return show(html"""<input class="a ${s} ${b ? #on : #none}" DISABLED=${b} max = ${maybe(n) ?? #none} value=${s} aria-busy=${b} draggable=${b}/><p title='${s}'></p>""");
    }
    export function urls(u: string, s: string): list<string> {
        return [show(html"<a href=${u}></a>"), show(html"""<a href="${u}/${s}"></a>"""), show(html"""<a href=" ${u}"></a>"""),
            show(html"""<a href="/a/${s}?q=${s}#${1}"></a>"""), show(html"""<a href="https://x.y/${s}"></a>"""),
            show(html"""<a href="mailto:${s}?subject=${s}"></a>"""), show(html"""<img src="data:image/png;base64,AA==" alt="${s}">""")];
    }
    export function only_text(s: string): string -> show(html"<title>a <b ${s}</title><textarea>${s}</textarea>");
    export function keeps(): string {
        return show(html"<!-- a \"b\" <c> --><!DOCTYPE html><br><br/><svg><path d=\"M0 0\"/><title/></svg><my-list>&nbsp;\d \${x} > </my-list><script>if (a < b) { f(\"</b>\"); }</script><P></p><input checked value=a/b>");
    }
    export function in_order(log: pid<int>): string -> show(html"<a href=${step(log, 1)} class=\"${step(log, 2)}\">${step(log, 3)}</a>");
    function step(log: pid<int>, n: int): int { send(log, n); return n; }
    export function kept(b: Box): string -> show(b.content);
    export function boxed(s: string): string -> kept(Box(html"<b>${s}</b>", "x"));
    export function which(v: Html | string): string -> match (v) { s: string -> s, h: Html -> show(h) };
    export function both(): (string, string) -> (which("<"), which(html"${"<"}"));
}
"####;
    let dir = out_dir("html_pages");
    build_files(&[("TextBlocks.potion", &read_example("TextBlocks.potion")), ("Pages.potion", &read_example("Pages.potion")), ("M.potion", cases)], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[
            r##"'Potion.TextBlocks':reminder(<<"Ada">>, [<<"a">>, <<"b">>]) =:= <<"Dear Ada,\n\nyour \"tea box\" is waiting:\n  a and 1 more">>"##,
            r##"'Potion.TextBlocks':answer() =:= <<"She said \"yes\".">>"##,
            r##"'Potion.TextBlocks':manual() =:= <<"\"Hello ${name}\" puts a value into a string.\n\"\"\" starts a text of several lines.">>"##,
            r##"'Potion.Pages':link(<<"JavaScript:alert(1)">>, <<"<">>) =:= <<"<a href=\"about:invalid\">&lt;</a>">>"##,
            r##"'Potion.Pages':signature() =:= <<"<footer><i>The tea shop</i></footer>">>"##,
            r##"nomatch =/= binary:match('Potion.Html':to_string('Potion.Pages':shop([], none)), <<"<title>Tea &amp; more</title>">>)"##,
            r##"'Potion.M':text(<<"<a b=\"c\">'&">>, 1.5, '<x>', none) =:= <<"<p>&lt;a b=&quot;c&quot;&gt;&#39;&amp;|1.5|&lt;x&gt;||5|true</p>">>"##,
            r##"'Potion.M':parts([1, 2, 3]) =:= <<"<ul><li>2</li><li>3</li></ul><b>1</b><i></i>">>"##,
            r##"'Potion.M':parts([]) =:= <<"<ul></ul>none">>"##,
            r##"'Potion.M':attributes(true, 3, <<"\"'">>) =:= <<"<input class=\"a &quot;&#39; on\" DISABLED max=\"3\" value=\"&quot;&#39;\" aria-busy=\"true\" draggable=\"true\"/><p title='&quot;&#39;'></p>">>"##,
            r##"'Potion.M':attributes(false, 0, <<>>) =:= <<"<input class=\"a  \" value=\"\" aria-busy=\"false\" draggable=\"false\"/><p title=''></p>">>"##,
            r##"'Potion.M':urls(<<"/x?a=1&b">>, <<"a/b@+ ">>) =:= [<<"<a href=\"/x?a=1&amp;b\"></a>">>, <<"<a href=\"/x?a=1&amp;b/a%2Fb%40%2B%20\"></a>">>, <<"<a href=\" /x?a=1&amp;b\"></a>">>, <<"<a href=\"/a/a%2Fb%40%2B%20?q=a%2Fb%40%2B%20#1\"></a>">>, <<"<a href=\"https://x.y/a%2Fb%40%2B%20\"></a>">>, <<"<a href=\"mailto:a%2Fb@+%20?subject=a%2Fb%40%2B%20\"></a>">>, <<"<img src=\"data:image/png;base64,AA==\" alt=\"a/b@+ \">">>]"##,
            r##"[hd('Potion.M':urls(U, <<>>)) || U <- [<<"HTTP://a">>, <<"tel:1">>, <<"#a:b">>, <<"a">>, <<>>]] =:= [<<"<a href=\"HTTP://a\"></a>">>, <<"<a href=\"tel:1\"></a>">>, <<"<a href=\"#a:b\"></a>">>, <<"<a href=\"a\"></a>">>, <<"<a href=\"\"></a>">>]"##,
            r##"[] =:= [U || U <- [<<"javascript:a">>, <<" javascript:a">>, <<"java\tscript:a">>, <<1, "javascript:a">>, <<"data:text/html,x">>, <<"vbscript:a">>, <<":a">>], hd('Potion.M':urls(U, <<>>)) =/= <<"<a href=\"about:invalid\"></a>">>]"##,
            r##"'Potion.M':only_text(<<"</title>">>) =:= <<"<title>a <b &lt;/title&gt;</title><textarea>&lt;/title&gt;</textarea>">>"##,
            r##"'Potion.M':keeps() =:= <<"<!-- a \"b\" <c> --><!DOCTYPE html><br><br/><svg><path d=\"M0 0\"/><title/></svg><my-list>&nbsp;\\d ${x} > </my-list><script>if (a < b) { f(\"</b>\"); }</script><P></p><input checked value=a/b>">>"##,
            r##"'Potion.M':in_order(self()) =:= <<"<a href=\"1\" class=\"2\">3</a>">> andalso [1, 2, 3] =:= [receive N -> N end || _ <- "abc"]"##,
            r##"'Potion.M':boxed(<<"<">>) =:= <<"<b>&lt;</b>">>"##,
            r##"'Potion.M':both() =:= {<<"<">>, <<"&lt;">>}"##,
        ],
    );
}

#[test]
fn html_errors() {
    let mut wrong = Vec::new();
    for (code, want) in [
        ("<p>a", "`<p>` is not closed: each `html\"...\"` closes the tags it opens (`</p>`)"),
        ("a</p>", "`</p>` closes nothing: each `html\"...\"` opens the tags it closes"),
        ("<b><i></b></i>", "`</b>` comes before the `</i>` of the `<i>` inside it"),
        ("<b></i></b>", "`</i>` closes nothing here: the open tag is `<b>`"),
        ("<br></br>", "`br` has no end tag: write `<br>` alone"),
        ("<div/>", "`<div/>` does not close a `div` in HTML: write `<div></div>`"),
        ("<my-tag/>", "write `<my-tag></my-tag>`"),
        ("a < b", "to write a `<`, use `&lt;`"),
        ("a <", "to write a `<`, use `&lt;`"),
        ("</ p>", "a tag's name goes after `</`"),
        ("<p", "the tag `<p` is not closed with `>`"),
        ("<p></p", "`</p` is not closed with `>`"),
        ("<p a=\"1\" A='2'></p>", "the attribute `A` is given twice"),
        ("<p a=${s} a=${s}></p>", "the attribute `a` is given twice"),
        ("<p a=\"1></p>", "the value of `a` is not closed with `\"`"),
        ("<p a=></p>", "`a=` needs a value"),
        ("<p a=b\"c\"></p>", "unexpected `\"` in the value of `a`"),
        ("<p \"a\"></p>", "unexpected `\"` in the tag `<p`"),
        ("<!-- a", "this comment is not closed"),
        ("<!-- ${s} -->", "cannot be used in an HTML comment"),
        ("<!doctype ${s}>", "cannot be used in `<!doctype ...>`"),
        ("<script>${s}</script>", "cannot be used in a `<script>`: put the value in an attribute (`data-id=\"${id}\"`)"),
        ("<style>${s}</style>", "cannot be used in a `<style>`"),
        ("<script>a", "`<script>` is not closed"),
        ("<p onclick=\"f('${s}')\"></p>", "cannot be used in `onclick`, which is a script"),
        ("<p onClick=${s}></p>", "cannot be used in `onClick`, which is a script"),
        ("<p style=\"color: ${s}\"></p>", "cannot be used in `style`"),
        ("<iframe srcdoc=${s}></iframe>", "cannot be used in `srcdoc`"),
        ("<${s}></p>", "cannot be a tag's name"),
        ("<p></${s}>", "cannot be a tag's name"),
        ("<h${s}></h1>", "cannot be a part of a tag's name"),
        ("<p ${s}></p>", "cannot be an attribute or its name: write the attribute with the value, as in `disabled=${closed}`"),
        ("<p data-${s}=\"a\"></p>", "cannot be an attribute or its name"),
        ("<p id=x${s}></p>", "the value of `id` has text and a `${...}`: put it in quotes"),
        ("<p id=${s}x></p>", "the value of `id` goes on after `${...}`: put it in quotes"),
        ("<a href=\"javascript:f(${s})\"></a>", "cannot be used in a `javascript:` URL"),
        ("<a href=\"data:${s}\"></a>", "cannot be used in a `data:` URL"),
        ("<a href=\"${s}:80\"></a>", "a `:` after the `${...}` at the start of a URL"),
        ("<a href=\"java${s}:80\"></a>", "a `:` after the `${...}`"),
        ("${o}", "cannot write a `(#ok, string) | #none` here: take the value out first, as in `${name ?? \"\"}`"),
        ("${[s]}", "cannot write a `list<string>` here: write each element as `Html`"),
        ("${b}", "cannot write a `B` here: put in its fields"),
        ("${(1, 2)}", "it takes `string`, numbers, `bool`, atoms, `Html`, `list<Html>` and `#none`"),
        ("<p id=\"${h}\"></p>", "cannot write a `Html` here: only text goes in an attribute"),
        ("<title>${h}</title>", "cannot write a `Html` here: only text goes in"),
        ("<p id=${o}></p>", "take the value out first"),
        ("${nope}", "unknown variable `nope`"),
        ("${}", "needs an expression inside"),
        ("${s", "`${` is not closed with `}`"),
    ] {
        let source = format!("struct B(n: int);\nmodule M {{ export function f(s: string, o: Option<string>, h: Html, b: B): Html {{ return html\"\"\"{code}\"\"\"; }} }}");
        let message = compile_error(&[("M.potion", &source)], &potion::Options::default());
        if !message.contains(want) {
            wrong.push(format!("{code}\n  {message}"));
        }
    }
    for (code, want) in [
        ("function f(h: Html): string -> \"${h}\";", "`Html.to_string` gives its text"),
        ("function f(h: Html): string -> h;", "Html"),
        ("function f(): Html -> \"<b></b>\";", "Html"),
        ("function f(): Html -> A; const A = html\"a\";", "a constant's value is"),
        ("function f(h: Html): int -> match (h) { html\"a\" -> 1, _ -> 2 };", "`html\"...\"` is not a pattern"),
        ("pure function f(h: Html): int -> 1;", "cannot use `Html` in a pure function"),
        ("pure function f(): int { const a = html\"a\"; return 1; }", "cannot use `html\"...\"` in a pure function"),
        ("function f(): Html -> html\"<a b=\"c\"></a>\";", "to have `\"` inside, write `html\"\"\"...\"\"\"`"),
    ] {
        let message = compile_error(&[("M.potion", &format!("module M {{ export {code} }}"))], &potion::Options::default());
        if !message.contains(want) {
            wrong.push(format!("{code}\n  {message}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// `Json.decode_texts<T>`: a struct from the texts of a form.
#[test]
fn json_decode_texts() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let src = r#"
struct In(item: string, n: int, m: int = 7, big: int64 = 1, price: float = 1.5, gift: bool = true, note: Option<string>, max: Option<int>, tags: list<string>, nums: list<int> = [1], day: Option<Date>, at: Option<DateTime>, @Json.name("kind-of") kind: #red | #green = #red);
struct Bad(n: map<string, int>);
module T {
    function read(m: map<string, list<string>>): string -> match (Json.decode_texts<In>(m)) { Ok(v) -> Json.encode(v), Error(e) -> Json.encode(e) };
    function any<T: json>(m: map<string, list<string>>): Result<T, map<string, string>> -> Json.decode_texts<T>(m);
    export function all(): string -> read({"item": ["", " tea "], "n": [" 3 "], "note": [""], "max": ["4"], "tags": ["a", ""], "nums": ["1", "2"], "gift": ["on"], "day": ["2026-01-02"], "at": ["2026-01-02T03:04:05Z"], "kind-of": ["green"], "price": ["2"]});
    export function empty(): string -> read({"item": [""], "n": ["-1"], "m": [""], "max": [" "]});
    export function wrong(): Result<In, map<string, string>> -> any<In>({"n": ["x"], "m": ["1.5"], "big": ["9223372036854775808"], "price": ["a"], "gift": ["maybe"], "max": ["x"], "nums": ["1", "b"], "day": ["2026-13-01"], "at": ["2026-01-02T03:04"], "kind-of": ["blue"]});
    export function missing(): string -> read({});
    export function bad(): Result<Result<Bad, map<string, string>>, Failure> -> try any<Bad>({});
}
"#;
    let dir = out_dir("decode_texts");
    build_files(&[("T.potion", src)], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[
            r##"'Potion.T':all() =:= <<"{\"item\":\" tea \",\"n\":3,\"m\":7,\"big\":1,\"price\":2.0,\"gift\":true,\"note\":null,\"max\":4,\"tags\":[\"a\",\"\"],\"nums\":[1,2],\"day\":\"2026-01-02\",\"at\":\"2026-01-02T03:04:05.000Z\",\"kind-of\":\"green\"}">>"##,
            r##"'Potion.T':empty() =:= <<"{\"item\":\"\",\"n\":-1,\"m\":7,\"big\":1,\"price\":1.5,\"gift\":false,\"note\":null,\"max\":null,\"tags\":[],\"nums\":[1],\"day\":null,\"at\":null,\"kind-of\":\"red\"}">>"##,
            r##"'Potion.T':wrong() =:= {error, #{<<"item">> => <<"is required">>, <<"n">> => <<"must be a whole number">>, <<"m">> => <<"must be a whole number">>, <<"big">> => <<"is out of range">>, <<"price">> => <<"must be a number">>, <<"gift">> => <<"must be true or false">>, <<"max">> => <<"must be a whole number">>, <<"nums">> => <<"must be a whole number">>, <<"day">> => <<"must be a date, such as 2026-12-24">>, <<"at">> => <<"must be a date and time with its zone, such as 2026-12-24T09:30:00Z">>, <<"kind-of">> => <<"must be one of: green, red">>}}"##,
            r##"'Potion.T':missing() =:= <<"{\"item\":\"is required\",\"n\":\"is required\"}">>"##,
            r##"case 'Potion.T':bad() of {error, {error, <<"Json.decode_texts cannot read the field `n`", _/binary>>}} -> true end"##,
        ],
    );
    let error = |code: &str| compile_error(&[("M.potion", &format!("struct Bad(n: map<string, int>);\nmodule M {{ export {code} }}"))], &potion::Options::default());
    let message = error("function f(): Result<Bad, map<string, string>> -> Json.decode_texts<Bad>({});");
    assert!(message.contains("cannot read the field `n` of `Bad`, a `map<string, int>`: a text gives"), "{message}");
    let message = error("function f(): Result<int, map<string, string>> -> Json.decode_texts<int>({});");
    assert!(message.contains("`Json.decode_texts` gives a struct, with a field for each name, not an `int`"), "{message}");
    let message = error("pure function f(m: map<string, list<string>>): bool { const x = Json.decode_texts<Bad>(m); return true; }");
    assert!(message.contains("pure"), "{message}");
}

/// The checks of `@Json.min(...)` and the like in `Json.decode_texts`: an
/// error for each field, and none for a default or an empty `Option`.
#[test]
fn json_decode_texts_checks() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let src = r#"
struct In(@Json.min_length(2) name: string, @Json.min(18) @Json.max(99) age: int, @Json.min(1) page: int = 0, @Json.max(5) stars: Option<int>, @Json.min(0) price: float = -1.0, @Json.min_length(1) tags: list<string>, @Json.min_length(3) ids: list<int> = [1]);
module T {
    export function read(m: map<string, list<string>>): Result<In, map<string, string>> -> Json.decode_texts<In>(m);
    export function text(m: map<string, list<string>>): string -> match (read(m)) { Ok(v) -> Json.encode(v), Error(e) -> Json.encode(e) };
    export function good(): string -> text({"name": ["Ada"], "age": ["18"], "page": ["1"], "stars": ["5"], "price": ["0"], "tags": ["a"], "ids": ["1", "2", "3"]});
    export function defaults(): string -> text({"name": ["Ada"], "age": ["99"], "page": [""], "stars": [""], "tags": ["a"]});
    export function broken(): Result<In, map<string, string>> -> read({"name": ["A"], "age": ["17"], "page": ["0"], "stars": ["6"], "price": ["-0.5"], "ids": ["1"]});
    export function wrong(): Result<In, map<string, string>> -> read({"name": [""], "age": ["x"], "tags": ["a"]});
    export function missing(): Result<In, map<string, string>> -> read({"age": ["100"]});
}
"#;
    let dir = out_dir("decode_texts_checks");
    build_files(&[("T.potion", src)], &potion::Options::default(), &dir);
    assert_erlang(
        &dir,
        &[
            r##"'Potion.T':good() =:= <<"{\"name\":\"Ada\",\"age\":18,\"page\":1,\"stars\":5,\"price\":0.0,\"tags\":[\"a\"],\"ids\":[1,2,3]}">>"##,
            r##"'Potion.T':defaults() =:= <<"{\"name\":\"Ada\",\"age\":99,\"page\":0,\"stars\":null,\"price\":-1.0,\"tags\":[\"a\"],\"ids\":[1]}">>"##,
            r##"'Potion.T':broken() =:= {error, #{<<"name">> => <<"must have a length of at least 2">>, <<"age">> => <<"must be at least 18">>, <<"page">> => <<"must be at least 1">>, <<"stars">> => <<"must be at most 5">>, <<"price">> => <<"must be at least 0">>, <<"tags">> => <<"must have a length of at least 1">>, <<"ids">> => <<"must have a length of at least 3">>}}"##,
            r##"'Potion.T':wrong() =:= {error, #{<<"name">> => <<"must have a length of at least 2">>, <<"age">> => <<"must be a whole number">>}}"##,
            r##"'Potion.T':missing() =:= {error, #{<<"name">> => <<"is required">>, <<"age">> => <<"must be at most 99">>, <<"tags">> => <<"must have a length of at least 1">>}}"##,
        ],
    );
}

/// Checking one file, as an editor does: the defaults of another module's
/// parameters and fields mean what that module's `use` lines say.
#[test]
fn check_file_defaults_elsewhere() {
    let dir = out_dir("defaults_elsewhere");
    let src = dir.join("src");
    std::fs::create_dir_all(src.join("Lib")).unwrap();
    std::fs::write(dir.join("potion.toml"), "[project]\nname = \"boxes\"\nversion = \"0.1.0\"\n").unwrap();
    let files = [
        ("Lib/Box.potion", "namespace Lib;\nstruct Box(n: int = Sizes.SMALL);\nmodule Sizes { export const SMALL = 1; export function big(): int -> 9; }"),
        ("Pages.potion", "use Lib;\nstruct Page(box: Box = Box(2), n: int = 3);\nmodule Pages {\n    export function show(b: Box = Box(), n: int = Sizes.SMALL): int -> b.n + n;\n}"),
        ("Renamed.potion", "use Lib as L;\nmodule Renamed { export function show(b: L.Box = L.Box()): int -> b.n; }"),
        ("Main.potion", "module Main {\n    export function main(): int -> Pages.show() + Page().box.n + Renamed.show();\n}"),
    ];
    for (name, text) in files {
        std::fs::write(src.join(name), text).unwrap();
    }
    for (name, text) in files {
        if let Err(e) = potion::check_file(&src.join(name), text, &[]) {
            panic!("{}", e.render(name, text));
        }
    }
}

#[test]
fn narrowing() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let cases = std::fs::read_to_string("tests/narrow_cases.potion").unwrap();
    let source = |name: &str, pure: &str| cases.replace("NAME", name).replace("PURE ", pure);
    // (The two share the struct.)
    let pure = source("NarP", "pure ").lines().filter(|l| !l.starts_with("struct ")).map(|l| format!("{l}\n")).collect::<String>();
    // What a pure function cannot do.
    let ordinary = "struct Order(note: string | #none, count: int | #none = #none);\n\
    module NarO {\n\
        export function read(m: map<string, int | #none>, key: string): int {\n\
            if (unchecked m[\"tea\"] == #none || unchecked m[key] == #none) { return 0; }\n\
            m[\"milk\"] = #none;\n\
            return m[\"tea\"] + Map.size(m);\n\
        }\n\
        function key(): string { IO.println(\"key\"); return \"x\"; }\n\
        export function fills(n: int | #none): map<string, int | #none> {\n\
            let m: map<string, int | #none> = {\"x\": n};\n\
            unchecked m[key()] ??= 5;\n\
            m[\"x\"] ??= 6;\n\
            m[\"x\"] += 1;\n\
            return m;\n\
        }\n\
        export function names(m: map<string, int | #none>): map<string, int> { return {(k, v) in m if v != #none -> [k]: v + 1}; }\n\
        export function lambdas(n: int | #none): int {\n\
            let x = n;\n\
            if (x == #none) { x = 1; }\n\
            const f = () -> (x as const) + 1;\n\
            x = #none;\n\
            const y: #none = x;\n\
            return y == #none ? f() : 0;\n\
        }\n\
        export function declared(): (list<int>, Option<int>, int) {\n\
            let r: Option<int> = #none;\n\
            const mapped = Option.map(r, (n) -> n + 1);\n\
            const count = Option.unwrap_or(r, 4);\n\
            r = Ok(3);\n\
            const Ok(n) = r;\n\
            return ([count, n], mapped, r ?? 0);\n\
        }\n\
        export function parts(order: Order): string {\n\
            order.count ??= 2;\n\
            order.note ??= \"none\";\n\
            const note: string = order.note;\n\
            const n: int = order.count;\n\
            return note + String.repeat(\"!\", n);\n\
        }\n\
        export function ends(xs: list<int | #none>): int {\n\
            let sum = 0;\n\
            for (const x in xs) { if (x == #none) { continue; } sum += x; }\n\
            return sum;\n\
        }\n\
        export function taken(): int { let r: Option<int> = Ok(1); const Ok(n) = r else { return 0; }; r = #none; return n; }\n\
        export function tested(message: int | #stop | #none): string {\n\
            return match (message) { #stop -> \"stop\", m if m != #none -> \"${m + 1}\", _ -> \"none\" };\n\
        }\n\
    }\n"
        .replace("note + String.repeat(\"!\", n)", "\"${note}${n}\"");
    let same = "[ begin P = 'Potion.NarP':F(X), {F, X, P} = {F, X, 'Potion.NarB':F(X)} end || F <- [early, fallback, 'cond', arms, same, again, copy, iflet, fill_int, need, three, after_none, dropped], X <- [none, 1, 7], not (F =:= need andalso X =:= none), erlang:function_exported('Potion.NarB', F, 1) ] =/= []";
    for mode in ALL_MODES {
        let dir = out_dir(&format!("narrow-{mode:?}"));
        let options = potion::Options { beam_fallback: mode != Mode::Native, no_nif: mode == Mode::BeamOnly, ..Default::default() };
        build_bodies(
            &[("NarB.potion", &source("NarB", "")), ("NarP.potion", &pure), ("NarO.potion", &ordinary), ("Narrowing.potion", &read_example("Narrowing.potion"))],
            &options,
            &dir,
        );
        assert_erlang(
            &dir,
            &[
                same,
                "[ {M, 80, 81, 81, 5} = {M, M:early(none), M:fallback(none), M:fill_int(none), M:'cond'(4)} || M <- ['Potion.NarB', 'Potion.NarP'] ] =/= []",
                "[ {M, 9, 4, 81, 5, true} = {M, M:biggest([3, 9, 2]), M:wait(), M:reuse(), M:opt({ok, 5}), M:again(3)} || M <- ['Potion.NarB', 'Potion.NarP'] ] =/= []",
                "[ {M, [1, 5], 6, 11, 14, 80} = {M, M:total([1, none, 5]), M:status(5), M:typed(), M:unopt(), M:known()} || M <- ['Potion.NarB', 'Potion.NarP'] ] =/= []",
                "[ [0, 1, 7, 2, 102] = [M:three(X) || X <- [none, <<\"a\">>, 7, <<\"zz\">>, 2]] || M <- ['Potion.NarB', 'Potion.NarP'] ] =/= []",
                "[ begin U = #'Potion.Person':'Person'{name = <<\"Ada\">>, email = E, age = none}, {<<\"none\">>, 19, 0, 0, 8} = {M:mail(U), M:fill(U), M:pick(U), M:pick2(U), M:field(U)} end || M <- ['Potion.NarB', 'Potion.NarP'], E <- [none] ] =/= []",
                "[ (try M:need(none) catch error:R -> R end) || M <- ['Potion.NarB', 'Potion.NarP'] ] =:= [<<\"no port\">>, <<\"no port\">>]",
                "'Potion.NarO':read(#{<<\"tea\">> => 3, <<\"x\">> => 1}, <<\"x\">>) =:= 6",
                "['Potion.NarO':fills(N) || N <- [none, 1]] =:= [#{<<\"x\">> => 6}, #{<<\"x\">> => 2}]",
                "'Potion.NarO':names(#{<<\"a\">> => 1, <<\"b\">> => none}) =:= #{<<\"a\">> => 2}",
                "['Potion.NarO':lambdas(N) || N <- [none, 5]] =:= [2, 6]",
                "'Potion.NarO':declared() =:= {[4, 3], none, 3}",
                "'Potion.NarO':parts(#'Potion.Order':'Order'{note = none, count = none}) =:= <<\"none2\">>",
                "'Potion.NarO':ends([1, none, 4]) =:= 5",
                "'Potion.NarO':taken() =:= 1",
                "['Potion.NarO':tested(M) || M <- [stop, none, 4]] =:= [<<\"stop\">>, <<\"none\">>, <<\"5\">>]",
                "'Potion.Narrowing':demo() =:= [<<\"80 4001\">>, <<\"443 none\">>, <<\"true false\">>, <<\"12\">>, <<\"9 0\">>, <<\"Ada <ada@potion.dev> 2, Bob\">>, <<\"0 8\">>]",
            ],
        );
    }
}

/// A map read needs its key to be known, or `unchecked`.
#[test]
fn map_keys() {
    if !have_erlang() {
        eprintln!("skipping: erl not found");
        return;
    }
    let cases = std::fs::read_to_string("tests/map_key_cases.potion").unwrap();
    let dir = out_dir("map_keys");
    build_files(&[("Keys.potion", &cases)], &potion::Options::default(), &dir);
    let example = read_example("MapKeys.potion");
    let example_dir = out_dir("map_keys_example");
    build_files(&[("MapKeys.potion", &example)], &potion::Options::default(), &example_dir);
    assert_erlang(&example_dir, &["'Potion.MapKeys':demo() =:= [25, 0, 3, 30, 26, 19, 0, 60, -1]"]);
    assert_erlang(
        &dir,
        &[
            "'Potion.Keys':literal() =:= 20",
            "'Potion.Keys':checked(#{<<\"a\">> => 3}, <<\"a\">>) =:= 3",
            "'Potion.Keys':checked(#{}, <<\"a\">>) =:= 0",
            "'Potion.Keys':sides(#{<<\"tea\">> => 3, <<\"milk\">> => 4}, <<\"milk\">>) =:= 4",
            "'Potion.Keys':assigned(#{}, <<\"x\">>) =:= 8",
            "'Potion.Keys':field(<<\"k\">>) =:= 8",
            "'Potion.Keys':sure(#{<<\"tea\">> => 3}) =:= 7",
            "'Potion.Keys':bump(#{<<\"tea\">> => 3}, <<\"tea\">>) =:= 4",
            "try 'Potion.Keys':bump(#{}, <<\"tea\">>) of _ -> false catch error:{badkey, <<\"tea\">>} -> true end",
            "'Potion.Keys':deep(#{<<\"a\">> => #{<<\"k\">> => 1}, <<\"b\">> => #{<<\"k\">> => 2}}, <<\"k\">>) =:= 4",
            "'Potion.Keys':apart(#{tea => 1, milk => 2}) =:= 5",
            "'Potion.Keys':apart(#{tea => 1}) =:= 1",
            "'Potion.Keys':loop(#{<<\"tea\">> => 3}, [<<\"tea\">>, <<\"x\">>]) =:= 3",
            "'Potion.Keys':comp(#{<<\"tea\">> => 3}, [<<\"tea\">>, <<\"x\">>]) =:= [3]",
            "'Potion.Keys':computed(#{<<\"tea\">> => 3}) =:= 3",
            "'Potion.Keys':arm(#{milk => 2}) =:= 4",
            "'Potion.Keys':piped(#{<<\"tea\">> => 3}) =:= <<\"3\">>",
            "'Potion.Keys':lambda(#{<<\"tea\">> => 3}, [<<\"tea\">>]) =:= [6]",
            "'Potion.Keys':methods() =:= {3, 3, 3, #{tea => 3}, 5}",
            "'Potion.Keys':guard(#{<<\"tea\">> => 3}, <<\"tea\">>) =:= 3",
        ],
    );
}

#[test]
fn map_key_errors() {
    let module = |body: &str| {
        format!(
            "struct U(n: int); module M {{ function next(): string -> \"a\";\n\
             export function f(m: map<string, int>, a: map<atom, int>, k: string, j: string): int {{\n{body}\n}} export function g(): string -> next(); }}"
        )
    };
    let read = |r: &str| format!("nothing here says that the map has this key, and `{r}` raises `badkey` without it: check with `Map.has_key(");
    let apart = "nothing here says that the map has this key, and this pattern raises `badkey` without it: ".to_string();
    let nothing = "`unchecked` goes before a map read, `unchecked m[key]`".to_string();
    let mut wrong = Vec::new();
    for (body, want) in [
        ("return m[k];", read("m[k]") + "m, k)`, use a default, `Map.get(m, k) ?? ...`, or write `unchecked m[k]` if you are sure"),
        ("return a.tea;", read("a.tea") + "a, #tea)`"),
        ("return m[next()];", read("m[next()]")),
        ("m[k] += 1; return 1;", read("m[k]")),
        ("m[k] ??= 1; return 1;", read("m[k]")),
        ("const {tea} = a; return tea;", apart.clone() + "write `let {tea} = unchecked a;` if you are sure, or add `else { ... }`"),
        ("const {tea} = {milk: 1}; return tea;", apart.clone()),
        ("const [{tea}, ..._] = [a]; return tea;", apart.clone()),
        // What was known ends when the map or the key is assigned.
        ("if (Map.has_key(m, k)) { m = {}; return m[k]; } return 0;", read("m[k]")),
        ("let i = k; if (Map.has_key(m, i)) { i = j; return m[i]; } return 0;", read("m[i]")),
        ("let s = 0; m[k] = 1; for (const x in [1]) { s += m[k] + x; m = {}; } return s;", read("m[k]")),
        // Only what the condition says.
        ("if (Map.has_key(m, k)) { return m[j]; } return 0;", read("m[j]")),
        ("if (Map.has_key(m, k) || j == \"x\") { return m[k]; } return 0;", read("m[k]")),
        ("if (Map.has_key(m, k)) { m[k] = 1; } return m[k];", read("m[k]")),
        ("return match (k) { x if m[x] > 1 -> 1, _ -> 0 };", read("m[x]")),
        // Reads that may not run tell nothing.
        ("const b = Map.has_key(m, k) && unchecked m[j] > 1; return b ? 0 : m[j];", read("m[j]")),
        ("const f = () -> unchecked m[j]; return f() + m[j];", read("m[j]")),
        // `unchecked` is for a read.
        ("return unchecked (m[\"a\"] + 1);", read("m[\"a\"]")),
        ("const s = unchecked k; return 1;", nothing.clone()),
        ("const c = unchecked m; return 1;", nothing.clone()),
        ("const s = unchecked next(); return 1;", nothing),
        ("unchecked m[k] = 1; return 1;", "this assignment reads no key, it sets one: leave out `unchecked`".to_string()),
        ("let u = U(1); unchecked u.n += 1; return u.n;", "`unchecked` goes before a map read, `unchecked m[key]`".to_string()),
        ("const {tea} = unchecked a else { return 0; }; return tea;", "this pattern may fail to match, as when a key is missing: leave out `unchecked`".to_string()),
    ] {
        let message = compile_error(&[("M.potion", &module(body))], &potion::Options::default());
        if !message.contains(&want) {
            wrong.push(format!("{body}\n  {message}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    let message = compile_error(&[("M.potion", "module M { export function f({tea}: map<atom, int>): int { return tea; } }")], &potion::Options::default());
    assert!(message.contains(&(apart + "take it apart in the body")), "{message}");
}

#[test]
fn narrowing_errors() {
    let module = |body: &str| {
        format!(
            "struct User(email: string | #none, n: int | #none = #none);\n\
             module M {{ function next(): int | #none {{ return 1; }} function yes(): bool {{ return true; }}\n\
             export function f(p: int | #none, m: map<string, int | #none>, key: string, u: User) {{\n{body}\n}} }}"
        )
    };
    let wide = "operator `+` cannot be applied to `#none | int` and `int`";
    let mut wrong = Vec::new();
    for (body, want) in [
        // What was known ends where it may change.
        ("if (unchecked m[key] == #none) { return; } m[\"tea\"] = #none; const x = m[key] + 1;", wide),
        ("let k = key; if (unchecked m[k] == #none) { return; } k = \"b\"; const x = unchecked m[k] + 1;", wide),
        ("if (u.n == #none) { return; } u = User(\"a\"); const x = u.n + 1;", wide),
        ("if (p == #none) { return; } p = next(); const x = p + 1;", wide),
        ("let x: int | #none = 1; while (yes()) { const y = x + 1; x = #none; }", wide),
        ("let x: int | #none = 1; for (const i in 1..3) { x = #none; } const y = x + 1;", wide),
        ("let x = next(); while (x == #none) { if (yes()) { break; } x = next(); } const y = x + 1;", wide),
        ("outer: while (p == #none) { while (yes()) { break outer; } } const y = p + 1;", wide),
        ("let x = p; match (x) { #none -> { x = 1; }, _ -> { x = #none; } } const y = x + 1;", wide),
        // Only what the condition says.
        ("if (p == #none && yes()) { return; } const y = p + 1;", wide),
        ("if (yes() || (p != #none && p > 3)) { const y = p + 1; }", wide),
        ("const y = match (p) { #none if 1 > 2 -> 0, n -> n + 1 };", wide),
        ("const y = match (p) { 0 -> 0, n -> n + 1 };", wide),
        ("p += 1;", wide),
        ("let x = p; if (x == #none) { return; } const l = () -> x + 1; x = #none;", "`x` is assigned, so this lambda must say which value it reads"),
        ("if (p == #none) { return; } const y = match (p) { 1 -> 0 };", "this `match` does not cover every `int`"),
        // `??=`.
        ("let r: Option<int> = Ok(1); r ??= 3;", "`(#ok, int) | #none` keeps its value in `Ok(...)`: take it out with `??`, as in `const value = r ?? ...;`"),
        ("let r = 1; r ??= 3;", "this `??=` can never run: `r` is a `int`, which has no `#none`"),
        ("let c = {\"a\": 1}; c[\"a\"] ??= 3;", "A missing key raises `badkey`"),
        ("const x = next(); x ??= 3;", "`x` is a `const` and cannot be assigned"),
        ("p ??= \"x\";", "this is a `string`"),
        ("next() ??= 3;", "only a variable, or a field or key of one, can be assigned"),
        ("for (let i = next(); yes(); i ??= 1) { }", "the step of `for` assigns a variable"),
    ] {
        let message = compile_error(&[("M.potion", &module(body))], &potion::Options::default());
        if !message.contains(want) {
            wrong.push(format!("{body}\n  {message}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));

    // For editors: the reads that are narrower than declared.
    let src = module("if (p == #none || u.n == #none) { return; }\nconst x = p + u.n;\nconst y = p;\np = #none;\nconst z = p;");
    let (r, seen) = potion::typecheck::with_narrowed_types(|| potion::check_file(Path::new("M.potion"), &src, &[]));
    r.unwrap_or_else(|e| panic!("{}", e.message));
    let seen: Vec<(String, usize, usize, String)> = seen.into_iter().map(|b| (b.name, b.span.line, b.span.col, b.ty.to_string())).collect();
    let want = |n: &str, line, col, t: &str| (n.to_string(), line, col, t.to_string());
    assert_eq!(seen, [want("p", 5, 11, "int"), want("u.n", 5, 15, "int"), want("p", 6, 11, "int"), want("p", 8, 11, "#none")]);
}
