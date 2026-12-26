//! Music Library: zero-API-key copyright-free music search (Incompetech, OpenGameArt, Jamendo instrumentals),
//! downloads with sidecar metadata, local library scanning, and BPM cache.
#[path = "music_sources.rs"]
mod sources;
pub use sources::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

pub const AUDIO_EXTS: [&str; 6] = ["mp3", "wav", "flac", "ogg", "m4a", "opus"];
pub const VIBE_PRESETS: [&str; 8] = [
    "Synthwave",
    "Electronic",
    "Metal",
    "Phonk",
    "Dark Ambient",
    "Cinematic",
    "Rock",
    "Cyberpunk",
];
const USER_AGENT: &str = "ClipFarm/0.2 (desktop app; https://github.com/)";
const BPM_CACHE_FILE: &str = "_bpm_cache.json";

// ---------------------------------------------------------------- licenses

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LicenseFilter {
    YoutubeSafe,
    Cc0PublicDomain,
    AllCc,
}

impl LicenseFilter {
    pub const ALL: [LicenseFilter; 3] = [
        LicenseFilter::YoutubeSafe,
        LicenseFilter::Cc0PublicDomain,
        LicenseFilter::AllCc,
    ];

    pub fn label(self) -> &'static str {
        match self {
            LicenseFilter::YoutubeSafe => "YouTube-Safe (CC0 + CC-BY)",
            LicenseFilter::Cc0PublicDomain => "CC0 / Public Domain only (no credit needed)",
            LicenseFilter::AllCc => "All Creative Commons (incl. NonCommercial / NoDerivs)",
        }
    }

    /// Openverse `license` query value.
    pub fn openverse_param(self) -> &'static str {
        match self {
            LicenseFilter::YoutubeSafe => "cc0,pdm,by",
            LicenseFilter::Cc0PublicDomain => "cc0,pdm",
            LicenseFilter::AllCc => "cc0,pdm,by,by-sa,by-nd,by-nc,by-nc-sa,by-nc-nd",
        }
    }
}

/// Normalize a license code or Creative Commons URL into a short code like "by", "cc0", "by-nc-nd".
pub fn normalize_license(raw: &str) -> String {
    let l = raw.trim().to_ascii_lowercase();
    if l.is_empty() {
        return String::new();
    }
    if let Some(idx) = l.find("creativecommons.org/") {
        let rest = &l[idx + "creativecommons.org/".len()..];
        let mut parts = rest.split('/');
        let kind = parts.next().unwrap_or("");
        if kind == "publicdomain" {
            let sub = parts.next().unwrap_or("");
            return if sub == "zero" { "cc0".into() } else { "pdm".into() };
        }
        if kind == "licenses" {
            return parts.next().unwrap_or("").to_string();
        }
        return String::new();
    }
    l
}

pub fn license_allowed(code: &str, filter: LicenseFilter) -> bool {
    let c = normalize_license(code);
    let safe_pd = matches!(c.as_str(), "cc0" | "pdm");
    match filter {
        LicenseFilter::Cc0PublicDomain => safe_pd,
        LicenseFilter::YoutubeSafe => safe_pd || c == "by",
        LicenseFilter::AllCc => safe_pd || c.starts_with("by"),
    }
}

/// Licenses that are safe to use in monetized YouTube videos (with credit for CC-BY).
pub fn license_youtube_safe(code: &str) -> bool {
    matches!(normalize_license(code).as_str(), "cc0" | "pdm" | "by")
}

pub fn license_needs_credit(code: &str) -> bool {
    let c = normalize_license(code);
    !matches!(c.as_str(), "cc0" | "pdm" | "")
}

pub fn license_badge(code: &str, version: &str) -> String {
    let c = normalize_license(code);
    if c.is_empty() {
        return "Unknown license".to_string();
    }
    let name = match c.as_str() {
        "cc0" => "CC0".to_string(),
        "pdm" => "Public Domain".to_string(),
        other => format!("CC {}", other.to_uppercase()),
    };
    let v = version.trim();
    if v.is_empty() || c == "pdm" {
        name
    } else {
        format!("{name} {v}")
    }
}

fn license_url_for(code: &str, version: &str) -> String {
    let c = normalize_license(code);
    let v = if version.trim().is_empty() { "4.0" } else { version.trim() };
    match c.as_str() {
        "cc0" => format!("https://creativecommons.org/publicdomain/zero/{v}/"),
        "pdm" => "https://creativecommons.org/publicdomain/mark/1.0/".to_string(),
        "" => String::new(),
        other => format!("https://creativecommons.org/licenses/{other}/{v}/"),
    }
}

/// Ready-to-paste YouTube description credit line.
pub fn credit_line(
    title: &str,
    artist: &str,
    license: &str,
    version: &str,
    page_url: &str,
) -> String {
    let title = if title.trim().is_empty() { "Untitled" } else { title.trim() };
    let artist = if artist.trim().is_empty() { "Unknown artist" } else { artist.trim() };
    let badge = license_badge(license, version);
    let mut s = format!("\"{title}\" by {artist} - {badge}");
    let lu = license_url_for(license, version);
    if !lu.is_empty() {
        s.push_str(&format!(" ({lu})"));
    }
    if !page_url.trim().is_empty() {
        s.push_str(&format!(" - {}", page_url.trim()));
    }
    s
}

// ---------------------------------------------------------------- filenames

pub fn safe_filename(s: &str) -> String {
    let mut out: String = s
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || (c as u32) < 32 {
                '_'
            } else {
                c
            }
        })
        .collect();
    out = out.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = out.trim_matches(|c| c == ' ' || c == '.').to_string();
    let mut t = if trimmed.is_empty() { "track".to_string() } else { trimmed };
    // Keep paths comfortably below Windows MAX_PATH.
    if t.chars().count() > 120 {
        t = t.chars().take(120).collect::<String>().trim().to_string();
    }
    let upper = t.to_ascii_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"];
    if reserved.contains(&upper.as_str()) {
        t.push('_');
    }
    t
}

pub fn track_file_stem(title: &str, artist: &str) -> String {
    let t = title.trim();
    let a = artist.trim();
    if a.is_empty() || t.to_ascii_lowercase().contains(&a.to_ascii_lowercase()) {
        safe_filename(t)
    } else {
        safe_filename(&format!("{a} - {t}"))
    }
}

pub fn ext_from_url_or_type(url: &str, filetype: &str, content_type: Option<&str>) -> String {
    let ft = filetype.trim().to_ascii_lowercase();
    let ft = ft.trim_start_matches('.');
    if ft.starts_with("mp3") {
        return "mp3".into();
    }
    if AUDIO_EXTS.contains(&ft) {
        return ft.to_string();
    }
    let path_part = url.split('?').next().unwrap_or(url).to_ascii_lowercase();
    for e in AUDIO_EXTS {
        if path_part.ends_with(&format!(".{e}")) {
            return e.to_string();
        }
    }
    if let Some(ct) = content_type {
        let ct = ct.to_ascii_lowercase();
        if ct.contains("mpeg") || ct.contains("mp3") {
            return "mp3".into();
        }
        if ct.contains("ogg") || ct.contains("opus") {
            return "ogg".into();
        }
        if ct.contains("flac") {
            return "flac".into();
        }
        if ct.contains("wav") {
            return "wav".into();
        }
        if ct.contains("mp4") || ct.contains("m4a") || ct.contains("aac") {
            return "m4a".into();
        }
    }
    "mp3".into()
}

/// Returns a path in `dir` that does not exist yet: "stem.ext", "stem_1.ext", ...
pub fn unique_audio_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let mut p = dir.join(format!("{stem}.{ext}"));
    let mut i = 1;
    while p.exists() || sidecar_path(&p).exists() {
        p = dir.join(format!("{stem}_{i}.{ext}"));
        i += 1;
    }
    p
}

pub fn sidecar_path(audio: &Path) -> PathBuf {
    let mut s = audio.as_os_str().to_os_string();
    s.push(".json");
    PathBuf::from(s)
}

// ---------------------------------------------------------------- tracks

#[derive(Debug, Clone)]
pub struct OnlineTrack {
    pub id: String,
    pub title: String,
    pub artist: String,
    /// Seconds.
    pub duration: f64,
    pub license: String,
    pub license_version: String,
    pub source: String,
    pub audio_url: String,
    pub page_url: String,
    pub attribution: String,
    pub filetype: String,
    /// True when the source metadata says the track has no vocals.
    pub instrumental: bool,
    /// True when metadata says the track is AI-generated.
    pub ai_generated: bool,
    /// BPM when the catalog provides it (0 = unknown).
    pub bpm: f64,
    /// Source tags / mood words (lowercase), used for vibe filtering.
    pub tags: String,
}

impl Default for OnlineTrack {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: String::new(),
            artist: String::new(),
            duration: 0.0,
            license: String::new(),
            license_version: String::new(),
            source: String::new(),
            audio_url: String::new(),
            page_url: String::new(),
            attribution: String::new(),
            filetype: String::new(),
            instrumental: true,
            ai_generated: false,
            bpm: 0.0,
            tags: String::new(),
        }
    }
}

