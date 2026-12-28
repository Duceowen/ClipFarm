//! Non-intrusive GitHub release update checker.
//! Checks `Duceowen/ClipFarm` latest release in the background on startup when enabled.
//! Never auto-downloads or modifies the executable; fails silently when offline.
use serde_json::Value;
use std::time::Duration;

pub const GITHUB_LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/Duceowen/ClipFarm/releases/latest";
pub const GITHUB_RELEASES_PAGE: &str =
    "https://github.com/Duceowen/ClipFarm/releases/latest";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInfo {
    pub latest_tag: String,
    pub release_url: String,
    pub title: String,
}

/// Parse a semver tag like `"v0.6.0"`, `"0.6.1"`, or `"v1.2.3-beta"` into `(major, minor, patch)`.
pub fn parse_semver(tag: &str) -> Option<(u32, u32, u32)> {
    let cleaned = tag.trim().trim_start_matches(['v', 'V']);
    let core = cleaned.split(['-', '+']).next()?.trim();
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    Some((major, minor, patch))
}

/// Returns `true` only when `latest` parses as a strictly newer semver than `current`.
pub fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_semver(current), parse_semver(latest)) {
        (Some(cur), Some(lat)) => lat > cur,
        _ => false,
    }
}

/// Parse a GitHub `/releases/latest` JSON payload into `Some(UpdateInfo)` if newer than `current_version`.
pub fn parse_latest_release_json(body: &str, current_version: &str) -> Option<UpdateInfo> {
    let v: Value = serde_json::from_str(body).ok()?;
    if v.get("draft").and_then(|d| d.as_bool()).unwrap_or(false)
        || v.get("prerelease").and_then(|p| p.as_bool()).unwrap_or(false)
    {
        return None;
    }
    let tag = v.get("tag_name").and_then(|t| t.as_str())?.trim().to_string();
    if !is_newer_version(current_version, &tag) {
        return None;
    }
    let release_url = v
        .get("html_url")
        .and_then(|u| u.as_str())
        .filter(|u| u.starts_with("https://github.com/"))
        .unwrap_or(GITHUB_RELEASES_PAGE)
        .to_string();
    let title = v
        .get("name")
        .and_then(|n| n.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("ClipFarm {tag}"));
    Some(UpdateInfo {
        latest_tag: tag,
        release_url,
        title,
    })
}

/// Query GitHub Releases API with a short timeout. Fails silently (`None`) when offline or rate-limited.
pub fn check_latest_release(current_version: &str) -> Option<UpdateInfo> {
    if cfg!(test) {
        return None;
    }
    let cfg = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(4)))
        .build();
    let agent: ureq::Agent = cfg.into();
    let ua = format!("ClipFarm/{current_version}");
    let mut resp = agent
        .get(GITHUB_LATEST_RELEASE_API)
        .header("User-Agent", &ua)
        .header("Accept", "application/vnd.github+json")
        .call()
        .ok()?;
    let body = resp.body_mut().read_to_string().ok()?;
    parse_latest_release_json(&body, current_version)
}
