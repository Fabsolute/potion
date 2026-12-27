//! `POST /hooks/github`: GitHub says that the tour's branch has moved.
//!
//! The server cannot update itself. It checks that the message is GitHub's
//! and leaves an empty file, for which the machine outside the container
//! waits (`server.sh`). Nothing from the message gets there.

use axum::http::{HeaderMap, StatusCode};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::io::ErrorKind;
use std::path::PathBuf;

/// What GitHub sends for a push can be long: it lists the commits.
pub const LONGEST: usize = 2 * 1024 * 1024;

/// The tour's repository: its first address, and those it is moving to.
const REPOSITORIES: [&str; 3] = ["Fabsolute/potion", "potion-language/potion", "potion-language/tour"];

pub struct Hook {
    pub secret: String,
    pub branch: String,
    /// The file that asks for an update.
    pub request: PathBuf,
}

impl Hook {
    /// 202: an update is asked for. 204: GitHub's message, but no reason to update.
    pub fn receive(&self, headers: &HeaderMap, body: &[u8]) -> StatusCode {
        let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
        if !header("x-hub-signature-256").is_some_and(|s| self.signed(s, body)) {
            return StatusCode::FORBIDDEN;
        }
        if header("x-github-event") != Some("push") {
            return StatusCode::NO_CONTENT;
        }
        let Ok(push) = serde_json::from_slice::<serde_json::Value>(body) else {
            return StatusCode::BAD_REQUEST;
        };
        let ours = push["repository"]["full_name"].as_str().is_some_and(|name| REPOSITORIES.contains(&name));
        if !ours || push["ref"] != format!("refs/heads/{}", self.branch) || push["deleted"] == true {
            return StatusCode::NO_CONTENT;
        }
        // (Already there: several pushes make one update.)
        match std::fs::File::create_new(&self.request) {
            Err(e) if e.kind() != ErrorKind::AlreadyExists => {
                eprintln!("{}: {e}", self.request.display());
                StatusCode::INTERNAL_SERVER_ERROR
            }
            _ => StatusCode::ACCEPTED,
        }
    }

    fn signed(&self, signature: &str, body: &[u8]) -> bool {
        let Some(hex) = signature.strip_prefix("sha256=").filter(|h| h.len() == 64 && h.is_ascii()) else { return false };
        let Ok(bytes) = (0..32).map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16)).collect::<Result<Vec<_>, _>>() else { return false };
        let mut mac = Hmac::<Sha256>::new_from_slice(self.secret.as_bytes()).expect("any length will do");
        mac.update(body);
        mac.verify_slice(&bytes).is_ok()
    }
}
