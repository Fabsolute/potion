//! How long each step of a compile takes, for who makes the compiler faster:
//! `POTION_TIMES=1 potion build` writes them to the error output.

use std::cell::RefCell;
use std::time::{Duration, Instant};

pub const VARIABLE: &str = "POTION_TIMES";

#[derive(Default)]
struct Times {
    steps: Vec<(&'static str, Duration)>,
    now: Option<(&'static str, Instant)>,
}

thread_local! {
    static TIMES: RefCell<Option<Times>> = const { RefCell::new(None) };
}

/// Measures the steps of this thread from here on, if the variable is set.
pub fn start() {
    if std::env::var_os(VARIABLE).is_some_and(|v| !v.is_empty() && v != "0") {
        TIMES.with(|t| *t.borrow_mut() = Some(Times::default()));
    }
}

/// What comes now is `step`, until the next one. (A step may come several
/// times: its times are added.)
pub fn step(step: &'static str) {
    TIMES.with(|t| {
        if let Some(t) = t.borrow_mut().as_mut() {
            t.end();
            t.now = Some((step, Instant::now()));
        }
    });
}

impl Times {
    fn end(&mut self) {
        let Some((step, since)) = self.now.take() else { return };
        match self.steps.iter_mut().find(|(s, _)| *s == step) {
            Some((_, d)) => *d += since.elapsed(),
            None => self.steps.push((step, since.elapsed())),
        }
    }
}

/// Writes the steps' times, if they were measured.
pub fn report() {
    let Some(mut times) = TIMES.with(|t| t.borrow_mut().take()) else { return };
    times.end();
    let all: Duration = times.steps.iter().map(|(_, d)| *d).sum();
    for (step, d) in times.steps.into_iter().chain([("all", all)]) {
        eprintln!("{:>9.1} ms  {step}", d.as_secs_f64() * 1000.0);
    }
}
