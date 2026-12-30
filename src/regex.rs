//! Regex literals (`r"\d+"i`) are checked at build time by the regex engine
//! the program will use: Erlang's own `re`, in a process that answers for
//! one pattern after another. A build ends it once it has its answers; the
//! language server keeps it (`keep_running`).

use crate::ast::{Expr, ExprKind, Module, Stmt};
use crate::error::{CompileError, Span};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

/// A regex literal: its pattern, flags and where it is.
#[derive(Debug, Clone)]
pub struct Literal {
    pub pattern: String,
    pub flags: String,
    pub span: Span,
}

/// The regex literals of a module, each once.
pub fn literals(module: &Module) -> Vec<Literal> {
    fn expr(e: &Expr, out: &mut Vec<Literal>) {
        if let ExprKind::Regex(pattern, flags) = &e.kind {
            if !out.iter().any(|l| l.span == e.span) {
                out.push(Literal { pattern: pattern.clone(), flags: flags.clone(), span: e.span });
            }
        }
        e.children().into_iter().for_each(|c| expr(c, out));
        e.blocks().into_iter().flatten().for_each(|s| stmt(s, out));
    }
    fn stmt(s: &Stmt, out: &mut Vec<Literal>) {
        s.exprs().into_iter().for_each(|e| expr(e, out));
        s.blocks().into_iter().flatten().for_each(|s| stmt(s, out));
    }
    let mut out = Vec::new();
    // (First: where a constant is used, its literal is a copy.)
    module.consts.iter().for_each(|c| expr(&c.value, &mut out));
    for f in &module.functions {
        f.params.iter().filter_map(|p| p.default.as_ref()).for_each(|d| expr(d, &mut out));
        f.body.iter().for_each(|s| stmt(s, &mut out));
    }
    for field in module.fields.iter().flatten() {
        if let Some(d) = &field.default {
            expr(d, &mut out);
        }
    }
    out
}

/// Compiles every literal with `re`. Gives the index of the first bad one
/// with its error, pointing at the place in the pattern. When `erl` cannot
/// be run nothing is checked (building then fails on its own, as `erlc` is
/// missing too).
pub fn check(all: &[Literal]) -> Result<(), (usize, CompileError)> {
    let Some((k, (at, message))) = CHECKER.lock().unwrap_or_else(|e| e.into_inner()).first_bad(all) else {
        return Ok(());
    };
    let l = &all[k];
    // `re` counts bytes; the column counts characters, after `r"`.
    let before = l.pattern.char_indices().take_while(|(i, _)| *i < at).count();
    let mut span = l.span;
    span.col += 2 + before.saturating_sub(1);
    Err((k, CompileError::new(format!("this regex is not valid: {message}"), span)))
}

/// Keeps the Erlang process running after a `check`, for the next one (the
/// language server, which checks while its user types). Without it the
/// process ends with each `check`. An answer that takes longer than
/// `patience` is given up: those literals count as valid.
pub fn keep_running(patience: Duration) {
    let mut c = CHECKER.lock().unwrap_or_else(|e| e.into_inner());
    c.keep = true;
    c.patience = patience;
}

/// These are valid: an earlier build asked.
pub fn trust(valid: &[(String, String)]) {
    CHECKER.lock().unwrap_or_else(|e| e.into_inner()).known.extend(valid.iter().map(|k| (k.clone(), None)));
}

/// The patterns and flags that were asked for and are valid.
pub fn valid() -> Vec<(String, String)> {
    let c = CHECKER.lock().unwrap_or_else(|e| e.into_inner());
    c.asked.iter().filter(|k| c.known.get(*k) == Some(&None) && !c.unsure.contains(*k)).cloned().collect()
}

/// Ends the Erlang process, if one runs.
pub fn stop() {
    CHECKER.lock().unwrap_or_else(|e| e.into_inner()).engine = None;
}

/// What `re` says about a pattern: `None` if it is valid, or the byte of
/// the error and its text.
type Verdict = Option<(usize, String)>;

static CHECKER: LazyLock<Mutex<Checker>> = LazyLock::new(|| Mutex::new(Checker::new()));

struct Checker {
    engine: Option<Engine>,
    keep: bool,
    patience: Duration,
    /// The answers so far, by pattern and flags.
    known: HashMap<(String, String), Verdict>,
    /// The literals of all checks, for [`valid`].
    asked: HashSet<(String, String)>,
    /// Those that count as valid because no answer came.
    unsure: HashSet<(String, String)>,
    /// No new process before this: the last one did not even start well.
    rest_until: Option<Instant>,
}

