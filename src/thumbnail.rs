use ab_glyph::{Font, FontRef, PxScale, ScaleFont};
use image::codecs::jpeg::JpegEncoder;
use image::imageops::{self, FilterType};
use image::{DynamicImage, Rgba, RgbaImage};
use std::path::{Path, PathBuf};

pub const OUT_W: u32 = 1280;
pub const OUT_H: u32 = 720;
pub const SHORT_W: u32 = 1080;
pub const SHORT_H: u32 = 1920;
pub const MAX_JPG_BYTES: u64 = 2 * 1024 * 1024;

pub const TEXT_COLORS: [(&str, [u8; 3]); 6] = [
    ("White", [255, 255, 255]),
    ("Solar Orange", [255, 113, 0]),
    ("Gold", [255, 210, 63]),
    ("Red", [255, 59, 48]),
    ("Neon Green", [57, 255, 20]),
    ("Cyan", [0, 229, 255]),
];

const WIN_FONT_CANDIDATES: &[(&str, &str)] = &[
    ("Impact", "impact.ttf"),
    ("Arial Black", "ariblk.ttf"),
    ("Segoe UI Black", "seguibl.ttf"),
    ("Bahnschrift", "bahnschrift.ttf"),
    ("Franklin Gothic Medium", "framd.ttf"),
    ("Arial Bold", "arialbd.ttf"),
    ("Segoe UI Bold", "segoeuib.ttf"),
    ("Verdana Bold", "verdanab.ttf"),
    ("Tahoma Bold", "tahomabd.ttf"),
    ("Trebuchet MS Bold", "trebucbd.ttf"),
    ("Consolas Bold", "consolab.ttf"),
    ("Calibri Bold", "calibrib.ttf"),
    ("Georgia Bold", "georgiab.ttf"),
    ("Times New Roman Bold", "timesbd.ttf"),
    ("Comic Sans MS Bold", "comicbd.ttf"),
    ("Courier New Bold", "courbd.ttf"),
];

const LINUX_FONT_CANDIDATES: &[(&str, &str)] = &[
    ("DejaVu Sans Bold", "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf"),
    ("Liberation Sans Bold", "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf"),
    ("DejaVu Serif Bold", "/usr/share/fonts/truetype/dejavu/DejaVuSerif-Bold.ttf"),
    ("FreeSans Bold", "/usr/share/fonts/truetype/freefont/FreeSansBold.ttf"),
];

#[derive(Debug, Clone)]
pub struct FontInfo {
    pub name: String,
    pub path: PathBuf,
}

pub fn discover_fonts() -> Vec<FontInfo> {
    let mut found = Vec::new();
    let mut dirs = Vec::new();
    #[cfg(windows)]
    {
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".to_string());
        dirs.push(PathBuf::from(windir).join("Fonts"));
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            dirs.push(
                PathBuf::from(local)
                    .join("Microsoft")
                    .join("Windows")
                    .join("Fonts"),
            );
        }
    }
    #[cfg(not(windows))]
    {
        dirs.push(PathBuf::from("/usr/share/fonts"));
        dirs.push(PathBuf::from("/usr/local/share/fonts"));
    }

    for &(display, fname) in WIN_FONT_CANDIDATES {
        for d in &dirs {
            let direct = d.join(fname);
            if direct.is_file() {
                found.push(FontInfo {
                    name: display.to_string(),
                    path: direct,
                });
                break;
            }
        }
    }

    if found.is_empty() {
        for &(display, full) in LINUX_FONT_CANDIDATES {
            let p = PathBuf::from(full);
            if p.is_file() {
                found.push(FontInfo {
                    name: display.to_string(),
                    path: p,
                });
            }
        }
    }

    // Last-resort recursive scan for any .ttf in font dirs
    if found.is_empty() {
        for d in &dirs {
            if let Ok(entries) = std::fs::read_dir(d) {
                for e in entries.flatten() {
                    let p = e.path();
                    if p.is_file()
                        && p.extension()
                            .and_then(|s| s.to_str())
                            .map(|s| s.eq_ignore_ascii_case("ttf"))
                            .unwrap_or(false)
                    {
                        let name = p
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("Font")
                            .to_string();
                        found.push(FontInfo { name, path: p });
                        if found.len() >= 12 {
                            break;
                        }
                    }
                }
            }
        }
    }

    found
}

