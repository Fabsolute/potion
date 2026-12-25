//! The web server: the tour's pages, made once at the start,
//! `POST /run`, `POST /compile` for the compiled code, and GitHub's webhook.

use crate::hook::{self, Hook};
use crate::lessons::{self, Tour};
use crate::program::Job;
use crate::runner::{Runner, LONGEST_PROGRAM};
use axum::body::Bytes;
use axum::extract::{ConnectInfo, DefaultBodyLimit, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Runs an address may start in a row; one more comes back every `REFILL`.
const BURST: f64 = 20.0;
const REFILL: Duration = Duration::from_secs(2);

struct Site {
    /// Path => content type and content.
    files: HashMap<String, (&'static str, Bytes)>,
    missing: Bytes,
    runner: Arc<Runner>,
    ip_header: Option<String>,
    hook: Option<Hook>,
    /// How many runs each address has left, and when that was.
    left: Mutex<HashMap<IpAddr, (f64, Instant)>>,
    /// The addresses of the runs that go on or wait, one entry for each.
    now: Mutex<Vec<IpAddr>>,
    /// How many of them an address may have: half of the slots.
    at_once: usize,
}

/// A run in `Site::now`, until it ends.
struct Running(Arc<Site>, IpAddr);

impl Drop for Running {
    fn drop(&mut self) {
        let mut now = self.0.now.lock().unwrap();
        if let Some(i) = now.iter().position(|a| *a == self.1) {
            now.swap_remove(i);
        }
    }
}

const HTML: &str = "text/html; charset=utf-8";

pub async fn serve(address: &str, tour: &Tour, content: &Path, runner: Arc<Runner>, ip_header: Option<String>, hook: Option<Hook>) -> Result<(), String> {
    let mut files = HashMap::new();
    for (path, html) in lessons::pages(tour) {
        files.insert(path, (HTML, Bytes::from(html)));
    }
    for (name, kind) in [("style.css", "text/css; charset=utf-8"), ("app.js", "text/javascript; charset=utf-8"), ("favicon.svg", "image/svg+xml")] {
        let file = content.join("web").join(name);
        let bytes = std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        files.insert(format!("/{name}"), (kind, Bytes::from(bytes)));
    }
    let at_once = (runner.slots as usize / 2).max(1);
    let site = Arc::new(Site { files, missing: lessons::missing().into(), runner, ip_header, hook, left: Mutex::default(), now: Mutex::default(), at_once });
    let app = axum::Router::new()
        .route("/run", post(|s: State<Arc<Site>>, c: ConnectInfo<SocketAddr>, h: HeaderMap, b: String| program(s, c, h, b, Job::Run)))
        .route("/compile", post(|s: State<Arc<Site>>, c: ConnectInfo<SocketAddr>, h: HeaderMap, b: String| program(s, c, h, b, Job::Show)))
        .route("/health", get(health))
        .route("/hooks/github", post(github).layer(DefaultBodyLimit::max(hook::LONGEST)))
        .fallback(get(page))
        .layer(DefaultBodyLimit::max(LONGEST_PROGRAM))
        .with_state(site);
    let listener = tokio::net::TcpListener::bind(address).await.map_err(|e| format!("{address}: {e}"))?;
    println!("the tour is on http://{}", listener.local_addr().map_err(|e| e.to_string())?);
    axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).with_graceful_shutdown(stopped()).await.map_err(|e| e.to_string())
}

/// Ctrl-C, or `docker stop`.
async fn stopped() {
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("signals");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = terminate.recv() => {}
    }
}

async fn page(State(site): State<Arc<Site>>, uri: Uri) -> Response {
    let path = uri.path();
    let path = if path.len() > 1 { path.trim_end_matches('/') } else { path };
    let (status, kind, body) = match site.files.get(path) {
        Some((kind, body)) => (StatusCode::OK, *kind, body.clone()),
        None => (StatusCode::NOT_FOUND, HTML, site.missing.clone()),
    };
    let headers = [
        (header::CONTENT_TYPE, kind),
        (header::CACHE_CONTROL, "public, max-age=300"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "same-origin"),
        (header::CONTENT_SECURITY_POLICY, "default-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"),
    ];
    (status, headers, body).into_response()
}

async fn health(State(site): State<Arc<Site>>) -> Response {
    match site.runner.healthy() {
        true => "ok".into_response(),
        false => (StatusCode::SERVICE_UNAVAILABLE, "every slot is out of use").into_response(),
    }
}

async fn github(State(site): State<Arc<Site>>, headers: HeaderMap, body: Bytes) -> StatusCode {
    site.hook.as_ref().map_or(StatusCode::NOT_FOUND, |hook| hook.receive(&headers, &body))
}

async fn program(State(site): State<Arc<Site>>, ConnectInfo(from): ConnectInfo<SocketAddr>, headers: HeaderMap, body: String, job: Job) -> Response {
    let say = |status: StatusCode, text: &'static str| (status, text).into_response();
    // Only the tour's own pages (a browser lets other sites send plain text).
    if headers.get("x-tour") != Some(&HeaderValue::from_static("1")) {
        return say(StatusCode::FORBIDDEN, "programs are run from the tour's pages");
    }
    let address = site
        .ip_header
        .as_ref()
        .and_then(|name| headers.get(name)?.to_str().ok()?.trim().parse().ok())
        .unwrap_or(from.ip());
    let address = visitor(address);
    let Some(running) = Running::start(&site, address) else {
        return say(StatusCode::TOO_MANY_REQUESTS, "Your other programs are still running. Wait until one ends and try again.");
    };
    if !site.may_run(address) {
        return say(StatusCode::TOO_MANY_REQUESTS, "That was a lot of runs. Wait a few seconds and try again.");
    }
    match site.runner.run(body, job, running).await {
        Ok(outcome) => ([(header::CACHE_CONTROL, "no-store")], axum::Json(outcome)).into_response(),
        Err(_) => say(StatusCode::SERVICE_UNAVAILABLE, "The server is busy. Try again in a moment."),
    }
}

/// The address that counts: an IPv6 visitor has a whole /64.
fn visitor(address: IpAddr) -> IpAddr {
    match address {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6((u128::from(v6) & !(u64::MAX as u128)).into()),
        },
        v4 => v4,
    }
}

impl Running {
    /// One address cannot have every slot.
    fn start(site: &Arc<Site>, address: IpAddr) -> Option<Running> {
        let mut now = site.now.lock().unwrap();
        if now.iter().filter(|a| **a == address).count() >= site.at_once {
            return None;
        }
        now.push(address);
        Some(Running(site.clone(), address))
    }
}

impl Site {
    fn may_run(&self, address: IpAddr) -> bool {
        let now = Instant::now();
        let refilled = |left: f64, at: Instant| (left + now.duration_since(at).as_secs_f64() / REFILL.as_secs_f64()).min(BURST);
        let mut all = self.left.lock().unwrap();
        if all.len() > 10_000 {
            all.retain(|_, (left, at)| refilled(*left, *at) < BURST);
        }
        let entry = all.entry(address).or_insert((BURST, now));
        *entry = (refilled(entry.0, entry.1), now);
        if entry.0 < 1.0 {
            return false;
        }
        entry.0 -= 1.0;
        true
    }
}
