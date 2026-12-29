//! Runs `pure` Potion code while a program is compiled, in an Erlang process
//! of the compiler's own: what a function marked `@validates` says, where
//! [`crate::consts`] cannot compute it.
//!
//! The functions that run are compiled as for the BEAM alone (no native
//! code), apart from the program's output, with only what they reach (see
//! `compute` in lib.rs). One process compiles and loads them all and makes
//! the calls one after another, each within a time (`compile_timeout` in potion.toml, else [`LIMIT`]) and [`MEMORY`]. A
//! build ends the process once it has its answers; the language server keeps
//! it ([`keep_running`]), and answers are kept by what was asked.

use std::collections::HashMap;
use std::process::{Child, Command, Stdio};
use std::io::{BufRead, BufReader};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use crate::regex::writer;

/// How long one call may take, in milliseconds, unless potion.toml says it.
pub const LIMIT: u32 = 1000;
/// How much memory one call may use, in megabytes.
pub const MEMORY: usize = 512;

/// What a call gave.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Value(Term),
    /// It raised an error: its text.
    Raised(String),
    /// It took longer than it may: than these milliseconds.
    Late(u32),
    /// It used more than [`MEMORY`].
    Memory,
}

/// A value as Erlang has it.
#[derive(Debug, Clone, PartialEq)]
pub enum Term {
    Int(String),
    Float(f64),
    Atom(String),
    Binary(Vec<u8>),
    List(Vec<Term>),
    Tuple(Vec<Term>),
    Map(Vec<(Term, Term)>),
    /// A struct (a native record): its Erlang module, and its fields.
    Struct(String, Vec<(String, Term)>),
    /// A function, a pid, ...
    Other,
}

impl Term {
    pub fn text(&self) -> Option<String> {
        match self {
            Term::Binary(b) => String::from_utf8(b.clone()).ok(),
            _ => None,
        }
    }
}

/// Why nothing ran.
#[derive(Debug, Clone, PartialEq)]
pub enum Failed {
    /// `erl` cannot be started.
    NoErlang,
    /// The code did not compile.
    Broken(String),
    /// The process ended before it answered (the system has no more memory).
    Ended,
}

/// Loads `modules` (abstract format) and calls the functions without
/// parameters `calls` (module, name), each for `limit` milliseconds at most:
/// an answer for each.
pub fn run(modules: &[&str], calls: &[(String, String)], limit: u32) -> Result<Vec<Answer>, Failed> {
    RUNNER.lock().unwrap_or_else(|e| e.into_inner()).run(modules, calls, limit)
}

/// Keeps the Erlang process for the next [`run`] (the language server).
pub fn keep_running() {
    RUNNER.lock().unwrap_or_else(|e| e.into_inner()).keep = true;
}

/// Ends the Erlang process, if one runs.
pub fn stop() {
    RUNNER.lock().unwrap_or_else(|e| e.into_inner()).process = None;
}

static RUNNER: LazyLock<Mutex<Runner>> = LazyLock::new(|| Mutex::new(Runner { process: None, keep: false, known: HashMap::new() }));

struct Runner {
    process: Option<Process>,
    keep: bool,
    /// The answers so far, by the request.
    known: HashMap<String, Vec<Answer>>,
}

/// More requests than this are forgotten.
const MAX_KNOWN: usize = 50;

impl Runner {
    fn run(&mut self, modules: &[&str], calls: &[(String, String)], limit: u32) -> Result<Vec<Answer>, Failed> {
        let request = request(modules, calls, limit);
        if let Some(known) = self.known.get(&request) {
            return Ok(known.clone());
        }
        let kept = self.process.is_some();
        let mut result = self.ask(&request, calls.len(), limit);
        // One that died since the last time is started again.
        if kept && result.is_err() {
            result = self.ask(&request, calls.len(), limit);
        }
        if !self.keep {
            self.process = None;
        }
        let answers = result?;
        if self.known.len() >= MAX_KNOWN {
            self.known.clear();
        }
        self.known.insert(request, answers.clone());
        Ok(answers)
    }

    fn ask(&mut self, request: &str, calls: usize, limit: u32) -> Result<Vec<Answer>, Failed> {
        if self.process.is_none() {
            self.process = Some(Process::start().ok_or(Failed::NoErlang)?);
        }
        let result = self.process.as_mut().expect("started").ask(request, calls, limit);
        if result.is_err() {
            self.process = None;
        }
        result
    }
}

