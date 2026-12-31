use egui::{Color32, CornerRadius, Painter, Rect, Response, RichText, Sense, Stroke, Vec2, pos2, vec2};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconKind {
    Menu,
    Eye,
    EyeOff,
    Lock,
    Unlock,
    ChevronUp,
    ChevronDown,
    ChevronLeft,
    ChevronRight,
    Duplicate,
    Plus,
    Close,
    Refresh,
    Undo,
    Redo,
    Settings,
    Folder,
    Monitor,
    Window,
    Image,
    ColorSwatch,
    Mic,
    MicOff,
    Speaker,
    SpeakerOff,
    AppAudio,
    Broadcast,
    RecordDot,
    StopSquare,
    Sliders,
    Gamepad,
    Check,
    LayoutHorizontal,
    LayoutVertical,
    CanvasHorizontal,
    CanvasVertical,
    Camera,
    TypeText,
    Rectangle,
    Grip,
    Chat,
}

pub fn paint_icon(painter: &Painter, rect: Rect, icon: IconKind, color: Color32) {
    let s = rect.width().min(rect.height()).max(6.0);
    let c = rect.center();
    let p = |nx: f32, ny: f32| pos2(c.x + (nx - 0.5) * s, c.y + (ny - 0.5) * s);
    let sw = (s * 0.095).clamp(1.25, 1.9);
    let st = Stroke::new(sw, color);

    match icon {
        IconKind::Menu => {
            for y in [0.27, 0.50, 0.73] {
                painter.line_segment([p(0.16, y), p(0.84, y)], st);
            }
        }
        IconKind::Eye | IconKind::EyeOff => {
            // Almond eye outline using two smooth polyline arcs
            let mut top = Vec::with_capacity(9);
            let mut bot = Vec::with_capacity(9);
            for i in 0..=8 {
                let t = i as f32 / 8.0;
                let x = 0.12 + t * 0.76;
                let arch = (t * std::f32::consts::PI).sin() * 0.24;
                top.push(p(x, 0.50 - arch));
                bot.push(p(x, 0.50 + arch));
            }
            painter.add(egui::Shape::line(top, st));
            painter.add(egui::Shape::line(bot, st));
            painter.circle_filled(p(0.50, 0.50), s * 0.115, color);
            if icon == IconKind::EyeOff {
                painter.line_segment([p(0.18, 0.82), p(0.82, 0.18)], Stroke::new(sw * 1.05, color));
            }
        }
        IconKind::Lock | IconKind::Unlock => {
            let body = Rect::from_min_max(p(0.22, 0.48), p(0.78, 0.86));
            painter.rect_stroke(body, CornerRadius::same(2), st, egui::StrokeKind::Middle);
            if icon == IconKind::Lock {
                painter.add(egui::Shape::line(
                    vec![
                        p(0.33, 0.48),
                        p(0.33, 0.30),
                        p(0.41, 0.19),
                        p(0.59, 0.19),
                        p(0.67, 0.30),
                        p(0.67, 0.48),
                    ],
                    st,
                ));
            } else {
                painter.add(egui::Shape::line(
                    vec![
                        p(0.33, 0.48),
                        p(0.33, 0.27),
                        p(0.42, 0.17),
                        p(0.60, 0.17),
                        p(0.69, 0.26),
                    ],
                    st,
                ));
            }
            painter.circle_filled(p(0.50, 0.67), s * 0.055, color);
        }
        IconKind::ChevronUp => {
            painter.add(egui::Shape::line(
                vec![p(0.22, 0.64), p(0.50, 0.34), p(0.78, 0.64)],
                st,
            ));
        }
        IconKind::ChevronDown => {
            painter.add(egui::Shape::line(
                vec![p(0.22, 0.36), p(0.50, 0.66), p(0.78, 0.36)],
                st,
            ));
        }
        IconKind::ChevronLeft => {
            painter.add(egui::Shape::line(
                vec![p(0.64, 0.22), p(0.34, 0.50), p(0.64, 0.78)],
                st,
            ));
        }
        IconKind::ChevronRight => {
            painter.add(egui::Shape::line(
                vec![p(0.36, 0.22), p(0.66, 0.50), p(0.36, 0.78)],
                st,
            ));
        }
        IconKind::Duplicate => {
            let front = Rect::from_min_max(p(0.36, 0.36), p(0.82, 0.82));
            painter.rect_stroke(front, CornerRadius::same(1), st, egui::StrokeKind::Middle);
            painter.add(egui::Shape::line(
                vec![
                    p(0.34, 0.64),
                    p(0.18, 0.64),
                    p(0.18, 0.18),
                    p(0.64, 0.18),
                    p(0.64, 0.34),
                ],
                st,
            ));
        }
        IconKind::Plus => {
            painter.line_segment([p(0.50, 0.20), p(0.50, 0.80)], st);
            painter.line_segment([p(0.20, 0.50), p(0.80, 0.50)], st);
        }
        IconKind::Close => {
            painter.line_segment([p(0.24, 0.24), p(0.76, 0.76)], st);
            painter.line_segment([p(0.76, 0.24), p(0.24, 0.76)], st);
        }
        IconKind::Refresh => {
            let mut arc = Vec::with_capacity(14);
            for i in 0..=12 {
                let ang = -0.35 + (i as f32 / 12.0) * (std::f32::consts::TAU * 0.78);
                arc.push(p(0.50 + ang.cos() * 0.31, 0.50 + ang.sin() * 0.31));
            }
            painter.add(egui::Shape::line(arc, st));
            painter.add(egui::Shape::line(
                vec![p(0.67, 0.14), p(0.80, 0.34), p(0.59, 0.34)],
                st,
            ));
        }
        IconKind::Undo => {
            painter.add(egui::Shape::line(
                vec![p(0.42, 0.24), p(0.20, 0.44), p(0.42, 0.64)],
                st,
            ));
            painter.add(egui::Shape::line(
                vec![
                    p(0.22, 0.44),
                    p(0.64, 0.44),
                    p(0.78, 0.54),
                    p(0.78, 0.68),
                    p(0.66, 0.76),
                ],
                st,
            ));
        }
        IconKind::Redo => {
            painter.add(egui::Shape::line(
                vec![p(0.58, 0.24), p(0.80, 0.44), p(0.58, 0.64)],
                st,
            ));
            painter.add(egui::Shape::line(
                vec![
                    p(0.78, 0.44),
                    p(0.36, 0.44),
                    p(0.22, 0.54),
                    p(0.22, 0.68),
                    p(0.34, 0.76),
                ],
                st,
            ));
        }
        IconKind::Settings => {
            painter.circle_stroke(p(0.50, 0.50), s * 0.23, st);
            painter.circle_filled(p(0.50, 0.50), s * 0.08, color);
            for i in 0..8 {
                let ang = i as f32 * std::f32::consts::FRAC_PI_4;
                let a = p(0.50 + ang.cos() * 0.26, 0.50 + ang.sin() * 0.26);
                let b = p(0.50 + ang.cos() * 0.40, 0.50 + ang.sin() * 0.40);
                painter.line_segment([a, b], st);
            }
        }
        IconKind::Folder => {
            painter.add(egui::Shape::closed_line(
                vec![
                    p(0.14, 0.26),
                    p(0.42, 0.26),
                    p(0.50, 0.36),
                    p(0.86, 0.36),
                    p(0.86, 0.78),
                    p(0.14, 0.78),
                ],
                st,
            ));
        }
        IconKind::Monitor => {
            let screen = Rect::from_min_max(p(0.12, 0.18), p(0.88, 0.68));
            painter.rect_stroke(screen, CornerRadius::same(2), st, egui::StrokeKind::Middle);
            painter.line_segment([p(0.50, 0.68), p(0.50, 0.82)], st);
            painter.line_segment([p(0.32, 0.82), p(0.68, 0.82)], st);
        }
        IconKind::Window => {
            let frame = Rect::from_min_max(p(0.14, 0.20), p(0.86, 0.80));
            painter.rect_stroke(frame, CornerRadius::same(2), st, egui::StrokeKind::Middle);
            painter.line_segment([p(0.14, 0.38), p(0.86, 0.38)], st);
            painter.circle_filled(p(0.26, 0.29), s * 0.04, color);
            painter.circle_filled(p(0.39, 0.29), s * 0.04, color);
        }
        IconKind::Image => {
            let frame = Rect::from_min_max(p(0.14, 0.20), p(0.86, 0.80));
            painter.rect_stroke(frame, CornerRadius::same(2), st, egui::StrokeKind::Middle);
            painter.circle_filled(p(0.32, 0.38), s * 0.065, color);
            painter.add(egui::Shape::line(
                vec![
                    p(0.18, 0.76),
                    p(0.42, 0.50),
                    p(0.58, 0.66),
                    p(0.70, 0.54),
                    p(0.82, 0.76),
                ],
                st,
            ));
        }
        IconKind::ColorSwatch => {
            let sq = Rect::from_min_max(p(0.20, 0.20), p(0.80, 0.80));
            painter.rect_filled(sq, CornerRadius::same(3), color);
        }
        IconKind::Mic | IconKind::MicOff => {
            let cap = Rect::from_min_max(p(0.36, 0.14), p(0.64, 0.56));
            painter.rect_stroke(cap, CornerRadius::same(6), st, egui::StrokeKind::Middle);
            painter.add(egui::Shape::line(
                vec![
                    p(0.24, 0.44),
                    p(0.24, 0.54),
                    p(0.36, 0.68),
                    p(0.64, 0.68),
                    p(0.76, 0.54),
                    p(0.76, 0.44),
                ],
                st,
            ));
            painter.line_segment([p(0.50, 0.68), p(0.50, 0.84)], st);
            painter.line_segment([p(0.34, 0.84), p(0.66, 0.84)], st);
            if icon == IconKind::MicOff {
                painter.line_segment([p(0.18, 0.84), p(0.82, 0.16)], Stroke::new(sw * 1.05, color));
            }
        }
        IconKind::Speaker | IconKind::SpeakerOff => {
            painter.add(egui::Shape::closed_line(
                vec![
                    p(0.18, 0.38),
                    p(0.34, 0.38),
                    p(0.54, 0.20),
                    p(0.54, 0.80),
                    p(0.34, 0.62),
                    p(0.18, 0.62),
                ],
                st,
            ));
            if icon == IconKind::Speaker {
                painter.add(egui::Shape::line(
                    vec![p(0.66, 0.36), p(0.73, 0.50), p(0.66, 0.64)],
                    st,
                ));
                painter.add(egui::Shape::line(
                    vec![p(0.76, 0.24), p(0.86, 0.50), p(0.76, 0.76)],
                    st,
                ));
            } else {
                painter.line_segment([p(0.64, 0.36), p(0.86, 0.64)], st);
                painter.line_segment([p(0.86, 0.36), p(0.64, 0.64)], st);
            }
        }
        IconKind::AppAudio => {
            let box_r = Rect::from_min_max(p(0.16, 0.22), p(0.84, 0.78));
            painter.rect_stroke(box_r, CornerRadius::same(2), st, egui::StrokeKind::Middle);
            painter.line_segment([p(0.34, 0.58), p(0.34, 0.42)], st);
            painter.line_segment([p(0.50, 0.66), p(0.50, 0.34)], st);
            painter.line_segment([p(0.66, 0.56), p(0.66, 0.44)], st);
        }
        IconKind::Broadcast => {
            painter.circle_filled(p(0.50, 0.52), s * 0.11, color);
            for (r, dy) in [(0.24, 0.0), (0.38, 0.0)] {
                let mut left = Vec::with_capacity(7);
                let mut right = Vec::with_capacity(7);
                for i in 0..=6 {
                    let ang = -0.85 + (i as f32 / 6.0) * 1.70;
                    left.push(p(0.50 - ang.cos() * r, 0.52 + dy + ang.sin() * r));
                    right.push(p(0.50 + ang.cos() * r, 0.52 + dy + ang.sin() * r));
                }
                painter.add(egui::Shape::line(left, st));
                painter.add(egui::Shape::line(right, st));
            }
        }
        IconKind::RecordDot => {
            painter.circle_stroke(p(0.50, 0.50), s * 0.34, st);
            painter.circle_filled(p(0.50, 0.50), s * 0.19, color);
        }
        IconKind::StopSquare => {
            let sq = Rect::from_min_max(p(0.24, 0.24), p(0.76, 0.76));
            painter.rect_filled(sq, CornerRadius::same(2), color);
        }
        IconKind::Sliders => {
            for (y, kx) in [(0.28, 0.62), (0.50, 0.34), (0.72, 0.68)] {
                painter.line_segment([p(0.16, y), p(0.84, y)], st);
                painter.circle_filled(p(kx, y), s * 0.09, color);
            }
        }
        IconKind::Chat => {
            let bubble = Rect::from_min_max(p(0.14, 0.18), p(0.86, 0.70));
            painter.rect_stroke(bubble, CornerRadius::same(4), st, egui::StrokeKind::Middle);
            painter.line_segment([p(0.30, 0.70), p(0.24, 0.84)], st);
            painter.line_segment([p(0.24, 0.84), p(0.44, 0.70)], st);
            painter.line_segment([p(0.30, 0.37), p(0.70, 0.37)], st);
            painter.line_segment([p(0.30, 0.52), p(0.58, 0.52)], st);
        }
        IconKind::Gamepad => {
            let body = Rect::from_min_max(p(0.12, 0.30), p(0.88, 0.74));
            painter.rect_stroke(body, CornerRadius::same(5), st, egui::StrokeKind::Middle);
            painter.line_segment([p(0.26, 0.52), p(0.42, 0.52)], st);
            painter.line_segment([p(0.34, 0.44), p(0.34, 0.60)], st);
            painter.circle_filled(p(0.64, 0.46), s * 0.055, color);
            painter.circle_filled(p(0.74, 0.57), s * 0.055, color);
        }
        IconKind::Check => {
            painter.add(egui::Shape::line(
                vec![p(0.20, 0.52), p(0.42, 0.74), p(0.82, 0.28)],
                st,
            ));
        }
        IconKind::LayoutHorizontal => {
            for y in [0.26, 0.50, 0.74] {
                painter.line_segment([p(0.16, y), p(0.84, y)], st);
            }
            painter.circle_filled(p(0.66, 0.26), s * 0.08, color);
            painter.circle_filled(p(0.40, 0.50), s * 0.08, color);
            painter.circle_filled(p(0.58, 0.74), s * 0.08, color);
        }
        IconKind::LayoutVertical => {
            for x in [0.26, 0.50, 0.74] {
                painter.line_segment([p(x, 0.16), p(x, 0.84)], st);
            }
            painter.circle_filled(p(0.26, 0.34), s * 0.08, color);
            painter.circle_filled(p(0.50, 0.62), s * 0.08, color);
            painter.circle_filled(p(0.74, 0.44), s * 0.08, color);
        }
        IconKind::CanvasHorizontal => {
            let frame = Rect::from_min_max(p(0.08, 0.25), p(0.92, 0.75));
            painter.rect_stroke(frame, CornerRadius::same(2), st, egui::StrokeKind::Middle);
        }
        IconKind::CanvasVertical => {
            let frame = Rect::from_min_max(p(0.25, 0.08), p(0.75, 0.92));
            painter.rect_stroke(frame, CornerRadius::same(2), st, egui::StrokeKind::Middle);
        }
        IconKind::Camera => {
            let body = Rect::from_min_max(p(0.14, 0.30), p(0.86, 0.78));
            painter.rect_stroke(body, CornerRadius::same(2), st, egui::StrokeKind::Middle);
            painter.add(egui::Shape::line(
                vec![p(0.34, 0.30), p(0.40, 0.20), p(0.60, 0.20), p(0.66, 0.30)],
                st,
            ));
            painter.circle_stroke(p(0.50, 0.54), s * 0.135, st);
        }
        IconKind::TypeText => {
            painter.line_segment([p(0.22, 0.22), p(0.78, 0.22)], st);
            painter.line_segment([p(0.22, 0.22), p(0.22, 0.31)], st);
            painter.line_segment([p(0.78, 0.22), p(0.78, 0.31)], st);
            painter.line_segment([p(0.50, 0.22), p(0.50, 0.80)], st);
            painter.line_segment([p(0.38, 0.80), p(0.62, 0.80)], st);
        }
        IconKind::Rectangle => {
            let sq = Rect::from_min_max(p(0.18, 0.18), p(0.82, 0.82));
            painter.rect_stroke(sq, CornerRadius::same(3), st, egui::StrokeKind::Middle);
        }
        IconKind::Grip => {
            let r = (s * 0.085).max(1.1);
            for y in [0.24, 0.50, 0.76] {
                painter.circle_filled(p(0.34, y), r, color);
                painter.circle_filled(p(0.66, y), r, color);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn icon_button(
    ui: &mut egui::Ui,
    icon: IconKind,
    size: Vec2,
    color: Color32,
    hover_color: Color32,
    bg_fill: Color32,
    hover_fill: Color32,
    stroke: Stroke,
    tooltip: &str,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let hovered = resp.hovered() && ui.is_enabled();
    let active = resp.is_pointer_button_down_on() && ui.is_enabled();

    let fill = if active || hovered {
        hover_fill
    } else {
        bg_fill
    };
    let fg = if !ui.is_enabled() {
        color.linear_multiply(0.42)
    } else if hovered || active {
        hover_color
    } else {
        color
    };

    if fill != Color32::TRANSPARENT || stroke != Stroke::NONE {
        ui.painter().rect(
            rect,
            CornerRadius::same(5),
            fill,
            stroke,
            egui::StrokeKind::Inside,
        );
    }

    let icon_sz = (size.x.min(size.y) - 6.0).clamp(11.0, 18.0);
    let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(icon_sz));
    paint_icon(ui.painter(), icon_rect, icon, fg);

    if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    }
}

#[allow(clippy::too_many_arguments)]
pub fn icon_label_button(
    ui: &mut egui::Ui,
    icon: IconKind,
    label: &str,
    icon_color: Color32,
    text_color: Color32,
    fill: Color32,
    hover_fill: Color32,
    stroke: Stroke,
    min_size: Vec2,
) -> Response {
    let padding_x = 9.0;
    let icon_sz = 13.0;
    let gap = 5.0;
    let text = RichText::new(label).size(11.5).color(text_color);
    let text_galley = egui::WidgetText::from(text).into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        egui::TextStyle::Button,
    );
    let w = (padding_x * 2.0 + icon_sz + gap + text_galley.size().x).max(min_size.x);
    let h = min_size.y.max(24.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());

    let hovered = resp.hovered() && ui.is_enabled();
    let eff_fill = if hovered { hover_fill } else { fill };
    let eff_stroke = if hovered && stroke == Stroke::NONE {
        Stroke::new(1.0, crate::theme::BORDER_STRONG)
    } else {
        stroke
    };

    ui.painter().rect(
        rect,
        CornerRadius::same(6),
        eff_fill,
        eff_stroke,
        egui::StrokeKind::Inside,
    );

    let icon_rect = Rect::from_center_size(
        pos2(rect.left() + padding_x + icon_sz * 0.5, rect.center().y),
        Vec2::splat(icon_sz),
    );
    paint_icon(ui.painter(), icon_rect, icon, icon_color);

    let text_pos = pos2(
        icon_rect.right() + gap,
        rect.center().y - text_galley.size().y * 0.5,
    );
    ui.painter().galley(text_pos, text_galley, text_color);

    resp
}

const ICON_TWITCH_PNG: &[u8] = include_bytes!("../../../assets/platforms/twitch.png");
const ICON_YOUTUBE_PNG: &[u8] = include_bytes!("../../../assets/platforms/youtube.png");
const ICON_KICK_PNG: &[u8] = include_bytes!("../../../assets/platforms/kick.png");
const ICON_TIKTOK_PNG: &[u8] = include_bytes!("../../../assets/platforms/tiktok.png");
const ICON_INSTAGRAM_PNG: &[u8] = include_bytes!("../../../assets/platforms/instagram.png");

#[derive(Clone)]
struct PlatformTextureCache {
    twitch: egui::TextureHandle,
    youtube: egui::TextureHandle,
    kick: egui::TextureHandle,
    tiktok: egui::TextureHandle,
    instagram: egui::TextureHandle,
}

impl PlatformTextureCache {
    fn load(ctx: &egui::Context) -> Self {
        let load_one = |name: &str, bytes: &[u8]| {
            let rgba = image::load_from_memory(bytes)
                .map(|img| img.to_rgba8())
                .unwrap_or_else(|_| image::RgbaImage::new(1, 1));
            let size = [rgba.width() as usize, rgba.height() as usize];
            let color_image = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
            ctx.load_texture(name, color_image, egui::TextureOptions::LINEAR)
        };
        Self {
            twitch: load_one("zlive_platform_twitch", ICON_TWITCH_PNG),
            youtube: load_one("zlive_platform_youtube", ICON_YOUTUBE_PNG),
            kick: load_one("zlive_platform_kick", ICON_KICK_PNG),
            tiktok: load_one("zlive_platform_tiktok", ICON_TIKTOK_PNG),
            instagram: load_one("zlive_platform_instagram", ICON_INSTAGRAM_PNG),
        }
    }

    fn texture_for(&self, platform: zlive_core::PlatformKind) -> Option<&egui::TextureHandle> {
        use zlive_core::PlatformKind;
        match platform {
            PlatformKind::Twitch => Some(&self.twitch),
            PlatformKind::YouTube => Some(&self.youtube),
            PlatformKind::Kick => Some(&self.kick),
            PlatformKind::TikTok => Some(&self.tiktok),
            PlatformKind::Instagram => Some(&self.instagram),
            PlatformKind::Custom => None,
        }
    }
}

/// Paints the official high-resolution transparent brand logo for streaming platforms
/// (Twitch, YouTube, TikTok, Kick, Instagram) from embedded 64x64 PNG assets.
pub fn paint_platform_icon(
    ui: &egui::Ui,
    rect: Rect,
    platform: zlive_core::PlatformKind,
) {
    let cache_id = egui::Id::unique("zlive_platform_icon_cache");
    let ctx = ui.ctx();
    let cache = if let Some(existing) = ctx.data(|d| d.get_temp::<PlatformTextureCache>(cache_id)) {
        existing
    } else {
        let loaded = PlatformTextureCache::load(ctx);
        ctx.data_mut(|d| d.insert_temp(cache_id, loaded.clone()));
        loaded
    };

    if let Some(tex) = cache.texture_for(platform) {
        ui.painter().image(
            tex.id(),
            rect,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    } else {
        paint_icon(
            ui.painter(),
            rect,
            IconKind::Broadcast,
            Color32::from_rgb(96, 165, 250),
        );
    }
}
