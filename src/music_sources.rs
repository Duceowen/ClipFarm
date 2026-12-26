//! Clean music sources for the Music Library (v0.4.2).
//!
//! Only catalogs whose license is set by the rights holder / the catalog itself are used:
//! * **Incompetech** (Kevin MacLeod, CC-BY 4.0) - official `pieces.json` catalog, all instrumental.
//! * **OpenGameArt.org** - game music filtered server-side to CC0 / CC-BY 3.0 / CC-BY 4.0, with the
//!   license re-checked on every track page.
//! * **Jamendo via Openverse** - Jamendo tracks carry Jamendo's own `instrumental` / `vocal` tags.
//!
//! Uncurated Internet Archive user uploads, Freesound and Wikimedia (via Openverse) and ccMixter are
//! no longer searched: uploaders can tag commercial albums as "public domain" there, and those
//! sources are full of sound effects, spoken word and AI-vocal uploads.

use super::*;

// ---------------------------------------------------------------- presets & sources

/// Quick vibe buttons for gaming / kill clips. The first one is the default view.
pub const ACTION_PRESETS: [&str; 6] = [
    "Action / Kill Clips",
    "Metal / Hard Rock",
    "Synthwave",
    "Fast Electronic",
    "Epic / Boss",
    "Phonk / Bass",
];

pub const DEFAULT_PRESET: &str = "Action / Kill Clips";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MusicSource {
    /// Incompetech + OpenGameArt + Jamendo instrumentals, merged.
    CuratedAction,
    Incompetech,
    OpenGameArt,
    Jamendo,
}

impl MusicSource {
    pub const ALL: [MusicSource; 4] = [
        MusicSource::CuratedAction,
        MusicSource::Incompetech,
        MusicSource::OpenGameArt,
        MusicSource::Jamendo,
    ];

    pub fn label(self) -> &'static str {
        match self {
            MusicSource::CuratedAction => "Curated Action (CC0 / CC-BY)",
            MusicSource::Incompetech => "Incompetech - Kevin MacLeod (CC-BY)",
            MusicSource::OpenGameArt => "OpenGameArt (CC0 / CC-BY)",
            MusicSource::Jamendo => "Jamendo via Openverse (CC)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchOptions {
    pub source: MusicSource,
    /// Keep only tracks the source marks as instrumental (default true).
    pub instrumental_only: bool,
    /// Drop AI-generated uploads and, for Jamendo, uploads from 2023 onward (default true).
    pub filter_ai: bool,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            source: MusicSource::CuratedAction,
            instrumental_only: true,
            filter_ai: true,
        }
    }
}

/// A vibe preset expanded into per-source queries.
#[derive(Debug, Clone, PartialEq)]
pub struct PresetPlan {
    /// OpenGameArt search terms (each searched separately).
    pub oga_terms: Vec<String>,
    /// Jamendo (Openverse) search terms.
    pub jamendo_terms: Vec<String>,
    /// Incompetech collection ids that fit the vibe.
    pub inc_collections: Vec<String>,
    /// Words that make an Incompetech piece fit the vibe (title / feel / description / genre / instruments).
    pub inc_words: Vec<String>,
    /// Prefer fast tracks (BPM / Jamendo speed tags) when ranking.
    pub prefer_fast: bool,
}

fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// Expand a preset label (or a free-text query) into source queries.
pub fn preset_plan(query: &str) -> PresetPlan {
    let q = query.trim().to_ascii_lowercase();
    match q.as_str() {
        "action / kill clips" | "action" | "kill clips" => PresetPlan {
            oga_terms: strs(&["action", "battle", "combat"]),
            jamendo_terms: strs(&["action", "battle"]),
            inc_collections: strs(&["33", "26", "12"]),
            inc_words: strs(&["action", "aggressive", "intense", "driving"]),
            prefer_fast: true,
        },
        "metal / hard rock" | "metal" | "rock" => PresetPlan {
            oga_terms: strs(&["metal", "hard rock"]),
            jamendo_terms: strs(&["metal", "hard rock"]),
            inc_collections: strs(&["26", "25", "24"]),
            inc_words: strs(&["metal", "rock", "aggressive"]),
            prefer_fast: true,
        },
        "synthwave" | "cyberpunk" => PresetPlan {
            oga_terms: strs(&["synthwave", "retrowave", "outrun"]),
            jamendo_terms: strs(&["synthwave", "retrowave", "synth"]),
            inc_collections: strs(&["12", "18"]),
            inc_words: strs(&["synthwave", "retro", "80s", "synth"]),
            prefer_fast: true,
        },
        "fast electronic" | "electronic" | "edm / bass" => PresetPlan {
            oga_terms: strs(&["electronic", "techno", "drum and bass"]),
            jamendo_terms: strs(&["electronic", "techno", "electro"]),
            inc_collections: strs(&["12", "18", "7"]),
            inc_words: strs(&["electronic", "techno", "electro"]),
            prefer_fast: true,
        },
        "epic / boss" | "boss fight / epic" | "cinematic" => PresetPlan {
            oga_terms: strs(&["boss", "epic battle"]),
            jamendo_terms: strs(&["epic", "battle"]),
            inc_collections: strs(&["33", "22"]),
            inc_words: strs(&["epic", "action", "battle"]),
            prefer_fast: false,
        },
        "phonk / bass" | "phonk" => PresetPlan {
            oga_terms: strs(&["phonk", "dubstep"]),
            jamendo_terms: strs(&["phonk", "dubstep", "drum and bass"]),
            inc_collections: strs(&["12", "26"]),
            inc_words: strs(&["phonk", "bass", "aggressive"]),
            prefer_fast: true,
        },
        "dark ambient" => PresetPlan {
            oga_terms: strs(&["dark ambient"]),
            jamendo_terms: strs(&["dark ambient"]),
            inc_collections: strs(&["35", "32"]),
            inc_words: strs(&["dark", "eerie"]),
            prefer_fast: false,
        },
        _ => {
            let term = query.trim().to_string();
            let words: Vec<String> = q
                .split_whitespace()
                .filter(|w| w.len() >= 3)
                .map(|w| w.to_string())
                .collect();
            PresetPlan {
                oga_terms: vec![term.clone()],
                jamendo_terms: vec![term],
                inc_collections: Vec::new(),
                inc_words: words,
                prefer_fast: true,
            }
        }
    }
}

// ---------------------------------------------------------------- text helpers

/// Words that mark calm / menu / ambient music, which is wrong for kill clips.
const CALM_WORDS: [&str; 22] = [
    "ambient", "ambience", "calm", "calming", "relax", "relaxing", "chill", "peaceful", "menu",
    "town", "lullaby", "sleep", "meditation", "sad", "somber", "slow", "lounge", "easy listening",
    "shopping", "village", "title screen", "game over",
];

/// Words that mark high-energy music.
const ENERGY_WORDS: [&str; 30] = [
    "action", "battle", "boss", "fight", "combat", "metal", "rock", "fast", "intense", "epic",
    "aggressive", "driving", "chase", "attack", "war", "energy", "energetic", "power", "heavy",
    "dubstep", "drum and bass", "drumstep", "phonk", "techno", "electronic", "synthwave", "racing",
    "shooter", "darksynth", "hard",
];

fn has_any(text: &str, words: &[&str]) -> bool {
    let t = format!(" {} ", text.to_ascii_lowercase());
    words.iter().any(|w| t.contains(w))
}

/// True if a track looks calm / ambient and shows no energy cue, for presets that want speed.
pub fn is_calm_track(t: &OnlineTrack) -> bool {
    // A calm title ("Tragic ambient main menu", "Game Menu") wins over tags.
    if has_any(&t.title, &CALM_WORDS) {
        return true;
    }
    let text = format!("{} {}", t.title, t.tags);
    let calm = has_any(&text, &CALM_WORDS);
    let energy = has_any(&text, &ENERGY_WORDS);
    if t.bpm > 0.0 && t.bpm < 90.0 && !energy {
        return true;
    }
    calm && !energy
}

/// True for multi-track packs / compilations that are not a single song.
pub fn is_pack_title(title: &str) -> bool {
    let t = title.to_ascii_lowercase();
    let w = words_of(&t);
    if ["pack", "compilation", "bundle", "collection", "soundtrack pack"].iter().any(|k| w.iter().any(|x| x == k)) {
        return true;
    }
    // "42 \"Monster RPG 2\" music tracks", "Short Looping Songs"
    if w.iter().any(|x| x == "tracks") && w.iter().any(|x| x.chars().all(|c| c.is_ascii_digit())) {
        return true;
    }
    t.contains("looping songs") || t.contains("music pack")
}