impl OnlineTrack {
    pub fn credit(&self) -> String {
        if !self.attribution.trim().is_empty() && license_needs_credit(&self.license) {
            let mut a = self.attribution.trim().to_string();
            if !self.page_url.is_empty() && !a.contains(&self.page_url) {
                a.push_str(&format!(" - {}", self.page_url));
            }
            a
        } else {
            credit_line(
                &self.title,
                &self.artist,
                &self.license,
                &self.license_version,
                &self.page_url,
            )
        }
    }
}

pub fn filter_tracks(
    tracks: Vec<OnlineTrack>,
    filter: LicenseFilter,
    min_duration: f64,
) -> Vec<OnlineTrack> {
    let mut seen = std::collections::HashSet::new();
    tracks
        .into_iter()
        .filter(|t| !t.audio_url.trim().is_empty())
        .filter(|t| license_allowed(&t.license, filter))
        .filter(|t| t.duration >= min_duration)
        .filter(|t| seen.insert(t.audio_url.clone()))
        .collect()
}

// ---------------------------------------------------------------- quality & slop filtering

const SLOP_KEYWORDS: &[&str] = &[
    "podcast",
    "audiobook",
    "audio book",
    "lecture",
    "interview",
    "sermon",
    "spoken word",
    "talk show",
    "radio show",
    "news broadcast",
    "commentary",
    "storytime",
    "narration",
    "voice memo",
    "voice recording",
    "dictation",
    "reading of ",
    "sound effect",
    "sound effects",
    "sfx",
    "foley",
    "field recording",
    "white noise",
    "brown noise",
    "pink noise",
    "rain sounds",
    "test upload",
    "mic test",
    "audio test",
    "tone test",
    "sine wave",
    "frequency test",
    "ringtone",
    "notification sound",
    "beep test",
    "chapter 1",
    "chapter 01",
    "episode 1",
    "episode 01",
    "ep. ",
    "q&a ",
    "webinar",
    "panel discussion",
    "press conference",
    "speech by",
];

/// Returns true if a title/artist looks like spoken word, SFX, test audio, or low-tier junk.
pub fn is_slop_title_or_artist(title: &str, artist: &str) -> bool {
    let t = title.trim().to_ascii_lowercase();
    let a = artist.trim().to_ascii_lowercase();
    if t.is_empty() {
        return true;
    }
    if (t == "untitled" || t == "unknown" || t == "audio" || t == "recording") && a.is_empty() {
        return true;
    }
    // Purely numeric / generic filename with no artist (e.g. "0001", "track 01")
    if a.is_empty()
        && (t.chars().all(|c| c.is_ascii_digit() || c == '_' || c == '-' || c == ' ')
            || t.starts_with("rec_")
            || t.starts_with("img_")
            || t.starts_with("vid_"))
    {
        return true;
    }
    let combined = format!(" {t} {a} ");
    for kw in SLOP_KEYWORDS {
        if combined.contains(kw) {
            return true;
        }
    }
    false
}

/// Returns true if a track is likely non-music slop or unusable for video backing tracks.
pub fn is_slop_track(t: &OnlineTrack) -> bool {
    if t.duration < 20.0 || t.duration > MAX_TRACK_SECS {
        return true;
    }
    if is_slop_title_or_artist(&t.title, &t.artist) {
        return true;
    }
    let extra = format!("{} {}", t.attribution, t.audio_url).to_ascii_lowercase();
    for kw in ["podcast", "audiobook", "spoken_word", "spoken-word", "sound_effect", "field_recording"] {
        if extra.contains(kw) {
            return true;
        }
    }
    false
}

/// Short quality/source tier label for UI pills.
pub fn source_tier_label(source: &str) -> &'static str {
    let s = source.to_ascii_lowercase();
    if s.contains("incompetech") {
        "Studio"
    } else if s.contains("opengameart") {
        "Game OST"
    } else if s.contains("jamendo") {
        "Jamendo"
    } else if s.contains("ccmixter") {
        "Curated"
    } else if s.contains("openverse") {
        "Openverse"
    } else if s.contains("internet archive") || s.contains("archive") {
        "Archive"
    } else {
        "Web"
    }
}

/// Compute a quality/relevance score so curated studio tracks rank above random unvetted dumps.
pub fn track_quality_score(t: &OnlineTrack) -> i32 {
    if is_slop_track(t) {
        return -100;
    }
    let mut score: i32 = 0;
    let src = t.source.to_ascii_lowercase();
    if src.contains("incompetech") {
        score += 60;
    } else if src.contains("ccmixter") {
        score += 36;
    } else if src.contains("openverse") {
        score += 24;
    } else if src.contains("internet archive") {
        score += 20;
    } else {
        score += 10;
    }

    let lic = normalize_license(&t.license);
    if matches!(lic.as_str(), "cc0" | "pdm") {
        score += 15;
    } else if lic == "by" {
        score += 10;
    }

    // Ideal backing-track duration sweet spot (1–6 min)
    if (60.0..=360.0).contains(&t.duration) {
        score += 12;
    } else if (30.0..=600.0).contains(&t.duration) {
        score += 5;
    }

    // Metadata cleanliness
    if !t.artist.trim().is_empty() {
        score += 6;
    }
    let title = t.title.trim();
    if !title.contains('_') && !title.ends_with(".mp3") && !title.ends_with(".wav") {
        score += 5;
    }
    if matches!(t.filetype.to_ascii_lowercase().as_str(), "mp3" | "ogg" | "flac" | "wav") {
        score += 3;
    }
    score
}

// ---------------------------------------------------------------- HTTP

fn agent(timeout_secs: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(timeout_secs)))
        .user_agent(USER_AGENT)
        .build()
        .into()
}

fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        let c = *b as char;
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~') {
            out.push(c);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn http_get_string(url: &str, timeout_secs: u64) -> Result<String, String> {
    let mut resp = agent(timeout_secs)
        .get(url)
        .call()
        .map_err(|e| format!("Request failed: {e}"))?;
    resp.body_mut()
        .read_to_string()
        .map_err(|e| format!("Could not read response: {e}"))
}

// ---------------------------------------------------------------- Openverse

#[derive(Deserialize)]
struct OvResponse {
    #[serde(default)]
    results: Vec<OvTrack>,
    #[serde(default)]
    page_count: u32,
}

#[derive(Deserialize)]
struct OvTrack {
    #[serde(default)]
    id: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    creator: Option<String>,
    /// Milliseconds.
    #[serde(default)]
    duration: Option<f64>,
    #[serde(default)]
    license: Option<String>,
    #[serde(default)]
    license_version: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    foreign_landing_url: Option<String>,
    #[serde(default)]
    attribution: Option<String>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    filetype: Option<String>,
}

pub fn parse_openverse(json: &str) -> Result<(Vec<OnlineTrack>, u32), String> {
    let parsed: OvResponse =
        serde_json::from_str(json).map_err(|e| format!("Openverse response parse error: {e}"))?;
    let tracks = parsed
        .results
        .into_iter()
        .map(|t| OnlineTrack {
            id: format!("ov:{}", t.id),
            title: t.title.unwrap_or_default().trim().to_string(),
            artist: t.creator.unwrap_or_default().trim().to_string(),
            duration: t.duration.unwrap_or(0.0) / 1000.0,
            license: normalize_license(&t.license.unwrap_or_default()),
            license_version: t.license_version.unwrap_or_default(),
            source: format!("Openverse/{}", t.source.unwrap_or_default()),
            audio_url: t.url.unwrap_or_default(),
            page_url: t.foreign_landing_url.unwrap_or_default(),
            attribution: t.attribution.unwrap_or_default(),
            filetype: t.filetype.unwrap_or_default(),
            ..Default::default()
        })
        .collect();
    Ok((tracks, parsed.page_count))
}

const OV_PAGES: u32 = 10;

