//! YouTube Studio upload backend:
//! - Zero-setup metadata formatting & clipboard bundle
//! - OAuth 2.0 Desktop loopback sign-in (std::net::TcpListener + ureq)
//! - Resumable video upload (videos.insert, 8 MiB chunks) + custom thumbnail (thumbnails.set)

use rand::Rng;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

pub const YOUTUBE_STUDIO_UPLOAD_URL: &str = "https://studio.youtube.com/channel/UC/videos/upload";
pub const GOOGLE_CLOUD_YOUTUBE_API_URL: &str =
    "https://console.cloud.google.com/apis/library/youtube.googleapis.com";
pub const OAUTH_AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
pub const OAUTH_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
pub const YOUTUBE_CHANNELS_URL: &str =
    "https://www.googleapis.com/youtube/v3/channels?part=snippet&mine=true";
pub const YOUTUBE_UPLOAD_URL: &str =
    "https://www.googleapis.com/upload/youtube/v3/videos?uploadType=resumable&part=snippet,status";
pub const YOUTUBE_THUMBNAIL_URL: &str =
    "https://www.googleapis.com/upload/youtube/v3/thumbnails/set";

/// 8 MiB chunk size (exact multiple of 256 KiB as required by YouTube resumable uploads).
pub const UPLOAD_CHUNK_BYTES: usize = 8 * 1024 * 1024;
pub const YOUTUBE_TAGS_MAX_CHARS: usize = 500;
pub const YOUTUBE_TITLE_MAX_CHARS: usize = 100;

pub const YOUTUBE_CATEGORIES: &[(&str, &str)] = &[
    ("20", "Gaming"),
    ("24", "Entertainment"),
    ("22", "People & Blogs"),
    ("23", "Comedy"),
    ("10", "Music"),
    ("28", "Science & Technology"),
    ("1", "Film & Animation"),
    ("17", "Sports"),
    ("27", "Education"),
];

pub const YOUTUBE_PRIVACIES: &[(&str, &str)] = &[
    ("private", "Private (recommended — review in Studio first)"),
    ("unlisted", "Unlisted"),
    ("public", "Public"),
];

#[derive(Debug, Clone, Default)]
pub struct UploadMetadata {
    pub title: String,
    pub description: String,
    pub tags_csv: String,
    pub category_id: String,
    pub privacy_status: String,
    pub is_short: bool,
    pub music_credit: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthCallback {
    pub code: Option<String>,
    pub state: Option<String>,
    pub error: Option<String>,
    pub error_description: Option<String>,
}

#[derive(Debug, Clone)]
pub struct OAuthSignInResult {
    pub refresh_token: String,
    pub channel_name: String,
}

#[derive(Debug, Clone)]
pub struct UploadProgress {
    pub bytes_sent: u64,
    pub total_bytes: u64,
    pub speed_bps: f64,
    pub stage: String,
}

#[derive(Debug, Clone)]
pub struct UploadSuccess {
    pub video_id: String,
    pub studio_url: String,
    pub watch_url: String,
    pub privacy_status: String,
    pub thumbnail_uploaded: bool,
    pub thumbnail_warning: Option<String>,
}

/// Open a URL in the user's default browser without shell metacharacter corruption.
pub fn open_url_in_browser(url: &str) {
    // Unit tests click the YouTube UI headlessly. Launching a browser from those
    // clicks can leave a child process holding the test harness output pipe,
    // which makes `cargo test` hang on Windows CI.
    if cfg!(test) {
        let _ = url;
        return;
    }
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = Command::new("rundll32")
            .creation_flags(CREATE_NO_WINDOW)
            .args(["url.dll,FileProtocolHandler", url])
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("xdg-open").arg(url).spawn();
    }
}

/// Auto-detect a matching saved thumbnail next to a compiled video (e.g. `<stem>_thumb.jpg`).
pub fn detect_matching_thumbnail(video_path: &Path) -> Option<PathBuf> {
    let parent = video_path.parent()?;
    let stem = video_path.file_stem()?.to_str()?;
    let candidates = [
        parent.join(format!("{stem}_thumb.jpg")),
        parent.join(format!("{stem}_thumb.jpeg")),
        parent.join(format!("{stem}_thumb.png")),
        parent.join(format!("{stem}.jpg")),
        parent.join(format!("{stem}.png")),
    ];
    candidates.into_iter().find(|p| p.is_file())
}

