//! Station logos.
//!
//! The layout leans on artwork, so this has to work for the 63% of stations
//! that publish a logo and fail quietly for the rest. Fetched in Rust rather
//! than by the webview on purpose: the page's content policy allows no remote
//! images, so nothing the interface renders can call out to a station's host
//! on its own, and every fetch is cached to disk so it happens once.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use base64::Engine;

/// Logos are decoration; a slow or enormous one is not worth waiting for.
const MAX_BYTES: usize = 512 * 1024;
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(6);

pub struct ArtCache {
    dir: PathBuf,
    /// `None` records a station whose logo is missing or unusable, so a broken
    /// URL is attempted once per session rather than once per scroll.
    memo: Mutex<HashMap<i64, Option<String>>>,
}

impl ArtCache {
    pub fn new(dir: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&dir);
        Self {
            dir,
            memo: Mutex::new(HashMap::new()),
        }
    }

    fn cached_path(&self, station_id: i64) -> PathBuf {
        self.dir.join(format!("{station_id}.txt"))
    }

    pub fn get(&self, station_id: i64, url: Option<&str>) -> Option<String> {
        if let Some(hit) = self.memo.lock().ok()?.get(&station_id) {
            return hit.clone();
        }
        let path = self.cached_path(station_id);
        let result = match std::fs::read_to_string(&path) {
            Ok(data) if data.is_empty() => None,
            Ok(data) => Some(data),
            Err(_) => {
                let fetched = url.and_then(fetch);
                // Write even a miss, so a station with a dead logo is not
                // retried on every launch.
                let _ = std::fs::write(&path, fetched.clone().unwrap_or_default());
                fetched
            }
        };
        if let Ok(mut memo) = self.memo.lock() {
            memo.insert(station_id, result.clone());
        }
        result
    }
}

fn fetch(url: &str) -> Option<String> {
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return None;
    }
    let client = reqwest::blocking::Client::builder()
        .user_agent("Pulse/0.1 (personal music-discovery project; 94666951+Xer0z-gh@users.noreply.github.com)")
        .timeout(TIMEOUT)
        .build()
        .ok()?;
    let response = client.get(url).send().ok()?.error_for_status().ok()?;

    let mime = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_lowercase();
    if !mime.starts_with("image/") {
        return None;
    }
    let bytes = read_logo(response)?;
    let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Some(format!("data:{mime};base64,{encoded}"))
}

fn read_logo(response: impl Read) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    response
        .take((MAX_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.is_empty() || bytes.len() > MAX_BYTES {
        return None;
    }
    Some(bytes)
}

pub fn dir_for(app_data: &Path) -> PathBuf {
    app_data.join("art")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artwork_reader_stops_at_size_limit() {
        let mut source = std::io::Cursor::new(vec![1; MAX_BYTES * 3]);
        assert!(read_logo(&mut source).is_none());
        assert_eq!(source.position(), (MAX_BYTES + 1) as u64);
    }

    #[test]
    fn artwork_reader_preserves_valid_payloads_and_errors() {
        assert_eq!(read_logo(&b"logo"[..]), Some(b"logo".to_vec()));
        assert_eq!(read_logo(&b""[..]), None);
        assert_eq!(read_logo(&vec![1; MAX_BYTES][..]).unwrap().len(), MAX_BYTES);
    }
}