/// Fetch Openverse pages 1..=OV_PAGES in parallel, always with the All-CC license set so the
/// loaded pool contains every license and the license filter can be applied client-side.
fn search_openverse(query: &str) -> Result<Vec<OnlineTrack>, String> {
    let handles: Vec<_> = (1..=OV_PAGES)
        .map(|page| {
            let url = format!(
                "https://api.openverse.org/v1/audio/?q={}&license={}&page_size=20&page={page}",
                percent_encode(query),
                percent_encode(LicenseFilter::AllCc.openverse_param())
            );
            std::thread::spawn(move || http_get_string(&url, 20).and_then(|body| parse_openverse(&body)))
        })
        .collect();
    let mut out = Vec::new();
    let mut last_err = None;
    let mut ok_pages = 0;
    for h in handles {
        match h.join() {
            Ok(Ok((tracks, _))) => {
                ok_pages += 1;
                out.extend(tracks);
            }
            Ok(Err(e)) => last_err = Some(e),
            Err(_) => last_err = Some("thread panicked".to_string()),
        }
    }
    if ok_pages == 0 {
        if let Some(e) = last_err {
            return Err(format!("Openverse: {e}"));
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------- Internet Archive

#[derive(Deserialize)]
struct IaSearch {
    response: Option<IaResponse>,
}

#[derive(Deserialize)]
struct IaResponse {
    #[serde(default)]
    docs: Vec<IaDoc>,
}

#[derive(Deserialize)]
struct IaDoc {
    #[serde(default)]
    identifier: String,
    #[serde(default)]
    title: Option<serde_json::Value>,
    #[serde(default)]
    creator: Option<serde_json::Value>,
    #[serde(default)]
    licenseurl: Option<String>,
}

#[derive(Deserialize)]
struct IaMetadata {
    #[serde(default)]
    metadata: IaMetaFields,
    #[serde(default)]
    files: Vec<IaFile>,
}

#[derive(Default, Deserialize)]
struct IaMetaFields {
    #[serde(default)]
    title: Option<serde_json::Value>,
    #[serde(default)]
    creator: Option<serde_json::Value>,
    #[serde(default)]
    licenseurl: Option<String>,
}

#[derive(Deserialize)]
struct IaFile {
    #[serde(default)]
    name: String,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    length: Option<serde_json::Value>,
    #[serde(default)]
    title: Option<serde_json::Value>,
    #[serde(default)]
    artist: Option<serde_json::Value>,
    #[serde(default)]
    creator: Option<serde_json::Value>,
    #[serde(default)]
    source: Option<String>,
}

fn json_str(v: &Option<serde_json::Value>) -> String {
    match v {
        Some(serde_json::Value::String(s)) => s.trim().to_string(),
        Some(serde_json::Value::Array(a)) => a
            .iter()
            .filter_map(|x| x.as_str())
            .collect::<Vec<_>>()
            .join(", "),
        Some(serde_json::Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// IA "length" can be seconds ("208.88") or "mm:ss" / "hh:mm:ss".
pub fn parse_ia_length(v: &Option<serde_json::Value>) -> f64 {
    let s = json_str(v);
    if s.is_empty() {
        return 0.0;
    }
    if s.contains(':') {
        let mut secs = 0.0;
        for part in s.split(':') {
            secs = secs * 60.0 + part.trim().parse::<f64>().unwrap_or(0.0);
        }
        secs
    } else {
        s.parse::<f64>().unwrap_or(0.0)
    }
}

fn is_audio_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    AUDIO_EXTS.iter().any(|e| lower.ends_with(&format!(".{e}")))
}

pub fn parse_ia_search(json: &str) -> Result<Vec<(String, String, String, String)>, String> {
    let parsed: IaSearch = serde_json::from_str(json)
        .map_err(|e| format!("Internet Archive response parse error: {e}"))?;
    Ok(parsed
        .response
        .map(|r| r.docs)
        .unwrap_or_default()
        .into_iter()
        .filter(|d| !d.identifier.is_empty())
        .map(|d| {
            (
                d.identifier,
                json_str(&d.title),
                json_str(&d.creator),
                d.licenseurl.unwrap_or_default(),
            )
        })
        .collect())
}

/// Expand one IA item's metadata into individual track entries.
pub fn parse_ia_metadata(identifier: &str, json: &str) -> Result<Vec<OnlineTrack>, String> {
    let parsed: IaMetadata = serde_json::from_str(json)
        .map_err(|e| format!("Internet Archive metadata parse error: {e}"))?;
    let item_license_raw = parsed.metadata.licenseurl.clone().unwrap_or_default();
    let item_title = json_str(&parsed.metadata.title);
    let item_creator = json_str(&parsed.metadata.creator);
    let page_url = format!("https://archive.org/details/{identifier}");

    // Prefer original files; skip derivatives when an original with the same stem exists.
    let audio: Vec<&IaFile> = parsed.files.iter().filter(|f| is_audio_name(&f.name)).collect();
    let originals: std::collections::HashSet<String> = audio
        .iter()
        .filter(|f| f.source.as_deref() == Some("original"))
        .map(|f| {
            Path::new(&f.name)
                .file_stem()
                .map(|s| s.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default()
        })
        .collect();

    let mut out = Vec::new();
    for f in audio {
        let stem = Path::new(&f.name)
            .file_stem()
            .map(|s| s.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if f.source.as_deref() == Some("derivative") && originals.contains(&stem) {
            continue;
        }
        if out.iter().any(|t: &OnlineTrack| {
            Path::new(&t.filetype).file_stem().map(|s| s.to_string_lossy().to_ascii_lowercase())
                == Some(stem.clone())
        }) {
            continue;
        }
        let ext = Path::new(&f.name)
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let mut title = json_str(&f.title);
        if title.is_empty() {
            title = Path::new(&f.name)
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| item_title.clone());
        }
        let mut artist = json_str(&f.artist);
        if artist.is_empty() {
            artist = json_str(&f.creator);
        }
        if artist.is_empty() {
            artist = item_creator.clone();
        }
        let lic = normalize_license(&item_license_raw);
        let version = item_license_raw
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .filter(|v| v.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false))
            .unwrap_or("")
            .to_string();
        let _ = f.format.as_deref();
        out.push(OnlineTrack {
            id: format!("ia:{identifier}/{}", f.name),
            title,
            artist,
            duration: parse_ia_length(&f.length),
            license: lic,
            license_version: version,
            source: "Internet Archive".to_string(),
            audio_url: format!(
                "https://archive.org/download/{}/{}",
                percent_encode(identifier),
                percent_encode(&f.name)
            ),
            page_url: page_url.clone(),
            attribution: String::new(),
            // stash file name here so duplicate-stem detection works; real ext derived on download
            filetype: if ext.is_empty() { f.name.clone() } else { f.name.clone() },
            ..Default::default()
        });
    }
    Ok(out)
}

const IA_COLLECTIONS: [&str; 4] = ["netlabels", "opensource_audio", "audio_music", "freemusicarchive"];
/// Albums/items expanded per Internet Archive search (first batch).
pub const IA_ALBUMS_PER_BATCH: usize = 56;
const IA_WORKERS: usize = 28;

fn timing_enabled() -> bool {
    std::env::var("CLIPFARM_MUSIC_TIMING").is_ok()
}
/// Skip DJ mixes / full albums uploaded as one file.
const MAX_TRACK_SECS: f64 = 20.0 * 60.0;
/// Max tracks kept in the loaded pool per search.
pub const POOL_CAP: usize = 500;
/// Sanity bounds: shorter than this is treated as SFX/one-shot, longer as a DJ mix / full album.
pub const MIN_USABLE_SECS: f64 = 30.0;

#[derive(Debug, Clone, Default)]
pub struct IaListing {
    /// YouTube-safe album/item identifiers, round-robined across collections.
    pub safe: Vec<String>,
    /// Other Creative Commons (NC / ND / SA) identifiers.
    pub other: Vec<String>,
}

/// List Internet Archive items matching the query in every collection (in parallel).
pub fn ia_list_candidates(query: &str) -> Result<IaListing, String> {
    // Search each collection separately (combined OR queries return backend errors),
    // in parallel, fetching many rows because most IA items are NC or unlicensed.
    // Each collection is searched twice in parallel: once restricted to YouTube-safe licenses
    // (so safe albums aren't buried among NC items) and once unrestricted (for other CC items).
    let jobs: Vec<(String, bool)> = IA_COLLECTIONS
        .iter()
        .flat_map(|c| [(c.to_string(), true), (c.to_string(), false)])
        .collect();
    let handles: Vec<_> = jobs
        .into_iter()
        .map(|(coll, safe_only)| {
            let exclude = "NOT subject:(podcast OR audiobook OR speech OR lecture OR interview OR sermon OR \"spoken word\" OR \"sound effects\")";
            let q = if safe_only {
                format!(
                    "collection:{coll} AND ({query}) AND {exclude} AND licenseurl:(*publicdomain* OR *licenses\\/by\\/*)"
                )
            } else {
                format!("collection:{coll} AND ({query}) AND {exclude}")
            };
            let rows = if safe_only { 150 } else { 200 };
            std::thread::spawn(move || {
                let url = format!(
                    "https://archive.org/advancedsearch.php?q={}&fl%5B%5D=identifier&fl%5B%5D=title&fl%5B%5D=creator&fl%5B%5D=licenseurl&sort%5B%5D=downloads+desc&rows={rows}&output=json",
                    percent_encode(&q)
                );
                let body = http_get_string(&url, 30)?;
                parse_ia_search(&body).map(|d| (safe_only, d))
            })
        })
        .collect();

    let mut safe_coll: Vec<Vec<String>> = Vec::new();
    let mut other_coll: Vec<Vec<String>> = Vec::new();
    let mut errors = Vec::new();
    let mut seen_safe = std::collections::HashSet::new();
    let mut seen_other = std::collections::HashSet::new();
    let mut safe_results = Vec::new();
    let mut all_results = Vec::new();
    for h in handles {
        match h.join() {
            Ok(Ok((true, docs))) => safe_results.push(docs),
            Ok(Ok((false, docs))) => all_results.push(docs),
            Ok(Err(e)) => errors.push(e),
            Err(_) => errors.push("search thread panicked".into()),
        }
    }
    for docs in safe_results.into_iter().chain(all_results.iter().cloned()) {
        let safe: Vec<String> = docs
            .into_iter()
            .filter(|(_, title, creator, lic)| license_youtube_safe(lic) && !is_slop_title_or_artist(title, creator))
            .map(|(id, _, _, _)| id)
            .filter(|id| seen_safe.insert(id.clone()))
            .collect();
        safe_coll.push(safe);
    }
    for docs in all_results {
        let other: Vec<String> = docs
            .into_iter()
            .filter(|(_, title, creator, lic)| !license_youtube_safe(lic) && license_allowed(lic, LicenseFilter::AllCc) && !is_slop_title_or_artist(title, creator))
            .map(|(id, _, _, _)| id)
            .filter(|id| seen_other.insert(id.clone()))
            .collect();
        other_coll.push(other);
    }
    if safe_coll.is_empty() && other_coll.is_empty() {
        return Err(format!("Internet Archive: {}", errors.join("; ")));
    }
    fn round_robin(per_coll: &[Vec<String>]) -> Vec<String> {
        let mut out = Vec::new();
        let mut idx = 0;
        while per_coll.iter().any(|c| idx < c.len()) {
            for c in per_coll {
                if idx < c.len() {
                    out.push(c[idx].clone());
                }
            }
            idx += 1;
        }
        out
    }
    Ok(IaListing {
        safe: round_robin(&safe_coll),
        other: round_robin(&other_coll),
    })
}

/// Take the next batch of IA identifiers: mostly YouTube-safe items, with a few NC/other
/// items mixed in so the All CC filter still has something to show. Returns (batch, rest).
/// Take the next batch of not-yet-expanded IA identifiers: mostly YouTube-safe items, with a
/// few NC/other items mixed in so the All CC filter still has something to show.
pub fn ia_take_batch(listing: &IaListing, done: &std::collections::HashSet<String>, batch: usize) -> Vec<String> {
    let safe: Vec<&String> = listing.safe.iter().filter(|id| !done.contains(*id)).collect();
    let other: Vec<&String> = listing.other.iter().filter(|id| !done.contains(*id)).collect();
    let other_quota = batch / 5;
    let mut n_other = other_quota.min(other.len());
    let mut n_safe = (batch - n_other).min(safe.len());
    // Fill unused slots from whichever list still has items.
    n_other += (batch - n_safe - n_other).min(other.len() - n_other);
    n_safe += (batch - n_safe - n_other).min(safe.len() - n_safe);
    let mut ids: Vec<String> = safe[..n_safe].iter().map(|s| (*s).clone()).collect();
    ids.extend(other[..n_other].iter().map(|s| (*s).clone()));
    ids
}

/// Soft deadline for expanding Internet Archive items: once this much time has passed and
/// enough tracks were gathered, slow straggler items are left for "Fetch More from Web".
const IA_EXPAND_SOFT_DEADLINE: Duration = Duration::from_millis(4500);
const IA_EXPAND_ENOUGH_TRACKS: usize = 380;

/// Expand IA album/item metadata in parallel. Returns (tracks, identifiers actually finished).
pub fn ia_expand_items(ids: Vec<String>, cancel: &Arc<AtomicBool>) -> (Vec<OnlineTrack>, Vec<String>) {
    let total = ids.len();
    let queue = Arc::new(Mutex::new(ids));
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = std::sync::mpsc::channel::<(String, Vec<OnlineTrack>)>();
    for _ in 0..IA_WORKERS.min(total.max(1)) {
        let queue = queue.clone();
        let stop = stop.clone();
        let cancel = cancel.clone();
        let tx = tx.clone();
        std::thread::spawn(move || loop {
            if cancel.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed) {
                break;
            }
            let next = queue.lock().ok().and_then(|mut q| q.pop());
            let Some(id) = next else { break };
            let url = format!("https://archive.org/metadata/{}", percent_encode(&id));
            let tracks = http_get_string(&url, 30)
                .and_then(|b| parse_ia_metadata(&id, &b))
                .unwrap_or_default();
            if tx.send((id, tracks)).is_err() {
                break;
            }
        });
    }
    drop(tx);
    let t0 = std::time::Instant::now();
    let mut out = Vec::new();
    let mut done_ids = Vec::new();
    while done_ids.len() < total {
        let elapsed = t0.elapsed();
        let enough = out.len() >= IA_EXPAND_ENOUGH_TRACKS;
        if enough && elapsed >= IA_EXPAND_SOFT_DEADLINE {
            break;
        }
        let wait = if enough {
            IA_EXPAND_SOFT_DEADLINE - elapsed
        } else {
            Duration::from_secs(20)
        };
        match rx.recv_timeout(wait) {
            Ok((id, tracks)) => {
                done_ids.push(id);
                out.extend(tracks);
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if out.len() >= IA_EXPAND_ENOUGH_TRACKS || t0.elapsed() >= Duration::from_secs(20) {
                    break;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    stop.store(true, Ordering::Relaxed);
    (out, done_ids)
}

// ---------------------------------------------------------------- Incompetech (Kevin MacLeod, CC-BY 4.0)

#[derive(Deserialize)]
struct IncPiece {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    filename: Option<String>,
    #[serde(default)]
    length: Option<String>,
    #[serde(default)]
    instruments: Option<String>,
    #[serde(default)]
    genre: Option<String>,
    #[serde(default)]
    feel: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    collection: Option<String>,
}

fn hms_to_secs(s: &str) -> f64 {
    let mut t = 0.0;
    for p in s.split(':') {
        t = t * 60.0 + p.trim().parse::<f64>().unwrap_or(0.0);
    }
    t
}

fn incompetech_genre_name(id: &str) -> &'static str {
    match id {
        "2" => "african",
        "3" => "blues",
        "4" => "classical",
        "5" => "contemporary",
        "6" => "disco",
        "7" => "electronica electronic",
        "8" => "funk",
        "11" => "jazz",
        "12" => "latin",
        "16" => "pop",
        "18" => "reggae",
        "19" => "rock",
        "20" => "silent film score cinematic",
        "21" => "ska",
        "22" => "soundtrack cinematic",
        "25" => "world",
        "26" => "urban hip hop",
        _ => "",
    }
}

/// Incompetech collection codes that fit each vibe preset.
fn incompetech_vibe_collections(q: &str) -> &'static [&'static str] {
    match q {
        "metal" => &["26"],                         // Rock Harder
        "rock" => &["24", "25", "26"],              // Rock Classic / Medium / Harder
        "electronic" => &["12", "18", "7"],         // Hard / Medium Electronic, Disco
        "synthwave" | "cyberpunk" => &["12", "18"], // Hard / Medium Electronic
        "cinematic" => &["33", "35"],               // Action, Darkness and Unease
        "dark ambient" => &["35", "32"],            // Darkness and Unease, Silent Film Dark
        _ => &[],
    }
}

static INCOMPETECH_CACHE: Mutex<Option<String>> = Mutex::new(None);

fn incompetech_catalog() -> Result<String, String> {
    if let Ok(c) = INCOMPETECH_CACHE.lock() {
        if let Some(s) = c.as_ref() {
            return Ok(s.clone());
        }
    }
    let body = http_get_string("https://incompetech.com/music/royalty-free/pieces.json", 40)
        .map_err(|e| format!("Incompetech: {e}"))?;
    if let Ok(mut c) = INCOMPETECH_CACHE.lock() {
        *c = Some(body.clone());
    }
    Ok(body)
}

pub fn parse_incompetech(json: &str, query: &str) -> Result<Vec<OnlineTrack>, String> {
    let pieces: Vec<IncPiece> =
        serde_json::from_str(json).map_err(|e| format!("Incompetech parse error: {e}"))?;
    let q = query.trim().to_ascii_lowercase();
    let terms: Vec<&str> = q.split_whitespace().filter(|t| t.len() >= 3).collect();
    let vibe_cols = incompetech_vibe_collections(&q);
    let mut out = Vec::new();
    for p in pieces {
        let title = p.title.clone().unwrap_or_default().trim().to_string();
        let filename = p.filename.clone().unwrap_or_default();
        if filename.is_empty() {
            continue;
        }
        let genre = incompetech_genre_name(p.genre.as_deref().unwrap_or(""));
        let text = format!(
            "{} {} {} {}",
            title,
            p.feel.clone().unwrap_or_default(),
            p.description.clone().unwrap_or_default(),
            genre
        )
        .to_ascii_lowercase();
        let coll = p.collection.clone().unwrap_or_default();
        let matches = vibe_cols.contains(&coll.as_str())
            || (!terms.is_empty() && terms.iter().all(|t| text.contains(t)))
            || (genre.split_whitespace().any(|g| g == q));
        if !matches {
            continue;
        }
        out.push(OnlineTrack {
            id: format!("inc:{filename}"),
            title,
            artist: "Kevin MacLeod".to_string(),
            duration: hms_to_secs(p.length.as_deref().unwrap_or("0")),
            license: "by".to_string(),
            license_version: "4.0".to_string(),
            source: "Incompetech".to_string(),
            audio_url: format!(
                "https://incompetech.com/music/royalty-free/mp3-royaltyfree/{}",
                percent_encode(&filename)
            ),
            page_url: "https://incompetech.com/music/royalty-free/".to_string(),
            attribution: String::new(),
            filetype: filename,
            ..Default::default()
        });
        let _ = p.instruments.as_deref();
    }
    Ok(out)
}

fn search_incompetech(query: &str) -> Result<Vec<OnlineTrack>, String> {
    let body = incompetech_catalog()?;
    parse_incompetech(&body, query).map_err(|e| format!("Incompetech: {e}"))
}

// ---------------------------------------------------------------- ccMixter

#[derive(Deserialize)]
struct CcmUpload {
    #[serde(default)]
    upload_name: Option<String>,
    #[serde(default)]
    user_real_name: Option<String>,
    #[serde(default)]
    user_name: Option<String>,
    #[serde(default)]
    license_url: Option<String>,
    #[serde(default)]
    file_page_url: Option<String>,
    #[serde(default)]
    files: Option<serde_json::Value>,
}

pub fn parse_ccmixter(json: &str) -> Result<Vec<OnlineTrack>, String> {
    let ups: Vec<CcmUpload> =
        serde_json::from_str(json).map_err(|e| format!("ccMixter parse error: {e}"))?;
    let mut out = Vec::new();
    for u in ups {
        let files: Vec<serde_json::Value> = match u.files {
            Some(serde_json::Value::Array(a)) => a,
            Some(serde_json::Value::String(s)) => serde_json::from_str(&s).unwrap_or_default(),
            _ => Vec::new(),
        };
        let Some(f) = files.iter().find(|f| {
            f.get("download_url")
                .and_then(|v| v.as_str())
                .map(|s| is_audio_name(s))
                .unwrap_or(false)
        }) else {
            continue;
        };
        let url = f.get("download_url").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let dur = f
            .get("file_format_info")
            .and_then(|i| i.get("ps"))
            .map(|v| hms_to_secs(v.as_str().unwrap_or("0")))
            .unwrap_or(0.0);
        let raw_lic = u.license_url.clone().unwrap_or_default();
        let version = raw_lic
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .filter(|v| v.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false))
            .unwrap_or("")
            .to_string();
        let mut artist = u.user_real_name.clone().unwrap_or_default().trim().to_string();
        if artist.is_empty() {
            artist = u.user_name.clone().unwrap_or_default();
        }
        out.push(OnlineTrack {
            id: format!("ccm:{url}"),
            title: u.upload_name.clone().unwrap_or_default().trim().to_string(),
            artist,
            duration: dur,
            license: normalize_license(&raw_lic),
            license_version: version,
            source: "ccMixter".to_string(),
            audio_url: url,
            page_url: u.file_page_url.clone().unwrap_or_default(),
            attribution: String::new(),
            filetype: "mp3".to_string(),
            ..Default::default()
        });
    }
    Ok(out)
}

fn search_ccmixter(query: &str) -> Result<Vec<OnlineTrack>, String> {
    let q = percent_encode(query.trim());
    let mut out = Vec::new();
    let mut err = None;
    for url in [
        format!("https://ccmixter.org/api/query?tags={q}&f=json&limit=100"),
        format!("https://ccmixter.org/api/query?search={q}&f=json&limit=80"),
    ] {
        match http_get_string(&url, 20).and_then(|b| parse_ccmixter(&b)) {
            Ok(v) => out.extend(v),
            Err(e) => err = Some(e),
        }
    }
    if out.is_empty() {
        if let Some(e) = err {
            return Err(format!("ccMixter: {e}"));
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------- merge

fn dedupe_key(t: &OnlineTrack) -> String {
    let norm = |s: &str| {
        s.to_ascii_lowercase()
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect::<String>()
    };
    format!("{}|{}", norm(&t.title), norm(&t.artist))
}

/// Filter by license/duration, drop duplicates (same URL or same title+artist across
/// formats/sources), and interleave sources so results aren't dominated by one catalog.
pub fn merge_and_rank(
    per_source: Vec<Vec<OnlineTrack>>,
    filter: LicenseFilter,
    min_duration: f64,
    cap: usize,
) -> Vec<OnlineTrack> {
    let mut lists: Vec<Vec<OnlineTrack>> = per_source
        .into_iter()
        .map(|v| {
            let mut f = filter_tracks(v, filter, min_duration);
            f.retain(|t| t.duration <= MAX_TRACK_SECS);
            f
        })
        .collect();
    let mut seen_url = std::collections::HashSet::new();
    let mut seen_key = std::collections::HashSet::new();
    let mut out = Vec::new();
    let mut idx = 0;
    while out.len() < cap && lists.iter().any(|l| idx < l.len()) {
        for l in &mut lists {
            if idx >= l.len() || out.len() >= cap {
                continue;
            }
            let t = l[idx].clone();
            let key = dedupe_key(&t);
            if !seen_url.insert(t.audio_url.clone()) {
                continue;
            }
            if key.len() > 3 && !seen_key.insert(key) {
                continue;
            }
            out.push(t);
        }
        idx += 1;
    }
    out
}

/// Internet Archive items left over after a search, so "Fetch More from Web" can expand more.
#[derive(Debug, Clone, Default)]
pub struct IaCursor {
    pub listing: IaListing,
    /// Items already expanded (finished). Unfinished / not-yet-tried items stay available.
    pub done: std::collections::HashSet<String>,
}

impl IaCursor {
    pub fn remaining(&self) -> usize {
        self.listing
            .safe
            .iter()
            .chain(self.listing.other.iter())
            .filter(|id| !self.done.contains(*id))
            .count()
    }
}

#[derive(Debug, Clone)]
pub struct SearchOutcome {
    pub tracks: Vec<OnlineTrack>,
    pub notes: Vec<String>,
    pub ia: IaCursor,
}

#[derive(Debug, Clone)]
pub struct MoreOutcome {
    pub tracks: Vec<OnlineTrack>,
    pub ia: IaCursor,
    pub added: usize,
}

fn usable(t: &OnlineTrack) -> bool {
    !t.audio_url.trim().is_empty()
        && license_allowed(&t.license, LicenseFilter::AllCc)
        && t.duration >= MIN_USABLE_SECS
        && t.duration <= MAX_TRACK_SECS
}

/// Build the loaded pool: YouTube-safe (CC0/PD/CC-BY) tracks first, interleaved across
/// sources, then other Creative Commons tracks appended after them. No duration filtering
/// beyond the sanity bounds, so length filtering can happen instantly client-side.
pub fn build_pool(per_source: Vec<Vec<OnlineTrack>>, cap: usize) -> Vec<OnlineTrack> {
    let safe = merge_and_rank(per_source.clone(), LicenseFilter::YoutubeSafe, MIN_USABLE_SECS, cap);
    let mut out: Vec<OnlineTrack> = safe;
    if out.len() < cap {
        let others = merge_and_rank(per_source, LicenseFilter::AllCc, MIN_USABLE_SECS, cap * 4);
        let mut seen_url: std::collections::HashSet<String> = out.iter().map(|t| t.audio_url.clone()).collect();
        let mut seen_key: std::collections::HashSet<String> = out.iter().map(dedupe_key).filter(|k| k.len() > 3).collect();
        for t in others {
            if out.len() >= cap {
                break;
            }
            if license_youtube_safe(&t.license) {
                continue;
            }
            let key = dedupe_key(&t);
            if !seen_url.insert(t.audio_url.clone()) {
                continue;
            }
            if key.len() > 3 && !seen_key.insert(key) {
                continue;
            }
            out.push(t);
        }
    }
    out
}

/// Append newly fetched tracks to an existing pool (YouTube-safe new ones first), skipping
/// duplicates already in the pool. Returns how many were added.
pub fn append_to_pool(pool: &mut Vec<OnlineTrack>, new_tracks: Vec<OnlineTrack>) -> usize {
    let fresh = build_pool(vec![new_tracks], POOL_CAP);
    let mut seen_url: std::collections::HashSet<String> = pool.iter().map(|t| t.audio_url.clone()).collect();
    let mut seen_key: std::collections::HashSet<String> = pool.iter().map(dedupe_key).filter(|k| k.len() > 3).collect();
    let before = pool.len();
    for t in fresh {
        let key = dedupe_key(&t);
        if !seen_url.insert(t.audio_url.clone()) {
            continue;
        }
        if key.len() > 3 && !seen_key.insert(key) {
            continue;
        }
        pool.push(t);
    }
    pool.len() - before
}

/// Search Openverse, Internet Archive, Incompetech and ccMixter in parallel and load a big
/// pool of tracks of every usable length and every CC license.
pub fn search_music(query: &str, cancel: &Arc<AtomicBool>) -> Result<SearchOutcome, String> {
    search_music_with(query, &SearchOptions::default(), cancel)
}

#[allow(dead_code)]
fn legacy_search_music(query: &str, cancel: &Arc<AtomicBool>) -> Result<SearchOutcome, String> {
    let q = query.trim();
    if q.is_empty() {
        return Err("Type something to search for.".to_string());
    }
    let (q1, q2, q3, q4) = (q.to_string(), q.to_string(), q.to_string(), q.to_string());
    let ov = std::thread::spawn(move || {
        let t = std::time::Instant::now();
        let r = search_openverse(&q1);
        if timing_enabled() {
            eprintln!("[timing] Openverse {:.2}s", t.elapsed().as_secs_f64());
        }
        r
    });
    let inc = std::thread::spawn(move || {
        let t = std::time::Instant::now();
        let r = search_incompetech(&q2);
        if timing_enabled() {
            eprintln!("[timing] Incompetech {:.2}s", t.elapsed().as_secs_f64());
        }
        r
    });
    let ccm = std::thread::spawn(move || {
        let t = std::time::Instant::now();
        let r = search_ccmixter(&q3);
        if timing_enabled() {
            eprintln!("[timing] ccMixter {:.2}s", t.elapsed().as_secs_f64());
        }
        r
    });
    let cancel_ia = cancel.clone();
    let ia = std::thread::spawn(move || -> Result<(Vec<OnlineTrack>, IaCursor), String> {
        let t_list = std::time::Instant::now();
        let listing = ia_list_candidates(&q4)?;
        if timing_enabled() {
            eprintln!("[timing] IA listing {:.2}s ({} safe, {} other)", t_list.elapsed().as_secs_f64(), listing.safe.len(), listing.other.len());
        }
        let t_exp = std::time::Instant::now();
        let ids = ia_take_batch(&listing, &std::collections::HashSet::new(), IA_ALBUMS_PER_BATCH);
        let (tracks, done) = ia_expand_items(ids, &cancel_ia);
        if timing_enabled() {
            eprintln!("[timing] IA expand {:.2}s -> {} tracks", t_exp.elapsed().as_secs_f64(), tracks.len());
        }
        Ok((
            tracks,
            IaCursor {
                listing,
                done: done.into_iter().collect(),
            },
        ))
    });

    let (ia_tracks, ia_cursor, ia_err) = match ia.join() {
        Ok(Ok((t, c))) => (t, c, None),
        Ok(Err(e)) => (Vec::new(), IaCursor::default(), Some(e)),
        Err(_) => (Vec::new(), IaCursor::default(), Some("thread panicked".to_string())),
    };
    let named: Vec<(&str, Result<Vec<OnlineTrack>, String>)> = vec![
        (
            "Internet Archive",
            match ia_err {
                Some(e) => Err(e),
                None => Ok(ia_tracks),
            },
        ),
        ("Incompetech", inc.join().unwrap_or_else(|_| Err("Incompetech: thread panicked".into()))),
        ("Openverse", ov.join().unwrap_or_else(|_| Err("Openverse: thread panicked".into()))),
        ("ccMixter", ccm.join().unwrap_or_else(|_| Err("ccMixter: thread panicked".into()))),
    ];

    let mut notes = Vec::new();
    let mut per_source = Vec::new();
    let mut errors = 0;
    for (name, res) in named {
        match res {
            Ok(v) => {
                let usable_n = v.iter().filter(|t| usable(t)).count();
                notes.push(format!("{name}: {usable_n}"));
                per_source.push(v);
            }
            Err(e) => {
                errors += 1;
                notes.push(if e.starts_with(name) { e } else { format!("{name}: {e}") });
            }
        }
    }
    if errors == 4 {
        return Err(format!("Music search failed (offline?). {}", notes.join(" | ")));
    }
    let tracks = build_pool(per_source, POOL_CAP);
    Ok(SearchOutcome {
        tracks,
        notes,
        ia: ia_cursor,
    })
}

/// Expand the next batch of Internet Archive items and return them (not yet merged).
pub fn fetch_more_ia(cursor: &IaCursor, existing: &[OnlineTrack], cancel: &Arc<AtomicBool>) -> MoreOutcome {
    let ids = ia_take_batch(&cursor.listing, &cursor.done, IA_ALBUMS_PER_BATCH);
    let (fetched, done) = ia_expand_items(ids, cancel);
    let mut done_set = cursor.done.clone();
    done_set.extend(done);
    let mut pool = existing.to_vec();
    let before = pool.len();
    append_to_pool(&mut pool, fetched);
    let added = pool.len() - before;
    MoreOutcome {
        tracks: pool,
        ia: IaCursor {
            listing: cursor.listing.clone(),
            done: done_set,
        },
        added,
    }
}

// ---------------------------------------------------------------- live filter (client-side)

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DurationInput {
    /// Nothing typed: no length filter.
    Empty,
    Valid(f64),
    /// Partial or invalid text (e.g. "3:", "abc"): keep the previous list, show a hint.
    Invalid,
}

/// Parse a length typed by the user: seconds ("190", "45", "190s") or m:ss ("3:10", "03:10"),
/// also h:mm:ss.
pub fn parse_duration_input(s: &str) -> DurationInput {
    let t = s.trim().to_ascii_lowercase();
    let t = t.trim_end_matches(|c: char| c == 's' || c == ' ').trim();
    if t.is_empty() {
        return DurationInput::Empty;
    }
    if t.contains(':') {
        let parts: Vec<&str> = t.split(':').map(|p| p.trim()).collect();
        if parts.len() > 3 {
            return DurationInput::Invalid;
        }
        let mut total = 0.0;
        for (i, p) in parts.iter().enumerate() {
            if p.is_empty() || !p.chars().all(|c| c.is_ascii_digit() || c == '.') {
                return DurationInput::Invalid;
            }
            let Ok(v) = p.parse::<f64>() else {
                return DurationInput::Invalid;
            };
            if i > 0 && v >= 60.0 {
                return DurationInput::Invalid;
            }
            total = total * 60.0 + v;
        }
        return DurationInput::Valid(total);
    }
    match t.parse::<f64>() {
        Ok(v) if v.is_finite() && v >= 0.0 => DurationInput::Valid(v),
        _ => DurationInput::Invalid,
    }
}

/// Format seconds as m:ss (or h:mm:ss).
pub fn fmt_mss(secs: f64) -> String {
    let total = secs.round().max(0.0) as u64;
    let (h, m, s) = (total / 3600, (total % 3600) / 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LengthMode {
    AtLeastClosest,
    AtLeastRelevance,
    Around,
}

impl LengthMode {
    pub const ALL: [LengthMode; 3] = [
        LengthMode::AtLeastClosest,
        LengthMode::AtLeastRelevance,
        LengthMode::Around,
    ];
    pub fn label(self) -> &'static str {
        match self {
            LengthMode::AtLeastClosest => "At least (closest first)",
            LengthMode::AtLeastRelevance => "At least (relevance)",
            LengthMode::Around => "Around (±30s)",
        }
    }
    pub fn short(self) -> &'static str {
        match self {
            LengthMode::AtLeastClosest => "closest first",
            LengthMode::AtLeastRelevance => "relevance",
            LengthMode::Around => "around ±30s",
        }
    }
}

pub const AROUND_WINDOW_SECS: f64 = 30.0;

/// Filter and sort the loaded pool client-side. Returns indices into the pool.
pub fn live_filter(
    pool: &[OnlineTrack],
    license: LicenseFilter,
    target: Option<f64>,
    mode: LengthMode,
    text: &str,
) -> Vec<usize> {
    let needle = text.trim().to_ascii_lowercase();
    let mut idx: Vec<usize> = (0..pool.len())
        .filter(|&i| {
            let t = &pool[i];
            if !license_allowed(&t.license, license) {
                return false;
            }
            if !needle.is_empty() {
                let hay = format!("{} {} {}", t.title, t.artist, t.source).to_ascii_lowercase();
                if !hay.contains(&needle) {
                    return false;
                }
            }
            match target {
                None => true,
                Some(tg) => match mode {
                    LengthMode::AtLeastClosest | LengthMode::AtLeastRelevance => t.duration + 0.5 >= tg,
                    LengthMode::Around => (t.duration - tg).abs() <= AROUND_WINDOW_SECS + 0.5,
                },
            }
        })
        .collect();
    if let Some(tg) = target {
        match mode {
            LengthMode::AtLeastClosest | LengthMode::Around => {
                idx.sort_by(|&a, &b| {
                    let da = (pool[a].duration - tg).abs();
                    let db = (pool[b].duration - tg).abs();
                    da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal).then(a.cmp(&b))
                });
            }
            LengthMode::AtLeastRelevance => {}
        }
    }
    idx
}

/// Filter and rank the loaded pool client-side with optional slop filtering & quality ranking.
pub fn live_filter_curated(
    pool: &[OnlineTrack],
    license: LicenseFilter,
    target: Option<f64>,
    mode: LengthMode,
    text: &str,
    curated_only: bool,
) -> Vec<usize> {
    let mut idx = live_filter(pool, license, target, mode, text);
    if curated_only {
        idx.retain(|&i| !is_slop_track(&pool[i]));
    }
    // When not strictly sorting by duration proximity, rank higher-quality studio/curated tracks first
    let sort_by_duration = target.is_some()
        && matches!(mode, LengthMode::AtLeastClosest | LengthMode::Around);
    if !sort_by_duration {
        idx.sort_by(|&a, &b| {
            track_quality_score(&pool[b])
                .cmp(&track_quality_score(&pool[a]))
                .then(a.cmp(&b))
        });
    }
    idx
}

// ---------------------------------------------------------------- download

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct TrackMeta {
    pub title: String,
    pub artist: String,
    pub license: String,
    pub license_version: String,
    pub license_badge: String,
    pub attribution: String,
    pub source: String,
    pub source_url: String,
    pub page_url: String,
    pub duration: f64,
}

pub fn download_track(
    track: &OnlineTrack,
    music_dir: &Path,
    progress: &dyn Fn(u64, Option<u64>),
    cancel: &Arc<AtomicBool>,
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(music_dir)
        .map_err(|e| format!("Could not create music folder {}: {e}", music_dir.display()))?;
    let mut resp = agent(600)
        .get(&track.audio_url)
        .call()
        .map_err(|e| format!("Download failed: {e}"))?;
    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    if let Some(ct) = &content_type {
        if ct.contains("text/html") {
            return Err("The download link returned a web page instead of audio.".to_string());
        }
    }
    let total = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok());
    let ext = ext_from_url_or_type(&track.audio_url, &track.filetype_ext(), content_type.as_deref());
    let stem = track_file_stem(&track.title, &track.artist);
    let dest = unique_audio_path(music_dir, &stem, &ext);
    let part = dest.with_extension(format!("{ext}.part"));

    let mut reader = resp.body_mut().as_reader();
    let mut file = std::fs::File::create(&part)
        .map_err(|e| format!("Could not write {}: {e}", part.display()))?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut done = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            drop(file);
            let _ = std::fs::remove_file(&part);
            return Err("Download cancelled.".to_string());
        }
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("Download interrupted: {e}"))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])
            .map_err(|e| format!("Could not write {}: {e}", part.display()))?;
        done += n as u64;
        progress(done, total);
    }
    file.flush().ok();
    drop(file);
    if done < 1024 {
        let _ = std::fs::remove_file(&part);
        return Err("Downloaded file is empty or too small to be audio.".to_string());
    }
    std::fs::rename(&part, &dest).map_err(|e| format!("Could not save {}: {e}", dest.display()))?;

    let meta = TrackMeta {
        title: track.title.clone(),
        artist: track.artist.clone(),
        license: track.license.clone(),
        license_version: track.license_version.clone(),
        license_badge: license_badge(&track.license, &track.license_version),
        attribution: track.credit(),
        source: track.source.clone(),
        source_url: track.audio_url.clone(),
        page_url: track.page_url.clone(),
        duration: track.duration,
    };
    if let Ok(json) = serde_json::to_string_pretty(&meta) {
        let _ = std::fs::write(sidecar_path(&dest), json);
    }
    Ok(dest)
}

impl OnlineTrack {
    fn filetype_ext(&self) -> String {
        // For IA tracks filetype stores the file name; for Openverse it's like "mp3"/"mp32".
        let f = self.filetype.to_ascii_lowercase();
        if let Some(ext) = Path::new(&f).extension().and_then(|e| e.to_str()) {
            if AUDIO_EXTS.contains(&ext) {
                return ext.to_string();
            }
        }
        f
    }
}

pub fn read_sidecar(audio: &Path) -> Option<TrackMeta> {
    let text = std::fs::read_to_string(sidecar_path(audio)).ok()?;
    serde_json::from_str(&text).ok()
}

// ---------------------------------------------------------------- local library

#[derive(Debug, Clone)]
pub struct LibraryTrack {
    pub path: PathBuf,
    pub file_name: String,
    pub size: u64,
    pub mtime: SystemTime,
    pub meta: Option<TrackMeta>,
    pub duration: Option<f64>,
    pub bpm: Option<f64>,
    pub beats: Option<usize>,
}

pub fn is_audio_file(p: &Path) -> bool {
    p.is_file()
        && p.extension()
            .and_then(|e| e.to_str())
            .map(|e| AUDIO_EXTS.contains(&e.to_ascii_lowercase().as_str()))
            .unwrap_or(false)
}

pub fn scan_library(music_dir: &Path) -> Vec<LibraryTrack> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(music_dir) {
        for e in entries.flatten() {
            let p = e.path();
            if !is_audio_file(&p) {
                continue;
            }
            let meta_fs = std::fs::metadata(&p).ok();
            out.push(LibraryTrack {
                file_name: p
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default(),
                size: meta_fs.as_ref().map(|m| m.len()).unwrap_or(0),
                mtime: meta_fs
                    .and_then(|m| m.modified().ok())
                    .unwrap_or(SystemTime::UNIX_EPOCH),
                meta: read_sidecar(&p),
                path: p,
                duration: None,
                bpm: None,
                beats: None,
            });
        }
    }
    out.sort_by(|a, b| b.mtime.cmp(&a.mtime).then_with(|| a.file_name.cmp(&b.file_name)));
    out
}

