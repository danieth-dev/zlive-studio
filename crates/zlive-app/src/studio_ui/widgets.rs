use super::*;
/// Meld-style floating popover row: vector icon + semibold title + optional `>` chevron,
/// followed by a concise muted description underneath.
pub(super) fn add_source_menu_row(
    ui: &mut egui::Ui,
    icon: IconKind,
    title: &str,
    description: &str,
    has_submenu: bool,
) -> egui::Response {
    let width = ui.available_width();
    let pad_x = 10.0;
    let pad_y = 7.0;
    let inner_w = (width - pad_x * 2.0).max(80.0);

    let title_galley = egui::WidgetText::from(theme::semibold(title, 12.5, theme::TEXT_PRIMARY))
        .into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            (inner_w - 24.0 - if has_submenu { 16.0 } else { 0.0 }).max(40.0),
            egui::TextStyle::Body,
        );
    let desc_galley = egui::WidgetText::from(
        RichText::new(description)
            .size(11.0)
            .color(theme::TEXT_MUTED),
    )
    .into_galley(
        ui,
        Some(egui::TextWrapMode::Wrap),
        inner_w,
        egui::TextStyle::Body,
    );

    let top_h = title_galley.size().y.max(16.0);
    let total_h = pad_y + top_h + 3.0 + desc_galley.size().y + pad_y;
    let (rect, resp) = ui.allocate_exact_size(vec2(width, total_h), Sense::click());
    let hovered = resp.hovered();

    if hovered {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(6), theme::BG_HOVER);
    }

    let left_x = rect.left() + pad_x;
    let top_center_y = rect.top() + pad_y + top_h * 0.5;
    let icon_rect = Rect::from_center_size(pos2(left_x + 7.5, top_center_y), Vec2::splat(15.0));
    paint_icon(
        ui.painter(),
        icon_rect,
        icon,
        if hovered {
            theme::TEXT_PRIMARY
        } else {
            theme::TEXT_SECONDARY
        },
    );

    let title_pos = pos2(left_x + 23.0, top_center_y - title_galley.size().y * 0.5);
    ui.painter()
        .galley(title_pos, title_galley, theme::TEXT_PRIMARY);

    if has_submenu {
        let chev_rect = Rect::from_center_size(
            pos2(rect.right() - pad_x - 6.0, top_center_y),
            Vec2::splat(11.0),
        );
        paint_icon(
            ui.painter(),
            chev_rect,
            IconKind::ChevronRight,
            if hovered {
                theme::TEXT_SECONDARY
            } else {
                theme::TEXT_MUTED
            },
        );
    }

    let desc_pos = pos2(left_x, rect.top() + pad_y + top_h + 3.0);
    ui.painter()
        .galley(desc_pos, desc_galley, theme::TEXT_MUTED);

    resp
}

/// Meld-style floating popover row for adding a multistream platform.
pub(super) fn add_dest_menu_row(
    ui: &mut egui::Ui,
    platform: PlatformKind,
    canvas: CanvasKind,
    description: &str,
) -> egui::Response {
    let width = ui.available_width();
    let pad_x = 10.0;
    let pad_y = 6.0;
    let inner_w = (width - pad_x * 2.0).max(80.0);

    let title_galley =
        egui::WidgetText::from(theme::semibold(platform.label(), 12.0, theme::TEXT_PRIMARY))
            .into_galley(
                ui,
                Some(egui::TextWrapMode::Truncate),
                (inner_w - 42.0).max(40.0),
                egui::TextStyle::Body,
            );
    let desc_galley = egui::WidgetText::from(
        RichText::new(description)
            .size(10.5)
            .color(theme::TEXT_MUTED),
    )
    .into_galley(
        ui,
        Some(egui::TextWrapMode::Wrap),
        inner_w,
        egui::TextStyle::Body,
    );

    let top_h = title_galley.size().y.max(16.0);
    let total_h = pad_y + top_h + 2.0 + desc_galley.size().y + pad_y;
    let (rect, resp) = ui.allocate_exact_size(vec2(width, total_h), Sense::click());
    let hovered = resp.hovered();

    if hovered {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(6), theme::BG_HOVER);
    }

    let left_x = rect.left() + pad_x;
    let top_center_y = rect.top() + pad_y + top_h * 0.5;
    let icon_rect = Rect::from_center_size(pos2(left_x + 7.5, top_center_y), Vec2::splat(15.0));
    paint_platform_icon(ui, icon_rect, platform);

    let title_pos = pos2(left_x + 23.0, top_center_y - title_galley.size().y * 0.5);
    ui.painter()
        .galley(title_pos, title_galley, theme::TEXT_PRIMARY);

    let (orient_icon, orient_col) = match canvas {
        CanvasKind::Horizontal => (IconKind::CanvasHorizontal, theme::TEXT_MUTED),
        CanvasKind::Vertical => (IconKind::CanvasVertical, theme::ACCENT_TEXT),
    };
    let orient_rect = Rect::from_center_size(
        pos2(rect.right() - pad_x - 6.0, top_center_y),
        Vec2::splat(12.0),
    );
    paint_icon(ui.painter(), orient_rect, orient_icon, orient_col);

    let desc_pos = pos2(left_x, rect.top() + pad_y + top_h + 2.0);
    ui.painter()
        .galley(desc_pos, desc_galley, theme::TEXT_MUTED);

    resp
}