/// Suggest a clean default video title from a filename stem.
pub fn default_title_from_path(video_path: &Path) -> String {
    let raw = video_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Untitled Video");
    let cleaned = raw.replace(['_', '-'], " ");
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_chars(&collapsed, YOUTUBE_TITLE_MAX_CHARS)
}

pub fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

/// Calculate YouTube's tag character count (tags with spaces are counted as quoted, plus commas).
pub fn youtube_tags_char_count(tags: &[String]) -> usize {
    let mut total = 0usize;
    for (idx, tag) in tags.iter().enumerate() {
        if idx > 0 {
            total += 1; // comma
        }
        let len = tag.chars().count();
        if tag.contains(' ') {
            total += len + 2; // quotes
        } else {
            total += len;
        }
    }
    total
}

/// Parse comma/semicolon-separated tags, optionally add "Shorts", deduplicate, and clamp to 500 chars.
pub fn parse_and_clamp_tags(csv: &str, is_short: bool) -> (Vec<String>, usize) {
    let mut raw: Vec<String> = csv
        .split([',', ';', '\n'])
        .map(|s| s.trim().trim_start_matches('#').trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    if is_short {
        let has_shorts = raw.iter().any(|t| t.eq_ignore_ascii_case("shorts"));
        if !has_shorts {
            raw.push("Shorts".to_string());
        }
    }

    let mut seen = HashSet::new();
    let mut clamped = Vec::new();
    let mut used = 0usize;

    for tag in raw {
        let key = tag.to_ascii_lowercase();
        if !seen.insert(key) {
            continue;
        }
        let extra = (if clamped.is_empty() { 0 } else { 1 })
            + tag.chars().count()
            + if tag.contains(' ') { 2 } else { 0 };
        if used + extra > YOUTUBE_TAGS_MAX_CHARS {
            continue;
        }
        used += extra;
        clamped.push(tag);
    }

    (clamped, used)
}

/// Count raw tag characters before clamping (for live UI feedback).
pub fn raw_tags_char_count(csv: &str, is_short: bool) -> usize {
    let mut seen = HashSet::new();
    let mut tags = Vec::new();
    for s in csv.split([',', ';', '\n']) {
        let t = s.trim().trim_start_matches('#').trim().to_string();
        if !t.is_empty() && seen.insert(t.to_ascii_lowercase()) {
            tags.push(t);
        }
    }
    if is_short && !tags.iter().any(|t| t.eq_ignore_ascii_case("shorts")) {
        tags.push("Shorts".to_string());
    }
    youtube_tags_char_count(&tags)
}

/// Build the final description with optional music credit and #Shorts tag.
pub fn format_description(description: &str, music_credit: &str, is_short: bool, title: &str) -> String {
    let mut out = description.trim().to_string();
    let credit = music_credit.trim();
    if !credit.is_empty() && !out.contains(credit) {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(credit);
    }
    if is_short {
        let has_tag = title.to_ascii_lowercase().contains("#shorts")
            || out.to_ascii_lowercase().contains("#shorts");
        if !has_tag {
            if !out.is_empty() {
                out.push_str("\n\n");
            }
            out.push_str("#Shorts");
        }
    }
    out
}

/// Build the YouTube Data API v3 `videos.insert` metadata JSON body.
pub fn build_video_metadata_json(meta: &UploadMetadata) -> Value {
    let title_trimmed = meta.title.trim();
    let title = if title_trimmed.is_empty() {
        "Untitled Video".to_string()
    } else {
        truncate_chars(title_trimmed, YOUTUBE_TITLE_MAX_CHARS)
    };

    let description = format_description(&meta.description, &meta.music_credit, meta.is_short, &title);
    let (tags, _) = parse_and_clamp_tags(&meta.tags_csv, meta.is_short);

    let category_id = {
        let c = meta.category_id.trim();
        if !c.is_empty() && c.chars().all(|ch| ch.is_ascii_digit()) {
            c.to_string()
        } else {
            "20".to_string()
        }
    };

    let privacy = match meta.privacy_status.trim().to_ascii_lowercase().as_str() {
        "public" => "public",
        "unlisted" => "unlisted",
        _ => "private",
    };

    json!({
        "snippet": {
            "title": title,
            "description": description,
            "tags": tags,
            "categoryId": category_id,
        },
        "status": {
            "privacyStatus": privacy,
            "selfDeclaredMadeForKids": false,
        }
    })
}

/// Build a clean clipboard bundle for the Zero-Setup Fast Path.
pub fn format_clipboard_bundle(meta: &UploadMetadata) -> String {
    let title = if meta.title.trim().is_empty() {
        "Untitled Video".to_string()
    } else {
        truncate_chars(meta.title.trim(), YOUTUBE_TITLE_MAX_CHARS)
    };
    let description = format_description(&meta.description, &meta.music_credit, meta.is_short, &title);
    let (tags, _) = parse_and_clamp_tags(&meta.tags_csv, meta.is_short);

    let mut out = format!("TITLE:\n{title}\n");
    if !description.is_empty() {
        out.push_str(&format!("\nDESCRIPTION:\n{description}\n"));
    }
    if !tags.is_empty() {
        out.push_str(&format!("\nTAGS:\n{}\n", tags.join(", ")));
    }
    out
}

/// Format the HTTP `Content-Range` header for a resumable upload chunk.
pub fn format_content_range(start: u64, end_inclusive: u64, total: u64) -> String {
    format!("bytes {start}-{end_inclusive}/{total}")
}

/// Parse the `Range` header of a `308 Resume Incomplete` response
/// (e.g. `bytes=0-8388607`) and return the next byte offset to send from
/// (the stored end byte + 1). Returns `None` when the header is missing or malformed.
pub fn parse_resume_range_next_offset(range_header: &str) -> Option<u64> {
    let value = range_header.trim();
    let value = value
        .strip_prefix("bytes=")
        .or_else(|| value.strip_prefix("bytes "))
        .unwrap_or(value)
        .trim();
    let (_start, end) = value.split_once('-')?;
    let end: u64 = end.trim().parse().ok()?;
    end.checked_add(1)
}

/// Percent-encode a string for URL query parameters or form bodies.
pub fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                out.push_str(&format!("%{:02X}", b));
            }
        }
    }
    out
}