/// Copy a local audio file into the music library (no overwrite).
pub fn import_local_track(src: &Path, music_dir: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(music_dir)
        .map_err(|e| format!("Could not create music folder: {e}"))?;
    if src.parent() == Some(music_dir) {
        return Ok(src.to_path_buf());
    }
    let stem = safe_filename(
        &src.file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "track".into()),
    );
    let ext = src
        .extension()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_else(|| "mp3".into());
    let dest = unique_audio_path(music_dir, &stem, &ext);
    std::fs::copy(src, &dest).map_err(|e| format!("Could not import {}: {e}", src.display()))?;
    Ok(dest)
}


/// Universal YouTube Studio Audio Library URL (redirects any logged-in creator to their Audio Library).
pub const YOUTUBE_AUDIO_LIBRARY_URL: &str = "https://www.youtube.com/audiolibrary";

/// Standard audio extensions accepted when importing tracks from Downloads.
const DOWNLOADS_AUDIO_EXTS: &[&str] = &["mp3", "wav", "ogg", "flac", "m4a"];

/// Locate the user's standard Downloads directory (`%USERPROFILE%\Downloads` or `~/Downloads`).
pub fn user_downloads_dir() -> Option<PathBuf> {
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .ok()?;
    let dl = PathBuf::from(home).join("Downloads");
    if dl.is_dir() {
        Some(dl)
    } else {
        None
    }
}