/// Computes an intuitive `(pivot, anchor)` for a floating popover from its trigger button `Rect`,
/// opening upward when in the lower half of the viewport (or downward when in the upper half)
/// and aligning left or right without overflowing off-screen.
pub(super) fn audio_source_short_label(kind: &AudioSourceKind) -> String {
    match kind {
        AudioSourceKind::Microphone { .. } => "Micrófono".to_string(),
        AudioSourceKind::SystemAudio { .. } => "Sistema".to_string(),
        AudioSourceKind::Application { display_name, .. } => truncate(display_name, 11),
        AudioSourceKind::GameGroup { exe_names } => {
            if exe_names.is_empty() {
                "Elegir apps".to_string()
            } else {
                format!("Apps ({})", exe_names.len())
            }
        }
        AudioSourceKind::Tts => "Chat TTS".to_string(),
    }
}

pub(super) fn draw_audio_source_picker_btn(
    ui: &mut egui::Ui,
    label: &str,
    width: f32,
    height: f32,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let bg = if resp.hovered() {
        theme::BG_HOVER
    } else {
        theme::BG_CARD
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(6),
        bg,
        Stroke::new(1.0, theme::BORDER_SUBTLE),
        egui::StrokeKind::Inside,
    );
    let text_color = if label == "Fuente" {
        theme::TEXT_MUTED
    } else {
        theme::TEXT_PRIMARY
    };
    let galley = ui.painter().layout(
        label.to_string(),
        egui::FontId::proportional(10.5),
        text_color,
        (rect.width() - 24.0).max(24.0),
    );
    ui.painter().galley(
        pos2(rect.left() + 8.0, rect.center().y - galley.size().y * 0.5),
        galley,
        text_color,
    );
    let chev_r = Rect::from_center_size(pos2(rect.right() - 10.0, rect.center().y), Vec2::splat(10.0));
    paint_icon(
        ui.painter(),
        chev_r,
        IconKind::ChevronDown,
        theme::TEXT_MUTED,
    );
    resp
}

pub(super) fn draw_audio_source_row(ui: &mut egui::Ui, label: &str, selected: bool) -> egui::Response {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 24.0), Sense::click());
    if resp.hovered() || selected {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(5),
            if selected {
                theme::BG_ROW_SELECTED
            } else {
                theme::BG_HOVER
            },
        );
    }
    let galley = ui.painter().layout(
        label.to_string(),
        egui::FontId::proportional(11.0),
        if selected {
            theme::TEXT_PRIMARY
        } else {
            theme::TEXT_SECONDARY
        },
        (rect.width() - 28.0).max(40.0),
    );
    ui.painter().galley(
        pos2(rect.left() + 8.0, rect.center().y - galley.size().y * 0.5),
        galley,
        if selected {
            theme::TEXT_PRIMARY
        } else {
            theme::TEXT_SECONDARY
        },
    );
    if selected {
        let chk_r = Rect::from_center_size(
            pos2(rect.right() - 11.0, rect.center().y),
            Vec2::splat(11.0),
        );
        paint_icon(ui.painter(), chk_r, IconKind::Check, theme::OK_GREEN);
    }
    resp
}

