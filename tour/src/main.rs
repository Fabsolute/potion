//! The Potion language tour: `potion-tour serve` is the whole site.
//! See README.md.

mod front;
mod hook;
mod lessons;
mod parts;
mod program;
mod runner;
mod sandbox;
mod server;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "usage:
  potion-tour prepare          compile Potion's lib for the runs (once, after building)
  potion-tour serve            serve the tour
  potion-tour check [--write]  run every lesson and compare with its output.txt
                               (--write: write output.txt instead)
  potion-tour health           does the server at TOUR_ADDRESS run programs?
  potion-tour front            for server.sh: reads a Caddy's running
                               configuration and the tour's site, and gives the
                               two as one; nothing if it is there already

environment:
  TOUR_ADDRESS   where to listen (127.0.0.1:8080)
  TOUR_SLOTS     programs that run at the same time (the machine's cores)
  TOUR_CONTENT   the folder with tour.toml, lessons/ and web/ (.)
  TOUR_EBIN      the folder `prepare` fills (target/ebin)
  TOUR_IP_HEADER the header in which a proxy gives the visitor's address,
                 such as X-Real-IP; without it, the connection's address
  TOUR_WEBHOOK_SECRET, TOUR_BRANCH, TOUR_UPDATE_REQUEST
                 GitHub's webhook: its secret (none: no webhook), the branch
                 it is for (main), and the file that asks for an update
  ERLANG         Erlang's folder (/usr/local/lib/erlang)";

fn setting(name: &str, default: &str) -> String {
    std::env::var(name).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| default.to_string())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let content = PathBuf::from(setting("TOUR_CONTENT", "."));
    let ebin = std::path::absolute(setting("TOUR_EBIN", "target/ebin")).unwrap_or_default();
    let slot = |s: &str| s.parse::<u32>().map_err(|e| e.to_string());
    let result = match args.as_slice() {
        ["prepare"] => program::prepare(&ebin),
        ["serve"] => serve(&content, ebin),
        ["check"] => check(&content, ebin, false),
        ["check", "--write"] => check(&content, ebin, true),
        ["health"] => health(),
        ["front"] => front(),
        // The server starts these itself.
        ["sandbox", s, ebin] => slot(s).and_then(|s| program::run(s, Path::new(ebin), program::Job::Run)),
        ["sandbox", s, ebin, "show"] => slot(s).and_then(|s| program::run(s, Path::new(ebin), program::Job::Show)),
        ["reap", s] => slot(s).and_then(sandbox::reap),
        _ => Err(USAGE.to_string()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn runner(ebin: PathBuf) -> Result<std::sync::Arc<runner::Runner>, String> {
    if !ebin.join("tour_run.beam").is_file() {
        return Err(format!("{} is empty: run `potion-tour prepare` first", ebin.display()));
    }
    if !sandbox::is_root() {
        eprintln!("warning: not started as root, so programs run as this user. Fine on your own machine, not for a public server.");
    }
    if !sandbox::has_landlock() {
        eprintln!("warning: this kernel has no Landlock, so programs can read this machine's public files.");
    }
    let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
    let slots = setting("TOUR_SLOTS", &cores.to_string()).parse::<u32>().ok().filter(|n| (1..=64).contains(n)).ok_or("TOUR_SLOTS is a number from 1 to 64")?;
    Ok(runner::Runner::new(ebin, slots))
}

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Runtime::new().map_err(|e| e.to_string())
}

fn serve(content: &Path, ebin: PathBuf) -> Result<(), String> {
    let tour = lessons::Tour::load(content)?;
    let runner = runner(ebin)?;
    let header = Some(setting("TOUR_IP_HEADER", "")).filter(|h| !h.is_empty());
    let hook = Some(setting("TOUR_WEBHOOK_SECRET", "")).filter(|s| !s.is_empty()).map(|secret| hook::Hook {
        secret,
        branch: setting("TOUR_BRANCH", "main"),
        request: setting("TOUR_UPDATE_REQUEST", "/updates/requested").into(),
    });
    runtime()?.block_on(server::serve(&address(), &tour, content, runner, header, hook))
}

fn address() -> String {
    setting("TOUR_ADDRESS", "127.0.0.1:8080")
}

/// For the container's health check: its image has no curl.
fn health() -> Result<(), String> {
    use std::io::{Read, Write};
    let ask = || -> std::io::Result<String> {
        let mut server = std::net::TcpStream::connect(address().replace("0.0.0.0", "127.0.0.1"))?;
        server.set_read_timeout(Some(std::time::Duration::from_secs(4)))?;
        server.write_all(b"GET /health HTTP/1.1\r\nHost: tour\r\nConnection: close\r\n\r\n")?;
        let mut answer = String::new();
        server.read_to_string(&mut answer)?;
        Ok(answer)
    };
    let answer = ask().map_err(|e| e.to_string())?;
    match answer.starts_with("HTTP/1.1 200 ") {
        true => Ok(()),
        false => Err(answer),
    }
}

fn front() -> Result<(), String> {
    let input = std::io::read_to_string(std::io::stdin()).map_err(|e| e.to_string())?;
    if let Some(new) = front::front(&input)? {
        println!("{new}");
    }
    Ok(())
}

/// Every lesson's program does what the page says it does.
fn check(content: &Path, ebin: PathBuf, write: bool) -> Result<(), String> {
    let tour = lessons::Tour::load(content)?;
    let runner = runner(ebin)?;
    let wrong = runtime()?.block_on(async {
        let jobs: Vec<_> = tour
            .lessons()
            .map(|l| {
                let (runner, code) = (runner.clone(), l.code.clone());
                // Many at once: they wait for each other's slots.
                (l, tokio::spawn(async move {
                    // A busy machine may need more than a run's time: tries again.
                    let mut tries = 3;
                    loop {
                        if let Ok(outcome) = runner.run(code.clone(), program::Job::Run, ()).await {
                            tries -= 1;
                            let too_slow = outcome.error.as_deref().is_some_and(|e| e.starts_with("stopped: it ran for more than"));
                            if !too_slow || tries == 0 {
                                return outcome;
                            }
                        }
                    }
                }))
            })
            .collect();
        let mut wrong = 0;
        // No lesson ends in an error, but readers' programs do.
        let failing = "module Main {\n    function f(n: int): int -> 1 / n;\n    export function main(): int -> f(0);\n}\n";
        let shown = loop {
            if let Ok(outcome) = runner.run(failing.to_string(), program::Job::Run, ()).await {
                break outcome;
            }
        };
        if !(shown.error.as_deref() == Some("badarith") && shown.line == Some(2)) {
            wrong += 1;
            eprintln!("a program that divides by zero does not give its error: {shown:?}");
        }
        for (l, job) in jobs {
            let shown = lessons::as_text(&job.await.unwrap());
            if write {
                std::fs::write(l.dir.join("output.txt"), &shown).unwrap();
            } else if shown != l.output {
                wrong += 1;
                eprintln!("{}: output.txt is not what the program does now:\n--- output.txt\n{}--- now\n{shown}", l.path, l.output);
            }
        }
        wrong
    });
    match wrong {
        0 => {
            println!("{} lessons, all as written", tour.lessons().count());
            Ok(())
        }
        n => Err(format!("{n} programs differ")),
    }
}
