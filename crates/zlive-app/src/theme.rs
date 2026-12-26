use std::sync::Arc;

use egui::{Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Stroke, Style, Visuals};

// Obsidian Broadcast Console 2.0 palette
pub const BG_CANVAS: Color32 = Color32::from_rgb(9, 10, 15);      // #090A0F Matte obsidian stage
pub const BG_CARD: Color32 = Color32::from_rgb(10, 12, 17);       // #0A0C11 Dock module ground
pub const BG_PANEL: Color32 = Color32::from_rgb(16, 18, 26);      // #10121A Rails & command bar
pub const BG_ELEVATED: Color32 = Color32::from_rgb(23, 26, 38);   // #171A26 Strips & inputs
pub const BG_HOVER: Color32 = Color32::from_rgb(32, 36, 54);      // #202436 Interactive hover
pub const BORDER_SUBTLE: Color32 = Color32::from_rgb(31, 35, 49); // #1F2331 Hairline dividers
pub const BORDER_STRONG: Color32 = Color32::from_rgb(45, 51, 71); // #2D3347 Control borders

pub const ACCENT: Color32 = Color32::from_rgb(109, 93, 251);      // #6D5DFB Signal electric indigo
pub const ACCENT_SOFT: Color32 = Color32::from_rgba_premultiplied(36, 31, 78, 255);
pub const ACCENT_TEXT: Color32 = Color32::from_rgb(199, 192, 255);// #C7C0FF High-contrast violet tint

pub const LIVE_RED: Color32 = Color32::from_rgb(239, 68, 68);     // #EF4444 Recording / live crimson
pub const OK_GREEN: Color32 = Color32::from_rgb(34, 197, 94);     // #22C55E Healthy telemetry & signal
pub const WARN_AMBER: Color32 = Color32::from_rgb(245, 158, 11);  // #F59E0B Audio peak / crop
pub const GAME_CYAN: Color32 = Color32::from_rgb(6, 182, 212);    // #06B6D4 Modo Juego

pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(241, 243, 249);
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(154, 162, 184);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(102, 110, 135);

pub fn apply_studio_theme(ctx: &egui::Context) {
    let mut visuals = Visuals::dark();
    visuals.panel_fill = BG_PANEL;
    visuals.window_fill = Color32::from_rgb(19, 22, 32);
    visuals.faint_bg_color = BG_ELEVATED;
    visuals.extreme_bg_color = BG_CANVAS;
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.selection.bg_fill = ACCENT_SOFT;
    visuals.selection.stroke = Stroke::new(1.0, ACCENT);
    visuals.window_stroke = Stroke::new(1.0, BORDER_STRONG);
    visuals.window_corner_radius = CornerRadius::same(12);

    visuals.widgets.noninteractive.bg_fill = BG_PANEL;
    visuals.widgets.noninteractive.weak_bg_fill = BG_PANEL;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_SECONDARY);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(6);

    visuals.widgets.inactive.bg_fill = BG_ELEVATED;
    visuals.widgets.inactive.weak_bg_fill = BG_ELEVATED;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(6);

    visuals.widgets.hovered.bg_fill = BG_HOVER;
    visuals.widgets.hovered.weak_bg_fill = BG_HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(6);

    visuals.widgets.active.bg_fill = ACCENT_SOFT;
    visuals.widgets.active.weak_bg_fill = ACCENT_SOFT;
    visuals.widgets.active.bg_stroke = Stroke::new(1.5, ACCENT);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.active.corner_radius = CornerRadius::same(6);

    let mut style = Style {
        visuals,
        ..Default::default()
    };
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(10.0, 5.0);
    style.spacing.slider_width = 116.0;
    style.interaction.tooltip_delay = 0.25;

    ctx.set_global_style(style);
    install_windows_studio_fonts(ctx);
}

fn install_windows_studio_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".to_string());
    let font_dir = std::path::Path::new(&windir).join("Fonts");

    if let Ok(bytes) = std::fs::read(font_dir.join("segoeui.ttf")) {
        fonts
            .font_data
            .insert("segoe_ui".to_string(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "segoe_ui".to_string());
    }

    if let Ok(bytes) = std::fs::read(font_dir.join("seguisym.ttf")) {
        fonts
            .font_data
            .insert("segoe_sym".to_string(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .push("segoe_sym".to_string());
    }

    if let Ok(bytes) = std::fs::read(font_dir.join("consola.ttf")) {
        fonts
            .font_data
            .insert("consolas".to_string(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, "consolas".to_string());
    }

    ctx.set_fonts(fonts);
}