pub fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let Some(j) = tail[..tail.len().min(12)].find(';') else {
            out.push('&');
            rest = &tail[1..];
            continue;
        };
        let ent = &tail[1..j];
        let decoded = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" | "#039" | "#39" => Some('\''),
            "nbsp" => Some(' '),
            _ => ent
                .strip_prefix("#x")
                .or_else(|| ent.strip_prefix("#X"))
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| ent.strip_prefix('#').and_then(|d| d.parse::<u32>().ok()))
                .and_then(char::from_u32),
        };
        match decoded {
            Some(c) => out.push(c),
            None => out.push_str(&tail[..=j]),
        }
        rest = &tail[j + 1..];
    }
    out.push_str(rest);
    out
}

fn strip_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => {
                in_tag = true;
                out.push(' ');
            }
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    decode_entities(&out).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Lowercase words (alphanumeric runs) of a text.
fn words_of(text: &str) -> Vec<String> {
    text.to_ascii_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_string())
        .collect()
}

const VOCAL_WORDS: [&str; 14] = [
    "vocal",
    "vocals",
    "vocalist",
    "voice",
    "voices",
    "lyric",
    "lyrics",
    "singing",
    "singer",
    "sung",
    "choir",
    "acapella",
    "acappella",
    "feat",
];

/// True if tags/title/description indicate sung vocals.
pub fn mentions_vocals(text: &str) -> bool {
    let w = words_of(text);
    let lower = text.to_ascii_lowercase();
    if lower.contains("a cappella") || lower.contains("ft.") || lower.contains("feat.") {
        return true;
    }
    w.iter().any(|x| VOCAL_WORDS.contains(&x.as_str()))
}

const AI_PHRASES: [&str; 16] = [
    "suno",
    "udio",
    "ai generated",
    "ai-generated",
    "ai_generated",
    "generated by ai",
    "generated with ai",
    "made with ai",
    "made by ai",
    "made with suno",
    "created with ai",
    "created by ai",
    "ai music",
    "ai cover",
    "a.i. generated",
    "artificial intelligence",
];

/// True if metadata says the track was generated by AI (Suno, Udio, ...).
pub fn mentions_ai(text: &str) -> bool {
    let lower = format!(" {} ", text.to_ascii_lowercase());
    if AI_PHRASES.iter().any(|p| lower.contains(p)) {
        return true;
    }
    // Standalone "AI" token in a title, e.g. "(AI)", "[AI]", "AI Song".
    let w = words_of(text);
    w.iter().any(|x| x == "ai")
}

/// Jamendo track ids grew over time; ids above this are uploads from roughly 2023 onward,
/// i.e. the Suno/Udio era. Measured from Openverse data (see project notes):
/// id ~1.50M = 2018, ~1.88M = 2022, ~1.95M = 2023.
pub const JAMENDO_PRE_AI_MAX_ID: u64 = 1_900_000;

