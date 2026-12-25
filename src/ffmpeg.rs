use crate::config::EncoderChoice;
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn cmd_no_window<S: AsRef<std::ffi::OsStr>>(program: S) -> Command {
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncoderKind {
    Nvenc,
    Amf,
    Qsv,
    Libx264,
}

impl EncoderKind {
    pub fn name(self) -> &'static str {
        match self {
            EncoderKind::Nvenc => "h264_nvenc",
            EncoderKind::Amf => "h264_amf",
            EncoderKind::Qsv => "h264_qsv",
            EncoderKind::Libx264 => "libx264",
        }
    }

    pub fn display_label(self) -> &'static str {
        match self {
            EncoderKind::Nvenc => "NVIDIA NVENC (GPU)",
            EncoderKind::Amf => "AMD AMF (GPU)",
            EncoderKind::Qsv => "Intel Quick Sync (GPU)",
            EncoderKind::Libx264 => "libx264 (CPU)",
        }
    }

    pub fn ffmpeg_args(self) -> &'static [&'static str] {
        match self {
            EncoderKind::Nvenc => &[
                "-c:v", "h264_nvenc", "-preset", "p5", "-rc", "vbr", "-cq", "19", "-b:v", "0",
                "-profile:v", "high",
            ],
            EncoderKind::Amf => &[
                "-c:v", "h264_amf", "-usage", "transcoding", "-quality", "quality", "-rc", "cqp",
                "-qp_i", "18", "-qp_p", "18", "-profile:v", "high",
            ],
            EncoderKind::Qsv => &[
                "-c:v", "h264_qsv", "-preset", "slow", "-global_quality", "19", "-profile:v",
                "high",
            ],
            EncoderKind::Libx264 => &[
                "-c:v", "libx264", "-preset", "veryfast", "-crf", "18", "-profile:v", "high",
            ],
        }
    }

    pub fn from_choice(choice: EncoderChoice, detected: EncoderKind) -> EncoderKind {
        match choice {
            EncoderChoice::Auto => detected,
            EncoderChoice::Nvenc => EncoderKind::Nvenc,
            EncoderChoice::Amf => EncoderKind::Amf,
            EncoderChoice::Qsv => EncoderKind::Qsv,
            EncoderChoice::Cpu => EncoderKind::Libx264,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Tools {
    pub ffmpeg: Option<PathBuf>,
    pub ffprobe: Option<PathBuf>,
    pub ffplay: Option<PathBuf>,
}

impl Tools {
    pub fn discover(
        custom_ffmpeg: Option<&Path>,
        custom_ffprobe: Option<&Path>,
        custom_ffplay: Option<&Path>,
    ) -> Self {
        let ffmpeg = custom_ffmpeg
            .filter(|p| p.is_file())
            .map(|p| p.to_path_buf())
            .or_else(|| find_tool("ffmpeg"));

        let sibling_dir = ffmpeg.as_ref().and_then(|p| p.parent().map(|d| d.to_path_buf()));

        let ffprobe = custom_ffprobe
            .filter(|p| p.is_file())
            .map(|p| p.to_path_buf())
            .or_else(|| sibling_tool(sibling_dir.as_deref(), "ffprobe"))
            .or_else(|| find_tool("ffprobe"));

        let ffplay = custom_ffplay
            .filter(|p| p.is_file())
            .map(|p| p.to_path_buf())
            .or_else(|| sibling_tool(sibling_dir.as_deref(), "ffplay"))
            .or_else(|| find_tool("ffplay"));

        Self {
            ffmpeg,
            ffprobe,
            ffplay,
        }
    }

    pub fn ready(&self) -> bool {
        self.ffmpeg.is_some() && self.ffprobe.is_some()
    }
}

fn exe_name(base: &str) -> String {
    #[cfg(windows)]
    {
        format!("{base}.exe")
    }
    #[cfg(not(windows))]
    {
        base.to_string()
    }
}

fn sibling_tool(dir: Option<&Path>, name: &str) -> Option<PathBuf> {
    let d = dir?;
    let p = d.join(exe_name(name));
    if p.is_file() {
        Some(p)
    } else {
        None
    }
}

/// Looks for a tool bundled next to ClipFarm itself: `<exe_dir>/ffmpeg/bin/<tool>` first
/// (the layout used by the installer and the portable zip), then `<exe_dir>/<tool>`.
pub fn bundled_tool_in(exe_dir: &Path, name: &str) -> Option<PathBuf> {
    let fname = exe_name(name);
    let cands = [
        exe_dir.join("ffmpeg").join("bin").join(&fname),
        exe_dir.join(&fname),
    ];
    cands.into_iter().find(|c| c.is_file())
}

fn bundled_tool(name: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    bundled_tool_in(exe.parent()?, name)
}

/// Finds a tool: bundled copies next to the executable first, then PATH, then
/// (on Windows) WinGet and common `ffmpeg\bin` install folders.
/// A custom path configured by the user is checked by `Tools::discover` before this.
pub fn find_tool(name: &str) -> Option<PathBuf> {
    if let Some(b) = bundled_tool(name) {
        return Some(b);
    }
    let fname = exe_name(name);
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join(&fname);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    #[cfg(windows)]
    {
        let mut cands: Vec<PathBuf> = Vec::new();
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let local_p = PathBuf::from(local);
            cands.push(
                local_p
                    .join("Microsoft")
                    .join("WinGet")
                    .join("Links")
                    .join(&fname),
            );
            let pkg_root = local_p.join("Microsoft").join("WinGet").join("Packages");
            if let Ok(entries) = std::fs::read_dir(&pkg_root) {
                for e in entries.flatten() {
                    let n = e.file_name().to_string_lossy().to_ascii_lowercase();
                    if n.contains("ffmpeg") {
                        find_file_recursive(&e.path(), &fname, 4, &mut cands);
                    }
                }
            }
        }
        cands.push(PathBuf::from(r"C:\ffmpeg\bin").join(&fname));
        cands.push(PathBuf::from(r"C:\Program Files\ffmpeg\bin").join(&fname));
        for c in cands {
            if c.is_file() {
                return Some(c);
            }
        }
    }
    None
}

#[cfg(windows)]
fn find_file_recursive(dir: &Path, target: &str, depth: usize, out: &mut Vec<PathBuf>) {
    if depth == 0 {
        return;
    }
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let p = e.path();
            if p.is_file() {
                if p.file_name()
                    .and_then(|s| s.to_str())
                    .map(|s| s.eq_ignore_ascii_case(target))
                    .unwrap_or(false)
                {
                    out.push(p);
                }
            } else if p.is_dir() {
                find_file_recursive(&p, target, depth - 1, out);
            }
        }
    }
}

