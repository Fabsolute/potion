//! `potion-fmt` — format Potion source files.
//!
//! potion-fmt FILE...        rewrite files in place
//! potion-fmt --check FILE.. exit 1 if any file is not formatted
//! potion-fmt                read stdin, write formatted code to stdout (used by editors)

use std::io::{Read, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("usage: potion-fmt [--check] [FILE...]\n       potion-fmt < in.potion > out.potion");
        return ExitCode::SUCCESS;
    }
    let check = if let Some(pos) = args.iter().position(|a| a == "--check") {
        args.remove(pos);
        true
    } else {
        false
    };
    if args.is_empty() || args == ["-"] {
        let mut src = String::new();
        if let Err(e) = std::io::stdin().read_to_string(&mut src) {
            eprintln!("potion-fmt: cannot read stdin: {e}");
            return ExitCode::from(2);
        }
        return match potion_fmt::format(&src) {
            Ok(out) => {
                if check {
                    return if out == src { ExitCode::SUCCESS } else { ExitCode::from(1) };
                }
                let _ = std::io::stdout().write_all(out.as_bytes());
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("potion-fmt: <stdin>: {e}");
                ExitCode::from(2)
            }
        };
    }
    let mut status = ExitCode::SUCCESS;
    for path in &args {
        let src = match std::fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("potion-fmt: {path}: {e}");
                status = ExitCode::from(2);
                continue;
            }
        };
        match potion_fmt::format(&src) {
            Ok(out) if out == src => {}
            Ok(out) => {
                if check {
                    println!("{path}: not formatted");
                    status = ExitCode::from(1);
                } else if let Err(e) = std::fs::write(path, out) {
                    eprintln!("potion-fmt: {path}: {e}");
                    status = ExitCode::from(2);
                }
            }
            Err(e) => {
                eprintln!("potion-fmt: {path}: {e}");
                status = ExitCode::from(2);
            }
        }
    }
    status
}
