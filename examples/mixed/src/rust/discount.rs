// Rust in the project (`rust = true`): Potion's pure functions call it
// through `extern rust module discount`.

/// 10% off orders of 10 or more.
pub fn bulk(count: i64, cents: i64) -> i64 {
    if count >= 10 {
        cents - cents / 10
    } else {
        cents
    }
}