/// Percent-decode a URL query parameter value (`+` becomes space).
pub fn url_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((h << 4) | l);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Parse an HTTP request line or full HTTP request from Google's OAuth loopback callback.
pub fn parse_oauth_callback_request(http_request: &str) -> OAuthCallback {
    let mut cb = OAuthCallback {
        code: None,
        state: None,
        error: None,
        error_description: None,
    };
    let first_line = http_request.lines().next().unwrap_or("");
    let target = first_line.split_whitespace().nth(1).unwrap_or("");
    let query = match target.split_once('?') {
        Some((_, q)) => q,
        None => return cb,
    };
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (url_decode(k), url_decode(v)),
            None => (url_decode(pair), String::new()),
        };
        match k.as_str() {
            "code" => cb.code = Some(v),
            "state" => cb.state = Some(v),
            "error" => cb.error = Some(v),
            "error_description" => cb.error_description = Some(v),
            _ => {}
        }
    }
    cb
}

fn http_agent(timeout_secs: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(timeout_secs)))
        .http_status_as_error(false)
        // YouTube resumable uploads answer intermediate chunk PUTs with
        // "308 Resume Incomplete" and NO Location header. ureq treats 308 as a
        // redirect by default and fails with "protocol: missing a location header".
        // Never follow redirects: hand every 3xx back to the caller as a response.
        .max_redirects(0)
        .user_agent("ClipFarm-Studio/0.2")
        .build()
        .into()
}

