//! Runs programs from the server's side: starts the sandbox, watches it,
//! and reads what comes out.

use crate::program::{Compiled, Finding, Job};
use crate::sandbox;
use serde::{Deserialize, Serialize};
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Mutex, Semaphore};

/// The longest program, in bytes.
pub const LONGEST_PROGRAM: usize = 32 * 1024;
/// The most a program can print, in bytes, with its result.
const LONGEST_OUTPUT: usize = 128 * 1024;
/// The most compiled code the page gets, in bytes.
const LONGEST_CODE: usize = 1024 * 1024;
/// How long a run may take, with compiling.
const TIME: Duration = Duration::from_secs(10);
/// The memory a run may use, in bytes.
const MEMORY: u64 = 256 * 1024 * 1024;
/// How long a request waits for a free slot.
const QUEUE: Duration = Duration::from_secs(8);

/// What the page gets.
#[derive(Serialize, Default, Debug, PartialEq)]
pub struct Outcome {
    /// A compile error; nothing ran.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compile_error: Option<Finding>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<Finding>,
    /// What the program printed.
    pub output: String,
    /// What `main` gave, in Potion's notation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// An error while it ran, and its place if it has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Asked for the compiled code ([`Job::Show`]): it as Erlang, and the
    /// Rust of its pure functions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub erlang: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rust: Option<String>,
}

/// The VM's answer (runtime/tour_run.erl).
#[derive(Deserialize, Default)]
struct Answer {
    value: Option<String>,
    error: Option<String>,
    line: Option<usize>,
    file: Option<String>,
    version: Option<String>,
}

pub struct Runner {
    ebin: PathBuf,
    /// The slots nobody uses.
    free: Mutex<Vec<u32>>,
    turns: Semaphore,
    pub slots: u32,
    /// How many could not be cleaned and are out of use.
    lost: AtomicU32,
}

/// Every slot stayed taken.
#[derive(Debug)]
pub struct Busy;

enum End {
    Done,
    Time,
    Memory,
    Output,
}

impl Runner {
    pub fn new(ebin: PathBuf, slots: u32) -> Arc<Runner> {
        Arc::new(Runner { ebin, free: Mutex::new((0..slots).rev().collect()), turns: Semaphore::new(slots as usize), slots, lost: AtomicU32::new(0) })
    }

    /// Runs `source`, or shows it compiled, when a slot is free. `held` is
    /// dropped when the run has ended, also when the visitor has left.
    pub async fn run(self: &Arc<Self>, source: String, job: Job, held: impl Send + 'static) -> Result<Outcome, Busy> {
        // Runs to its end even when the visitor leaves: the slot has to be
        // cleaned before the next one gets it.
        let runner = self.clone();
        let turn = tokio::time::timeout(QUEUE, self.turns.acquire()).await.map_err(|_| Busy)?.map_err(|_| Busy)?;
        turn.forget();
        let task = tokio::spawn(async move {
            let slot = runner.free.lock().await.pop().expect("a turn is a free slot");
            let outcome = runner.in_slot(slot, source, job).await;
            match runner.reap(slot).await {
                Ok(()) => {
                    runner.free.lock().await.push(slot);
                    runner.turns.add_permits(1);
                }
                // Never reuse a slot that could not be cleaned.
                Err(e) => {
                    runner.lost.fetch_add(1, Ordering::Relaxed);
                    eprintln!("slot {slot} is out of use: {e}");
                }
            }
            drop(held);
            outcome
        });
        Ok(match task.await {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(e)) => {
                eprintln!("a run failed: {e}");
                failed("the server could not run this program")
            }
            Err(e) => {
                eprintln!("a run panicked: {e}");
                failed("the server could not run this program")
            }
        })
    }

    /// Whether there are slots left (one that cannot be cleaned is given up).
    pub fn healthy(&self) -> bool {
        self.lost.load(Ordering::Relaxed) < self.slots
    }

    fn this(&self, args: &[&str]) -> std::io::Result<tokio::process::Command> {
        let mut c = tokio::process::Command::new(std::env::current_exe()?);
        c.args(args).env_clear().env("ERLANG", crate::program::erlang()).env("LANG", "C.UTF-8");
        Ok(c)
    }

    async fn reap(&self, slot: u32) -> Result<(), String> {
        let status = self.this(&["reap", &slot.to_string()]).map_err(|e| e.to_string())?.status().await.map_err(|e| e.to_string())?;
        if status.success() { Ok(()) } else { Err(format!("reap: {status}")) }
    }

    async fn in_slot(&self, slot: u32, source: String, job: Job) -> Result<Outcome, String> {
        let io = |e: std::io::Error| e.to_string();
        let (slot_name, ebin) = (slot.to_string(), self.ebin.display().to_string());
        let mut args = vec!["sandbox", &slot_name, &ebin];
        let mut longest = LONGEST_OUTPUT;
        if job == Job::Show {
            args.push("show");
            longest = LONGEST_CODE;
        }
        let mut child = self
            .this(&args)
            .map_err(io)?
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(if std::env::var_os("TOUR_DEBUG").is_some() { Stdio::inherit() } else { Stdio::null() })
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .map_err(io)?;
        let pid = child.id().unwrap_or(0);
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let started = Instant::now();
        // (A program that cannot be compiled may not read all of it.)
        let _ = stdin.write_all(source.as_bytes()).await;
        drop(stdin);

        let mut text = Vec::new();
        let mut part = vec![0; 16 * 1024];
        let mut watch = tokio::time::interval(Duration::from_millis(10));
        let end = loop {
            tokio::select! {
                n = stdout.read(&mut part) => match n {
                    Ok(0) | Err(_) => break End::Done,
                    Ok(n) => {
                        text.extend_from_slice(&part[..n]);
                        if text.len() > longest {
                            text.truncate(longest);
                            break End::Output;
                        }
                    }
                },
                _ = watch.tick() => {
                    if started.elapsed() > TIME {
                        break End::Time;
                    }
                    if memory(pid, slot) > MEMORY {
                        break End::Memory;
                    }
                }
            }
        };
        // Whatever is left goes, also when the program closed its output.
        if pid != 0 {
            if sandbox::is_root() {
                self.reap(slot).await?;
            } else {
                unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
            }
        }
        let status = child.wait().await.map_err(io)?;
        let mut outcome = read(&text, end, status)?;
        if job == Job::Show && outcome.compile_error.is_none() {
            let code = std::mem::take(&mut outcome.output);
            match outcome.error {
                None => outcome.erlang = Some(code),
                Some(_) => outcome.error = Some("the compiled code is too long to show".to_string()),
            }
        }
        Ok(outcome)
    }
}