pub fn ffmpeg_version_line(ffmpeg: &Path) -> Option<String> {
    let out = cmd_no_window(ffmpeg).arg("-version").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout);
    s.lines().next().map(|l| l.trim().to_string())
}

pub fn detect_encoder(ffmpeg: &Path) -> EncoderKind {
    let encoders_list = cmd_no_window(ffmpeg)
        .args(["-hide_banner", "-encoders"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();

    for enc in [EncoderKind::Nvenc, EncoderKind::Amf, EncoderKind::Qsv] {
        if !encoders_list.contains(enc.name()) {
            continue;
        }
        let mut c = cmd_no_window(ffmpeg);
        c.args([
            "-hide_banner",
            "-nostdin",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=black:s=256x256:r=60:d=0.2",
        ]);
        c.args(enc.ffmpeg_args());
        c.args(["-pix_fmt", "yuv420p", "-f", "null", "-"]);
        if let Ok(out) = c.output() {
            if out.status.success() {
                return enc;
            }
        }
    }
    EncoderKind::Libx264
}

#[derive(Debug, Clone)]
pub struct VideoInfo {
    pub duration: f64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub has_audio: bool,
}

#[derive(Deserialize)]
struct FfprobeJson {
    streams: Option<Vec<FfprobeStream>>,
    format: Option<FfprobeFormat>,
}

#[derive(Deserialize)]
struct FfprobeStream {
    codec_type: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    duration: Option<String>,
    avg_frame_rate: Option<String>,
    r_frame_rate: Option<String>,
    disposition: Option<FfprobeDisposition>,
}

#[derive(Deserialize)]
struct FfprobeDisposition {
    attached_pic: Option<u8>,
}

#[derive(Deserialize)]
struct FfprobeFormat {
    duration: Option<String>,
}

fn parse_fps(s: Option<&str>) -> Option<f64> {
    let s = s?;
    let (num_s, den_s) = s.split_once('/')?;
    let num: f64 = num_s.parse().ok()?;
    let den: f64 = den_s.parse().ok()?;
    if den > 0.0 && num > 0.0 {
        Some(num / den)
    } else {
        None
    }
}

pub fn probe_video(ffprobe: &Path, path: &Path) -> Result<VideoInfo, String> {
    let out = cmd_no_window(ffprobe)
        .args([
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
        ])
        .arg(path)
        .output()
        .map_err(|e| format!("Failed to run ffprobe: {e}"))?;

    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "ffprobe failed on {}: {}",
            path.display(),
            err.trim()
        ));
    }

    let parsed: FfprobeJson = serde_json::from_slice(&out.stdout)
        .map_err(|e| format!("Invalid ffprobe JSON: {e}"))?;
    let streams = parsed.streams.unwrap_or_default();
    let v = streams.iter().find(|s| {
        s.codec_type.as_deref() == Some("video")
            && s.disposition.as_ref().and_then(|d| d.attached_pic).unwrap_or(0) == 0
    });
    let a = streams
        .iter()
        .find(|s| s.codec_type.as_deref() == Some("audio"));

    let v = v.ok_or_else(|| format!("{} has no readable video stream", path.display()))?;

    let dur = [
        v.duration.as_deref(),
        parsed.format.as_ref().and_then(|f| f.duration.as_deref()),
        a.and_then(|s| s.duration.as_deref()),
    ]
    .into_iter()
    .flatten()
    .find_map(|s| s.parse::<f64>().ok().filter(|d| *d > 0.0))
    .unwrap_or(0.0);

    let fps = parse_fps(v.avg_frame_rate.as_deref())
        .or_else(|| parse_fps(v.r_frame_rate.as_deref()))
        .unwrap_or(60.0)
        .clamp(1.0, 240.0);

    Ok(VideoInfo {
        duration: dur,
        width: v.width.unwrap_or(0),
        height: v.height.unwrap_or(0),
        fps,
        has_audio: a.is_some(),
    })
}

