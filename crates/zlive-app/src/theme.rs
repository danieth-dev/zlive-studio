use std::sync::Arc;

use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, RichText, Stroke, Style,
    Visuals,
};

// Obsidian Crimson (Negro & Rojo) broadcast console palette
// All neutral surfaces stay strictly achromatic matte carbon; crimson marks active/brand/tally states.
pub const BG_CANVAS: Color32 = Color32::from_rgb(7, 7, 9);          // #070709 Matte void stage
pub const BG_CARD: Color32 = Color32::from_rgb(12, 12, 15);         // #0C0C0F Dock tab bars & recessed wells
pub const BG_PANEL: Color32 = Color32::from_rgb(17, 17, 20);        // #111114 Primary dock panels & top bar
pub const BG_MODAL: Color32 = Color32::from_rgb(20, 20, 24);        // #141418 Foreground modal card
pub const BG_ELEVATED: Color32 = Color32::from_rgb(24, 24, 29);     // #18181D Rows, cards, inputs & buttons
pub const BG_ROW_SELECTED: Color32 = Color32::from_rgb(31, 21, 24); // #1F1518 Muted oxblood-charcoal selected row
pub const BG_SEGMENT_ACTIVE: Color32 = Color32::from_rgb(36, 36, 44); // #24242C Calm neutral active segment
pub const BG_HOVER: Color32 = Color32::from_rgb(34, 34, 41);        // #222229 Clean interactive hover
pub const BORDER_SUBTLE: Color32 = Color32::from_rgb(34, 34, 40);   // #222228 Hairline dividers
pub const BORDER_STRONG: Color32 = Color32::from_rgb(52, 52, 62);   // #34343E Control borders

pub const ACCENT: Color32 = Color32::from_rgb(225, 29, 56);         // #E11D38 Primary broadcast crimson (AA w/ white)
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(244, 63, 94);   // #F43F5E Hover crimson
pub const ACCENT_SOFT: Color32 = Color32::from_rgb(41, 16, 21);     // #291015 Deep oxblood active surface
pub const ACCENT_SOFT_HOVER: Color32 = Color32::from_rgb(56, 20, 27); // #38141B Soft crimson hover
pub const ACCENT_TEXT: Color32 = Color32::from_rgb(255, 138, 154);  // #FF8A9A AAA contrast on ACCENT_SOFT

// Semantic broadcast status tokens
pub const LIVE_RED: Color32 = Color32::from_rgb(245, 48, 72);       // #F53048 On-Air / REC tally (AA on BG_PANEL & LIVE_BG)
pub const LIVE_BG: Color32 = Color32::from_rgb(42, 11, 17);         // #2A0B11 Deep tally badge ground
pub const OK_GREEN: Color32 = Color32::from_rgb(34, 197, 94);       // #22C55E Healthy telemetry / LIVE audio bus
pub const OK_BG: Color32 = Color32::from_rgb(14, 43, 26);           // #0E2B1A Healthy status pill ground
pub const WARN_AMBER: Color32 = Color32::from_rgb(245, 158, 11);    // #F59E0B Audio peak / crop / reconnecting
pub const WARN_BG: Color32 = Color32::from_rgb(46, 32, 10);         // #2E200A Warning pill ground
pub const GAME_CYAN: Color32 = Color32::from_rgb(56, 189, 248);     // #38BDF8 Modo Juego / connecting

// WCAG-verified typography hierarchy
pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(244, 244, 246);   // #F4F4F6
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(164, 164, 178); // #A4A4B2
pub const TEXT_MUTED: Color32 = Color32::from_rgb(124, 124, 140);     // #7C7C8C (>= 4.5:1 on BG_PANEL)

pub const CLEAR_COLOR_RGBA: [f32; 4] = [7.0 / 255.0, 7.0 / 255.0, 9.0 / 255.0, 1.0];

pub const FONT_FAMILY_SEMIBOLD: &str = "semibold";

