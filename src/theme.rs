//! Shared studio dark theme palette and reusable UI helpers for ClipFarm.
use eframe::egui::{self, Color32, CornerRadius, Margin, RichText, Stroke, Vec2};

// Surface palette (dark obsidian / pro-NLE aesthetic)
pub const BG_OBSIDIAN: Color32 = Color32::from_rgb(14, 17, 23);     // #0E1117
pub const BG_ELEVATED: Color32 = Color32::from_rgb(18, 22, 31);     // #12161F
pub const CARD_BG: Color32 = Color32::from_rgb(23, 28, 38);         // #171C26
pub const CARD_BG_ALT: Color32 = Color32::from_rgb(28, 34, 48);     // #1C2230
pub const INPUT_BG: Color32 = Color32::from_rgb(16, 20, 28);        // #10141C
pub const BORDER_SUBTLE: Color32 = Color32::from_rgb(42, 50, 68);   // #2A3244
pub const BORDER_STRONG: Color32 = Color32::from_rgb(62, 74, 98);   // #3E4A62

// Brand accent (Solar Orange)
pub const ACCENT: Color32 = Color32::from_rgb(255, 122, 26);        // #FF7A1A
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(255, 148, 66);  // #FF9442
pub const ACCENT_DIM: Color32 = Color32::from_rgb(68, 38, 18);

// Typography
pub const TEXT_MAIN: Color32 = Color32::from_rgb(230, 236, 245);    // #E6ECF5
pub const TEXT_MUTED: Color32 = Color32::from_rgb(139, 149, 167);   // #8B95A7

// Semantic status colors
pub const COLOR_OK: Color32 = Color32::from_rgb(52, 211, 153);      // Emerald
pub const COLOR_INFO: Color32 = Color32::from_rgb(56, 189, 248);    // Cyan
pub const COLOR_WARN: Color32 = Color32::from_rgb(245, 158, 11);    // Amber/Gold
pub const COLOR_ERR: Color32 = Color32::from_rgb(248, 113, 113);    // Crimson
pub const COLOR_AI: Color32 = Color32::from_rgb(192, 132, 252);     // Studio Purple

/// Apply the studio dark theme to an egui Context.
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

    // Non-interactive surfaces (frames, separators)
    visuals.widgets.noninteractive.bg_fill = CARD_BG;
    visuals.widgets.noninteractive.weak_bg_fill = BG_ELEVATED;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_MAIN);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(6);

    // Inactive interactive widgets (buttons, checkboxes, combo boxes)
    visuals.widgets.inactive.bg_fill = CARD_BG_ALT;
    visuals.widgets.inactive.weak_bg_fill = CARD_BG_ALT;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT_MAIN);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(6);

    // Hovered widgets
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(38, 46, 64);
    visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(38, 46, 64);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT_HOVER);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.5, Color32::WHITE);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(6);

    // Active / pressed widgets
    visuals.widgets.active.bg_fill = ACCENT;
    visuals.widgets.active.weak_bg_fill = ACCENT;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT_HOVER);
    // NOTE: egui uses widgets.active.fg_stroke.color for RichText::strong() across dark surfaces.
    visuals.widgets.active.fg_stroke = Stroke::new(1.5, Color32::from_rgb(245, 248, 252));
    visuals.widgets.active.corner_radius = CornerRadius::same(6);

    // Open menus / combo boxes
    visuals.widgets.open.bg_fill = Color32::from_rgb(36, 44, 62);
    visuals.widgets.open.weak_bg_fill = Color32::from_rgb(36, 44, 62);
    visuals.widgets.open.bg_stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.widgets.open.corner_radius = CornerRadius::same(6);

    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    style.spacing.button_padding = Vec2::new(10.0, 5.0);
    style.spacing.window_margin = Margin::same(12);
    style.spacing.slider_width = 160.0;
    ctx.set_style(style);
}

/// Elevated rounded card container for logical sections.
pub fn card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(CARD_BG)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(12))
}

/// Subtle list-row / sub-card container.
pub fn row_frame(alt: bool) -> egui::Frame {
    egui::Frame::new()
        .fill(if alt { CARD_BG_ALT } else { CARD_BG })
        .stroke(Stroke::new(1.0, Color32::from_rgb(33, 40, 56)))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(8, 5))
}

/// Highlighted banner container (e.g., AI summary or status callout).
pub fn banner_frame(accent: Color32) -> egui::Frame {
    let fill = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 24);
    let border = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 110);
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 6))
}

/// Compact rounded badge/pill with tinted background and crisp border.
pub fn pill(ui: &mut egui::Ui, text: &str, color: Color32) -> egui::Response {
    let fill = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 28);
    let border = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 110);
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(7, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.0).strong().color(color));
        })
        .response
}

/// Numbered step header (e.g., "[1] Pick Clips" with optional muted subtitle).
pub fn step_header(ui: &mut egui::Ui, step: u8, title: &str, subtitle: &str) {
    ui.horizontal_wrapped(|ui| {
        egui::Frame::new()
            .fill(ACCENT)
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(7, 1))
            .show(ui, |ui| {
                ui.label(
                    RichText::new(format!("{step}"))
                        .size(11.0)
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

/// Bold primary CTA button in signature Solar Orange.
pub fn primary_cta<'a>(label: &'a str, min_width: f32) -> egui::Button<'a> {
    egui::Button::new(
        RichText::new(label)
            .size(14.0)
            .strong()
            .color(Color32::BLACK),
    )
    .fill(ACCENT)
    .stroke(Stroke::new(1.0, ACCENT_HOVER))
    .corner_radius(CornerRadius::same(8))
    .min_size(Vec2::new(min_width, 38.0))
}

/// Modern top-nav tab button.
pub fn nav_tab(ui: &mut egui::Ui, selected: bool, label: &str) -> egui::Response {
    let btn = if selected {
        egui::Button::new(RichText::new(label).size(13.0).strong().color(Color32::BLACK))
            .fill(ACCENT)
            .stroke(Stroke::new(1.0, ACCENT_HOVER))
            .corner_radius(CornerRadius::same(7))
            .min_size(Vec2::new(0.0, 30.0))
    } else {
        egui::Button::new(RichText::new(label).size(13.0).color(TEXT_MAIN))
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::new(1.0, Color32::TRANSPARENT))
            .corner_radius(CornerRadius::same(7))
            .min_size(Vec2::new(0.0, 30.0))
    };
    ui.add(btn)
}
