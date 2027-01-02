//! A missing, broken or old Erlang or Elixir never passes unseen in CI
//! (`POTION_TEST_NO_SKIP=1`). See `common/mod.rs`.

#[allow(dead_code)]
mod common;

use common::{ask, usable, usable_otp, Found};

#[test]
fn what_ci_has() {
    // Elsewhere these only say whether the other tests are skipped.
    common::have_erlang();
    common::have_elixir();
}

#[test]
fn a_missing_program_skips_or_fails() {
    let missing = ask("potion-no-such-program", &[]);
    assert_eq!(missing, Found::Missing);
    assert_eq!(usable("erl", &missing, false), Ok(false));
    assert_eq!(usable_otp(&missing, false), Ok(false));
    let why = usable_otp(&missing, true).unwrap_err();
    assert!(why.contains("`erl` was not found") && why.contains("POTION_TEST_NO_SKIP"), "{why}");
}

#[test]
fn a_broken_program_fails_everywhere() {
    let broken = ask("sh", &["-c", "echo no boot file >&2; exit 3"]);
    for no_skip in [false, true] {
        let why = usable_otp(&broken, no_skip).unwrap_err();
        assert!(why.contains("does not work") && why.contains("no boot file"), "{why}");
    }
}

#[test]
fn an_old_otp_fails_in_ci() {
    let otp = |release: &str| Found::Says(release.to_string());
    assert_eq!(usable_otp(&otp("28"), false), Ok(true));
    assert!(usable_otp(&otp("28"), true).unwrap_err().contains("need 29 or newer"));
    assert!(usable_otp(&otp(""), true).is_err());
    assert_eq!(usable_otp(&otp("29"), true), Ok(true));
    assert_eq!(usable_otp(&otp("30"), true), Ok(true));
}
