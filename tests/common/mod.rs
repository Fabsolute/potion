//! What the tests need from the machine: Erlang/OTP, Elixir and Mix. A test
//! that runs programs is skipped (with a message) where they are missing;
//! with `POTION_TEST_NO_SKIP=1`, as in CI, it fails instead.

use std::io::Write;
use std::process::Command;
use std::sync::OnceLock;

/// The oldest OTP that runs Potion's programs (README, "Install").
pub const OLDEST_OTP: u32 = 29;

/// Whether nothing may be skipped here.
pub fn no_skip() -> bool {
    std::env::var("POTION_TEST_NO_SKIP").is_ok_and(|v| !v.is_empty() && v != "0")
}

/// What a program said, or why there is no answer.
#[derive(Clone, Debug, PartialEq)]
pub enum Found {
    Missing,
    /// It is there and does not work.
    Broken(String),
    Says(String),
}

/// Runs a program for what it prints.
pub fn ask(program: &str, args: &[&str]) -> Found {
    match Command::new(program).args(args).output() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Found::Missing,
        Err(e) => Found::Broken(e.to_string()),
        Ok(o) if !o.status.success() => Found::Broken(format!("{}: {}", o.status, String::from_utf8_lossy(&o.stderr).trim())),
        Ok(o) => Found::Says(String::from_utf8_lossy(&o.stdout).trim().to_string()),
    }
}

/// Whether a test that needs `name` runs (`false`: it is skipped), or why it
/// fails. A program that is there and broken is a failure everywhere.
pub fn usable(name: &str, found: &Found, no_skip: bool) -> Result<bool, String> {
    match found {
        Found::Says(_) => Ok(true),
        Found::Broken(why) => Err(format!("`{name}` is installed and does not work: {why}")),
        Found::Missing if no_skip => Err(format!("`{name}` was not found, and POTION_TEST_NO_SKIP is set: no test may be skipped")),
        Found::Missing => Ok(false),
    }
}

/// [`usable`] for Erlang, whose answer is its release: CI also refuses one
/// that is too old.
pub fn usable_otp(found: &Found, no_skip: bool) -> Result<bool, String> {
    let ok = usable("erl", found, no_skip)?;
    if let (true, Found::Says(release)) = (no_skip, found) {
        if release.parse::<u32>().unwrap_or(0) < OLDEST_OTP {
            return Err(format!("Erlang/OTP {release:?} was found; the tests need {OLDEST_OTP} or newer"));
        }
    }
    Ok(ok)
}

/// Asked once for each test program.
pub fn have_erlang() -> bool {
    static OTP: OnceLock<Result<bool, String>> = OnceLock::new();
    let script = "io:put_chars(erlang:system_info(otp_release)), halt().";
    OTP.get_or_init(|| usable_otp(&ask("erl", &["-noshell", "-eval", script]), no_skip())).clone().unwrap_or_else(|why| panic!("{why}"))
}

/// Elixir and its Mix.
pub fn have_elixir() -> bool {
    static ELIXIR: OnceLock<Result<bool, String>> = OnceLock::new();
    ELIXIR
        .get_or_init(|| Ok(usable("elixir", &ask("elixir", &["--version"]), no_skip())? && usable("mix", &ask("mix", &["--version"]), no_skip())?))
        .clone()
        .unwrap_or_else(|why| panic!("{why}"))
}

/// Adds text to `name` in the folder `POTION_TEST_LOGS`, where CI keeps what
/// the programs of a test said. Nothing without that variable.
pub fn keep_log(name: &str, text: &str) {
    let Some(dir) = std::env::var_os("POTION_TEST_LOGS").filter(|d| !d.is_empty()) else { return };
    let dir = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(dir.join(name)).unwrap();
    file.write_all(text.as_bytes()).unwrap();
}
