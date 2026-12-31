---
name: zlive-design
description: >-
  Design system, UX guidelines, and visual verification workflow for ZLive Studio
  (Rust + egui + egui_dock + Direct3D 11). Use whenever designing, modifying,
  auditing, or polishing any UI panel, modal, toolbar, icon, color, or layout
  in crates/zlive-app.
---

# ZLive Studio UI/UX Design Skill

Follow this workflow whenever making UI or UX changes in **ZLive Studio**.

## 1. Load Design Reference

Before designing or editing any UI component, read the relevant section of [DESIGN.md](../../../DESIGN.md) and check the exact tokens in [theme.rs](../../../crates/zlive-app/src/theme.rs) and [icons.rs](../../../crates/zlive-app/src/icons.rs). UI modules live under [crates/zlive-app/src/studio_ui/](../../../crates/zlive-app/src/studio_ui/mod.rs) and [canvas_view.rs](../../../crates/zlive-app/src/canvas_view.rs).

## 2. Core Design Rules

1. **Obsidian Crimson tokens only:** Never hardcode arbitrary RGB colors for panels, text, or accents. Use `theme::BG_*`, `theme::BORDER_*`, `theme::ACCENT*`, `theme::TEXT_*`, and semantic broadcast tokens (`LIVE_RED`, `OK_GREEN`, `WARN_AMBER`, `GAME_CYAN`).
2. **Calm Red Scarcity:** Keep neutral surfaces strictly achromatic matte carbon. Reserve crimson (`ACCENT` / `LIVE_RED`) for active selection, ON-AIR/REC tally, and primary live CTAs. Never draw decorative red lines or vertical rails on windows, modals, panels, tabs, buttons, or rows.
3. **Zero control duplication:** Each action belongs in one place:
   - `Lienzo` ([canvas_view.rs](../../../crates/zlive-app/src/canvas_view.rs)) is dedicated to `16:9` / `9:16` (or Dual) preview and direct manipulation (move, scale, `Alt`+handle crop) with full vertical height and no bottom HUD bar.
   - `Inspector` ([inspector.rs](../../../crates/zlive-app/src/studio_ui/inspector.rs)) presents a single vertical scroll view without tabs: **Transformación** (`X / Y / W / H`, `Ajustar`, `Rellenar`, `Centrar`, `Copiar estilo y ajustar a 9:16/16:9`), **Marco y opacidad**, **Recorte por borde**, and contextual source properties (`Texto` / `Cámara`).
4. **Plain Spanish UI copy:** Avoid raw technical jargon or English labels in user-facing UI (`Fuentes`, `Multistream`, `Nitidez`, `Restablecer recorte` instead of `CAS Off` or `Reset Crop`). Put technical details in tooltips.
5. **Vector icons & single `×`:** Always paint icons via `icons::paint_icon` / `icons::paint_platform_icon` (`IconKind`), never emojis. Keep `.show_leaf_close_all_buttons(false)` on `egui_dock`.
6. **Responsive & non-overlapping:**
   - Keep `clamp_dock_splits` minimums respected and verify narrow panes/vertical audio strips never clip (`all_default_docks_fit_inside_viewport_without_overflow`, `audio_mixer_vertical_mode_renders_cleanly_within_bounds`).
   - Sliders must leave `>= 126 px` for value + Spanish label so labels like `Contraste` / `Saturación` never clip.
7. **Coalesced Undo (`Ctrl+Z`) & zero UI-thread stalls:** Continuous drags on `Slider` or `DragValue` must use `UndoStack::begin_transaction` / `commit_transaction`. Never run blocking dialogs (`rfd`), disk I/O, or COM/Win32 enumerations synchronously on the UI or real-time 60 fps engine threads.

## 3. Mandatory Verification Workflow

After implementing UI changes:

1. Iterate fast with `cargo check -p zlive-app` / `cargo test -p zlive-app`, then at closeout run static analysis and full workspace tests (PowerShell 5.1 syntax):
   ```powershell
   cargo clippy --workspace --all-targets -- -D warnings
   if ($LASTEXITCODE -eq 0) { cargo test --workspace }
   ```
2. For visual/layout changes, generate clean-room UI proof screenshots in `dev` profile (do NOT run `cargo build --release` or `scripts/package-release.ps1` unless explicitly requested):
   ```powershell
   cargo run -p zlive-app -- --selftest-ui --out-dir '<scratch-dir>'
   ```
3. Visually inspect the relevant PNG screenshots (`proof_1_meld_obs_default.png` through `proof_6_add_source_popover.png`) using `read_file` at `high` resolution.
4. Fix any visual clipping, alignment, contrast, or duplication defects before reporting completion.
