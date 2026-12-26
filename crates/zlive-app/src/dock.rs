use egui::{Color32, CornerRadius, Margin, Pos2, Rect, Stroke, Vec2};
use egui_dock::{
    DockState, LeafTranslations, NodeIndex, Style, TabContextMenuTranslations, Translations,
};
use serde::{Deserialize, Serialize};
use zlive_core::StudioConfig;

use crate::theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StudioPane {
    Viewport,
    Scenes,
    Sources,
    AudioMixer,
    Destinations,
    ControlRoom,
    Inspector,
}

impl StudioPane {
    pub const ALL_DOCKS: [Self; 6] = [
        Self::Scenes,
        Self::Sources,
        Self::AudioMixer,
        Self::Destinations,
        Self::ControlRoom,
        Self::Inspector,
    ];

    pub const fn title(self) -> &'static str {
        match self {
            Self::Viewport => "Lienzo",
            Self::Scenes => "Escenas",
            Self::Sources => "Fuentes",
            Self::AudioMixer => "Mezclador de Audio",
            Self::Destinations => "Multistreams",
            Self::ControlRoom => "Controles",
            Self::Inspector => "Inspector",
        }
    }
}

pub fn spanish_dock_translations() -> Translations {
    Translations {
        tab_context_menu: TabContextMenuTranslations {
            close_button: "Cerrar panel".to_string(),
            eject_button: "Desacoplar en ventana".to_string(),
            hide_tab_bar_button: "Ocultar pestaña".to_string(),
            show_tab_bar_button: "Mostrar pestaña".to_string(),
        },
        leaf: LeafTranslations {
            close_all_button: "Cerrar ventana".to_string(),
            minimize_button: "Minimizar ventana".to_string(),
            ..LeafTranslations::english()
        },
        ..Translations::english()
    }
}

/// Builds the default OBS-style ZLive layout:
/// - Top: Escenas + Capas/Fuentes (left), Lienzo 16:9/9:16 (center), Inspector (right)
/// - Bottom: Mezclador de Audio (left), Multistreams (center), Controles (right)
pub fn default_dock_state() -> DockState<StudioPane> {
    let mut dock = DockState::new(vec![StudioPane::Viewport]);
    let main = dock.main_surface_mut();

    let [top_area, bottom_area] =
        main.split_below(NodeIndex::root(), 0.69, vec![StudioPane::AudioMixer]);
    let [_audio, bottom_right] =
        main.split_right(bottom_area, 0.50, vec![StudioPane::Destinations]);
    let [_dest, _controls] =
        main.split_right(bottom_right, 0.50, vec![StudioPane::ControlRoom]);

    let [viewport_area, left_col] =
        main.split_left(top_area, 0.19, vec![StudioPane::Scenes]);
    let [_scenes, _sources] =
        main.split_below(left_col, 0.40, vec![StudioPane::Sources]);
    let [_viewport, _inspector] =
        main.split_right(viewport_area, 0.78, vec![StudioPane::Inspector]);

    dock.with_translations(spanish_dock_translations())
}

pub fn load_dock_state(config: &StudioConfig) -> DockState<StudioPane> {
    if let Some(raw) = &config.dock_layout
        && let Ok(parsed) = serde_json::from_value::<DockState<StudioPane>>(raw.clone())
        && parsed.find_tab(&StudioPane::Viewport).is_some()
    {
        return parsed.with_translations(spanish_dock_translations());
    }
    default_dock_state()
}