#[derive(Debug, Clone, Default)]
pub struct DownloadsImportResult {
    pub imported: Vec<PathBuf>,
    pub skipped_existing: usize,
    pub errors: Vec<String>,
}

/// Scan `source_dir` for audio files (.mp3, .wav, .ogg, .flac, .m4a), sorted newest-first,
/// and copy any tracks not already present in `music_dir` (by filename, without overwriting).
pub fn import_audio_from_dir(source_dir: &Path, music_dir: &Path) -> DownloadsImportResult {
    let mut res = DownloadsImportResult::default();
    if !source_dir.is_dir() {
        res.errors.push(format!("Folder not found: {}", source_dir.display()));
        return res;
    }
    if let Err(e) = std::fs::create_dir_all(music_dir) {
        res.errors.push(format!("Could not create music folder: {e}"));
        return res;
    }

    // Collect existing filenames (lowercased) in music_dir to skip duplicates cleanly
    let mut existing: std::collections::HashSet<String> = std::collections::HashSet::new();
    if let Ok(entries) = std::fs::read_dir(music_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() {
                if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                    existing.insert(name.to_ascii_lowercase());
                }
            }
        }
    }

    // Gather candidate audio files from source_dir
    let mut candidates: Vec<(PathBuf, SystemTime, String)> = Vec::new();
    let Ok(entries) = std::fs::read_dir(source_dir) else {
        res.errors.push(format!("Could not read folder: {}", source_dir.display()));
        return res;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let ext = p
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        if !DOWNLOADS_AUDIO_EXTS.contains(&ext.as_str()) {
            continue;
        }
        let mtime = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let fname = p
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("track")
            .to_string();
        candidates.push((p, mtime, fname));
    }

    // Newest first
    candidates.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.2.cmp(&b.2)));

    for (src, _mtime, raw_name) in candidates {
        let stem = safe_filename(
            &src.file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "track".into()),
        );
        let ext = src
            .extension()
            .map(|s| s.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_else(|| "mp3".into());
        let dest_name = format!("{stem}.{ext}");
        let raw_lower = raw_name.to_ascii_lowercase();
        let dest_lower = dest_name.to_ascii_lowercase();
        if existing.contains(&raw_lower) || existing.contains(&dest_lower) {
            res.skipped_existing += 1;
            continue;
        }
        let dest = music_dir.join(&dest_name);
        if dest.exists() {
            res.skipped_existing += 1;
            existing.insert(dest_lower);
            continue;
        }
        match std::fs::copy(&src, &dest) {
            Ok(_) => {
                existing.insert(raw_lower);
                existing.insert(dest_lower);
                res.imported.push(dest);
            }
            Err(e) => {
                res.errors.push(format!("Could not import {}: {e}", src.display()));
            }
        }
    }

    res
}