pub(super) fn place_audio_side_popover(
    screen: Rect,
    trigger: Rect,
    popover_w: f32,
    est_h: f32,
    mixer_top: f32,
) -> (egui::Align2, egui::Pos2) {
    if trigger.left() - popover_w - 6.0 >= screen.left() {
        let pos_x = trigger.left() - 6.0;
        let max_bottom = (screen.bottom() - 36.0).max(screen.top() + 80.0);
        if mixer_top + est_h > max_bottom {
            (
                egui::Align2::RIGHT_TOP,
                pos2(pos_x, (max_bottom - est_h).max(screen.top())),
            )
        } else {
            (egui::Align2::RIGHT_TOP, pos2(pos_x, mixer_top.max(screen.top())))
        }
    } else {
        smart_popover_placement(screen, trigger, popover_w, est_h, false)
    }
}

pub(super) fn smart_popover_placement(
    screen: Rect,
    trigger: Rect,
    popover_w: f32,
    est_h: f32,
    prefer_right: bool,
) -> (egui::Align2, egui::Pos2) {
    let fits_below = trigger.bottom() + est_h + 6.0 <= screen.bottom();
    let fits_above = trigger.top() - est_h - 6.0 >= screen.top();
    let open_up = !fits_below && (fits_above || trigger.center().y > screen.center().y);
    let align_left = if prefer_right {
        trigger.right() - popover_w < screen.left()
    } else {
        trigger.left() + popover_w <= screen.right() || trigger.center().x <= screen.center().x
    };

    let x = if align_left {
        trigger
            .left()
            .clamp(screen.left(), (screen.right() - popover_w).max(screen.left()))
    } else {
        trigger
            .right()
            .clamp((screen.left() + popover_w).min(screen.right()), screen.right())
    };

    let y = if open_up {
        (trigger.top() - 6.0).clamp((screen.top() + est_h).min(screen.bottom()), screen.bottom())
    } else {
        (trigger.bottom() + 6.0).clamp(screen.top(), (screen.bottom() - est_h).max(screen.top()))
    };

    let pivot = match (align_left, open_up) {
        (true, true) => egui::Align2::LEFT_BOTTOM,
        (true, false) => egui::Align2::LEFT_TOP,
        (false, true) => egui::Align2::RIGHT_BOTTOM,
        (false, false) => egui::Align2::RIGHT_TOP,
    };
    (pivot, pos2(x, y))
}

/// Renders an Obsidian Crimson Meld-style floating popover anchored near the triggering control,
/// with elevated card styling, header `×`, `Esc`, and click-outside dismissal (preserving ComboBox popups).
#[allow(clippy::too_many_arguments)]
pub(super) fn show_studio_popover(
    ctx: &egui::Context,
    id_salt: &str,
    title: &str,
    width: f32,
    pivot: egui::Align2,
    anchor: egui::Pos2,
    opened_this_frame: &mut bool,
    body: impl FnOnce(&mut egui::Ui),
) -> bool {
    let mut closed_by_x = false;
    let area_resp = egui::Area::new(egui::Id::unique(id_salt))
        .order(egui::Order::Foreground)
        .pivot(pivot)
        .fixed_pos(anchor)
        .constrain(true)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(theme::BG_MODAL)
                .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::symmetric(14, 12))
                .shadow(egui::Shadow {
                    offset: [0, 8],
                    blur: 24,
                    spread: 0,
                    color: Color32::from_black_alpha(150),
                })
                .show(ui, |ui| {
                    ui.set_width(width - 28.0);
                    ui.horizontal(|ui| {
                        ui.label(theme::semibold(title, 13.5, theme::TEXT_PRIMARY));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if icon_button(
                                ui,
                                IconKind::Close,
                                vec2(22.0, 22.0),
                                theme::TEXT_SECONDARY,
                                theme::TEXT_PRIMARY,
                                theme::BG_ELEVATED,
                                theme::BG_HOVER,
                                Stroke::new(1.0, theme::BORDER_SUBTLE),
                                "Cerrar (Esc)",
                            )
                            .clicked()
                            {
                                closed_by_x = true;
                            }
                        });
                    });
                    ui.add_space(5.0);
                    let sep_y = ui.cursor().top();
                    ui.painter().line_segment(
                        [
                            pos2(ui.min_rect().left(), sep_y),
                            pos2(ui.min_rect().right(), sep_y),
                        ],
                        Stroke::new(1.0, theme::BORDER_SUBTLE),
                    );
                    ui.add_space(8.0);

                    body(ui);
                });
        });

    let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    let mut clicked_outside = false;
    if !*opened_this_frame && !egui::Popup::is_any_open(ctx) {
        clicked_outside = ctx.input(|i| {
            i.pointer.any_pressed()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|p| !area_resp.response.rect.contains(p))
        });
    }
    *opened_this_frame = false;

    closed_by_x || esc || clicked_outside
}