fn failed(error: &str) -> Outcome {
    Outcome { error: Some(error.to_string()), ..Default::default() }
}

/// The memory a run uses now, in bytes: that of every process of its slot's
/// user, since a program can start Erlang again. Without root all runs have
/// one user, and only the main process is known.
fn memory(pid: u32, slot: u32) -> u64 {
    let pages = |pid: u32| -> u64 { std::fs::read_to_string(format!("/proc/{pid}/statm")).ok().and_then(|s| s.split(' ').nth(1)?.parse().ok()).unwrap_or(0) };
    let user = format!("Uid:\t{}\t", sandbox::FIRST_UID + slot);
    let used: u64 = match std::fs::read_dir("/proc") {
        Ok(all) if sandbox::is_root() => all
            .flatten()
            .filter_map(|e| e.file_name().to_str()?.parse().ok())
            .filter(|p| std::fs::read_to_string(format!("/proc/{p}/status")).is_ok_and(|s| s.contains(&user)))
            .map(pages)
            .sum(),
        _ => pages(pid),
    };
    used * unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as u64
}

/// Takes the output apart (see `program`).
fn read(text: &[u8], end: End, status: std::process::ExitStatus) -> Result<Outcome, String> {
    let late = match end {
        End::Done => None,
        End::Time => Some(format!("stopped: it ran for more than {} seconds", TIME.as_secs())),
        End::Memory => Some(format!("stopped: it used more than {} MB of memory", MEMORY / 1024 / 1024)),
        End::Output => Some("stopped: it printed too much".to_string()),
    };
    let text = String::from_utf8_lossy(text);
    let Some((compiled, rest)) = text.strip_prefix('\u{1f}').and_then(|t| t.split_once('\n')) else {
        // The compiler itself ran out of something, or the sandbox failed.
        return match late {
            Some(why) => Ok(failed(&why)),
            // (The compiler's stack, or memory, was not enough.)
            None if matches!(status.signal(), Some(libc::SIGABRT | libc::SIGSEGV)) => {
                Ok(failed("the compiler gave up on this program: something in it is too large or nested too deeply"))
            }
            None => Err(format!("no answer from the sandbox ({status})")),
        };
    };
    let compiled: Compiled = serde_json::from_str(compiled).map_err(|e| e.to_string())?;
    let mut outcome = Outcome { compile_error: compiled.error, warnings: compiled.warnings, rust: compiled.rust, ..Default::default() };
    if outcome.compile_error.is_some() {
        return Ok(outcome);
    }
    let answer = rest.rsplit_once("\n\u{1f}").and_then(|(output, json)| Some((output, serde_json::from_str::<Answer>(json.trim_end()).ok()?)));
    match answer {
        Some((output, a)) => {
            outcome.output = output.to_string();
            (outcome.value, outcome.error) = (a.value, a.error);
            (outcome.line, outcome.file, outcome.version) = (a.line, a.file, a.version);
        }
        None => {
            outcome.output = rest.to_string();
            outcome.error = Some(late.unwrap_or_else(|| "stopped: it used too much memory or CPU time, or ended the Erlang VM".to_string()));
        }
    }
    Ok(outcome)
}
