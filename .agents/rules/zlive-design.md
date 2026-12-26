---
description: ZLive Studio Obsidian Crimson UI/UX & visual verification rules for crates/zlive-app
---

# ZLive Studio — Reglas de Diseño UI/UX

Al modificar cualquier parte de la interfaz de ZLive Studio (`crates/zlive-app/src/`):

1. **Sistema de diseño:** Respetar estrictamente la paleta **Obsidian Crimson** en `crates/zlive-app/src/theme.rs` y la especificación en `DESIGN.md`. No introducir colores hardcodeados fuera de `theme.rs`, no saturar la interfaz de rojo y **nunca dibujar líneas/barras rojas decorativas (ni horizontales ni rieles verticales)** en ventanas, modales, paneles, pestañas, botones o filas.
2. **Cero duplicación:** Posición y ajuste de capa (`Ajustar`, `Rellenar`, `Centrar`, `Copiar a 9:16` en vista Doble, `X / Y / W / H`) pertenecen a la barra inferior del `Lienzo`; el `Inspector` mantiene solo 2 pestañas (`Imagen` y `Recorte`).
3. **Español natural sin jerga:** Toda etiqueta visible debe estar en español claro (sin anglicismos ni tecnicismos crudos como `CAS Off` o `Reset Crop`; los detalles técnicos van en tooltips).
4. **Iconos y docks:** Usar `icons::paint_icon` y `icons::paint_platform_icon` en vez de emojis o barras de color, mantener una sola `×` por pestaña de dock y nunca borrar `%APPDATA%\ZLive\ZLive\config\studio.json` ni registrar `stream_key` en logs.
5. **Verificación obligatoria:** Pasar `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` y verificar visualmente las capturas de `--selftest-ui` antes de entregar cambios visuales.