fn random_state_token() -> String {
    let mut rng = rand::thread_rng();
    let mut bytes = [0u8; 16];
    rng.fill(&mut bytes);
    let mut s = String::with_capacity(32);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

fn oauth_html_page(ok: bool, headline: &str, detail: &str) -> String {
    let accent = if ok { "#34D399" } else { "#F87171" };
    format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>ClipFarm YouTube Connect</title><style>body{{margin:0;background:#0E1117;color:#E6ECF5;font-family:system-ui,-apple-system,sans-serif;display:flex;align-items:center;justify-content:center;min-height:100vh;}}.card{{background:#171C26;border:1px solid #2A3244;border-radius:14px;padding:32px 36px;max-width:460px;text-align:center;box-shadow:0 16px 40px rgba(0,0,0,0.45);}}.brand{{color:#FF7A1A;font-weight:800;letter-spacing:1.5px;font-size:13px;margin-bottom:10px;}}h1{{margin:0 0 10px 0;color:{accent};font-size:22px;}}p{{margin:0;color:#8B95A7;line-height:1.5;font-size:14px;}}</style></head><body><div class=\"card\"><div class=\"brand\">CLIPFARM STUDIO</div><h1>{headline}</h1><p>{detail}</p></div></body></html>"
    )
}

/// Run the Google OAuth 2.0 Desktop loopback sign-in flow and return refresh token + channel name.
pub fn run_oauth_sign_in(
    client_id: &str,
    client_secret: &str,
    cancel: Arc<AtomicBool>,
) -> Result<OAuthSignInResult, String> {
    let client_id = client_id.trim();
    let client_secret = client_secret.trim();
    if client_id.is_empty() || client_secret.is_empty() {
        return Err("Enter both your Google OAuth Client ID and Client Secret first.".to_string());
    }

    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("Could not start local OAuth callback listener: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("Could not read local callback port: {e}"))?
        .port();
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("Could not configure OAuth listener: {e}"))?;

    let state = random_state_token();
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");
    let scope = "https://www.googleapis.com/auth/youtube.upload https://www.googleapis.com/auth/youtube.readonly";

    let auth_url = format!(
        "{OAUTH_AUTH_URL}?client_id={}&redirect_uri={}&response_type=code&scope={}&access_type=offline&prompt=consent&state={}",
        url_encode(client_id),
        url_encode(&redirect_uri),
        url_encode(scope),
        url_encode(&state),
    );

    open_url_in_browser(&auth_url);

    let deadline = Instant::now() + Duration::from_secs(180);
    let mut stream = loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Google sign-in cancelled.".to_string());
        }
        if Instant::now() >= deadline {
            return Err("Timed out waiting for Google sign-in in your browser (3 minutes).".to_string());
        }
        match listener.accept() {
            Ok((s, _)) => break s,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(80));
            }
            Err(e) => return Err(format!("OAuth callback accept failed: {e}")),
        }
    };

    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buf = [0u8; 4096];
    let n = stream.read(&mut buf).unwrap_or(0);
    let req = String::from_utf8_lossy(&buf[..n]);
    let cb = parse_oauth_callback_request(&req);

    let (ok, html, result_code) = if let Some(err) = cb.error {
        let desc = cb.error_description.unwrap_or_default();
        let msg = if desc.is_empty() {
            format!("Google returned OAuth error: {err}")
        } else {
            format!("Google returned OAuth error: {err} ({desc})")
        };
        (
            false,
            oauth_html_page(false, "Sign-In Cancelled or Denied", "You can close this tab and try again in ClipFarm."),
            Err(msg),
        )
    } else if cb.state.as_deref() != Some(state.as_str()) {
        (
            false,
            oauth_html_page(false, "Security Check Failed", "OAuth state mismatch. Please close this tab and retry in ClipFarm."),
            Err("OAuth state mismatch — please try signing in again.".to_string()),
        )
    } else if let Some(code) = cb.code {
        (
            true,
            oauth_html_page(
                true,
                "Connected to ClipFarm!",
                "You can close this browser tab and return to ClipFarm Studio.",
            ),
            Ok(code),
        )
    } else {
        (
            false,
            oauth_html_page(false, "Missing Authorization Code", "No authorization code was received. Close this tab and retry."),
            Err("Google callback did not include an authorization code.".to_string()),
        )
    };

    let http_resp = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        if ok { 200 } else { 400 },
        if ok { "OK" } else { "Bad Request" },
        html.len(),
        html
    );
    let _ = stream.write_all(http_resp.as_bytes());
    let _ = stream.flush();

    let code = result_code?;

    // Exchange authorization code for access + refresh tokens
    let form = format!(
        "code={}&client_id={}&client_secret={}&redirect_uri={}&grant_type=authorization_code",
        url_encode(&code),
        url_encode(client_id),
        url_encode(client_secret),
        url_encode(&redirect_uri),
    );
    let mut resp = http_agent(30)
        .post(OAUTH_TOKEN_URL)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .send(form.as_bytes())
        .map_err(|e| format!("Token exchange failed: {e}"))?;
    let status = resp.status().as_u16();
    let body = resp
        .body_mut()
        .read_to_string()
        .unwrap_or_default();
    if !(200..300).contains(&status) {
        return Err(format!(
            "Google token exchange failed (HTTP {status}): {}",
            extract_google_error(&body)
        ));
    }

    let tok_json: Value = serde_json::from_str(&body)
        .map_err(|e| format!("Invalid token JSON from Google: {e}"))?;
    let access_token = tok_json
        .get("access_token")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Google token response missing access_token.".to_string())?
        .to_string();
    let refresh_token = tok_json
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            "Google did not return a refresh_token. Try revoking ClipFarm in your Google Account permissions and signing in again.".to_string()
        })?
        .to_string();

    let channel_name = fetch_channel_name(&access_token).unwrap_or_else(|_| "YouTube Channel".to_string());

    Ok(OAuthSignInResult {
        refresh_token,
        channel_name,
    })
}

