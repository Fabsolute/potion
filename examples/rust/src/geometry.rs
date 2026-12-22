// A Rust module of the project (`rust = true` in potion.toml): its public
// functions can be declared with `extern rust module geometry`.

pub fn hypot(a: f64, b: f64) -> f64 {
    a.hypot(b)
}

pub fn side(area: f64) -> f64 {
    if area < 0.0 {
        panic!("negative area: {area}");
    }
    area.sqrt()
}
