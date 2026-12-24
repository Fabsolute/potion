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

// A list<float> is a Vec<f64> in Rust, both ways.
pub fn centered(xs: Vec<f64>) -> Vec<f64> {
    let mean = xs.iter().sum::<f64>() / xs.len().max(1) as f64;
    xs.into_iter().map(|x| x - mean).collect()
}

// A string is a String in Rust (bytes are a Vec<u8>).
pub fn label(name: String, x: f64) -> String {
    format!("{} = {x:.2}", name.to_uppercase())
}