pub fn jamendo_id_from_url(url: &str) -> Option<u64> {
    let i = url.find("trackid=")? + "trackid=".len();
    let digits: String = url[i..].chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

// ---------------------------------------------------------------- Incompetech

#[derive(Deserialize)]
struct IncPiece2 {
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
    #[serde(default)]
    bpm: Option<serde_json::Value>,
    #[serde(default)]
    url: Option<String>,
}

fn incompetech_instruments_have_vocals(instruments: &str) -> bool {
    let w = words_of(instruments);
    w.iter()
        .any(|x| matches!(x.as_str(), "vocal" | "vocals" | "voice" | "voices" | "choir" | "vox"))
}

/// Select Incompetech pieces for a preset / query. Every Incompetech piece is Kevin MacLeod's own
/// CC-BY 4.0 work, so nothing here is an unverified upload.
pub fn parse_incompetech_plan(json: &str, plan: &PresetPlan) -> Result<Vec<OnlineTrack>, String> {
    let pieces: Vec<IncPiece2> =
        serde_json::from_str(json).map_err(|e| format!("Incompetech parse error: {e}"))?;
    let mut scored: Vec<(i32, OnlineTrack)> = Vec::new();
    for p in pieces {
        let title = p.title.clone().unwrap_or_default().trim().to_string();
        let filename = p.filename.clone().unwrap_or_default();
        if filename.is_empty() {
            continue;
        }
        let genre = incompetech_genre_name(p.genre.as_deref().unwrap_or(""));
        let feel = p.feel.clone().unwrap_or_default();
        let desc = p.description.clone().unwrap_or_default();
        let instruments = p.instruments.clone().unwrap_or_default();
        let coll = p.collection.clone().unwrap_or_default();
        let text = format!("{title} {feel} {desc} {genre} {instruments}").to_ascii_lowercase();
        let bpm = match &p.bpm {
            Some(serde_json::Value::String(s)) => s.trim().parse::<f64>().unwrap_or(0.0),
            Some(serde_json::Value::Number(n)) => n.as_f64().unwrap_or(0.0),
            _ => 0.0,
        };
        let in_coll = !coll.is_empty() && plan.inc_collections.iter().any(|c| *c == coll);
        let word_hits = plan.inc_words.iter().filter(|w| text.contains(w.as_str())).count() as i32;
        if !in_coll && word_hits == 0 {
            continue;
        }
        let mut score = if in_coll { 40 } else { 0 } + word_hits * 8;
        if plan.prefer_fast {
            if bpm >= 140.0 {
                score += 30;
            } else if bpm >= 120.0 {
                score += 22;
            } else if bpm >= 100.0 {
                score += 10;
            } else if bpm > 0.0 && bpm < 85.0 {
                score -= 15;
            }
        }
        for bad in ["relaxed", "calming", "somber"] {
            if feel.to_ascii_lowercase().contains(bad) {
                score -= 20;
            }
        }
        let url = p.url.clone().filter(|u| u.starts_with("https://")).unwrap_or_else(|| {
            format!(
                "https://incompetech.com/music/royalty-free/mp3-royaltyfree/{}",
                percent_encode(&filename)
            )
        });
        let instrumental = !incompetech_instruments_have_vocals(&instruments);
        scored.push((
            score,
            OnlineTrack {
                id: format!("inc:{filename}"),
                title,
                artist: "Kevin MacLeod".to_string(),
                duration: hms_to_secs(p.length.as_deref().unwrap_or("0")),
                license: "by".to_string(),
                license_version: "4.0".to_string(),
                source: "Incompetech".to_string(),
                audio_url: url,
                page_url: "https://incompetech.com/music/royalty-free/index.html".to_string(),
                attribution: String::new(),
                filetype: filename,
                instrumental,
                ai_generated: false,
                bpm,
                tags: format!("{feel} {genre} {instruments}").to_ascii_lowercase(),
            },
        ));
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.title.cmp(&b.1.title)));
    Ok(scored.into_iter().map(|(_, t)| t).collect())
}

fn fetch_incompetech(plan: &PresetPlan) -> Result<Vec<OnlineTrack>, String> {
    let body = incompetech_catalog()?;
    parse_incompetech_plan(&body, plan).map_err(|e| format!("Incompetech: {e}"))
}

// ---------------------------------------------------------------- OpenGameArt

#[derive(Debug, Clone, PartialEq)]
pub struct OgaHit {
    pub title: String,
    pub path: String,
    pub preview_url: String,
}

/// Parse an OpenGameArt art-search result page into (title, node path, preview mp3).
pub fn parse_oga_search(html: &str) -> Vec<OgaHit> {
    let mut out = Vec::new();
    for row in html.split("views-row views-row-").skip(1) {
        let Some(t) = row.find("art-preview-title") else { continue };
        let seg = &row[t..];
        let Some(h) = seg.find("href=\"/content/") else { continue };
        let after = &seg[h + "href=\"".len()..];
        let Some(end) = after.find('"') else { continue };
        let path = after[..end].to_string();
        let rest = &after[end + 1..];
        let Some(close) = rest.find("</a>") else { continue };
        let title = strip_tags(&rest[..close].trim_start_matches('>'));
        let preview = row
            .find("data-mp3-url='")
            .map(|i| {
                let a = &row[i + "data-mp3-url='".len()..];
                let e = a.find('\'').unwrap_or(0);
                decode_entities(&a[..e])
            })
            .unwrap_or_default();
        if !out.iter().any(|x: &OgaHit| x.path == path) {
            out.push(OgaHit { title, path, preview_url: preview });
        }
    }
    out
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct OgaDetail {
    pub author: String,
    pub year: Option<u32>,
    pub licenses: String,
    pub tags: String,
    pub body: String,
    /// Full audio files listed under File(s), in page order.
    pub files: Vec<String>,
}

fn field_segment<'a>(html: &'a str, field: &str) -> &'a str {
    let key = format!("field-name-{field}");
    let Some(i) = html.find(&key) else { return "" };
    let seg = &html[i + key.len()..];
    // Skip the rest of the opening tag (class/attribute text).
    let seg = match seg.find('>') {
        Some(g) => &seg[g + 1..],
        None => seg,
    };
    let end = seg.find("field-name-").unwrap_or(seg.len()).min(6000);
    &seg[..end]
}

