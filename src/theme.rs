//! Shared studio dark theme palette, visible scrollbars, and reusable UI helpers for ClipFarm.
use eframe::egui::{self, Color32, CornerRadius, Margin, RichText, Stroke, Vec2};

// Surface palette (modern dark studio / pro-NLE aesthetic)
pub const BG_OBSIDIAN: Color32 = Color32::from_rgb(13, 16, 23);     // #0D1017
pub const BG_ELEVATED: Color32 = Color32::from_rgb(18, 22, 32);     // #121620
pub const CARD_BG: Color32 = Color32::from_rgb(23, 28, 40);         // #171C28
pub const CARD_BG_ALT: Color32 = Color32::from_rgb(30, 37, 52);     // #1E2534
pub const INPUT_BG: Color32 = Color32::from_rgb(15, 19, 28);        // #0F131C
pub const BORDER_SUBTLE: Color32 = Color32::from_rgb(44, 53, 72);   // #2C3548
pub const BORDER_STRONG: Color32 = Color32::from_rgb(68, 82, 110);  // #44526E

// Brand accent (Solar Orange)
pub const ACCENT: Color32 = Color32::from_rgb(255, 126, 32);        // #FF7E20
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(255, 152, 74);  // #FF984A
pub const ACCENT_DIM: Color32 = Color32::from_rgb(68, 38, 18);

// Typography
pub const TEXT_MAIN: Color32 = Color32::from_rgb(234, 240, 248);    // #EAF0F8
pub const TEXT_MUTED: Color32 = Color32::from_rgb(144, 156, 176);   // #909CB0

// Semantic status colors
pub const COLOR_OK: Color32 = Color32::from_rgb(52, 211, 153);      // Emerald
pub const COLOR_INFO: Color32 = Color32::from_rgb(56, 189, 248);    // Cyan
pub const COLOR_WARN: Color32 = Color32::from_rgb(245, 158, 11);    // Amber/Gold
pub const COLOR_ERR: Color32 = Color32::from_rgb(248, 113, 113);    // Crimson
pub const COLOR_AI: Color32 = Color32::from_rgb(192, 132, 252);     // Studio Purple

// Consistent spacing scale
pub const SPACE_XS: f32 = 4.0;
pub const SPACE_SM: f32 = 8.0;
pub const SPACE_MD: f32 = 12.0;
pub const SPACE_LG: f32 = 16.0;

/// Apply the modern studio dark theme + always-visible solid scrollbars to an egui Context.
pub fn apply_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.dark_mode = true;
    visuals.override_text_color = Some(TEXT_MAIN);
    visuals.panel_fill = BG_OBSIDIAN;
    visuals.window_fill = BG_ELEVATED;
    visuals.faint_bg_color = CARD_BG;
    visuals.extreme_bg_color = INPUT_BG;
    visuals.code_bg_color = INPUT_BG;

    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.window_stroke = Stroke::new(1.0, BORDER_SUBTLE);
    visuals.menu_corner_radius = CornerRadius::same(8);

    visuals.selection.bg_fill = ACCENT;
    visuals.selection.stroke = Stroke::new(1.0, Color32::BLACK);

    // Non-interactive surfaces (frames, separators, scrollbar track)
    visuals.widgets.noninteractive.bg_fill = CARD_BG;
    visuals.widgets.noninteractive.weak_bg_fill = BG_ELEVATED;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_MAIN);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(7);

    // Inactive interactive widgets (buttons, checkboxes, combo boxes, scrollbar thumb)
    visuals.widgets.inactive.bg_fill = CARD_BG_ALT;
    visuals.widgets.inactive.weak_bg_fill = CARD_BG_ALT;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
    // Bright enough so scrollbar handles (which use inactive.bg_fill / fg_stroke) are clearly visible
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.2, Color32::from_rgb(130, 146, 174));
    visuals.widgets.inactive.corner_radius = CornerRadius::same(7);

    // Hovered widgets
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(42, 52, 74);
    visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(42, 52, 74);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.2, ACCENT_HOVER);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.5, Color32::WHITE);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(7);

    // Active / pressed widgets
    visuals.widgets.active.bg_fill = ACCENT;
    visuals.widgets.active.weak_bg_fill = ACCENT;
    visuals.widgets.active.bg_stroke = Stroke::new(1.2, ACCENT_HOVER);
    // NOTE: egui uses widgets.active.fg_stroke.color for RichText::strong() across dark surfaces.
    visuals.widgets.active.fg_stroke = Stroke::new(1.5, Color32::from_rgb(245, 248, 252));
    visuals.widgets.active.corner_radius = CornerRadius::same(7);

    // Open menus / combo boxes
    visuals.widgets.open.bg_fill = CARD_BG_ALT;
    visuals.widgets.open.weak_bg_fill = CARD_BG_ALT;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.open.fg_stroke = Stroke::new(1.2, TEXT_MAIN);
    visuals.widgets.open.corner_radius = CornerRadius::same(7);

    visuals.striped = true;
    visuals.slider_trailing_fill = true;

    let mut style = (*ctx.style()).clone();
    style.visuals = visuals;
    style.spacing.item_spacing = Vec2::new(8.0, 7.0);
    style.spacing.button_padding = Vec2::new(11.0, 5.5);
    style.spacing.interact_size.y = 28.0;
    style.spacing.window_margin = Margin::same(12);
    style.spacing.indent = 16.0;

    // Always-visible, solid, high-contrast studio scrollbars (never hidden floating hairlines)
    let mut scroll = egui::style::ScrollStyle::solid();
    scroll.floating = false;
    scroll.bar_width = 10.0;
    scroll.handle_min_length = 34.0;
    scroll.bar_inner_margin = 4.0;
    scroll.bar_outer_margin = 2.0;
    scroll.floating_width = 10.0;
    scroll.floating_allocated_width = 10.0;
    scroll.foreground_color = true;
    scroll.dormant_background_opacity = 0.65;
    scroll.active_background_opacity = 0.85;
    scroll.interact_background_opacity = 0.95;
    scroll.dormant_handle_opacity = 0.80;
    scroll.active_handle_opacity = 0.95;
    scroll.interact_handle_opacity = 1.0;
    style.spacing.scroll = scroll;

    ctx.set_style(style);
}