/// Renders an Obsidian Crimson studio modal using `egui::Modal` (`Order::Foreground`),
/// guaranteeing the dimmed backdrop stays BEHIND the modal, `ComboBox` popups stay on top,
/// and `Escape`, clicking outside, or clicking `×` closes the dialog cleanly.
pub(super) fn show_studio_modal(
    ctx: &egui::Context,
    id_salt: &str,
    title: &str,
    width: f32,
    body: impl FnOnce(&mut egui::Ui),
) -> (bool, Rect) {
    let mut closed_by_x = false;
    let modal_id = egui::Id::unique(id_salt);
    let modal_resp = egui::Modal::new(modal_id)
        .area(egui::Modal::default_area(modal_id).fade_in(false))
        .backdrop_color(Color32::from_rgba_unmultiplied(4, 4, 6, 192))
        .frame(
            egui::Frame::new()
                .fill(theme::BG_MODAL)
                .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::symmetric(18, 14)),
        )
        .show(ctx, |ui| {
            ui.set_width(width);

            ui.horizontal(|ui| {
                ui.label(theme::semibold(title, 14.5, theme::TEXT_PRIMARY));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icon_button(
                        ui,
                        IconKind::Close,
                        vec2(24.0, 24.0),
                        theme::TEXT_SECONDARY,
                        theme::LIVE_RED,
                        Color32::TRANSPARENT,
                        theme::LIVE_BG,
                        Stroke::NONE,
                        "Cerrar (Esc)",
                    )
                    .clicked()
                    {
                        closed_by_x = true;
                    }
                });
            });
            ui.add_space(4.0);
            ui.separator();
            ui.add_space(8.0);
            body(ui);
        });

    let rect = modal_resp.response.rect;
    let should_close = closed_by_x || (!modal_resp.any_popup_open && modal_resp.should_close());
    (should_close, rect)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_control_cta_with_icon_color(
    ui: &mut egui::Ui,
    size: Vec2,
    icon: IconKind,
    icon_col: Color32,
    title: &str,
    subtitle: &str,
    fg: Color32,
    fill: Color32,
    stroke: Stroke,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let eff_fill = if resp.hovered() {
        if fill == theme::ACCENT {
            theme::ACCENT_HOVER
        } else if fill == theme::ACCENT_SOFT {
            theme::ACCENT_SOFT_HOVER
        } else if fill == theme::BG_ELEVATED {
            theme::BG_HOVER
        } else {
            fill
        }
    } else {
        fill
    };
    ui.painter()
        .rect(rect, CornerRadius::same(7), eff_fill, stroke, StrokeKind::Inside);

    let title_galley = egui::WidgetText::from(theme::semibold(title, 12.0, fg)).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        (rect.width() - 34.0).max(20.0),
        egui::TextStyle::Button,
    );
    let sub_col = if fg == Color32::WHITE {
        Color32::from_rgba_unmultiplied(255, 255, 255, 215)
    } else {
        theme::TEXT_MUTED
    };
    let sub_galley = egui::WidgetText::from(theme::mono(subtitle, 10.0, sub_col)).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        (rect.width() - 16.0).max(20.0),
        egui::TextStyle::Body,
    );

    let row_w = 14.0 + 6.0 + title_galley.size().x;
    let top_y = rect.center().y - (title_galley.size().y + 2.0 + sub_galley.size().y) * 0.5;
    let icon_r = Rect::from_center_size(
        pos2(
            rect.center().x - row_w * 0.5 + 7.0,
            top_y + title_galley.size().y * 0.5,
        ),
        Vec2::splat(13.0),
    );
    paint_icon(ui.painter(), icon_r, icon, icon_col);
    ui.painter().galley(
        pos2(icon_r.right() + 6.0, top_y),
        title_galley,
        fg,
    );
    let sub_y = top_y + 18.0;
    ui.painter().galley(
        pos2(rect.center().x - sub_galley.size().x * 0.5, sub_y),
        sub_galley,
        sub_col,
    );
    resp
}

