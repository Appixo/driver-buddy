//! Updating Driver Buddy itself from its GitHub releases.
//!
//! A release needs two assets: `DriverBuddy.exe` and `DriverBuddy.exe.sha256` (the release
//! workflow makes both). The new exe is only used when its SHA-256 matches.

use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;

use sha2::{Digest, Sha256};

const LATEST_RELEASE_API: &str = "https://api.github.com/repos/Appixo/driver-buddy/releases/latest";
const EXE_ASSET: &str = "DriverBuddy.exe";
const SHA_ASSET: &str = "DriverBuddy.exe.sha256";

#[derive(Clone, Debug)]
pub struct Release {
    pub version: String,
    pub notes: String,
    pub page: String,
    exe_url: String,
    sha_url: String,
}

impl Release {
    /// An example release for the screenshot scenes; it can't be installed.
    #[doc(hidden)]
    pub fn demo(version: &str, notes: &str) -> Release {
        Release {
            version: version.into(),
            notes: notes.into(),
            page: String::new(),
            exe_url: String::new(),
            sha_url: String::new(),
        }
    }
}

pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// "v1.2.3" or "1.2.3" (anything after a '-' ignored) as comparable numbers.
fn parse_version(v: &str) -> Option<(u64, u64, u64)> {
    let core = v
        .trim()
        .trim_start_matches(['v', 'V'])
        .split(['-', '+'])
        .next()?;
    let mut parts = core.split('.').map(|p| p.parse::<u64>());
    let major = parts.next()?.ok()?;
    let minor = parts.next().unwrap_or(Ok(0)).ok()?;
    let patch = parts.next().unwrap_or(Ok(0)).ok()?;
    Some((major, minor, patch))
}

pub fn is_newer(remote: &str, current: &str) -> bool {
    matches!((parse_version(remote), parse_version(current)), (Some(r), Some(c)) if r > c)
}

fn get(url: &str) -> Result<ureq::http::Response<ureq::Body>, ureq::Error> {
    ureq::get(url)
        .header("User-Agent", &format!("DriverBuddy/{}", current_version()))
        .header("Accept", "application/vnd.github+json")
        .call()
}

/// Asks GitHub for the latest release. Some(release) when it's newer than this version.
pub fn check() -> Result<Option<Release>, String> {
    let mut resp = match get(LATEST_RELEASE_API) {
        Ok(r) => r,
        Err(ureq::Error::StatusCode(404)) => return Ok(None), // no releases published yet
        Err(e) => return Err(format!("Couldn't reach GitHub: {e}")),
    };
    let body = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| e.to_string())?;
    let json: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;

    let tag = json["tag_name"].as_str().unwrap_or_default();
    if !is_newer(tag, current_version()) {
        return Ok(None);
    }
    let asset = |name: &str| {
        json["assets"]
            .as_array()
            .and_then(|a| a.iter().find(|x| x["name"].as_str() == Some(name)))
            .and_then(|x| x["browser_download_url"].as_str())
            .map(str::to_string)
    };
    let (Some(exe_url), Some(sha_url)) = (asset(EXE_ASSET), asset(SHA_ASSET)) else {
        return Err(format!(
            "Release {tag} is missing {EXE_ASSET} or {SHA_ASSET}."
        ));
    };
    Ok(Some(Release {
        version: tag.trim_start_matches(['v', 'V']).to_string(),
        notes: json["body"].as_str().unwrap_or_default().trim().to_string(),
        page: json["html_url"].as_str().unwrap_or_default().to_string(),
        exe_url,
        sha_url,
    }))
}

fn sibling(name: &str) -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Ok(exe.with_file_name(name))
}

/// Where a self-update is, for the update dialog.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    /// 0.0..=1.0 of the download.
    Downloading(f32),
    /// Comparing the download with its published checksum.
    Checking,
    /// Putting the new version in place of this one.
    Installing,
}

/// Downloads and verifies the release, then swaps it in place of the running exe.
/// `progress` hears about each step. Returns the exe to start afterwards.
pub fn apply(release: &Release, progress: impl Fn(Step)) -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let new = sibling("DriverBuddy.update.exe")?;
    let old = sibling("DriverBuddy.old.exe")?;

    let expected = {
        let mut resp =
            get(&release.sha_url).map_err(|e| format!("Couldn't download the checksum: {e}"))?;
        let text = resp
            .body_mut()
            .read_to_string()
            .map_err(|e| e.to_string())?;
        text.split_whitespace()
            .next()
            .unwrap_or_default()
            .to_lowercase()
    };
    if expected.len() != 64 {
        return Err("The release's checksum file doesn't look right.".into());
    }

    let resp = get(&release.exe_url).map_err(|e| format!("Couldn't download the update: {e}"))?;
    let total: f64 = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.0);
    let mut reader = resp.into_body().into_reader();
    let mut file = fs::File::create(&new).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut done = 0f64;
    loop {
        let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        hasher.update(&buf[..n]);
        done += n as f64;
        if total > 0.0 {
            progress(Step::Downloading((done / total) as f32));
        }
    }
    drop(file);

    progress(Step::Checking);
    let actual: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if actual != expected {
        let _ = fs::remove_file(&new);
        return Err("The downloaded update didn't match its checksum, so it wasn't used.".into());
    }

    progress(Step::Installing);
    // Windows lets a running exe be renamed, not overwritten: move it aside, put the new one in its place.
    let _ = fs::remove_file(&old);
    fs::rename(&exe, &old).map_err(|e| format!("Couldn't replace Driver Buddy: {e}"))?;
    if let Err(e) = fs::rename(&new, &exe) {
        let _ = fs::rename(&old, &exe);
        return Err(format!("Couldn't replace Driver Buddy: {e}"));
    }
    Ok(exe)
}

/// Removes the previous version left next to the exe by the last update.
pub fn cleanup_previous() {
    if let Ok(old) = sibling("DriverBuddy.old.exe") {
        let _ = fs::remove_file(old);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        assert!(is_newer("v1.0.1", "1.0.0"));
        assert!(is_newer("1.1.0", "1.0.9"));
        assert!(is_newer("v2.0.0", "1.9.9"));
        assert!(!is_newer("v1.0.0", "1.0.0"));
        assert!(!is_newer("v0.9.0", "1.0.0"));
        assert!(!is_newer("nonsense", "1.0.0"));
        assert!(is_newer("v1.2", "1.1.5"));
    }
}
