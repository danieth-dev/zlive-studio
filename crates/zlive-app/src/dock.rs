use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use egui::{Color32, CornerRadius, Margin, Pos2, Rect, Stroke, Vec2};
use egui_dock::{
    DockState, LeafTranslations, NodeIndex, Style, TabContextMenuTranslations, Translations,
};
use serde::{Deserialize, Serialize};
use zlive_core::{StudioConfig, ViewportMode};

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
    pub const ALL_DOCKS: [Self; 5] = [
        Self::Scenes,
        Self::Sources,
        Self::AudioMixer,
        Self::Destinations,
        Self::ControlRoom,
    ];

    pub const fn title(self) -> &'static str {
        match self {
            Self::Viewport => "Lienzo",
            Self::Scenes => "Escenas",
            Self::Sources => "Fuentes",
            Self::AudioMixer => "Mezclador de Audio",
            Self::Destinations => "Multistream",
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
/// - Top: Escenas + Fuentes (left), Lienzo 16:9/9:16 (center/right; Inspector opens as a contextual drawer)
/// - Bottom: Mezclador de Audio (left), Multistream (center), Controles (right)
pub fn default_dock_state() -> DockState<StudioPane> {
    let mut dock = DockState::new(vec![StudioPane::Viewport]);
    let main = dock.main_surface_mut();

    let [top_area, bottom_area] =
        main.split_below(NodeIndex::root(), 0.55, vec![StudioPane::AudioMixer]);
    let [_audio, bottom_right] =
        main.split_right(bottom_area, 0.50, vec![StudioPane::Destinations]);
    let [_dest, _controls] =
        main.split_right(bottom_right, 0.50, vec![StudioPane::ControlRoom]);

    let [_viewport_area, left_col] =
        main.split_left(top_area, 0.19, vec![StudioPane::Scenes]);
    let [_scenes, _sources] =
        main.split_below(left_col, 0.45, vec![StudioPane::Sources]);

    dock.with_translations(spanish_dock_translations())
}

/// Builds the 16:9 horizontal-focused layout:
/// - Top (full width): Lienzo
/// - Bottom (single row): Escenas | Fuentes | Mezclador de Audio | Multistream | Controles
pub fn horizontal_dock_state() -> DockState<StudioPane> {
    let mut dock = DockState::new(vec![StudioPane::Viewport]);
    let main = dock.main_surface_mut();

    let [_viewport, bottom_row] =
        main.split_below(NodeIndex::root(), 0.59, vec![StudioPane::Scenes]);
    let [_scenes, rest_1] = main.split_right(bottom_row, 0.165, vec![StudioPane::Sources]);
    let [_sources, rest_2] = main.split_right(rest_1, 0.245, vec![StudioPane::AudioMixer]);
    let [_audio, rest_3] = main.split_right(rest_2, 0.55, vec![StudioPane::Destinations]);
    let [_dest, _controls] = main.split_right(rest_3, 0.50, vec![StudioPane::ControlRoom]);

    dock.with_translations(spanish_dock_translations())
}

/// Builds the 9:16 vertical-focused layout:
/// - Left column: Escenas (top) + Mezclador de Audio (bottom)
/// - Middle column: Fuentes (top) + Multistream (middle) + Controles (bottom)
/// - Right column (full height): Lienzo 9:16
pub fn vertical_dock_state() -> DockState<StudioPane> {
    let mut dock = DockState::new(vec![StudioPane::Viewport]);
    let main = dock.main_surface_mut();

    let [_viewport, left_side] =
        main.split_left(NodeIndex::root(), 0.62, vec![StudioPane::Scenes]);
    let [left_col, mid_col] =
        main.split_right(left_side, 0.53, vec![StudioPane::Sources]);
    let [_scenes, _audio] =
        main.split_below(left_col, 0.58, vec![StudioPane::AudioMixer]);
    let [_sources, mid_bottom] =
        main.split_below(mid_col, 0.34, vec![StudioPane::Destinations]);
    let [_dest, _controls] =
        main.split_below(mid_bottom, 0.55, vec![StudioPane::ControlRoom]);

    dock.with_translations(spanish_dock_translations())
}

fn parse_dock_state(raw: Option<&serde_json::Value>) -> Option<DockState<StudioPane>> {
    let raw = raw?;
    let mut parsed = serde_json::from_value::<DockState<StudioPane>>(raw.clone()).ok()?;
    parsed.find_tab(&StudioPane::Viewport)?;
    while let Some(path) = parsed.find_tab(&StudioPane::Inspector) {
        parsed.remove_tab(path);
    }
    Some(parsed.with_translations(spanish_dock_translations()))
}

pub fn is_vertical_three_column_layout(dock: &DockState<StudioPane>) -> bool {
    let tree = dock.main_surface();
    if tree.is_empty() {
        return false;
    }
    matches!(tree[NodeIndex::root()], egui_dock::Node::Horizontal(_))
        && matches!(
            &tree[NodeIndex::root().right()],
            egui_dock::Node::Leaf(leaf) if leaf.tabs.contains(&StudioPane::Viewport)
        )
}

pub fn is_horizontal_bottom_row_layout(dock: &DockState<StudioPane>) -> bool {
    let tree = dock.main_surface();
    if tree.is_empty() {
        return false;
    }
    matches!(tree[NodeIndex::root()], egui_dock::Node::Vertical(_))
        && matches!(
            &tree[NodeIndex::root().left()],
            egui_dock::Node::Leaf(leaf) if leaf.tabs.contains(&StudioPane::Viewport)
        )
}

pub fn load_dock_state(config: &StudioConfig) -> DockState<StudioPane> {
    if let Some(parsed) = parse_dock_state(config.dock_layout.as_ref())
        && !is_vertical_three_column_layout(&parsed)
        && (config.horizontal_dock_layout.is_some() || !is_horizontal_bottom_row_layout(&parsed))
    {
        return parsed;
    }
    default_dock_state()
}

pub fn load_horizontal_dock_state(config: &StudioConfig) -> DockState<StudioPane> {
    parse_dock_state(config.horizontal_dock_layout.as_ref())
        .unwrap_or_else(horizontal_dock_state)
}

pub fn load_vertical_dock_state(config: &StudioConfig) -> DockState<StudioPane> {
    if let Some(parsed) = parse_dock_state(config.vertical_dock_layout.as_ref()) {
        return parsed;
    }
    if let Some(parsed) = parse_dock_state(config.dock_layout.as_ref())
        && is_vertical_three_column_layout(&parsed)
    {
        return parsed;
    }
    vertical_dock_state()
}

pub fn load_dock_state_for_mode(
    config: &StudioConfig,
    mode: ViewportMode,
) -> DockState<StudioPane> {
    match mode {
        ViewportMode::Dual => load_dock_state(config),
        ViewportMode::HorizontalOnly => load_horizontal_dock_state(config),
        ViewportMode::VerticalOnly => load_vertical_dock_state(config),
    }
}

pub fn obsidian_dock_style(egui_style: &egui::Style) -> Style {
    let mut style = Style::from_egui(egui_style);

    // Rounded Obsidian Crimson dock cards separated by clean dark canvas gutters and outer margin.
    style.dock_area_padding = Some(Margin::symmetric(12, 10));
    style.main_surface_border_stroke = Stroke::NONE;
    style.main_surface_border_rounding = CornerRadius::ZERO;

    // 6px dark gutter between panes (highlights crimson on hover/drag) so every panel breathes.
    style.separator.width = 6.0;
    style.separator.extra_interact_width = 4.0;
    style.separator.color_idle = theme::BG_CANVAS;
    style.separator.color_hovered = theme::ACCENT;
    style.separator.color_dragged = theme::ACCENT_HOVER;

    style.tab_bar.height = 36.0;
    style.tab_bar.bg_fill = theme::BG_PANEL;
    style.tab_bar.hline_color = theme::BORDER_SUBTLE;
    style.tab_bar.inner_margin = Margin::symmetric(14, 6);
    style.tab_bar.corner_radius = CornerRadius {
        nw: 8,
        ne: 8,
        sw: 0,
        se: 0,
    };

    style.tab.tab_body.bg_fill = theme::BG_PANEL;
    style.tab.tab_body.stroke = Stroke::NONE;
    style.tab.tab_body.corner_radius = CornerRadius {
        nw: 0,
        ne: 0,
        sw: 8,
        se: 8,
    };
    style.tab.tab_body.inner_margin = Margin::symmetric(18, 14);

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

    style.overlay.overlay_type = egui_dock::OverlayType::HighlightedAreas;
    style.overlay.selection_color = theme::ACCENT.linear_multiply(0.24);
    style.overlay.selection_stroke_width = 1.5;
    style.overlay.surface_fade_opacity = 0.08;
    style.overlay.feel.window_drop_coverage = 0.5;
    style.overlay.feel.center_drop_coverage = 0.35;
    style.overlay.hovered_leaf_highlight = egui_dock::LeafHighlighting {
        color: Color32::TRANSPARENT,
        corner_radius: CornerRadius::same(8),
        stroke: Stroke::new(1.0, theme::ACCENT.linear_multiply(0.45)),
        expansion: 0.0,
    };

    style.buttons.close_tab_color = theme::TEXT_MUTED;
    style.buttons.close_tab_active_color = theme::LIVE_RED;
    style.buttons.close_tab_bg_fill = theme::LIVE_BG;
    style.buttons.close_all_tabs_color = theme::TEXT_MUTED;
    style.buttons.close_all_tabs_active_color = theme::LIVE_RED;
    style.buttons.close_all_tabs_bg_fill = theme::LIVE_BG;

    style
}

pub fn is_pane_open(dock: &DockState<StudioPane>, pane: StudioPane) -> bool {
    dock.find_tab(&pane).is_some()
}

/// Computes a fast, allocation-free structural hash of the entire dock layout (surfaces,
/// floating window bounds, split fractions, and tab order) so we only serialize `dock_state`
/// to JSON when the layout actually changed.
pub fn dock_layout_fingerprint(dock: &DockState<StudioPane>) -> u64 {
    let mut hasher = DefaultHasher::new();
    for (surface_idx, surface) in dock.iter_surfaces().enumerate() {
        surface_idx.hash(&mut hasher);
        match surface {
            egui_dock::Surface::Empty => 0u8.hash(&mut hasher),
            egui_dock::Surface::Main(tree) => {
                1u8.hash(&mut hasher);
                hash_tree(tree, &mut hasher);
            }
            egui_dock::Surface::Window(tree, ws) => {
                2u8.hash(&mut hasher);
                let r = ws.rect();
                r.min.x.to_bits().hash(&mut hasher);
                r.min.y.to_bits().hash(&mut hasher);
                r.max.x.to_bits().hash(&mut hasher);
                r.max.y.to_bits().hash(&mut hasher);
                hash_tree(tree, &mut hasher);
            }
        }
    }
    hasher.finish()
}

fn hash_tree(tree: &egui_dock::Tree<StudioPane>, hasher: &mut DefaultHasher) {
    tree.len().hash(hasher);
    for node in tree.iter() {
        match node {
            egui_dock::Node::Empty => 0u8.hash(hasher),
            egui_dock::Node::Horizontal(split) => {
                1u8.hash(hasher);
                split.fraction.to_bits().hash(hasher);
            }
            egui_dock::Node::Vertical(split) => {
                2u8.hash(hasher);
                split.fraction.to_bits().hash(hasher);
            }
            egui_dock::Node::Leaf(leaf) => {
                3u8.hash(hasher);
                leaf.active.0.hash(hasher);
                leaf.tabs().len().hash(hasher);
                for tab in leaf.tabs() {
                    tab.hash(hasher);
                }
            }
        }
    }
}

/// Minimum readable `(width, height)` for each studio dock pane so dragging any separator
/// never crushes text, hides buttons, or overlaps controls.
pub const fn pane_min_size(pane: StudioPane) -> (f32, f32) {
    match pane {
        StudioPane::Scenes => (200.0, 140.0),
        StudioPane::Sources => (200.0, 140.0),
        StudioPane::Viewport => (380.0, 200.0),
        StudioPane::Inspector => (260.0, 220.0),
        StudioPane::AudioMixer => (340.0, 260.0),
        StudioPane::Destinations => (240.0, 190.0),
        StudioPane::ControlRoom => (260.0, 180.0),
    }
}

fn subtree_min_size(tree: &egui_dock::Tree<StudioPane>, idx: NodeIndex) -> (f32, f32) {
    if idx.0 >= tree.len() {
        return (0.0, 0.0);
    }
    const SEP: f32 = 6.0;
    match &tree[idx] {
        egui_dock::Node::Empty => (0.0, 0.0),
        egui_dock::Node::Leaf(leaf) => {
            let mut mw = 0.0f32;
            let mut mh = 0.0f32;
            for tab in leaf.tabs() {
                let (w, h) = pane_min_size(*tab);
                mw = mw.max(w);
                mh = mh.max(h);
            }
            (mw, mh)
        }
        egui_dock::Node::Horizontal(_) => {
            let (lw, lh) = subtree_min_size(tree, idx.left());
            let (rw, rh) = subtree_min_size(tree, idx.right());
            (lw + rw + SEP, lh.max(rh))
        }
        egui_dock::Node::Vertical(_) => {
            let (tw, th) = subtree_min_size(tree, idx.left());
            let (bw, bh) = subtree_min_size(tree, idx.right());
            (tw.max(bw), th + bh + SEP)
        }
    }
}

fn clamp_subtree_splits(
    tree: &mut egui_dock::Tree<StudioPane>,
    idx: NodeIndex,
    avail_w: f32,
    avail_h: f32,
) {
    if idx.0 >= tree.len() || avail_w <= 40.0 || avail_h <= 40.0 {
        return;
    }
    const SEP: f32 = 6.0;
    let is_horizontal = matches!(tree[idx], egui_dock::Node::Horizontal(_));
    let is_vertical = matches!(tree[idx], egui_dock::Node::Vertical(_));

    if is_horizontal {
        let (lw, _) = subtree_min_size(tree, idx.left());
        let (rw, _) = subtree_min_size(tree, idx.right());
        let usable_w = (avail_w - SEP).max(1.0);
        let min_f = (lw / usable_w).clamp(0.08, 0.92);
        let max_f = (1.0 - rw / usable_w).clamp(0.08, 0.92);
        let frac = if let egui_dock::Node::Horizontal(split) = &mut tree[idx] {
            if min_f <= max_f {
                split.fraction = split.fraction.clamp(min_f, max_f);
            } else {
                split.fraction = (lw / (lw + rw).max(1.0)).clamp(0.15, 0.85);
            }
            split.fraction
        } else {
            return;
        };
        clamp_subtree_splits(tree, idx.left(), usable_w * frac, avail_h);
        clamp_subtree_splits(tree, idx.right(), usable_w * (1.0 - frac), avail_h);
    } else if is_vertical {
        let (_, th) = subtree_min_size(tree, idx.left());
        let (_, bh) = subtree_min_size(tree, idx.right());
        let usable_h = (avail_h - SEP).max(1.0);
        let min_f = (th / usable_h).clamp(0.08, 0.92);
        let max_f = (1.0 - bh / usable_h).clamp(0.08, 0.92);
        let frac = if let egui_dock::Node::Vertical(split) = &mut tree[idx] {
            if min_f <= max_f {
                split.fraction = split.fraction.clamp(min_f, max_f);
            } else {
                split.fraction = (th / (th + bh).max(1.0)).clamp(0.20, 0.80);
            }
            split.fraction
        } else {
            return;
        };
        clamp_subtree_splits(tree, idx.left(), avail_w, usable_h * frac);
        clamp_subtree_splits(tree, idx.right(), avail_w, usable_h * (1.0 - frac));
    }
}

/// Clamps every horizontal and vertical dock split recursively so no panel can ever be resized
/// below its readable minimum width or height.
pub fn clamp_dock_splits(dock: &mut DockState<StudioPane>, dock_bounds: Rect) {
    let inner_w = (dock_bounds.width() - 24.0).max(0.0);
    let inner_h = (dock_bounds.height() - 20.0).max(0.0);
    if inner_w <= 200.0 || inner_h <= 200.0 {
        return;
    }
    let main = dock.main_surface_mut();
    if !main.is_empty() {
        clamp_subtree_splits(main, NodeIndex::root(), inner_w, inner_h);
    }
}

pub fn toggle_pane(dock: &mut DockState<StudioPane>, pane: StudioPane) {
    if matches!(pane, StudioPane::Viewport | StudioPane::Inspector) {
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
    if matches!(pane, StudioPane::Viewport | StudioPane::Inspector) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_vertical_dock_layout_migrates_without_overwriting_default_dual_layout() {
        let mut cfg = StudioConfig::default_studio(r"\\.\DISPLAY1", "Monitor 1 (1920x1080)");
        let vert = vertical_dock_state();
        let def = default_dock_state();
        assert!(is_vertical_three_column_layout(&vert));
        assert!(!is_vertical_three_column_layout(&def));

        cfg.dock_layout = Some(serde_json::to_value(&vert).unwrap());
        cfg.vertical_dock_layout = None;

        let loaded_dual = load_dock_state(&cfg);
        let loaded_vert = load_vertical_dock_state(&cfg);
        assert_eq!(dock_layout_fingerprint(&loaded_dual), dock_layout_fingerprint(&def));
        assert_eq!(dock_layout_fingerprint(&loaded_vert), dock_layout_fingerprint(&vert));

        // Even if vertical_dock_layout is already populated, a vertical layout in dock_layout
        // must still fall back to default_dock_state() for Dual/Horizontal modes.
        cfg.vertical_dock_layout = Some(serde_json::to_value(&vert).unwrap());
        assert_eq!(
            dock_layout_fingerprint(&load_dock_state(&cfg)),
            dock_layout_fingerprint(&def)
        );
    }
}