pub(super) fn active_fx_summary(f: &AudioFilterConfig) -> Option<String> {
    let mut parts: Vec<&'static str> = Vec::with_capacity(8);
    if f.hpf_enabled {
        parts.push("Paso alto");
    }
    if f.rnnoise_enabled {
        parts.push("IA Ruido");
    }
    if f.gate_enabled {
        parts.push("Puerta");
    }
    if f.eq_enabled {
        parts.push("EQ");
    }
    if f.deesser_enabled {
        parts.push("De-esser");
    }
    if f.comp_enabled {
        parts.push("Compresor");
    }
    if f.limiter_enabled {
        parts.push("Limitador");
    }
    if f.duck_enabled {
        parts.push("Ducking");
    }
    if f.sync_offset_ms > 0.5 {
        parts.push("Sync");
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" · "))
    }
}

pub(super) fn egui_key_to_vk(key: egui::Key) -> Option<u32> {
    use egui::Key;
    Some(match key {
        Key::A => 0x41,
        Key::B => 0x42,
        Key::C => 0x43,
        Key::D => 0x44,
        Key::E => 0x45,
        Key::F => 0x46,
        Key::G => 0x47,
        Key::H => 0x48,
        Key::I => 0x49,
        Key::J => 0x4A,
        Key::K => 0x4B,
        Key::L => 0x4C,
        Key::M => 0x4D,
        Key::N => 0x4E,
        Key::O => 0x4F,
        Key::P => 0x50,
        Key::Q => 0x51,
        Key::R => 0x52,
        Key::S => 0x53,
        Key::T => 0x54,
        Key::U => 0x55,
        Key::V => 0x56,
        Key::W => 0x57,
        Key::X => 0x58,
        Key::Y => 0x59,
        Key::Z => 0x5A,
        Key::Num0 => 0x30,
        Key::Num1 => 0x31,
        Key::Num2 => 0x32,
        Key::Num3 => 0x33,
        Key::Num4 => 0x34,
        Key::Num5 => 0x35,
        Key::Num6 => 0x36,
        Key::Num7 => 0x37,
        Key::Num8 => 0x38,
        Key::Num9 => 0x39,
        Key::F1 => 0x70,
        Key::F2 => 0x71,
        Key::F3 => 0x72,
        Key::F4 => 0x73,
        Key::F5 => 0x74,
        Key::F6 => 0x75,
        Key::F7 => 0x76,
        Key::F8 => 0x77,
        Key::F9 => 0x78,
        Key::F10 => 0x79,
        Key::F11 => 0x7A,
        Key::F12 => 0x7B,
        Key::Space => 0x20,
        Key::PageUp => 0x21,
        Key::PageDown => 0x22,
        Key::End => 0x23,
        Key::Home => 0x24,
        Key::Insert => 0x2D,
        Key::Delete => 0x2E,
        _ => return None,
    })
}

pub(super) fn with_crimson_slider(
    ui: &mut egui::Ui,
    slider_width: f32,
    add: impl FnOnce(&mut egui::Ui) -> egui::Response,
) -> egui::Response {
    ui.scope(|ui| {
        let s = ui.style_mut();
        s.spacing.slider_width = slider_width;
        s.visuals.slider_trailing_fill = true;
        s.visuals.selection.bg_fill = theme::BORDER_STRONG;
        s.visuals.selection.stroke = Stroke::new(1.0, theme::TEXT_SECONDARY);
        s.visuals.widgets.inactive.bg_fill = theme::BG_CARD;
        s.visuals.widgets.inactive.weak_bg_fill = theme::BG_CARD;
        s.visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, theme::BORDER_STRONG);
        s.visuals.widgets.inactive.fg_stroke = Stroke::new(1.5, theme::TEXT_PRIMARY);
        s.visuals.widgets.hovered.bg_fill = theme::BG_CARD;
        s.visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, theme::ACCENT);
        s.visuals.widgets.hovered.fg_stroke = Stroke::new(1.5, Color32::WHITE);
        s.visuals.widgets.active.bg_fill = theme::BG_CARD;
        s.visuals.widgets.active.bg_stroke = Stroke::new(1.0, theme::ACCENT_HOVER);
        s.visuals.widgets.active.fg_stroke = Stroke::new(1.5, Color32::WHITE);
        add(ui)
    })
    .inner
}