fn fetch_channel_name(access_token: &str) -> Result<String, String> {
    let mut resp = http_agent(20)
        .get(YOUTUBE_CHANNELS_URL)
        .header("Authorization", &format!("Bearer {access_token}"))
        .call()
        .map_err(|e| format!("Channel lookup failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Channel lookup HTTP {}", resp.status().as_u16()));
    }
    let body = resp.body_mut().read_to_string().unwrap_or_default();
    let v: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    let title = v
        .get("items")
        .and_then(|i| i.as_array())
        .and_then(|arr| arr.first())
        .and_then(|item| item.get("snippet"))
        .and_then(|s| s.get("title"))
        .and_then(|t| t.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| "No YouTube channel found on this account.".to_string())?;
    Ok(title)
}

/// Exchange a saved refresh token for a fresh short-lived access token.
pub fn refresh_access_token(
    client_id: &str,
    client_secret: &str,
    refresh_token: &str,
) -> Result<String, String> {
    let form = format!(
        "client_id={}&client_secret={}&refresh_token={}&grant_type=refresh_token",
        url_encode(client_id.trim()),
        url_encode(client_secret.trim()),
        url_encode(refresh_token.trim()),
    );
    let mut resp = http_agent(30)
        .post(OAUTH_TOKEN_URL)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .send(form.as_bytes())
        .map_err(|e| format!("Could not refresh Google access token: {e}"))?;
    let status = resp.status().as_u16();
    let body = resp.body_mut().read_to_string().unwrap_or_default();
    if !(200..300).contains(&status) {
        return Err(format!(
            "Google token refresh failed (HTTP {status}): {}. Try signing out and signing in again.",
            extract_google_error(&body)
        ));
    }
    let v: Value = serde_json::from_str(&body)
        .map_err(|e| format!("Invalid refresh response JSON: {e}"))?;
    v.get("access_token")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| "Refresh response missing access_token.".to_string())
}

fn video_mime_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "avi" => "video/x-msvideo",
        _ => "application/octet-stream",
    }
}

fn image_mime_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "image/png",
        _ => "image/jpeg",
    }
}

fn extract_google_error(body: &str) -> String {
    if let Ok(v) = serde_json::from_str::<Value>(body) {
        if let Some(msg) = v
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(|m| m.as_str())
        {
            return msg.to_string();
        }
        if let Some(desc) = v.get("error_description").and_then(|m| m.as_str()) {
            return desc.to_string();
        }
        if let Some(err) = v.get("error").and_then(|m| m.as_str()) {
            return err.to_string();
        }
    }
    let trimmed = body.trim();
    if trimmed.is_empty() {
        "empty response".to_string()
    } else {
        truncate_chars(trimmed, 220)
    }
}