/// Draw a subtle bottom fade gradient and a compact "More below" cue when a vertical
/// `ScrollArea` has additional content below the visible viewport.
pub fn draw_scroll_overflow_cue<R>(
    ui: &egui::Ui,
    out: &egui::scroll_area::ScrollAreaOutput<R>,
) {
    let overflow_below =
        out.content_size.y > out.inner_rect.height() + 8.0
            && (out.state.offset.y + out.inner_rect.height()) < (out.content_size.y - 8.0);
    if !overflow_below {
        return;
    }
    let rect = out.inner_rect;
    let fade_h = 22.0f32.min(rect.height() * 0.25);
    let painter = ui.painter();
    let bands = 5;
    for i in 0..bands {
        let t0 = i as f32 / bands as f32;
        let t1 = (i + 1) as f32 / bands as f32;
        let alpha = ((t1 * t1) * 165.0) as u8;
        let y0 = rect.max.y - fade_h + fade_h * t0;
        let y1 = rect.max.y - fade_h + fade_h * t1;
        let band = egui::Rect::from_min_max(egui::pos2(rect.min.x, y0), egui::pos2(rect.max.x, y1));
        painter.rect_filled(
            band,
            CornerRadius::ZERO,
            Color32::from_rgba_unmultiplied(13, 16, 23, alpha),
        );
    }

    // Small centered pill cue
    let pill_w = 104.0;
    let pill_h = 16.0;
    let pill_rect = egui::Rect::from_center_size(
        egui::pos2(rect.center().x, rect.max.y - 10.0),
        Vec2::new(pill_w, pill_h),
    );
    painter.rect_filled(
        pill_rect,
        CornerRadius::same(8),
        Color32::from_rgba_unmultiplied(28, 36, 52, 225),
    );
    painter.rect_stroke(
        pill_rect,
        CornerRadius::same(8),
        Stroke::new(1.0, BORDER_STRONG),
        egui::StrokeKind::Inside,
    );
    painter.text(
        pill_rect.center(),
        egui::Align2::CENTER_CENTER,
        "v  Scroll for more",
        egui::FontId::proportional(10.0),
        TEXT_MUTED,
    );
}

/// Standard rounded dark card container with crisp border and studio padding.
pub fn card_frame() -> egui::Frame {
    egui::Frame::NONE
        .fill(CARD_BG)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(12))
}

/// Slightly elevated card for nested highlights or active sections.
pub fn elevated_card_frame() -> egui::Frame {
    egui::Frame::NONE
        .fill(CARD_BG_ALT)
        .stroke(Stroke::new(1.0, BORDER_STRONG))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(12))
}

/// Prominent callout frame tinted with a semantic border accent.
pub fn banner_frame(tint_border: Color32) -> egui::Frame {
    egui::Frame::NONE
        .fill(Color32::from_rgb(24, 30, 44))
        .stroke(Stroke::new(1.2, tint_border))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(Margin::symmetric(12, 8))
}

/// Clean section header inside a card (consistent typography hierarchy).
pub fn section_heading(ui: &mut egui::Ui, title: &str) {
    ui.label(RichText::new(title).size(14.5).strong().color(TEXT_MAIN));
}

/// Subtle uppercase-style group label.
pub fn group_caption(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(11.0).strong().color(TEXT_MUTED));
}