// ---------------------------------------------------------------- BPM cache

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct BpmCacheEntry {
    pub size: u64,
    pub mtime_secs: u64,
    pub bpm: f64,
    pub beats: Vec<f64>,
    pub duration: f64,
}

pub type BpmCache = HashMap<String, BpmCacheEntry>;

fn mtime_secs(t: SystemTime) -> u64 {
    t.duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn bpm_cache_path(music_dir: &Path) -> PathBuf {
    music_dir.join(BPM_CACHE_FILE)
}

pub fn load_bpm_cache(music_dir: &Path) -> BpmCache {
    std::fs::read_to_string(bpm_cache_path(music_dir))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

pub fn save_bpm_cache(music_dir: &Path, cache: &BpmCache) -> Result<(), String> {
    std::fs::create_dir_all(music_dir).map_err(|e| e.to_string())?;
    let json = serde_json::to_string_pretty(cache).map_err(|e| e.to_string())?;
    std::fs::write(bpm_cache_path(music_dir), json).map_err(|e| e.to_string())
}

pub fn cache_lookup<'a>(cache: &'a BpmCache, t: &LibraryTrack) -> Option<&'a BpmCacheEntry> {
    let key = t.file_name.clone();
    cache
        .get(&key)
        .filter(|e| e.size == t.size && e.mtime_secs == mtime_secs(t.mtime))
}