/// More answers than this are forgotten (each half-typed pattern is one).
const MAX_KNOWN: usize = 1000;

impl Checker {
    fn new() -> Checker {
        Checker { engine: None, keep: false, patience: Duration::from_secs(60), known: HashMap::new(), asked: HashSet::new(), unsure: HashSet::new(), rest_until: None }
    }

    /// The first literal that is not valid.
    fn first_bad(&mut self, all: &[Literal]) -> Option<(usize, (usize, String))> {
        let mut new: Vec<(String, String)> = Vec::new();
        if self.known.len() > MAX_KNOWN {
            self.known.clear();
            self.asked.clear();
        }
        for l in all {
            let key = (l.pattern.clone(), l.flags.clone());
            self.asked.insert(key.clone());
            if !self.known.contains_key(&key) && !new.contains(&key) {
                new.push(key);
            }
        }
        self.ask(&new);
        if !self.keep {
            self.engine = None;
        }
        all.iter().enumerate().find_map(|(k, l)| {
            let verdict = self.known.get(&(l.pattern.clone(), l.flags.clone()))?;
            Some((k, verdict.clone()?))
        })
    }

    /// Asks the process, started if none runs, about `new`. One that died
    /// since the last time is started again.
    fn ask(&mut self, mut new: &[(String, String)]) {
        let deadline = Instant::now() + self.patience;
        while !new.is_empty() {
            let fresh = self.engine.is_none();
            if fresh {
                if self.rest_until.is_some_and(|t| Instant::now() < t) {
                    return;
                }
                self.engine = Engine::start();
            }
            let Some(engine) = &mut self.engine else { return };
            let (answers, late) = engine.ask(new, deadline);
            let got = answers.len();
            for (key, verdict) in new.iter().zip(answers) {
                self.known.insert(key.clone(), verdict);
            }
            new = &new[got..];
            if new.is_empty() {
                return;
            }
            self.engine = None;
            if late {
                // Not asked again: the next check would wait as long.
                self.known.extend(new.iter().map(|k| (k.clone(), None)));
                self.unsure.extend(new.iter().cloned());
                return;
            }
            if fresh && got == 0 {
                self.rest_until = Some(Instant::now() + Duration::from_secs(10));
                return;
            }
        }
    }
}

/// An Erlang process that answers a line for each line it gets, in order. It
/// ends when its input does, so also when this program is killed.
struct Engine {
    child: Child,
    /// To the thread that writes its input, which closes it when this goes.
    input: Option<Sender<String>>,
    answers: Receiver<String>,
}

/// A line is the options, a space and the pattern's bytes in hexadecimal;
/// the answer `ok`, or the error's place and text. The reading process does
/// not compile, so that it sees the end of its input at any time.
const SCRIPT: &str = r#"
Answer = fun Answer() ->
    receive Line ->
        [Options | Hex] = string:split(string:trim(Line), " "),
        Pattern = binary:decode_hex(iolist_to_binary(Hex)),
        case re:compile(Pattern, [list_to_atom(O) || O <- string:lexemes(Options, ",")]) of
            {ok, _} -> io:put_chars("ok\n");
            {error, {Text, At}} -> io:format("~w ~s~n", [At, Text])
        end,
        Answer()
    end
end,
Pid = spawn_link(Answer),
Read = fun Read() ->
    case io:get_line("") of
        Line when is_list(Line) -> Pid ! Line, Read();
        _ -> erlang:halt(0, [{flush, false}])
    end
end,
Read().
"#;

/// Writes to `stdin` what it is sent, in a thread: a process that does not
/// read would block a long write.
pub(crate) fn writer(mut stdin: ChildStdin) -> Sender<String> {
    let (send, texts) = channel::<String>();
    std::thread::spawn(move || {
        for text in texts {
            if stdin.write_all(text.as_bytes()).and_then(|_| stdin.flush()).is_err() {
                return;
            }
        }
    });
    send
}

impl Engine {
    fn start() -> Option<Engine> {
        let erl = std::env::var("ERL").unwrap_or_else(|_| "erl".to_string());
        let mut child = Command::new(&erl)
            // One scheduler that sleeps when idle, no break menu, and not a
            // node, also when `$ERL` names one.
            .args(["+S", "1:1", "+SDcpu", "1:1", "+SDio", "1", "+sbwt", "none", "+Bd", "-noshell", "-kernel", "start_distribution", "false", "-eval", SCRIPT])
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
        Some(Engine { child, input: Some(input), answers })
    }