/// Colored status pill badge (e.g. Ollama Online / Offline, Ready, Connected).
pub fn status_pill(ui: &mut egui::Ui, label: &str, color: Color32) -> egui::Response {
    let bg = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 34);
    egui::Frame::NONE
        .fill(bg)
        .stroke(Stroke::new(1.0, color))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(9, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(label).size(11.5).strong().color(color))
        })
        .response
}

/// Primary Solar-Orange call-to-action button.
pub fn primary_button<'a>(label: &'a str, min_width: f32) -> egui::Button<'a> {
    egui::Button::new(
        RichText::new(label)
            .size(14.5)
            .strong()
            .color(Color32::BLACK),
    )
    .fill(ACCENT)
    .stroke(Stroke::new(1.0, ACCENT_HOVER))
    .corner_radius(CornerRadius::same(8))
    .min_size(Vec2::new(min_width, 36.0))
}

/// Secondary studio button with crisp border.
pub fn secondary_button<'a>(label: &'a str) -> egui::Button<'a> {
    egui::Button::new(RichText::new(label).size(12.5).color(TEXT_MAIN))
        .fill(CARD_BG_ALT)
        .stroke(Stroke::new(1.0, BORDER_STRONG))
        .corner_radius(CornerRadius::same(7))
        .min_size(Vec2::new(0.0, 28.0))
}

/// Destructive / Cancel button tinted crimson.
pub fn danger_button<'a>(label: &'a str) -> egui::Button<'a> {
    egui::Button::new(RichText::new(label).size(12.5).strong().color(Color32::WHITE))
        .fill(Color32::from_rgb(185, 45, 55))
        .stroke(Stroke::new(1.0, COLOR_ERR))
        .corner_radius(CornerRadius::same(7))
        .min_size(Vec2::new(0.0, 28.0))
}

/// Modern top-nav tab button with clear active pill and subtle hover state.
pub fn nav_tab(ui: &mut egui::Ui, selected: bool, label: &str) -> egui::Response {
    let btn = if selected {
        egui::Button::new(RichText::new(label).size(13.0).strong().color(Color32::BLACK))
            .fill(ACCENT)
            .stroke(Stroke::new(1.0, ACCENT_HOVER))
            .corner_radius(CornerRadius::same(8))
            .min_size(Vec2::new(0.0, 32.0))
    } else {
        egui::Button::new(RichText::new(label).size(13.0).color(TEXT_MAIN))
            .fill(Color32::from_rgb(22, 27, 38))
            .stroke(Stroke::new(1.0, BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(8))
            .min_size(Vec2::new(0.0, 32.0))
    };
    ui.add(btn)
}

/// Format an ETA in seconds into a crisp human string (e.g. "12s", "2m 15s").
pub fn format_eta(secs: f64) -> String {
    if !secs.is_finite() || secs <= 0.0 {
        return String::new();
    }
    let s = secs.round() as u64;
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m {:02}s", s / 60, s % 60)
    } else {
        format!("{}h {:02}m", s / 3600, (s % 3600) / 60)
    }
}