/// Precision broadcast audio fader mapping `-48.0..=12.0` dB with a crisp `0 dB` Unity tick mark.
pub(super) fn draw_studio_fader(
    ui: &mut egui::Ui,
    gain_db: &mut f32,
    muted: bool,
    vertical: bool,
    size: Vec2,
) -> bool {
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let min_db = -48.0f32;
    let max_db = 12.0f32;
    let pad = 7.0f32;

    if (resp.clicked() || resp.dragged())
        && let Some(pointer) = resp.interact_pointer_pos()
    {
        let norm = if vertical {
            let span = (rect.height() - pad * 2.0).max(1.0);
            ((rect.bottom() - pad - pointer.y) / span).clamp(0.0, 1.0)
        } else {
            let span = (rect.width() - pad * 2.0).max(1.0);
            ((pointer.x - (rect.left() + pad)) / span).clamp(0.0, 1.0)
        };
        let next_db = (min_db + norm * (max_db - min_db)).clamp(min_db, max_db);
        if (next_db - *gain_db).abs() > 0.01 {
            *gain_db = next_db;
            resp.mark_changed();
        }
    }

    let painter = ui.painter();
    let norm = ((*gain_db - min_db) / (max_db - min_db)).clamp(0.0, 1.0);
    let unity_norm = (0.0 - min_db) / (max_db - min_db);
    let hovered = resp.hovered() || resp.dragged();
    let active_col = if muted {
        theme::TEXT_MUTED.linear_multiply(0.45)
    } else if hovered {
        theme::ACCENT
    } else {
        theme::BORDER_STRONG
    };

    if vertical {
        let cx = rect.center().x;
        let top_y = rect.top() + pad;
        let bot_y = rect.bottom() - pad;
        let track = Rect::from_min_max(pos2(cx - 2.0, top_y), pos2(cx + 2.0, bot_y));
        painter.rect(
            track,
            CornerRadius::same(2),
            theme::BG_CANVAS,
            Stroke::new(1.0, theme::BORDER_SUBTLE),
            StrokeKind::Inside,
        );
        let unity_y = bot_y - unity_norm * (bot_y - top_y);
        painter.line_segment(
            [pos2(cx - 7.5, unity_y), pos2(cx - 3.5, unity_y)],
            Stroke::new(1.5, theme::TEXT_SECONDARY),
        );
        painter.line_segment(
            [pos2(cx + 3.5, unity_y), pos2(cx + 7.5, unity_y)],
            Stroke::new(1.5, theme::TEXT_SECONDARY),
        );
        let thumb_y = bot_y - norm * (bot_y - top_y);
        let fill_rect = Rect::from_min_max(pos2(cx - 2.0, thumb_y), pos2(cx + 2.0, bot_y));
        painter.rect_filled(fill_rect, CornerRadius::same(2), active_col);
        let thumb = Rect::from_center_size(pos2(cx, thumb_y), vec2(18.0, 11.0));
        painter.rect(
            thumb,
            CornerRadius::same(3),
            if hovered { Color32::WHITE } else { theme::TEXT_PRIMARY },
            Stroke::new(1.2, if hovered { theme::ACCENT } else { theme::BORDER_STRONG }),
            StrokeKind::Inside,
        );
        painter.line_segment(
            [pos2(cx - 5.0, thumb_y), pos2(cx + 5.0, thumb_y)],
            Stroke::new(1.1, theme::BG_CANVAS),
        );
    } else {
        let cy = rect.center().y;
        let left_x = rect.left() + pad;
        let right_x = rect.right() - pad;
        let track = Rect::from_min_max(pos2(left_x, cy - 2.0), pos2(right_x, cy + 2.0));
        painter.rect(
            track,
            CornerRadius::same(2),
            theme::BG_CANVAS,
            Stroke::new(1.0, theme::BORDER_SUBTLE),
            StrokeKind::Inside,
        );
        let unity_x = left_x + unity_norm * (right_x - left_x);
        painter.line_segment(
            [pos2(unity_x, cy - 7.0), pos2(unity_x, cy - 3.5)],
            Stroke::new(1.5, theme::TEXT_SECONDARY),
        );
        painter.line_segment(
            [pos2(unity_x, cy + 3.5), pos2(unity_x, cy + 7.0)],
            Stroke::new(1.5, theme::TEXT_SECONDARY),
        );
        let thumb_x = left_x + norm * (right_x - left_x);
        let fill_rect = Rect::from_min_max(pos2(left_x, cy - 2.0), pos2(thumb_x, cy + 2.0));
        painter.rect_filled(fill_rect, CornerRadius::same(2), active_col);
        let thumb = Rect::from_center_size(pos2(thumb_x, cy), vec2(10.0, 14.0));
        painter.rect(
            thumb,
            CornerRadius::same(3),
            if hovered { Color32::WHITE } else { theme::TEXT_PRIMARY },
            Stroke::new(1.2, if hovered { theme::ACCENT } else { theme::BORDER_STRONG }),
            StrokeKind::Inside,
        );
        painter.line_segment(
            [pos2(thumb_x, cy - 3.5), pos2(thumb_x, cy + 3.5)],
            Stroke::new(1.1, theme::BG_CANVAS),
        );
    }

    resp.changed()
}