pub fn parse_oga_detail(html: &str) -> OgaDetail {
    let author_seg = field_segment(html, "author-submitter");
    let author = author_seg
        .find("<span class='username'>")
        .map(|i| {
            let a = &author_seg[i..];
            let e = a.find("</span>").unwrap_or(a.len());
            strip_tags(&a[..e])
        })
        .unwrap_or_default();
    let date_seg = field_segment(html, "post-date");
    let year = {
        let txt = strip_tags(date_seg);
        txt.split(|c: char| !c.is_ascii_digit())
            .filter(|s| s.len() == 4)
            .filter_map(|s| s.parse::<u32>().ok())
            .find(|y| (2000..=2100).contains(y))
    };
    let lic_seg = field_segment(html, "field-art-licenses");
    let licenses = {
        let t = strip_tags(lic_seg);
        let t = t.split("Collections:").next().unwrap_or("").to_string();
        t.replace("License(s):", "").trim().to_string()
    };
    let tags = strip_tags(field_segment(html, "field-art-tags")).replace("Tags:", "").trim().to_string();
    let body = {
        let b = strip_tags(field_segment(html, "body"));
        b.chars().take(1500).collect::<String>()
    };
    let mut files = Vec::new();
    let files_seg = field_segment(html, "field-art-files");
    let mut rest = files_seg;
    while let Some(i) = rest.find("href=\"https://opengameart.org/sites/default/files/") {
        let a = &rest[i + "href=\"".len()..];
        let e = a.find('"').unwrap_or(a.len());
        let url = decode_entities(&a[..e]);
        let lower = url.to_ascii_lowercase();
        if [".mp3", ".ogg", ".wav", ".flac"].iter().any(|x| lower.ends_with(x)) && !files.contains(&url) {
            files.push(url);
        }
        rest = &a[e.min(a.len())..];
        if rest.is_empty() {
            break;
        }
    }
    OgaDetail { author, year, licenses, tags, body, files }
}

/// Map an OpenGameArt license list to a YouTube-safe code, if the track is offered under
/// CC0 or CC-BY (3.0/4.0). Returns (code, version) or None when no safe option exists.
pub fn oga_safe_license(licenses: &str) -> Option<(String, String)> {
    let l = licenses.to_ascii_uppercase();
    let tokens: Vec<&str> = l.split_whitespace().collect();
    if tokens.iter().any(|t| *t == "CC0") {
        return Some(("cc0".into(), "1.0".into()));
    }
    // "CC-BY 3.0" / "CC-BY 4.0" but not "CC-BY-SA"
    let mut parts = l.split("CC-BY").skip(1);
    for p in parts.by_ref() {
        if p.starts_with('-') {
            continue; // CC-BY-SA / CC-BY-NC / CC-BY-ND
        }
        let v = p.trim().split_whitespace().next().unwrap_or("").to_string();
        return Some(("by".into(), if v.is_empty() { "3.0".into() } else { v }));
    }
    None
}

/// Pick the best full-length audio file: prefer mp3, skip previews, stems and alternate mixes.
pub fn oga_pick_file(files: &[String], preview: &str) -> Option<String> {
    let bad = ["preview", "drums only", "drum only", "no drums", "stem", "loop only", "bass only", "melody only"];
    let score = |u: &str| -> i32 {
        let l = decode_entities(u).to_ascii_lowercase().replace("%20", " ");
        let mut s = 0;
        if l.ends_with(".mp3") {
            s += 10;
        } else if l.ends_with(".ogg") {
            s += 6;
        } else if l.ends_with(".flac") {
            s += 4;
        }
        if bad.iter().any(|b| l.contains(b)) {
            s -= 20;
        }
        s
    };
    let best = files.iter().max_by_key(|u| score(u));
    match best {
        Some(b) if score(b) > -10 => Some(b.clone()),
        _ => {
            if !preview.is_empty() && files.is_empty() {
                Some(preview.to_string())
            } else {
                best.map(|b| b.clone()).or_else(|| (!preview.is_empty()).then(|| preview.to_string()))
            }
        }
    }
}

const OGA_LICENSE_FILTER: &str = "&field_art_type_tid%5B%5D=12&field_art_licenses_tid%5B%5D=4&field_art_licenses_tid%5B%5D=2&field_art_licenses_tid%5B%5D=17981";

pub fn oga_search_url(term: &str, page: u32) -> String {
    format!(
        "https://opengameart.org/art-search-advanced?keys={}{}&sort_by=count&sort_order=DESC&items_per_page=48&page={}",
        percent_encode(term),
        OGA_LICENSE_FILTER,
        page
    )
}