/// Upload a video file via YouTube Data API v3 resumable upload (8 MiB chunks) and optional thumbnail.
pub fn upload_video_resumable(
    client_id: &str,
    client_secret: &str,
    refresh_token: &str,
    video_path: &Path,
    thumbnail_path: Option<&Path>,
    meta: &UploadMetadata,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(UploadProgress),
) -> Result<UploadSuccess, String> {
    if !video_path.is_file() {
        return Err(format!("Video file not found: {}", video_path.display()));
    }
    let file_meta = std::fs::metadata(video_path)
        .map_err(|e| format!("Could not read video file metadata: {e}"))?;
    let total_bytes = file_meta.len();
    if total_bytes == 0 {
        return Err("Selected video file is empty (0 bytes).".to_string());
    }

    on_progress(UploadProgress {
        bytes_sent: 0,
        total_bytes,
        speed_bps: 0.0,
        stage: "Refreshing Google access token...".to_string(),
    });
    let access_token = refresh_access_token(client_id, client_secret, refresh_token)?;

    if cancel.load(Ordering::Relaxed) {
        return Err("Upload cancelled.".to_string());
    }

    on_progress(UploadProgress {
        bytes_sent: 0,
        total_bytes,
        speed_bps: 0.0,
        stage: "Starting YouTube resumable upload session...".to_string(),
    });

    let mime = video_mime_type(video_path);
    let meta_json = build_video_metadata_json(meta);
    let privacy_effective = meta_json
        .get("status")
        .and_then(|s| s.get("privacyStatus"))
        .and_then(|p| p.as_str())
        .unwrap_or("private")
        .to_string();

    let mut init_resp = http_agent(60)
        .post(YOUTUBE_UPLOAD_URL)
        .header("Authorization", &format!("Bearer {access_token}"))
        .header("Content-Type", "application/json; charset=UTF-8")
        .header("X-Upload-Content-Length", &total_bytes.to_string())
        .header("X-Upload-Content-Type", mime)
        .send_json(&meta_json)
        .map_err(|e| format!("Could not initiate YouTube upload: {e}"))?;

    let init_status = init_resp.status().as_u16();
    if !(200..300).contains(&init_status) {
        let body = init_resp.body_mut().read_to_string().unwrap_or_default();
        return Err(format!(
            "YouTube rejected upload init (HTTP {init_status}): {}",
            extract_google_error(&body)
        ));
    }

    let upload_url = init_resp
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| "YouTube did not return a resumable upload Location URL.".to_string())?
        .to_string();

    // Stream file in chunks on the resumable session URL.
    let chunk_agent = http_agent(300);
    let video_id = upload_chunks(
        &chunk_agent,
        &upload_url,
        mime,
        video_path,
        total_bytes,
        UPLOAD_CHUNK_BYTES,
        cancel,
        &mut on_progress,
    )?;


    // Optional custom thumbnail upload
    let mut thumbnail_uploaded = false;
    let mut thumbnail_warning = None;
    if let Some(tp) = thumbnail_path {
        if tp.is_file() {
            on_progress(UploadProgress {
                bytes_sent: total_bytes,
                total_bytes,
                speed_bps: 0.0,
                stage: "Uploading custom thumbnail...".to_string(),
            });
            match upload_thumbnail(&access_token, &video_id, tp) {
                Ok(()) => thumbnail_uploaded = true,
                Err(e) => thumbnail_warning = Some(e),
            }
        }
    }

    Ok(UploadSuccess {
        studio_url: format!("https://studio.youtube.com/video/{video_id}/edit"),
        watch_url: format!("https://youtu.be/{video_id}"),
        video_id,
        privacy_status: privacy_effective,
        thumbnail_uploaded,
        thumbnail_warning,
    })
}

/// Maximum consecutive 308 responses that make no forward progress before giving up.
const MAX_STALLED_CHUNK_RESPONSES: u32 = 5;