/// Console-style vertical stereo VU meter with dark recessed well and dB scale markings.
pub(super) fn draw_console_vu_meter_vertical(ui: &mut egui::Ui, peak_l: f32, peak_r: f32, height: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(34.0, height), Sense::hover());
    let painter = ui.painter();

    painter.rect(
        rect,
        CornerRadius::same(4),
        theme::BG_CANVAS,
        Stroke::new(1.0, theme::BORDER_SUBTLE),
        StrokeKind::Inside,
    );

    let peak_max = peak_l.max(peak_r).clamp(0.0, 1.0);
    let peak_text = if peak_max <= 0.001 {
        "-inf".to_string()
    } else {
        format!("{:.0}", (20.0 * peak_max.log10()).clamp(-54.0, 0.0))
    };
    let footer_h = 13.0;
    let footer_rect = Rect::from_min_size(
        pos2(rect.left(), rect.bottom() - footer_h),
        vec2(rect.width(), footer_h),
    );
    painter.rect_filled(footer_rect, CornerRadius::same(3), theme::BG_CARD);
    painter.text(
        footer_rect.center(),
        egui::Align2::CENTER_CENTER,
        peak_text,
        egui::FontId::new(8.0, egui::FontFamily::Monospace),
        theme::TEXT_SECONDARY,
    );

    let meter_top = rect.top() + 6.0;
    let meter_bot = footer_rect.top() - 4.0;
    let meter_h = (meter_bot - meter_top).max(16.0);

    let to_norm = |peak: f32| -> f32 {
        let level = peak.clamp(0.0, 1.0);
        if level <= 0.001 {
            0.0
        } else {
            let db = 20.0 * level.log10();
            ((db + 54.0) / 54.0).clamp(0.0, 1.0)
        }
    };
    let norm_l = to_norm(peak_l);
    let norm_r = to_norm(peak_r);

    // Stereo L/R continuous bars on left & right inner edges
    for (bar_x, norm) in [(rect.left() + 2.0, norm_l), (rect.right() - 5.0, norm_r)] {
        let bg_bar = Rect::from_min_max(pos2(bar_x, meter_top), pos2(bar_x + 3.0, meter_bot));
        painter.rect_filled(bg_bar, CornerRadius::same(1), theme::BG_CARD);
        if norm > 0.01 {
            let fill_h = meter_h * norm;
            let fill_top = meter_bot - fill_h;
            let bar_col = if norm > 0.88 {
                theme::LIVE_RED
            } else if norm > 0.70 {
                theme::WARN_AMBER
            } else {
                theme::OK_GREEN
            };
            painter.rect_filled(
                Rect::from_min_max(pos2(bar_x, fill_top), pos2(bar_x + 3.0, meter_bot)),
                CornerRadius::same(1),
                bar_col,
            );
        }
    }

    // Crisp dB scale markings down the center (density adapts to available meter height)
    let marks: &[f32] = if meter_h >= 84.0 {
        &[0.0, -6.0, -12.0, -18.0, -24.0, -30.0, -36.0, -42.0, -48.0, -54.0]
    } else if meter_h >= 42.0 {
        &[0.0, -18.0, -36.0, -54.0]
    } else {
        &[0.0, -54.0]
    };
    let cx = rect.center().x;
    for &db in marks {
        let n = ((db + 54.0) / 54.0).clamp(0.0, 1.0);
        let y = meter_bot - n * meter_h;
        painter.text(
            pos2(cx, y),
            egui::Align2::CENTER_CENTER,
            format!("{db:.0}"),
            egui::FontId::new(7.5, egui::FontFamily::Monospace),
            theme::TEXT_SECONDARY,
        );
    }
}