#[derive(Debug, Clone)]
pub struct ThumbParams {
    pub top_text: String,
    pub bottom_text: String,
    pub all_caps: bool,
    pub font_path: Option<PathBuf>,
    pub top_size: f32,
    pub bottom_size: f32,
    pub color_rgb: [u8; 3],
    pub outline_px: i32,
    pub auto_enhance: bool,
    /// -1.0 = far left/top, 0.0 = center, +1.0 = far right/bottom.
    /// Horizontal when the source is wider than the canvas, vertical when it is taller.
    pub crop_pan: f32,
    /// Output canvas: 1280x720 landscape or 1080x1920 vertical Short.
    pub aspect: ThumbAspect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThumbAspect {
    #[default]
    Landscape16x9,
    Shorts9x16,
}

impl ThumbAspect {
    pub fn size(self) -> (u32, u32) {
        match self {
            ThumbAspect::Landscape16x9 => (OUT_W, OUT_H),
            ThumbAspect::Shorts9x16 => (SHORT_W, SHORT_H),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ThumbAspect::Landscape16x9 => "16:9 Video (1280x720)",
            ThumbAspect::Shorts9x16 => "9:16 Short (1080x1920)",
        }
    }

    /// Vertical videos (Shorts) get a 9:16 canvas; everything else stays 16:9.
    pub fn for_source(width: u32, height: u32) -> Self {
        if height > width && width > 0 {
            ThumbAspect::Shorts9x16
        } else {
            ThumbAspect::Landscape16x9
        }
    }
}

impl Default for ThumbParams {
    fn default() -> Self {
        Self {
            top_text: String::new(),
            bottom_text: String::new(),
            all_caps: true,
            font_path: None,
            top_size: 112.0,
            bottom_size: 86.0,
            color_rgb: [255, 255, 255],
            outline_px: 8,
            auto_enhance: true,
            crop_pan: 0.0,
            aspect: ThumbAspect::Landscape16x9,
        }
    }
}

pub fn is_ultrawide(w: u32, h: u32) -> bool {
    w > 0 && h > 0 && (w as f64 / h as f64) > (16.0 / 9.0 + 0.05)
}

pub fn render_thumbnail(src: &RgbaImage, params: &ThumbParams) -> RgbaImage {
    let (out_w, out_h) = params.aspect.size();
    let (sw, sh) = src.dimensions();
    let target_aspect = out_w as f64 / out_h as f64;
    let src_aspect = if sh > 0 { sw as f64 / sh as f64 } else { target_aspect };
    let pan_01 = ((params.crop_pan.clamp(-1.0, 1.0)) + 1.0) * 0.5;

    let cropped = if src_aspect > target_aspect + 0.02 {
        // Source is wider than the canvas: crop a horizontal window, pan left/right.
        let crop_w = ((sh as f64 * target_aspect).round() as u32).min(sw).max(1);
        let max_x = sw.saturating_sub(crop_w);
        let x = (max_x as f32 * pan_01).round() as u32;
        imageops::crop_imm(src, x, 0, crop_w, sh).to_image()
    } else if src_aspect < target_aspect - 0.02 {
        // Source is taller than the canvas: crop a vertical window, pan up/down.
        let crop_h = ((sw as f64 / target_aspect).round() as u32).min(sh).max(1);
        let max_y = sh.saturating_sub(crop_h);
        let y = (max_y as f32 * pan_01).round() as u32;
        imageops::crop_imm(src, 0, y, sw, crop_h).to_image()
    } else {
        src.clone()
    };

    let mut canvas = if cropped.dimensions() == (out_w, out_h) {
        cropped
    } else {
        imageops::resize(&cropped, out_w, out_h, FilterType::Triangle)
    };

    if params.auto_enhance {
        apply_auto_enhance(&mut canvas, !params.bottom_text.trim().is_empty());
    }

    if let Some(ref fpath) = params.font_path {
        if let Ok(font_bytes) = std::fs::read(fpath) {
            if let Ok(font) = FontRef::try_from_slice(&font_bytes) {
                let top = prep_text(&params.top_text, params.all_caps);
                let bottom = prep_text(&params.bottom_text, params.all_caps);
                let portrait = params.aspect == ThumbAspect::Shorts9x16;
                if !top.is_empty() {
                    draw_banner_text(
                        &mut canvas,
                        &font,
                        &top,
                        params.top_size.clamp(28.0, 200.0),
                        params.color_rgb,
                        params.outline_px.clamp(0, 14),
                        true,
                        portrait,
                    );
                }
                if !bottom.is_empty() {
                    draw_banner_text(
                        &mut canvas,
                        &font,
                        &bottom,
                        params.bottom_size.clamp(24.0, 180.0),
                        params.color_rgb,
                        params.outline_px.clamp(0, 14),
                        false,
                        portrait,
                    );
                }
            }
        }
    }

    canvas
}

fn prep_text(raw: &str, all_caps: bool) -> String {
    let t = raw.trim();
    if all_caps {
        t.to_uppercase()
    } else {
        t.to_string()
    }
}

fn apply_auto_enhance(img: &mut RgbaImage, strong_bottom: bool) {
    let (w, h) = img.dimensions();
    let contrast = 1.15f32;
    let sat = 1.18f32;
    let top_band = (h as f32 * 0.24).max(1.0);
    let bot_band = (h as f32 * if strong_bottom { 0.24 } else { 0.14 }).max(1.0);
    let bot_max_dark = if strong_bottom { 0.45f32 } else { 0.25f32 };

    for y in 0..h {
        let top_dark = if (y as f32) < top_band {
            0.45 * (1.0 - (y as f32) / top_band).powf(1.4)
        } else {
            0.0
        };
        let from_bot = (h - 1 - y) as f32;
        let bot_dark = if from_bot < bot_band {
            bot_max_dark * (1.0 - from_bot / bot_band).powf(1.4)
        } else {
            0.0
        };
        let darken = 1.0 - (top_dark + bot_dark).min(0.65);

        for x in 0..w {
            let p = img.get_pixel_mut(x, y);
            let mut r = p[0] as f32 / 255.0;
            let mut g = p[1] as f32 / 255.0;
            let mut b = p[2] as f32 / 255.0;

            // Contrast around 0.5
            r = ((r - 0.5) * contrast + 0.5).clamp(0.0, 1.0);
            g = ((g - 0.5) * contrast + 0.5).clamp(0.0, 1.0);
            b = ((b - 0.5) * contrast + 0.5).clamp(0.0, 1.0);

            // Saturation around luma
            let luma = 0.299 * r + 0.587 * g + 0.114 * b;
            r = (luma + (r - luma) * sat).clamp(0.0, 1.0) * darken;
            g = (luma + (g - luma) * sat).clamp(0.0, 1.0) * darken;
            b = (luma + (b - luma) * sat).clamp(0.0, 1.0) * darken;

            p[0] = (r * 255.0).round() as u8;
            p[1] = (g * 255.0).round() as u8;
            p[2] = (b * 255.0).round() as u8;
        }
    }
}

fn measure_line_width(font: &FontRef<'_>, text: &str, scale: PxScale) -> f32 {
    let scaled = font.as_scaled(scale);
    let mut w = 0.0f32;
    let mut prev = None;
    for ch in text.chars() {
        let gid = scaled.glyph_id(ch);
        if let Some(p) = prev {
            w += scaled.kern(p, gid);
        }
        w += scaled.h_advance(gid);
        prev = Some(gid);
    }
    w
}


fn wrap_line(font: &FontRef<'_>, line: &str, px: f32, max_width: f32) -> Vec<String> {
    let scale = PxScale::from(px);
    if measure_line_width(font, line, scale) <= max_width {
        return vec![line.to_string()];
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    for word in line.split_whitespace() {
        let candidate = if cur.is_empty() {
            word.to_string()
        } else {
            format!("{cur} {word}")
        };
        if !cur.is_empty() && measure_line_width(font, &candidate, scale) > max_width {
            out.push(cur);
            cur = word.to_string();
        } else {
            cur = candidate;
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    if out.is_empty() {
        vec![line.to_string()]
    } else {
        out
    }
}

fn draw_banner_text(
    img: &mut RgbaImage,
    font: &FontRef<'_>,
    text: &str,
    requested_px: f32,
    color_rgb: [u8; 3],
    outline_px: i32,
    is_top: bool,
    wrap_words: bool,
) {
    let (canvas_w, canvas_h) = img.dimensions();
    let margin = if wrap_words { 56.0 } else { 44.0 };
    let max_width = (canvas_w as f32) - margin * 2.0;
    let source_lines: Vec<String> = text
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    if source_lines.is_empty() {
        return;
    }
    let lines: Vec<String> = if wrap_words {
        let mut wrapped = Vec::new();
        for line in &source_lines {
            wrapped.extend(wrap_line(font, line, requested_px, max_width));
        }
        wrapped
    } else {
        source_lines
    };
    if lines.is_empty() {
        return;
    }
    let mut px = requested_px;
    // Auto-fit font size so widest line fits cleanly inside thumbnail margins
    for _ in 0..24 {
        let widest = lines
            .iter()
            .map(|l| measure_line_width(font, l, PxScale::from(px)))
            .fold(0.0f32, f32::max);
        if widest <= max_width || px <= 24.0 {
            break;
        }
        px = (px * (max_width / widest).min(0.92)).max(24.0);
    }

    let scale = PxScale::from(px);
    let scaled = font.as_scaled(scale);
    let line_h = (scaled.ascent() - scaled.descent()).max(px * 0.9);
    let line_gap = px * 0.14;
    let total_h = line_h * (lines.len() as f32) + line_gap * ((lines.len().saturating_sub(1)) as f32);

    let start_y = if is_top {
        26.0 + scaled.ascent()
    } else {
        (canvas_h as f32) - 28.0 - total_h + scaled.ascent()
    };

    for (li, line) in lines.iter().enumerate() {
        let line_w = measure_line_width(font, line, scale);
        let x0 = ((canvas_w as f32) - line_w) * 0.5;
        let baseline_y = start_y + (li as f32) * (line_h + line_gap);

        // Build positioned glyph outlines once
        let mut glyphs = Vec::new();
        let mut pen_x = x0;
        let mut prev = None;
        for ch in line.chars() {
            let gid = scaled.glyph_id(ch);
            if let Some(p) = prev {
                pen_x += scaled.kern(p, gid);
            }
            let g = gid.with_scale_and_position(scale, ab_glyph::point(pen_x, baseline_y));
            if let Some(og) = font.outline_glyph(g) {
                glyphs.push(og);
            }
            pen_x += scaled.h_advance(gid);
            prev = Some(gid);
        }

        // Drop shadow
        if outline_px > 0 {
            let sh_off = (outline_px / 2).max(3);
            for og in &glyphs {
                draw_outlined_glyph(img, og, sh_off, sh_off + 2, [0, 0, 0], 0.55);
            }
        }

        // Thick black outline (sampled on concentric rings for crisp smooth stroke)
        if outline_px > 0 {
            let mut offsets = Vec::new();
            let r = outline_px;
            let steps = (r * 4).clamp(12, 36);
            for s in 0..steps {
                let ang = (s as f32) * std::f32::consts::TAU / (steps as f32);
                offsets.push(((ang.cos() * r as f32).round() as i32, (ang.sin() * r as f32).round() as i32));
            }
            if r >= 4 {
                let r2 = r / 2;
                let steps2 = (r2 * 4).clamp(8, 20);
                for s in 0..steps2 {
                    let ang = (s as f32) * std::f32::consts::TAU / (steps2 as f32);
                    offsets.push(((ang.cos() * r2 as f32).round() as i32, (ang.sin() * r2 as f32).round() as i32));
                }
            }
            offsets.sort_unstable();
            offsets.dedup();
            for (dx, dy) in offsets {
                for og in &glyphs {
                    draw_outlined_glyph(img, og, dx, dy, [0, 0, 0], 1.0);
                }
            }
        }

        // Foreground colored text
        for og in &glyphs {
            draw_outlined_glyph(img, og, 0, 0, color_rgb, 1.0);
        }
    }
}

fn draw_outlined_glyph(
    img: &mut RgbaImage,
    og: &ab_glyph::OutlinedGlyph,
    dx: i32,
    dy: i32,
    rgb: [u8; 3],
    alpha_scale: f32,
) {
    let bounds = og.px_bounds();
    let (w, h) = img.dimensions();
    og.draw(|gx, gy, cov| {
        let a = (cov * alpha_scale).clamp(0.0, 1.0);
        if a <= 0.005 {
            return;
        }
        let px = bounds.min.x as i32 + gx as i32 + dx;
        let py = bounds.min.y as i32 + gy as i32 + dy;
        if px < 0 || py < 0 || px >= w as i32 || py >= h as i32 {
            return;
        }
        let dst = img.get_pixel_mut(px as u32, py as u32);
        let inv = 1.0 - a;
        dst[0] = (rgb[0] as f32 * a + dst[0] as f32 * inv).round() as u8;
        dst[1] = (rgb[1] as f32 * a + dst[1] as f32 * inv).round() as u8;
        dst[2] = (rgb[2] as f32 * a + dst[2] as f32 * inv).round() as u8;
        dst[3] = 255;
    });
}

fn safe_stem(s: &str) -> String {
    let out: String = s
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || (c as u32) < 32 {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = out.trim_matches(|c| c == ' ' || c == '.');
    if trimmed.is_empty() {
        "thumbnail".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Encode the thumbnail as a 1280x720 JPG under 2 MB and write it to an exact path
/// (used by "Save As..."). Writes to a temp file first, then renames, so a failed
/// write never leaves a half-written JPG behind.
pub fn save_thumbnail_jpg_to(img: &RgbaImage, dest: &Path) -> Result<u64, String> {
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Could not create folder {}: {e}", parent.display()))?;
        }
    }
    let rgb = DynamicImage::ImageRgba8(img.clone()).to_rgb8();
    let mut encoded = Vec::new();
    for quality in [92u8, 86, 80, 72, 65] {
        encoded.clear();
        let mut enc = JpegEncoder::new_with_quality(&mut encoded, quality);
        enc.encode_image(&rgb)
            .map_err(|e| format!("JPEG encode failed: {e}"))?;
        if (encoded.len() as u64) <= MAX_JPG_BYTES {
            break;
        }
    }
    let tmp = dest.with_extension("jpg.part");
    std::fs::write(&tmp, &encoded)
        .map_err(|e| format!("Could not write {}: {e}", dest.display()))?;
    if dest.exists() {
        let _ = std::fs::remove_file(dest);
    }
    std::fs::rename(&tmp, dest).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("Could not save {}: {e}", dest.display())
    })?;
    // Verify the file really landed on disk.
    let meta = std::fs::metadata(dest)
        .map_err(|e| format!("Saved file {} is missing after write: {e}", dest.display()))?;
    if meta.len() != encoded.len() as u64 {
        return Err(format!(
            "Saved file {} has unexpected size ({} bytes, expected {})",
            dest.display(),
            meta.len(),
            encoded.len()
        ));
    }
    Ok(encoded.len() as u64)
}

pub fn save_thumbnail_jpg(
    img: &RgbaImage,
    out_dir: &Path,
    video_stem: &str,
) -> Result<(PathBuf, u64), String> {
    std::fs::create_dir_all(out_dir)
        .map_err(|e| format!("Could not create output folder: {e}"))?;

    let stem = safe_stem(video_stem);
    let mut dest = out_dir.join(format!("{stem}_thumb.jpg"));
    let mut idx = 1usize;
    while dest.exists() {
        dest = out_dir.join(format!("{stem}_thumb_{idx}.jpg"));
        idx += 1;
    }

    let rgb = DynamicImage::ImageRgba8(img.clone()).to_rgb8();
    let mut encoded = Vec::new();
    for quality in [92u8, 86, 80, 72, 65] {
        encoded.clear();
        let mut enc = JpegEncoder::new_with_quality(&mut encoded, quality);
        enc.encode_image(&rgb)
            .map_err(|e| format!("JPEG encode failed: {e}"))?;
        if (encoded.len() as u64) <= MAX_JPG_BYTES {
            break;
        }
    }

    std::fs::write(&dest, &encoded)
        .map_err(|e| format!("Failed to write {}: {e}", dest.display()))?;
    let written = std::fs::metadata(&dest)
        .map_err(|e| format!("{} is missing after save: {e}", dest.display()))?
        .len();
    if written != encoded.len() as u64 {
        return Err(format!(
            "{} was not fully written ({} of {} bytes)",
            dest.display(),
            written,
            encoded.len()
        ));
    }
    Ok((dest, written))
}

pub fn decode_png_rgba(bytes: &[u8]) -> Result<RgbaImage, String> {
    let dyn_img = image::load_from_memory(bytes).map_err(|e| format!("Image decode failed: {e}"))?;
    Ok(dyn_img.to_rgba8())
}

pub fn solid_placeholder(w: u32, h: u32, color: [u8; 3]) -> RgbaImage {
    RgbaImage::from_pixel(w, h, Rgba([color[0], color[1], color[2], 255]))
}