const OGA_DETAIL_LIMIT: usize = 40;
/// Max tracks kept per source after filtering.
const PER_SOURCE_KEEP: usize = 90;

fn probe_duration(ffprobe: Option<&Path>, url: &str) -> Option<f64> {
    let probe = ffprobe?;
    let out = crate::ffmpeg::cmd_no_window(probe)
        .args(["-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0", url])
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse::<f64>().ok().filter(|d| *d > 0.0)
}

/// Estimate duration from the byte size when ffprobe is unavailable (assumes ~192 kbps).
fn estimate_duration_from_size(url: &str) -> Option<f64> {
    let resp = agent(15).head(url).call().ok()?;
    let len = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<f64>().ok())?;
    let lower = url.to_ascii_lowercase();
    let bytes_per_sec = if lower.ends_with(".wav") { 176_400.0 } else { 24_000.0 };
    Some(len / bytes_per_sec)
}

fn oga_track(hit: &OgaHit, d: &OgaDetail, ffprobe: Option<&Path>) -> Option<OnlineTrack> {
    let (license, version) = oga_safe_license(&d.licenses)?;
    let title_l = hit.title.to_ascii_lowercase();
    if ["pack", "collection", "compilation", "album", "bundle", "music mix"].iter().any(|w| title_l.contains(w)) {
        return None;
    }
    let audio = oga_pick_file(&d.files, &hit.preview_url)?;
    let tag_text = format!("{} {}", d.tags, hit.title);
    let instrumental = !mentions_vocals(&tag_text)
        && !mentions_vocals(&d.body.replace("no vocals", "").replace("without vocals", "").replace("without vocal", ""));
    let ai = mentions_ai(&format!("{} {} {} {}", hit.title, d.author, d.tags, d.body));
    let duration = probe_duration(ffprobe, &audio)
        .or_else(|| estimate_duration_from_size(&audio))
        .unwrap_or(0.0);
    let filetype = audio.rsplit('.').next().unwrap_or("mp3").to_ascii_lowercase();
    Some(OnlineTrack {
        id: format!("oga:{}", hit.path),
        title: hit.title.clone(),
        artist: if d.author.is_empty() { "OpenGameArt artist".into() } else { d.author.clone() },
        duration,
        license,
        license_version: version,
        source: "OpenGameArt".to_string(),
        audio_url: audio,
        page_url: format!("https://opengameart.org{}", hit.path),
        attribution: String::new(),
        filetype,
        instrumental,
        ai_generated: ai,
        bpm: 0.0,
        tags: d.tags.to_ascii_lowercase(),
    })
}

fn fetch_opengameart(plan: &PresetPlan, cancel: &Arc<AtomicBool>) -> Result<Vec<OnlineTrack>, String> {
    let mut hits: Vec<OgaHit> = Vec::new();
    let mut errors = Vec::new();
    let mut jobs = Vec::new();
    for term in &plan.oga_terms {
        let url = oga_search_url(term, 0);
        jobs.push(std::thread::spawn(move || http_get_string(&url, 30)));
    }
    for j in jobs {
        match j.join() {
            Ok(Ok(body)) => {
                for h in parse_oga_search(&body) {
                    if !hits.iter().any(|x| x.path == h.path) {
                        hits.push(h);
                    }
                }
            }
            Ok(Err(e)) => errors.push(e),
            Err(_) => errors.push("thread panicked".into()),
        }
    }
    if hits.is_empty() {
        return if errors.is_empty() { Ok(Vec::new()) } else { Err(format!("OpenGameArt: {}", errors.join("; "))) };
    }
    hits.truncate(OGA_DETAIL_LIMIT);
    let ffprobe = crate::ffmpeg::find_tool("ffprobe");
    let queue = Arc::new(Mutex::new(hits));
    let (tx, rx) = std::sync::mpsc::channel::<(usize, OnlineTrack)>();
    let order: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));
    let mut handles = Vec::new();
    for _ in 0..8 {
        let queue = queue.clone();
        let tx = tx.clone();
        let cancel = cancel.clone();
        let ffprobe = ffprobe.clone();
        let order = order.clone();
        handles.push(std::thread::spawn(move || loop {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let next = {
                let mut q = queue.lock().unwrap();
                if q.is_empty() { None } else { Some(q.remove(0)) }
            };
            let Some(hit) = next else { break };
            let idx = {
                let mut o = order.lock().unwrap();
                *o += 1;
                *o
            };
            let url = format!("https://opengameart.org{}", hit.path);
            let Ok(page) = http_get_string(&url, 30) else { continue };
            let detail = parse_oga_detail(&page);
            if let Some(t) = oga_track(&hit, &detail, ffprobe.as_deref()) {
                let _ = tx.send((idx, t));
            }
        }));
    }
    drop(tx);
    let mut got: Vec<(usize, OnlineTrack)> = rx.into_iter().collect();
    for h in handles {
        let _ = h.join();
    }
    // Keep search-relevance order (favorites first).
    got.sort_by_key(|(i, _)| *i);
    Ok(got.into_iter().map(|(_, t)| t).collect())
}