/// Broadcast-grade 24-segment dual-channel stereo VU meter (L / R).
pub(super) fn draw_stereo_vu_bar(ui: &mut egui::Ui, peak_l: f32, peak_r: f32) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 10.0), Sense::hover());
    let painter = ui.painter();

    let segments = 24usize;
    let gap_x = 2.0;
    let gap_y = 2.0;
    let bar_h = ((rect.height() - gap_y) * 0.5).max(3.0);
    let seg_w = ((rect.width() - gap_x * (segments as f32 - 1.0)) / segments as f32).max(2.0);

    let to_norm = |peak: f32| -> f32 {
        let level = peak.clamp(0.0, 1.0);
        if level <= 0.001 {
            0.0
        } else {
            let db = 20.0 * level.log10();
            ((db + 54.0) / 54.0).clamp(0.0, 1.0)
        }
    };
    let norm_l = to_norm(peak_l);
    let norm_r = to_norm(peak_r);

    for (row, norm) in [(0usize, norm_l), (1usize, norm_r)] {
        let y = rect.top() + row as f32 * (bar_h + gap_y);
        for i in 0..segments {
            let frac = (i + 1) as f32 / segments as f32;
            let lit = norm >= (i as f32 + 0.35) / segments as f32;
            let col = if lit {
                if frac > 0.88 {
                    theme::LIVE_RED
                } else if frac > 0.70 {
                    theme::WARN_AMBER
                } else {
                    theme::OK_GREEN
                }
            } else {
                theme::BORDER_SUBTLE
            };
            let x = rect.left() + i as f32 * (seg_w + gap_x);
            let sr = Rect::from_min_size(pos2(x, y), vec2(seg_w, bar_h));
            painter.rect_filled(sr, CornerRadius::same(1), col);
        }
    }
}

pub(super) fn draw_toggle_switch(ui: &mut egui::Ui, on: &mut bool) -> bool {
    let desired = Vec2::new(34.0, 18.0);
    let (rect, mut resp) = ui.allocate_exact_size(desired, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let painter = ui.painter();
    let radius = rect.height() * 0.5;
    let (bg, stroke, knob_col) = if *on {
        (
            theme::ACCENT,
            Stroke::new(1.0, theme::ACCENT_HOVER),
            Color32::WHITE,
        )
    } else {
        (
            theme::BG_CANVAS,
            Stroke::new(1.0, theme::BORDER_STRONG),
            theme::TEXT_MUTED,
        )
    };
    painter.rect(
        rect,
        CornerRadius::same(radius as u8),
        bg,
        stroke,
        StrokeKind::Inside,
    );
    let knob_x = if *on {
        rect.right() - radius
    } else {
        rect.left() + radius
    };
    painter.circle_filled(pos2(knob_x, rect.center().y), radius - 3.0, knob_col);
    resp.changed()
}

pub(super) fn format_duration(secs: f32) -> String {
    let total = secs.max(0.0) as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

pub(super) fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

pub(super) fn format_kbps(kbps: u32) -> String {
    if kbps >= 1000 {
        format!("{:.1} Mbps", kbps as f32 / 1000.0)
    } else {
        format!("{kbps} kbps")
    }
}

pub(super) fn short_gpu_name(name: &str) -> String {
    name.replace("NVIDIA GeForce ", "")
        .replace("AMD Radeon(TM) ", "AMD ")
}