/// The request as one Erlang term: `{Modules, Calls, Ms, Words}.`
fn request(modules: &[&str], calls: &[(String, String)], limit: u32) -> String {
    let mut out = String::from("{[");
    for (i, forms) in modules.iter().enumerate() {
        out.push_str(if i > 0 { ",[" } else { "[" });
        // One form a line, each with its `.`.
        let forms: Vec<&str> = forms.lines().map(|l| l.trim_end().trim_end_matches('.')).filter(|l| !l.is_empty()).collect();
        out.push_str(&forms.join(",\n"));
        out.push(']');
    }
    out.push_str("],[");
    let calls: Vec<String> = calls.iter().map(|(m, f)| format!("{{{},{}}}", crate::codegen::atom(m), crate::codegen::atom(f))).collect();
    out.push_str(&calls.join(","));
    out.push_str(&format!("],{limit},{}}}.\n", MEMORY * 1024 * 1024 / 8));
    out
}

struct Process {
    child: Child,
    input: Option<Sender<String>>,
    answers: Receiver<String>,
}

/// Answers a line for each call (`value ...`, `raised <hex>`, `late`,
/// `memory`), or one line `broken <hex>` for all.
///
/// The process that reads does not compile, so that it sees the end of its
/// input, when the compiler ends, at any time.
const SCRIPT: &str = r#"
Hex = fun(T) -> binary:encode_hex(unicode:characters_to_binary(T)) end,
Encode = fun
    E(V) when is_integer(V) -> ["i", integer_to_list(V), " "];
    E(V) when is_float(V) -> ["f", binary:encode_hex(<<V/float>>), " "];
    E(V) when is_atom(V) -> ["a", Hex(atom_to_list(V)), " "];
    E(V) when is_binary(V) -> ["b", binary:encode_hex(V), " "];
    E(V) when is_list(V) -> ["l", integer_to_list(length(V)), " ", [E(X) || X <- V]];
    E(V) when is_tuple(V) -> ["t", integer_to_list(tuple_size(V)), " ", [E(X) || X <- tuple_to_list(V)]];
    E(V) when is_map(V) -> ["m", integer_to_list(map_size(V)), " ", [[E(K), E(X)] || {K, X} <- lists:sort(maps:to_list(V))]];
    E(V) when is_record(V) ->
        Fields = records:get_field_names(V),
        ["r", integer_to_list(length(Fields)), " ", E(records:get_module(V)), [[E(F), E(records:get(F, V))] || F <- Fields]];
    E(_) -> "x "
end,
Text = fun
    (R) when is_binary(R) -> R;
    ({error, R}) when is_binary(R) -> R;
    (R) -> io_lib:format("~0tp", [R])
end,
Load = fun(Forms) ->
    {ok, M, Beam} = compile:forms(Forms, [binary]),
    code:purge(M),
    {module, M} = code:load_binary(M, "", Beam)
end,
LoadAll = fun(Modules) ->
    Running = [spawn_monitor(fun() -> Load(M) end) || M <- Modules],
    Ends = [receive {'DOWN', R, _, _, Why} -> Why end || {_, R} <- Running],
    [Why || Why <- Ends, Why =/= normal]
end,
Call = fun({M, F}, Ms, Words) ->
    Me = self(),
    Work = fun() ->
        Me ! {self(), try ["value ", Encode(M:F())] catch _:R -> ["raised ", Hex(Text(R))] end}
    end,
    Heap = #{size => Words, kill => true, error_logger => false, include_shared_binaries => true},
    {Pid, Ref} = spawn_opt(Work, [monitor, {max_heap_size, Heap}]),
    Answer = receive
        {Pid, A} -> A;
        {'DOWN', Ref, _, _, killed} -> "memory";
        {'DOWN', Ref, _, _, R} -> ["raised ", Hex(Text(R))]
    after Ms -> "late"
    end,
    demonitor(Ref, [flush]),
    exit(Pid, kill),
    receive {Pid, _} -> ok after 0 -> ok end,
    io:put_chars([Answer, "\n"])