// ---------------------------------------------------------------- Jamendo via Openverse

#[derive(Deserialize)]
struct OvJamResponse {
    #[serde(default)]
    results: Vec<OvJamTrack>,
}

#[derive(Deserialize)]
struct OvJamTrack {
    #[serde(default)]
    id: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    creator: Option<String>,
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
    tags: Option<Vec<OvTag>>,
}

#[derive(Deserialize)]
struct OvTag {
    #[serde(default)]
    name: String,
}

/// Parse Openverse results, keeping only tracks whose source is Jamendo.
pub fn parse_openverse_jamendo(json: &str) -> Result<Vec<OnlineTrack>, String> {
    let parsed: OvJamResponse =
        serde_json::from_str(json).map_err(|e| format!("Openverse response parse error: {e}"))?;
    let mut out = Vec::new();
    for t in parsed.results {
        if t.source.as_deref() != Some("jamendo") {
            continue;
        }
        let tags: Vec<String> = t
            .tags
            .unwrap_or_default()
            .into_iter()
            .map(|g| g.name.to_ascii_lowercase())
            .collect();
        let title = decode_entities(&t.title.unwrap_or_default()).trim().to_string();
        let artist = decode_entities(&t.creator.unwrap_or_default()).trim().to_string();
        let url = t.url.unwrap_or_default();
        let has_instr = tags.iter().any(|g| g == "instrumental");
        let has_vocal = tags.iter().any(|g| g == "vocal" || g == "female" || g == "male" || g == "femalevocal" || g == "malevocal");
        let instrumental = has_instr && !has_vocal && !mentions_vocals(&title);
        let ai = mentions_ai(&format!("{title} {artist} {}", tags.join(" ")));
        let speed_fast = tags.iter().any(|g| g == "speed_high" || g == "speed_veryhigh");
        out.push(OnlineTrack {
            id: format!("jam:{}", t.id),
            title,
            artist,
            duration: t.duration.unwrap_or(0.0) / 1000.0,
            license: normalize_license(&t.license.unwrap_or_default()),
            license_version: t.license_version.unwrap_or_default(),
            source: "Jamendo".to_string(),
            audio_url: url,
            page_url: t.foreign_landing_url.unwrap_or_default(),
            attribution: t.attribution.unwrap_or_default(),
            filetype: "mp3".to_string(),
            instrumental,
            ai_generated: ai,
            bpm: if speed_fast { 130.0 } else { 0.0 },
            tags: tags.join(" "),
        });
    }
    Ok(out)
}

pub fn jamendo_search_url(term: &str, page: u32) -> String {
    format!(
        "https://api.openverse.org/v1/audio/?q={}&source=jamendo&category=music&license={}&page_size=20&page={}",
        percent_encode(term),
        percent_encode(LicenseFilter::AllCc.openverse_param()),
        page
    )
}

fn fetch_jamendo(plan: &PresetPlan) -> Result<Vec<OnlineTrack>, String> {
    let mut jobs = Vec::new();
    for term in &plan.jamendo_terms {
        for page in 1..=4u32 {
            let url = jamendo_search_url(term, page);
            jobs.push(std::thread::spawn(move || http_get_string(&url, 25).and_then(|b| parse_openverse_jamendo(&b))));
        }
    }
    let mut out = Vec::new();
    let mut ok = 0;
    let mut err = None;
    for j in jobs {
        match j.join() {
            Ok(Ok(v)) => {
                ok += 1;
                out.extend(v);
            }
            Ok(Err(e)) => err = Some(e),
            Err(_) => err = Some("thread panicked".into()),
        }
    }
    if ok == 0 {
        if let Some(e) = err {
            return Err(format!("Jamendo: {e}"));
        }
    }
    // Fast tracks first.
    out.sort_by(|a, b| b.bpm.partial_cmp(&a.bpm).unwrap_or(std::cmp::Ordering::Equal));
    Ok(out)
}

