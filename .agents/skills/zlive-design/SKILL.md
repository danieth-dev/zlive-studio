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

Before designing or editing any UI component, read [DESIGN.md](../../../DESIGN.md) and check the exact tokens in [theme.rs](../../../crates/zlive-app/src/theme.rs) and [icons.rs](../../../crates/zlive-app/src/icons.rs).

## 2. Core Design Rules

1. **Obsidian Crimson tokens only:** Never hardcode arbitrary RGB colors for panels, text, or accents. Use `theme::BG_*`, `theme::BORDER_*`, `theme::ACCENT*`, `theme::TEXT_*`, and semantic broadcast tokens (`LIVE_RED`, `OK_GREEN`, `WARN_AMBER`, `GAME_CYAN`).
2. **Calm Red Scarcity:** Keep neutral surfaces strictly achromatic matte carbon. Reserve crimson (`ACCENT` / `LIVE_RED`) for active selection, ON-AIR/REC tally, and primary live CTAs.
3. **Zero control duplication:** Each action belongs in one place:
   - Layer positioning & quick fit (`Ajustar`, `Rellenar`, `Centrar`, `Copiar a 9:16` in Dual mode, `X / Y / W / H`) live in the `Lienzo` bottom bar (`canvas_view.rs`).
   - Visual styling (`Imagen`) and edge cropping (`Recorte`) live in the 2-tab `Inspector` (`studio_ui.rs`).
4. **Plain Spanish UI copy:** Avoid raw technical jargon or English labels in user-facing UI (`Nitidez` instead of `CAS Off`, `Restablecer recorte` instead of `Reset Crop`). Put technical details in tooltips.
5. **Vector icons & single `×`:** Always paint icons via `icons::paint_icon` (`IconKind`), never emojis. Keep `.show_leaf_close_all_buttons(false)` on `egui_dock`.
6. **Responsive & non-overlapping:**
   - Never overlap canvas handles with HUD bars (`hud_bar_never_overlaps_canvas_bottom_handles` must pass).
   - Ensure narrow panes wrap cleanly (e.g., 2-row stage bottom bar) and sliders leave `>= 126 px` for value + Spanish label so labels like `Contraste` / `Saturación` never clip.
7. **Coalesced Undo (`Ctrl+Z`):** Continuous drags on `Slider` or `DragValue` must use `UndoStack::begin_transaction` / `commit_transaction`.

## 3. Mandatory Verification Workflow

After implementing UI changes:

1. Run static analysis and tests (PowerShell 5.1 syntax):
   ```powershell
   cargo clippy --workspace --all-targets -- -D warnings
   if ($LASTEXITCODE -eq 0) { cargo test --workspace }
   ```
2. Build release and generate clean-room UI proof screenshots (use `Start-Process -Wait` because `zlive.exe` uses `#![windows_subsystem = "windows"]`):
   ```powershell
   Stop-Process -Name 'zlive' -Force -ErrorAction SilentlyContinue
   Start-Sleep -Milliseconds 300
   .\scripts\package-release.ps1
   $p = Start-Process -FilePath 'C:\Work\Dev\zlive\target\release\zlive.exe' `
     -ArgumentList '--selftest-ui','--out-dir','<scratch-dir>' -Wait -PassThru
   ```
3. Visually inspect the relevant PNG screenshots (`proof_1_meld_obs_default.png` through `proof_5_floating_dock_resized.png`) using `read_file` at `high` resolution.
4. Fix any visual clipping, alignment, contrast, or duplication defects before reporting completion.