pub fn grab_frame_png(
    ffmpeg: &Path,
    path: &Path,
    t: f64,
    max_width: Option<u32>,
) -> Result<Vec<u8>, String> {
    let try_grab = |ts: f64| -> Result<Vec<u8>, String> {
        let mut c = cmd_no_window(ffmpeg);
        c.args([
            "-hide_banner",
            "-nostdin",
            "-v",
            "error",
            "-ss",
            &format!("{:.3}", ts.max(0.0)),
            "-i",
        ])
        .arg(path)
        .args(["-frames:v", "1"]);
        if let Some(w) = max_width {
            c.args(["-vf", &format!("scale={w}:-2")]);
        }
        c.args(["-f", "image2pipe", "-vcodec", "png", "-"]);
        let out = c
            .output()
            .map_err(|e| format!("Failed to run ffmpeg: {e}"))?;
        if out.status.success() && out.stdout.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
            Ok(out.stdout)
        } else {
            let err = String::from_utf8_lossy(&out.stderr);
            Err(format!("Could not extract frame at {ts:.2}s: {}", err.trim()))
        }
    };

    match try_grab(t) {
        Ok(bytes) => Ok(bytes),
        Err(_) if t > 0.5 => try_grab((t - 0.5).max(0.0)),
        Err(e) => Err(e),
    }
}

pub fn decode_audio_pcm_f32(
    ffmpeg: &Path,
    path: &Path,
    sample_rate: u32,
) -> Result<Vec<f32>, String> {
    let out = cmd_no_window(ffmpeg)
        .args([
            "-hide_banner",
            "-nostdin",
            "-v",
            "error",
            "-i",
        ])
        .arg(path)
        .args([
            "-vn",
            "-ac",
            "1",
            "-ar",
            &sample_rate.to_string(),
            "-f",
            "f32le",
            "pipe:1",
        ])
        .output()
        .map_err(|e| format!("Failed to run ffmpeg audio decode: {e}"))?;

    if !out.status.success() && out.stdout.is_empty() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("Audio decode failed: {}", err.trim()));
    }

    let n = out.stdout.len() / 4;
    let mut samples = Vec::with_capacity(n);
    for chunk in out.stdout.chunks_exact(4) {
        samples.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    Ok(samples)
}

pub fn play_video(ffplay: Option<&Path>, path: &Path) -> Result<(), String> {
    if let Some(fp) = ffplay {
        let title = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("ClipFarm Player");
        let mut c = cmd_no_window(fp);
        c.args([
            "-x",
            "960",
            "-y",
            "540",
            "-window_title",
            title,
            "-autoexit",
            "-loglevel",
            "error",
        ])
        .arg(path)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
        if c.spawn().is_ok() {
            return Ok(());
        }
    }
    #[cfg(windows)]
    {
        let _ = cmd_no_window("cmd")
            .args(["/C", "start", ""])
            .arg(path)
            .spawn()
            .map_err(|e| format!("Could not open player: {e}"))?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("xdg-open")
            .arg(path)
            .spawn()
            .map_err(|e| format!("Could not open player: {e}"))?;
        Ok(())
    }
}

pub fn open_folder_in_explorer(dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    #[cfg(windows)]
    {
        let _ = Command::new("explorer").arg(dir).spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("xdg-open").arg(dir).spawn();
    }
}

pub fn reveal_file_in_explorer(file: &Path) {
    if cfg!(test) {
        let _ = file;
        return;
    }
    #[cfg(windows)]
    {
        if file.exists() {
            let arg = format!("/select,{}", file.display());
            let _ = Command::new("explorer").arg(arg).spawn();
        } else if let Some(parent) = file.parent() {
            open_folder_in_explorer(parent);
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(parent) = file.parent() {
            open_folder_in_explorer(parent);
        }
    }
}

pub fn open_with_default(file: &Path) {
    #[cfg(windows)]
    {
        let _ = cmd_no_window("cmd")
            .args(["/C", "start", ""])
            .arg(file)
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("xdg-open").arg(file).spawn();
    }
}