pub fn cache_store(cache: &mut BpmCache, t: &LibraryTrack, bpm: f64, beats: Vec<f64>, duration: f64) {
    cache.insert(
        t.file_name.clone(),
        BpmCacheEntry {
            size: t.size,
            mtime_secs: mtime_secs(t.mtime),
            bpm,
            beats,
            duration,
        },
    );
}

// ---------------------------------------------------------------- preview player

/// Build ffplay CLI args for audio preview with volume (0-100) and optional start offset.
pub fn build_music_preview_args(target: &str, volume: u8, start_secs: f64) -> Vec<String> {
    let vol = volume.min(100);
    let mut args = vec![
        "-nodisp".to_string(),
        "-autoexit".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-volume".to_string(),
        vol.to_string(),
    ];
    if start_secs > 0.25 {
        args.push("-ss".to_string());
        args.push(format!("{start_secs:.2}"));
    }
    args.push(target.to_string());
    args
}


static PREVIEW_LOG_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// ffplay reports failures such as "No such file or directory" or "Invalid data found"
/// on stderr while still exiting with status 0, so stderr has to be inspected.
pub fn ffplay_stderr_indicates_error(stderr: &str) -> bool {
    stderr.lines().any(|l| {
        let l = l.to_ascii_lowercase();
        [
            "no such file",
            "invalid data",
            "error",
            "failed",
            "could not",
            "cannot",
            "unable to",
            "not found",
            "server returned",
            "permission denied",
            "connection refused",
            "no such device",
        ]
        .iter()
        .any(|k| l.contains(k))
    })
}