pub fn obsidian_dock_style(egui_style: &egui::Style) -> Style {
    let mut style = Style::from_egui(egui_style);

    // Flat architectural Meld-style tiling: flush edges divided by crisp 1px hairlines,
    // with zero browser-folder tab chrome while keeping full drag/resize/undock behavior.
    style.dock_area_padding = Some(Margin::same(0));
    style.main_surface_border_stroke = Stroke::NONE;
    style.main_surface_border_rounding = CornerRadius::ZERO;

    // 1px visible hairline divider, generous 7px hit zone so resizing panes stays effortless.
    style.separator.width = 1.0;
    style.separator.extra_interact_width = 7.0;
    style.separator.color_idle = theme::BORDER_SUBTLE;
    style.separator.color_hovered = theme::ACCENT;
    style.separator.color_dragged = theme::ACCENT_HOVER;

    style.tab_bar.height = 28.0;
    style.tab_bar.bg_fill = theme::BG_PANEL;
    style.tab_bar.hline_color = Color32::TRANSPARENT;
    style.tab_bar.inner_margin = Margin::symmetric(6, 2);
    style.tab_bar.corner_radius = CornerRadius::ZERO;

    style.tab.tab_body.bg_fill = theme::BG_PANEL;
    style.tab.tab_body.stroke = Stroke::NONE;
    style.tab.tab_body.corner_radius = CornerRadius::ZERO;
    style.tab.tab_body.inner_margin = Margin::symmetric(10, 6);

    style.tab.active.bg_fill = theme::BG_PANEL;
    style.tab.active.text_color = theme::TEXT_PRIMARY;
    style.tab.active.outline_color = Color32::TRANSPARENT;
    style.tab.active.corner_radius = CornerRadius::ZERO;

    style.tab.focused.bg_fill = theme::BG_PANEL;
    style.tab.focused.text_color = theme::TEXT_PRIMARY;
    style.tab.focused.outline_color = Color32::TRANSPARENT;
    style.tab.focused.corner_radius = CornerRadius::ZERO;

    style.tab.inactive.bg_fill = theme::BG_PANEL;
    style.tab.inactive.text_color = theme::TEXT_MUTED;
    style.tab.inactive.outline_color = Color32::TRANSPARENT;
    style.tab.inactive.corner_radius = CornerRadius::ZERO;

    style.tab.hovered.bg_fill = theme::BG_HOVER;
    style.tab.hovered.text_color = theme::TEXT_PRIMARY;
    style.tab.hovered.outline_color = Color32::TRANSPARENT;
    style.tab.hovered.corner_radius = CornerRadius::same(4);

    style.tab.active_with_kb_focus = style.tab.focused.clone();
    style.tab.focused_with_kb_focus = style.tab.focused.clone();
    style.tab.inactive_with_kb_focus = style.tab.hovered.clone();

    style.overlay.overlay_type = egui_dock::OverlayType::Widgets;
    style.overlay.selection_color = theme::ACCENT.linear_multiply(0.26);
    style.overlay.selection_stroke_width = 1.5;

    style.buttons.close_tab_color = theme::TEXT_MUTED;
    style.buttons.close_tab_active_color = theme::TEXT_PRIMARY;
    style.buttons.close_tab_bg_fill = theme::BG_HOVER;
    style.buttons.close_all_tabs_color = theme::TEXT_MUTED;
    style.buttons.close_all_tabs_active_color = theme::TEXT_PRIMARY;
    style.buttons.close_all_tabs_bg_fill = theme::BG_HOVER;

    style
}

pub fn is_pane_open(dock: &DockState<StudioPane>, pane: StudioPane) -> bool {
    dock.find_tab(&pane).is_some()
}

pub fn toggle_pane(dock: &mut DockState<StudioPane>, pane: StudioPane) {
    if pane == StudioPane::Viewport {
        return;
    }
    if let Some(path) = dock.find_tab(&pane) {
        dock.remove_tab(path);
        return;
    }
    let rect = default_float_rect(pane);
    let surface = dock.add_window(vec![pane]);
    if let Some(ws) = dock.get_window_state_mut(surface) {
        ws.set_position(rect.min);
        ws.set_size(rect.size());
    }
}

pub fn float_pane(dock: &mut DockState<StudioPane>, pane: StudioPane, rect: Rect) {
    if pane == StudioPane::Viewport {
        return;
    }
    if let Some(path) = dock.find_tab(&pane) {
        dock.detach_tab(path, rect);
    }
}

fn default_float_rect(pane: StudioPane) -> Rect {
    let (pos, size) = match pane {
        StudioPane::Scenes => (Pos2::new(80.0, 90.0), Vec2::new(260.0, 240.0)),
        StudioPane::Sources => (Pos2::new(110.0, 340.0), Vec2::new(290.0, 280.0)),
        StudioPane::AudioMixer => (Pos2::new(180.0, 480.0), Vec2::new(560.0, 250.0)),
        StudioPane::Destinations => (Pos2::new(420.0, 440.0), Vec2::new(320.0, 260.0)),
        StudioPane::ControlRoom => (Pos2::new(760.0, 460.0), Vec2::new(320.0, 190.0)),
        StudioPane::Inspector => (Pos2::new(980.0, 120.0), Vec2::new(290.0, 420.0)),
        StudioPane::Viewport => (Pos2::new(300.0, 100.0), Vec2::new(700.0, 420.0)),
    };
    Rect::from_min_size(pos, size)
}