pub fn semibold(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text)
        .font(FontId::new(size, FontFamily::Name(FONT_FAMILY_SEMIBOLD.into())))
        .color(color)
}

pub fn mono(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text)
        .font(FontId::new(size, FontFamily::Monospace))
        .color(color)
}

#[cfg(test)]
pub fn relative_luminance(c: Color32) -> f32 {
    fn channel(v: u8) -> f32 {
        let s = v as f32 / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
}

#[cfg(test)]
pub fn contrast_ratio(fg: Color32, bg: Color32) -> f32 {
    let l1 = relative_luminance(fg);
    let l2 = relative_luminance(bg);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

pub fn apply_studio_theme(ctx: &egui::Context) {
    let mut visuals = Visuals::dark();
    visuals.panel_fill = BG_PANEL;
    visuals.window_fill = BG_MODAL;
    visuals.faint_bg_color = BG_ELEVATED;
    visuals.extreme_bg_color = BG_CANVAS;
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.selection.bg_fill = ACCENT_SOFT;
    visuals.selection.stroke = Stroke::new(1.0, ACCENT);
    visuals.window_stroke = Stroke::new(1.0, BORDER_STRONG);
    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.menu_corner_radius = CornerRadius::same(8);

    visuals.widgets.noninteractive.bg_fill = BG_PANEL;
    visuals.widgets.noninteractive.weak_bg_fill = BG_PANEL;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_SECONDARY);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(6);

    visuals.widgets.inactive.bg_fill = BG_ELEVATED;
    visuals.widgets.inactive.weak_bg_fill = BG_ELEVATED;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER_STRONG);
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
    style.spacing.button_padding = egui::vec2(9.0, 5.0);
    style.spacing.slider_width = 116.0;
    style.spacing.scroll = egui::style::ScrollStyle {
        floating: true,
        bar_width: 3.0,
        floating_width: 3.0,
        floating_allocated_width: 0.0,
        handle_min_length: 18.0,
        bar_inner_margin: 2.0,
        bar_outer_margin: 2.0,
        dormant_background_opacity: 0.0,
        active_background_opacity: 0.0,
        interact_background_opacity: 0.0,
        dormant_handle_opacity: 0.28,
        active_handle_opacity: 0.48,
        interact_handle_opacity: 0.65,
        ..egui::style::ScrollStyle::floating()
    };
    style.visuals.slider_trailing_fill = true;
    style.interaction.tooltip_delay = 0.25;

    ctx.set_global_style(style);
    install_windows_studio_fonts(ctx);
}