// ---------------------------------------------------------------- combined search

/// Sources that may appear in results. Anything else (Internet Archive, Freesound, ...) is dropped.
pub const CLEAN_SOURCES: [&str; 3] = ["Incompetech", "OpenGameArt", "Jamendo"];

pub fn is_clean_source(source: &str) -> bool {
    CLEAN_SOURCES.iter().any(|s| s.eq_ignore_ascii_case(source.trim()))
}

/// Apply the instrumental / AI-slop switches and drop anything from a non-clean source.
pub fn apply_clean_filters(tracks: Vec<OnlineTrack>, opts: &SearchOptions) -> Vec<OnlineTrack> {
    tracks
        .into_iter()
        .filter(|t| is_clean_source(&t.source))
        .filter(|t| !opts.instrumental_only || t.instrumental)
        .filter(|t| !opts.filter_ai || !t.ai_generated)
        .collect()
}

fn interleave(lists: Vec<Vec<OnlineTrack>>) -> Vec<OnlineTrack> {
    let mut out = Vec::new();
    let mut i = 0;
    while lists.iter().any(|l| i < l.len()) {
        for l in &lists {
            if let Some(t) = l.get(i) {
                out.push(t.clone());
            }
        }
        i += 1;
    }
    out
}

/// Search the clean catalogs (Incompetech, OpenGameArt, Jamendo instrumentals) for a preset or query.
pub fn search_music_with(
    query: &str,
    opts: &SearchOptions,
    cancel: &Arc<AtomicBool>,
) -> Result<SearchOutcome, String> {
    let q = query.trim();
    if q.is_empty() {
        return Err("Type something to search for.".to_string());
    }
    let plan = preset_plan(q);
    let want_inc = matches!(opts.source, MusicSource::CuratedAction | MusicSource::Incompetech);
    let want_oga = matches!(opts.source, MusicSource::CuratedAction | MusicSource::OpenGameArt);
    let want_jam = matches!(opts.source, MusicSource::CuratedAction | MusicSource::Jamendo);

    let inc = want_inc.then(|| {
        let p = plan.clone();
        std::thread::spawn(move || fetch_incompetech(&p))
    });
    let oga = want_oga.then(|| {
        let p = plan.clone();
        let c = cancel.clone();
        std::thread::spawn(move || fetch_opengameart(&p, &c))
    });
    let jam = want_jam.then(|| {
        let p = plan.clone();
        std::thread::spawn(move || fetch_jamendo(&p))
    });

    let mut notes = Vec::new();
    let mut errors = 0;
    let mut wanted = 0;
    let mut lists: Vec<Vec<OnlineTrack>> = Vec::new();
    let mut collect = |name: &str, r: Option<std::thread::Result<Result<Vec<OnlineTrack>, String>>>| {
        let Some(r) = r else { return };
        wanted += 1;
        match r {
            Ok(Ok(v)) => {
                let kept = apply_clean_filters(v, opts);
                let n = kept.iter().filter(|t| usable(t)).count();
                notes.push(format!("{name}: {n}"));
                lists.push(kept);
            }
            Ok(Err(e)) => {
                errors += 1;
                notes.push(if e.starts_with(name) { e } else { format!("{name}: {e}") });
            }
            Err(_) => {
                errors += 1;
                notes.push(format!("{name}: thread panicked"));
            }
        }
    };
    // Put OpenGameArt and Incompetech first in the interleave so studio/game tracks lead.
    collect("OpenGameArt", oga.map(|h| h.join()));
    collect("Incompetech", inc.map(|h| h.join()));
    collect("Jamendo", jam.map(|h| h.join()));
    if wanted > 0 && errors == wanted {
        return Err(format!("Music search failed (offline?). {}", notes.join(" | ")));
    }
    let plan_fast = plan.prefer_fast;
    let lists: Vec<Vec<OnlineTrack>> = lists
        .into_iter()
        .map(|mut l| {
            l.retain(|t| !is_pack_title(&t.title));
            if plan_fast {
                l.retain(|t| !is_calm_track(t));
            }
            // Keep each source's best-ranked head so one huge catalog can't crowd out the others.
            l.truncate(PER_SOURCE_KEEP);
            l
        })
        .collect();
    let merged = interleave(lists);
    let tracks = build_pool(vec![merged], POOL_CAP);
    Ok(SearchOutcome {
        tracks,
        notes,
        ia: IaCursor::default(),
    })
}