    /// The answers for `patterns`: fewer if the process ends, or is late
    /// (then `true`).
    fn ask(&mut self, patterns: &[(String, String)], deadline: Instant) -> (Vec<Verdict>, bool) {
        let mut text = String::new();
        for (pattern, flags) in patterns {
            text.push_str(&crate::codegen::regex_options(flags).join(","));
            text.push(' ');
            text.extend(pattern.bytes().map(|b| format!("{b:02x}")));
            text.push('\n');
        }
        let mut answers = Vec::new();
        // (If the process is gone, no answer comes.)
        let _ = self.input.as_ref().expect("open while it runs").send(text);
        while answers.len() < patterns.len() {
            match self.answers.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(line) if line == "ok" => answers.push(None),
                Ok(line) => {
                    let Some((at, message)) = line.split_once(' ').and_then(|(at, m)| Some((at.parse().ok()?, m))) else {
                        return (answers, false);
                    };
                    answers.push(Some((at, message.to_string())));
                }
                Err(e) => return (answers, e == RecvTimeoutError::Timeout),
            }
        }
        (answers, false)
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // The end of its input stops it, also where `erl` is a script that
        // runs the real one as its child.
        self.input = None;
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lit(pattern: &str, flags: &str) -> Literal {
        Literal { pattern: pattern.to_string(), flags: flags.to_string(), span: Span::default() }
    }

    fn have_erlang() -> bool {
        Command::new("erl").arg("-version").output().is_ok()
    }

    /// Its own checker, kept running (the tests share the program's).
    fn kept() -> Checker {
        Checker { keep: true, ..Checker::new() }
    }

    #[test]
    fn patterns_are_data_and_answers_come_in_order() {
        if !have_erlang() {
            return;
        }
        let mut c = kept();
        let all = [lit("\"], halt(). %\n~s\\", ""), lit("", ""), lit("ğğa(", "im"), lit("a{2}", "s")];
        assert_eq!(c.first_bad(&all[1..2]), None);
        let (k, (at, _)) = c.first_bad(&all[1..]).unwrap();
        assert_eq!((k, at), (1, 6));
        // (a pattern that ends in `\`)
        assert_eq!(c.first_bad(&all).unwrap().0, 0);
        let many: Vec<Literal> = (0..5000).map(|i| lit(&format!("a{i}"), "")).chain([lit("(", "")]).collect();
        assert_eq!(c.first_bad(&many).unwrap().0, 5000);
    }

    #[test]
    fn a_dead_process_is_started_again() {
        if !have_erlang() {
            return;
        }
        let mut c = kept();
        assert!(c.first_bad(&[lit("(1", "")]).is_some());
        let first = c.engine.as_ref().unwrap().child.id();
        c.engine.as_mut().unwrap().child.kill().unwrap();
        c.engine.as_mut().unwrap().child.wait().unwrap();
        assert!(c.first_bad(&[lit("(2", "")]).is_some());
        let second = c.engine.as_ref().unwrap().child.id();
        assert_ne!(first, second);
        // The same process answers from now on.
        assert!(c.first_bad(&[lit("(3", "")]).is_some());
        assert_eq!(c.engine.as_ref().unwrap().child.id(), second);
    }

    #[test]
    fn without_keep_the_process_ends() {
        let mut c = Checker::new();
        let bad = c.first_bad(&[lit("(", "")]);
        assert_eq!(bad.is_some(), have_erlang());
        assert!(c.engine.is_none());
    }

    #[test]
    #[cfg(unix)]
    fn a_late_answer_is_given_up() {
        let mut c = kept();
        c.patience = Duration::from_millis(100);
        let mut child = Command::new("sleep").arg("60").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let input = Some(writer(child.stdin.take().unwrap()));
        let (send, answers) = channel();
        c.engine = Some(Engine { child, input, answers });
        let start = Instant::now();
        assert_eq!(c.first_bad(&[lit("(late", "")]), None);
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(c.engine.is_none());
        // Not asked again.
        assert_eq!(c.first_bad(&[lit("(late", "")]), None);
        assert!(c.engine.is_none());
        drop(send);
    }
}