/// Cohesive studio-grade progress bar used across all ClipFarm tasks.
/// - `fraction = Some(0.0..=1.0)`: smooth animated orange-to-amber pill bar.
/// - `fraction = None`: indeterminate sliding shimmer pill (for scanning / AI / searching).
pub fn studio_progress_bar(
    ui: &mut egui::Ui,
    id_salt: &str,
    fraction: Option<f32>,
    stage_label: &str,
    detail_right: &str,
) {
    let track_bg = Color32::from_rgb(25, 32, 46);      // #19202E
    let track_border = Color32::from_rgb(48, 60, 84);  // #303C54
    let fill_hi = Color32::from_rgb(255, 155, 66);     // #FF9B42
    let fill_gloss = Color32::from_rgba_unmultiplied(255, 224, 185, 72);

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        ui.horizontal(|ui| {
            let pct_text = fraction.map(|f| format!("{:.0}%", (f.clamp(0.0, 1.0)) * 100.0));
            ui.label(
                RichText::new(stage_label)
                    .size(12.0)
                    .strong()
                    .color(TEXT_MAIN),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(pct) = pct_text {
                    ui.label(
                        RichText::new(pct)
                            .size(12.0)
                            .strong()
                            .monospace()
                            .color(ACCENT_HOVER),
                    );
                }
                if !detail_right.is_empty() {
                    ui.label(
                        RichText::new(detail_right)
                            .size(11.5)
                            .monospace()
                            .color(TEXT_MUTED),
                    );
                }
            });
        });

        let bar_height = 12.0;
        let width = ui.available_width().max(80.0);
        let (rect, _resp) = ui.allocate_exact_size(Vec2::new(width, bar_height), egui::Sense::hover());
        let painter = ui.painter();
        let radius = CornerRadius::same(6);

        painter.rect_filled(rect, radius, track_bg);
        painter.rect_stroke(rect, radius, Stroke::new(1.0, track_border), egui::StrokeKind::Inside);

        let inner = rect.shrink(1.5);
        let inner_radius = CornerRadius::same(5);

        match fraction {
            Some(target) => {
                let target_clamped = target.clamp(0.0, 1.0);
                let anim_id = ui.id().with(id_salt).with("studio_bar_frac");
                let smooth = ui.ctx().animate_value_with_time(anim_id, target_clamped, 0.14);
                let fill_w = (inner.width() * smooth).max(if target_clamped > 0.001 { 8.0 } else { 0.0 });
                if fill_w > 0.5 {
                    let fill_rect = egui::Rect::from_min_size(inner.min, Vec2::new(fill_w.min(inner.width()), inner.height()));
                    painter.rect_filled(fill_rect, inner_radius, ACCENT);
                    let amber_w = (fill_rect.width() * 0.45).max(4.0);
                    if fill_rect.width() > 8.0 {
                        let amber_rect = egui::Rect::from_min_max(
                            egui::pos2(fill_rect.max.x - amber_w, fill_rect.min.y),
                            fill_rect.max,
                        );
                        painter.rect_filled(amber_rect, inner_radius, fill_hi);
                    }
                    let gloss_rect = egui::Rect::from_min_size(
                        egui::pos2(fill_rect.min.x + 2.0, fill_rect.min.y + 1.0),
                        Vec2::new((fill_rect.width() - 4.0).max(0.0), 2.0),
                    );
                    if gloss_rect.width() > 2.0 {
                        painter.rect_filled(gloss_rect, CornerRadius::same(1), fill_gloss);
                    }
                }
            }
            None => {
                let t = ui.input(|i| i.time);
                ui.ctx().request_repaint();
                let pill_w = (inner.width() * 0.28).clamp(36.0, 160.0);
                let phase = ((t * 0.85) % 1.0) as f32;
                let travel = inner.width() + pill_w;
                let x0 = (inner.min.x - pill_w) + travel * phase;
                let clamped_x0 = x0.max(inner.min.x);
                let clamped_x1 = (x0 + pill_w).min(inner.max.x);
                if clamped_x1 > clamped_x0 + 2.0 {
                    let pill_rect = egui::Rect::from_min_max(
                        egui::pos2(clamped_x0, inner.min.y),
                        egui::pos2(clamped_x1, inner.max.y),
                    );
                    painter.rect_filled(pill_rect, inner_radius, fill_hi);
                    let gloss_rect = egui::Rect::from_min_size(
                        egui::pos2(pill_rect.min.x + 2.0, pill_rect.min.y + 1.0),
                        Vec2::new((pill_rect.width() - 4.0).max(0.0), 2.0),
                    );
                    if gloss_rect.width() > 2.0 {
                        painter.rect_filled(gloss_rect, CornerRadius::same(1), fill_gloss);
                    }
                }
            }
        }
    });
}

/// Compact pill badge (polished studio styling).
pub fn pill(ui: &mut egui::Ui, text: &str, color: Color32) -> egui::Response {
    status_pill(ui, text, color)
}

/// Primary Solar-Orange call-to-action button (alias for `primary_button`).
pub fn primary_cta<'a>(label: &'a str, min_width: f32) -> egui::Button<'a> {
    primary_button(label, min_width)
}

/// Subtle rounded row container for list items (clips, tracks, highlights).
pub fn row_frame(selected: bool) -> egui::Frame {
    let (fill, stroke) = if selected {
        (Color32::from_rgb(38, 34, 30), Stroke::new(1.2, ACCENT))
    } else {
        (Color32::from_rgb(20, 25, 36), Stroke::new(1.0, BORDER_SUBTLE))
    };
    egui::Frame::NONE
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(7))
        .inner_margin(Margin::symmetric(9, 6))
}

/// Numbered workflow step header with accent badge pill and subtitle.
pub fn step_header(ui: &mut egui::Ui, step: u8, title: &str, subtitle: &str) {
    ui.horizontal_wrapped(|ui| {
        egui::Frame::NONE
            .fill(ACCENT)
            .corner_radius(CornerRadius::same(6))
            .inner_margin(Margin::symmetric(7, 2))
            .show(ui, |ui| {
                ui.label(
                    RichText::new(format!("{step}"))
                        .size(11.5)
                        .strong()
                        .color(Color32::BLACK),
                );
            });
        ui.label(RichText::new(title).size(14.0).strong().color(TEXT_MAIN));
        if !subtitle.is_empty() {
            ui.label(RichText::new(subtitle).size(11.5).color(TEXT_MUTED));
        }
    });
}