/// Upload `video_path` in `chunk_bytes` chunks to a resumable session URL and
/// return the new video ID from the final 200/201 JSON response.
#[allow(clippy::too_many_arguments)]
fn upload_chunks(
    chunk_agent: &ureq::Agent,
    upload_url: &str,
    mime: &str,
    video_path: &Path,
    total_bytes: u64,
    chunk_bytes: usize,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(UploadProgress),
) -> Result<String, String> {
    use std::io::{Seek, SeekFrom};

    let mut file = File::open(video_path)
        .map_err(|e| format!("Could not open video file for upload: {e}"))?;
    let mut buf = vec![0u8; chunk_bytes.max(1)];
    let mut offset: u64 = 0;
    let mut stalled: u32 = 0;
    let started = Instant::now();

    while offset < total_bytes {
        if cancel.load(Ordering::Relaxed) {
            return Err("Upload cancelled.".to_string());
        }

        file.seek(SeekFrom::Start(offset))
            .map_err(|e| format!("Failed seeking video file: {e}"))?;
        let want = (chunk_bytes as u64).min(total_bytes - offset) as usize;
        let mut filled = 0usize;
        while filled < want {
            let n = file
                .read(&mut buf[filled..want])
                .map_err(|e| format!("Failed reading video file: {e}"))?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        if filled == 0 {
            return Err("Video file ended before the expected size while uploading.".to_string());
        }

        let end_inclusive = offset + filled as u64 - 1;
        let content_range = format_content_range(offset, end_inclusive, total_bytes);

        let mut put_resp = chunk_agent
            .put(upload_url)
            .header("Content-Type", mime)
            .header("Content-Range", &content_range)
            .send(&buf[..filled])
            .map_err(|e| format!("Chunk upload failed at byte {offset}: {e}"))?;

        let status = put_resp.status().as_u16();
        let sent_end = offset + filled as u64;
        let elapsed = started.elapsed().as_secs_f64().max(0.05);

        if status == 308 {
            // Resume Incomplete: trust the server's Range header for how much it stored.
            // Per Google's protocol, a 308 without a Range header means nothing was stored yet.
            let next = match put_resp
                .headers()
                .get("range")
                .and_then(|v| v.to_str().ok())
                .and_then(parse_resume_range_next_offset)
            {
                Some(n) => n.min(total_bytes),
                None => {
                    if put_resp.headers().get("range").is_some() {
                        sent_end
                    } else {
                        offset
                    }
                }
            };
            if next <= offset {
                stalled += 1;
                if stalled > MAX_STALLED_CHUNK_RESPONSES {
                    return Err(format!(
                        "YouTube upload stalled at byte {offset}: the server kept reporting no progress."
                    ));
                }
            } else {
                stalled = 0;
            }
            offset = next;
            on_progress(UploadProgress {
                bytes_sent: offset,
                total_bytes,
                speed_bps: offset as f64 / elapsed,
                stage: format!(
                    "Uploading video ({:.0}%)...",
                    (offset as f64 / total_bytes as f64) * 100.0
                ),
            });
            continue;
        } else if (200..300).contains(&status) {
            let body = put_resp.body_mut().read_to_string().unwrap_or_default();
            let v: Value = serde_json::from_str(&body)
                .map_err(|e| format!("Upload finished but YouTube JSON was unreadable: {e}"))?;
            let id = v
                .get("id")
                .and_then(|x| x.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .ok_or_else(|| {
                    "Upload finished but YouTube did not return a video ID.".to_string()
                })?;
            on_progress(UploadProgress {
                bytes_sent: total_bytes,
                total_bytes,
                speed_bps: sent_end as f64 / elapsed,
                stage: "Video uploaded! Finishing up...".to_string(),
            });
            return Ok(id);
        } else {
            let body = put_resp.body_mut().read_to_string().unwrap_or_default();
            return Err(format!(
                "YouTube chunk upload error (HTTP {status}): {}",
                extract_google_error(&body)
            ));
        }
    }

    Err("Upload reached end of file without receiving a YouTube video ID.".to_string())
}

fn upload_thumbnail(access_token: &str, video_id: &str, thumb_path: &Path) -> Result<(), String> {
    let bytes = std::fs::read(thumb_path)
        .map_err(|e| format!("Could not read thumbnail file: {e}"))?;
    let url = format!("{YOUTUBE_THUMBNAIL_URL}?videoId={}", url_encode(video_id));
    let mut resp = http_agent(60)
        .post(&url)
        .header("Authorization", &format!("Bearer {access_token}"))
        .header("Content-Type", image_mime_type(thumb_path))
        .send(&bytes[..])
        .map_err(|e| format!("Thumbnail upload failed: {e}"))?;
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        let body = resp.body_mut().read_to_string().unwrap_or_default();
        return Err(format!(
            "Thumbnail upload failed (HTTP {status}): {}",
            extract_google_error(&body)
        ));
    }
    Ok(())
}


#[cfg(test)]
mod resumable_upload_tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};
    use std::sync::mpsc;
    use std::thread;

    fn read_request(stream: &mut TcpStream) -> Option<(String, Vec<u8>)> {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 8192];
        let header_end = loop {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
            match stream.read(&mut tmp) {
                Ok(0) | Err(_) => return None,
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
            }
        };
        let headers = String::from_utf8_lossy(&buf[..header_end]).to_string();
        let content_length = headers
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.trim()
                    .eq_ignore_ascii_case("content-length")
                    .then(|| v.trim().parse::<usize>().ok())
                    .flatten()
            })
            .unwrap_or(0);
        let body_start = header_end + 4;
        while buf.len() < body_start + content_length {
            match stream.read(&mut tmp) {
                Ok(0) | Err(_) => break,
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
            }
        }
        Some((headers, buf[body_start..].to_vec()))
    }

    fn temp_video(name: &str, len: usize) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "clipfarm_308_{name}_{}_{}.mp4",
            std::process::id(),
            rand::random::<u32>()
        ));
        let data: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, data).unwrap();
        path
    }

    #[test]
    fn parse_resume_range_header() {
        assert_eq!(parse_resume_range_next_offset("bytes=0-8388607"), Some(8388608));
        assert_eq!(parse_resume_range_next_offset(" bytes=0-41 "), Some(42));
        assert_eq!(parse_resume_range_next_offset("bytes=0-"), None);
        assert_eq!(parse_resume_range_next_offset("garbage"), None);
    }

    /// Multi-chunk upload against a local mock that answers chunk 1 with
    /// "308 Resume Incomplete" and NO Location header, then chunk 2 with 200 + JSON id.
    #[test]
    fn chunked_upload_handles_308_resume_incomplete_without_location() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();

        let (tx, rx) = mpsc::channel::<Vec<String>>();
        let server = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(20);
            let mut ranges = Vec::new();
            let mut conn: Option<TcpStream> = None;
            while ranges.len() < 2 && Instant::now() < deadline {
                if conn.is_none() {
                    match listener.accept() {
                        Ok((s, _)) => {
                            s.set_nonblocking(false).unwrap();
                            let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
                            let _ = s.set_write_timeout(Some(Duration::from_secs(5)));
                            conn = Some(s);
                        }
                        Err(_) => {
                            thread::sleep(Duration::from_millis(10));
                            continue;
                        }
                    }
                }
                let stream = conn.as_mut().unwrap();
                let Some((headers, _body)) = read_request(stream) else {
                    conn = None;
                    continue;
                };
                let range = headers
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.trim()
                            .eq_ignore_ascii_case("content-range")
                            .then(|| v.trim().to_string())
                    })
                    .unwrap_or_default();
                ranges.push(range);
                let response = if ranges.len() == 1 {
                    "HTTP/1.1 308 Resume Incomplete\r\nRange: bytes=0-59\r\nContent-Length: 0\r\n\r\n"
                        .to_string()
                } else {
                    let body = "{\"id\":\"mock_video_123\"}";
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                        body.len(),
                        body
                    )
                };
                let wrote = stream.write_all(response.as_bytes()).is_ok();
                let _ = stream.flush();
                if !wrote {
                    conn = None;
                }
            }
            let _ = tx.send(ranges);
        });

        let path = temp_video("ok", 100);
        let cancel = AtomicBool::new(false);
        let agent = http_agent(10);
        let url = format!("http://{addr}/upload-session");
        let result = upload_chunks(
            &agent,
            &url,
            "video/mp4",
            &path,
            100,
            60,
            &cancel,
            &mut |_| {},
        );
        let _ = server.join();
        let _ = std::fs::remove_file(&path);
        let ranges = rx.recv_timeout(Duration::from_secs(5)).unwrap_or_default();

        assert_eq!(result, Ok("mock_video_123".to_string()));
        assert_eq!(ranges, vec!["bytes 0-59/100".to_string(), "bytes 60-99/100".to_string()]);
    }

    /// A default ureq agent really does choke on a 308 without Location, which is
    /// the bug this guards against; our configured agent must not.
    #[test]
    fn default_agent_rejects_308_without_location_but_ours_does_not() {
        for (configured, expect_ok) in [(false, false), (true, true)] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let server = thread::spawn(move || {
                listener.set_nonblocking(true).unwrap();
                let deadline = Instant::now() + Duration::from_secs(10);
                while Instant::now() < deadline {
                    match listener.accept() {
                        Ok((mut s, _)) => {
                            s.set_nonblocking(false).unwrap();
                            let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
                            let _ = read_request(&mut s);
                            let _ = s.write_all(
                                b"HTTP/1.1 308 Resume Incomplete\r\nRange: bytes=0-3\r\nContent-Length: 0\r\n\r\n",
                            );
                            let _ = s.flush();
                            return;
                        }
                        Err(_) => thread::sleep(Duration::from_millis(10)),
                    }
                }
            });
            let agent: ureq::Agent = if configured {
                http_agent(5)
            } else {
                ureq::Agent::config_builder()
                    .timeout_global(Some(Duration::from_secs(5)))
                    .http_status_as_error(false)
                    .build()
                    .into()
            };
            let res = agent.put(&format!("http://{addr}/s")).send(&b"abcd"[..]);
            let _ = server.join();
            if expect_ok {
                let resp = res.expect("configured agent should return the 308 response");
                assert_eq!(resp.status().as_u16(), 308);
            } else {
                let err = res.expect_err("default agent should fail on 308 without Location");
                assert!(
                    err.to_string().contains("location"),
                    "unexpected error: {err}"
                );
            }
        }
    }
}