/// Turn ffplay's stderr into a short, user-facing message.
pub fn summarize_ffplay_error(target: &str, stderr: &str, code: Option<i32>) -> String {
    let lines: Vec<&str> = stderr
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    let detail = lines
        .iter()
        .rev()
        .find(|l| ffplay_stderr_indicates_error(l))
        .or(lines.last())
        .map(|l| {
            // Drop a leading "<path/url>: " prefix so local folders aren't echoed back.
            let l = l.to_string();
            match l.strip_prefix(target).and_then(|r| r.strip_prefix(": ")) {
                Some(rest) if !rest.trim().is_empty() => rest.trim().to_string(),
                _ => l,
            }
        })
        .unwrap_or_else(|| match code {
            Some(c) => format!("ffplay exited with code {c}"),
            None => "ffplay exited unexpectedly".to_string(),
        });
    let name = if target.starts_with("http://") || target.starts_with("https://") {
        target.to_string()
    } else {
        Path::new(target)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| target.to_string())
    };
    format!("Couldn't play preview of {name}: {detail}")
}

/// Plays one preview at a time with ffplay (no window) and live volume control.
/// Changing volume while playing restarts ffplay seamlessly at the approximate elapsed position.
/// ffplay's stderr is captured so playback failures can be shown in the UI instead of failing silently.
pub struct PreviewPlayer {
    child: Option<Child>,
    current: Option<String>,
    ffplay_path: Option<PathBuf>,
    started_at: Option<std::time::Instant>,
    start_offset: f64,
    volume: u8,
    stderr_log: Option<PathBuf>,
    last_error: Option<String>,
}

impl PreviewPlayer {
    pub fn new() -> Self {
        Self {
            child: None,
            current: None,
            ffplay_path: None,
            started_at: None,
            start_offset: 0.0,
            volume: 45,
            stderr_log: None,
            last_error: None,
        }
    }

    pub fn play(&mut self, ffplay: &Path, target: &str) -> Result<(), String> {
        self.play_with_volume(ffplay, target, self.volume, 0.0)
    }

    pub fn play_with_volume(
        &mut self,
        ffplay: &Path,
        target: &str,
        volume: u8,
        start_secs: f64,
    ) -> Result<(), String> {
        self.stop();
        self.last_error = None;
        let vol = volume.min(100);
        let args = build_music_preview_args(target, vol, start_secs);
        let n = PREVIEW_LOG_COUNTER.fetch_add(1, Ordering::Relaxed);
        let log = std::env::temp_dir().join(format!(
            "clipfarm-preview-{}-{n}.log",
            std::process::id()
        ));
        let stderr_cfg = match std::fs::File::create(&log) {
            Ok(f) => std::process::Stdio::from(f),
            Err(_) => std::process::Stdio::null(),
        };
        let mut child = crate::ffmpeg::cmd_no_window(ffplay)
            .args(&args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(stderr_cfg)
            .spawn()
            .map_err(|e| {
                let _ = std::fs::remove_file(&log);
                format!("Could not start ffplay ({}): {e}", ffplay.display())
            })?;
        self.stderr_log = log.is_file().then(|| log.clone());
        // Catch instant failures (e.g. ffplay missing a DLL, unreadable file) right away so the
        // caller can show the error. Slower failures are picked up by `playing()` / `poll_error()`.
        std::thread::sleep(std::time::Duration::from_millis(120));
        if let Ok(Some(status)) = child.try_wait() {
            let err = self.read_stderr_log();
            self.cleanup_stderr_log();
            // ffplay exits with code 0 even when it cannot open the input, so any error
            // text on stderr counts as a failure too.
            if !status.success() || ffplay_stderr_indicates_error(&err) {
                return Err(summarize_ffplay_error(target, &err, status.code()));
            }
            // Exited cleanly right away with no errors: a very short clip finished. Not an error.
        }
        self.child = Some(child);
        self.current = Some(target.to_string());
        self.ffplay_path = Some(ffplay.to_path_buf());
        self.started_at = Some(std::time::Instant::now());
        self.start_offset = start_secs.max(0.0);
        self.volume = vol;
        Ok(())
    }

    fn read_stderr_log(&self) -> String {
        self.stderr_log
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .map(|b| String::from_utf8_lossy(&b).to_string())
            .unwrap_or_default()
    }

    fn cleanup_stderr_log(&mut self) {
        if let Some(p) = self.stderr_log.take() {
            let _ = std::fs::remove_file(p);
        }
    }

    /// Take the most recent playback error (if any) so the UI can display it.
    pub fn take_error(&mut self) -> Option<String> {
        self.last_error.take()
    }

    /// True while a preview process is active (used to keep the UI repainting so
    /// asynchronous playback failures are noticed promptly).
    pub fn is_active(&self) -> bool {
        self.child.is_some()
    }

    /// Update volume; if a track is currently playing, restart seamlessly at current position.
    pub fn set_volume(&mut self, volume: u8) {
        let vol = volume.min(100);
        if vol == self.volume {
            return;
        }
        self.volume = vol;
        if let (Some(target), Some(ffplay)) = (self.playing(), self.ffplay_path.clone()) {
            let elapsed = self.elapsed_secs();
            if let Err(e) = self.play_with_volume(&ffplay, &target, vol, elapsed) {
                self.last_error = Some(e);
            }
        }
    }

    pub fn elapsed_secs(&self) -> f64 {
        self.start_offset
            + self
                .started_at
                .map(|t| t.elapsed().as_secs_f64())
                .unwrap_or(0.0)
    }

    pub fn stop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        self.cleanup_stderr_log();
        self.current = None;
        self.started_at = None;
        self.start_offset = 0.0;
    }

    /// Returns the currently playing target, clearing it if playback finished on its own.
    /// If ffplay exited with an error, the message is stored for `take_error()`.
    pub fn playing(&mut self) -> Option<String> {
        if let Some(c) = self.child.as_mut() {
            let finished = match c.try_wait() {
                Ok(Some(status)) => {
                    let err = self.read_stderr_log();
                    if !status.success() || ffplay_stderr_indicates_error(&err) {
                        let target = self.current.clone().unwrap_or_default();
                        self.last_error = Some(summarize_ffplay_error(&target, &err, status.code()));
                    }
                    true
                }
                Err(e) => {
                    self.last_error = Some(format!("Preview playback error: {e}"));
                    true
                }
                Ok(None) => false,
            };
            if finished {
                self.child = None;
                self.current = None;
                self.started_at = None;
                self.start_offset = 0.0;
                self.cleanup_stderr_log();
            }
        }
        self.current.clone()
    }
}

impl Drop for PreviewPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}