end,
Serve = fun Serve() ->
    receive {Modules, Calls, Ms, Words} ->
        case LoadAll(Modules) of
            [] -> [Call(C, Ms, Words) || C <- Calls];
            [Why | _] -> io:put_chars(["broken ", Hex(Text(Why)), "\n"])
        end,
        Serve()
    end
end,
Pid = spawn_link(Serve),
Read = fun Read() ->
    case io:read(standard_io, "") of
        {ok, Request} -> Pid ! Request, Read();
        _ -> erlang:halt(0, [{flush, false}])
    end
end,
Read().
"#;

impl Process {
    fn start() -> Option<Process> {
        let erl = std::env::var("ERL").unwrap_or_else(|_| "erl".to_string());
        let mut child = Command::new(&erl)
            .args(["-boot", "no_dot_erlang", "+sbwt", "none", "+Bd", "-noshell", "+pc", "unicode"])
            .args(["-kernel", "standard_io_encoding", "unicode", "start_distribution", "false", "-eval", SCRIPT])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let input = writer(child.stdin.take()?);
        let output = BufReader::new(child.stdout.take()?);
        let (send, answers) = channel();
        std::thread::spawn(move || {
            for line in output.lines() {
                if line.is_err() || send.send(line.unwrap()).is_err() {
                    return;
                }
            }
        });
        Some(Process { child, input: Some(input), answers })
    }

    fn ask(&mut self, request: &str, calls: usize, limit: u32) -> Result<Vec<Answer>, Failed> {
        let _ = self.input.as_ref().expect("open while it runs").send(request.to_string());
        let mut answers = Vec::new();
        while answers.len() < calls {
            // (The process limits each call itself; compiling takes a while.)
            let line = self.answers.recv_timeout(Duration::from_millis(limit.into()) + Duration::from_secs(60)).map_err(|_| Failed::Ended)?;
            let (kind, rest) = line.split_once(' ').unwrap_or((&line, ""));
            answers.push(match kind {
                "value" => Answer::Value(read(&mut rest.split_ascii_whitespace()).ok_or_else(|| Failed::Broken("an answer that is no value".into()))?),
                "raised" => Answer::Raised(text(rest)),
                "late" => Answer::Late(limit),
                "memory" => Answer::Memory,
                "broken" => return Err(Failed::Broken(text(rest))),
                _ => return Err(Failed::Broken(line)),
            });
        }
        Ok(answers)
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.input = None;
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn bytes(hex: &str) -> Vec<u8> {
    hex.as_bytes().chunks(2).filter_map(|c| u8::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok()).collect()
}

fn text(hex: &str) -> String {
    String::from_utf8_lossy(&bytes(hex)).into_owned()
}

/// Reads a value: each word is its kind and its text, or how many values
/// follow that are its own.
fn read<'a>(words: &mut impl Iterator<Item = &'a str>) -> Option<Term> {
    let word = words.next()?;
    let (kind, rest) = word.split_at(1);
    let mut several = |n: usize| (0..n).map(|_| read_boxed(words)).collect::<Option<Vec<Term>>>();
    Some(match kind {
        "i" => Term::Int(rest.to_string()),
        "f" => Term::Float(f64::from_be_bytes(bytes(rest).try_into().ok()?)),
        "a" => Term::Atom(text(rest)),
        "b" => Term::Binary(bytes(rest)),
        "l" => Term::List(several(rest.parse().ok()?)?),
        "t" => Term::Tuple(several(rest.parse().ok()?)?),
        "m" => {
            let mut all = several(2 * rest.parse::<usize>().ok()?)?.into_iter();
            let mut entries = Vec::new();
            while let (Some(k), Some(v)) = (all.next(), all.next()) {
                entries.push((k, v));
            }
            Term::Map(entries)
        }
        "r" => {
            let mut all = several(2 * rest.parse::<usize>().ok()? + 1)?.into_iter();
            let Some(Term::Atom(module)) = all.next() else { return None };
            let mut fields = Vec::new();
            while let (Some(Term::Atom(k)), Some(v)) = (all.next(), all.next()) {
                fields.push((k, v));
            }
            Term::Struct(module, fields)
        }
        _ => Term::Other,
    })
}

/// (One type of iterator, however deep the value is.)
fn read_boxed<'a>(words: &mut dyn Iterator<Item = &'a str>) -> Option<Term> {
    read(&mut &mut *words)
}