fn install_windows_studio_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".to_string());
    let font_dir = std::path::Path::new(&windir).join("Fonts");

    let mut has_regular = false;
    if let Ok(bytes) = std::fs::read(font_dir.join("segoeui.ttf")) {
        fonts
            .font_data
            .insert("segoe_ui".to_string(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "segoe_ui".to_string());
        has_regular = true;
    }

    let mut has_sym = false;
    if let Ok(bytes) = std::fs::read(font_dir.join("seguisym.ttf")) {
        fonts
            .font_data
            .insert("segoe_sym".to_string(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .push("segoe_sym".to_string());
        has_sym = true;
    }

    let mut semibold_chain = Vec::new();
    if let Ok(bytes) = std::fs::read(font_dir.join("seguisb.ttf")) {
        fonts.font_data.insert(
            "segoe_ui_semibold".to_string(),
            Arc::new(FontData::from_owned(bytes)),
        );
        semibold_chain.push("segoe_ui_semibold".to_string());
    } else if has_regular {
        semibold_chain.push("segoe_ui".to_string());
    } else if let Some(default_prop) = fonts.families.get(&FontFamily::Proportional) {
        semibold_chain.extend(default_prop.iter().cloned());
    }
    if has_sym {
        semibold_chain.push("segoe_sym".to_string());
    }
    if !semibold_chain.is_empty() {
        fonts
            .families
            .insert(FontFamily::Name(FONT_FAMILY_SEMIBOLD.into()), semibold_chain);
    }

    let mono_loaded = if let Ok(bytes) = std::fs::read(font_dir.join("CascadiaMono.ttf")) {
        fonts.font_data.insert(
            "cascadia_mono".to_string(),
            Arc::new(FontData::from_owned(bytes)),
        );
        Some("cascadia_mono".to_string())
    } else if let Ok(bytes) = std::fs::read(font_dir.join("consola.ttf")) {
        fonts
            .font_data
            .insert("consolas".to_string(), Arc::new(FontData::from_owned(bytes)));
        Some("consolas".to_string())
    } else {
        None
    };
    if let Some(mono_key) = mono_loaded {
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, mono_key);
    }

    ctx.set_fonts(fonts);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wcag_aaa_primary_and_secondary_contrast() {
        for (name, bg) in [
            ("BG_PANEL", BG_PANEL),
            ("BG_ELEVATED", BG_ELEVATED),
            ("BG_ROW_SELECTED", BG_ROW_SELECTED),
            ("BG_SEGMENT_ACTIVE", BG_SEGMENT_ACTIVE),
            ("BG_MODAL", BG_MODAL),
            ("ACCENT_SOFT", ACCENT_SOFT),
        ] {
            let ratio = contrast_ratio(TEXT_PRIMARY, bg);
            assert!(
                ratio >= 7.0,
                "TEXT_PRIMARY on {name} must meet WCAG AAA (>= 7.0), got {ratio:.2}"
            );
        }
        let sec = contrast_ratio(TEXT_SECONDARY, BG_PANEL);
        assert!(
            sec >= 7.0,
            "TEXT_SECONDARY on BG_PANEL must meet WCAG AAA (>= 7.0), got {sec:.2}"
        );
    }

    #[test]
    fn wcag_aa_muted_accent_and_semantic_contrast() {
        let checks = [
            ("TEXT_MUTED on BG_PANEL", TEXT_MUTED, BG_PANEL),
            ("WHITE on ACCENT", Color32::WHITE, ACCENT),
            ("ACCENT_TEXT on ACCENT_SOFT", ACCENT_TEXT, ACCENT_SOFT),
            ("OK_GREEN on OK_BG", OK_GREEN, OK_BG),
            ("WARN_AMBER on WARN_BG", WARN_AMBER, WARN_BG),
            ("LIVE_RED on BG_PANEL", LIVE_RED, BG_PANEL),
            ("LIVE_RED on LIVE_BG", LIVE_RED, LIVE_BG),
        ];
        for (label, fg, bg) in checks {
            let ratio = contrast_ratio(fg, bg);
            assert!(
                ratio >= 4.5,
                "{label} must meet WCAG AA (>= 4.5), got {ratio:.2}"
            );
        }
    }

    #[test]
    fn obsidian_carbon_neutrality_and_crimson_identity() {
        for (name, c) in [
            ("BG_CANVAS", BG_CANVAS),
            ("BG_CARD", BG_CARD),
            ("BG_PANEL", BG_PANEL),
            ("BG_MODAL", BG_MODAL),
            ("BG_ELEVATED", BG_ELEVATED),
            ("BG_HOVER", BG_HOVER),
        ] {
            assert!(
                c.b().abs_diff(c.r()) <= 8,
                "{name} must stay matte carbon black without purple tint (r={}, b={})",
                c.r(),
                c.b()
            );
        }
        assert!(
            ACCENT.r() > ACCENT.g().saturating_mul(3) && ACCENT.r() > ACCENT.b().saturating_mul(2),
            "ACCENT must be unmistakably crimson red"
        );
        assert!(
            LIVE_RED.r() > LIVE_RED.g().saturating_mul(3) && LIVE_RED.r() > LIVE_RED.b().saturating_mul(2),
            "LIVE_RED must be unmistakably crimson red"
        );
    }
}
