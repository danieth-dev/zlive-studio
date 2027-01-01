---
description: ZLive Studio Obsidian Crimson UI/UX & visual verification rules for crates/zlive-app
---

# ZLive Studio — Reglas de Diseño UI/UX

Al modificar cualquier parte de la interfaz de ZLive Studio (`crates/zlive-app/src/`):

1. **Sistema de diseño:** Respetar estrictamente la paleta **Obsidian Crimson** en `crates/zlive-app/src/theme.rs` y la especificación en `DESIGN.md`. No introducir colores hardcodeados fuera de `theme.rs`, no saturar la interfaz de rojo y **nunca dibujar líneas/barras rojas decorativas (ni horizontales ni rieles verticales)** en ventanas, modales, paneles, pestañas, botones o filas.
2. **Cero duplicación:** El `Lienzo` (`canvas_view.rs`) muestra la previsualización y manipulación directa a altura completa (sin barra inferior); el `Inspector` (`studio_ui/inspector.rs`) es un cajón lateral contextual (superpuesto por defecto o fijable con `Pin`; se abre con doble clic en capa del lienzo, botón en `Fuentes`, clic derecho `Propiedades` o `Ctrl+I`) que agrupa en una vista vertical única sin pestañas **Transformación** (`X / Y / W / H`, `Ajustar`, `Rellenar`, `Centrar`, `Copiar estilo`), **Marco y opacidad**, **Color y nitidez** (plegado por defecto), **Recorte por borde** y propiedades contextuales (`Texto`/`Cámara`).
3. **Español natural sin jerga:** Toda etiqueta visible debe estar en español claro (sin anglicismos ni tecnicismos crudos como `CAS Off` o `Reset Crop`; los detalles técnicos van en tooltips).
4. **Iconos y docks:** Usar `icons::paint_icon` y `icons::paint_platform_icon` en vez de emojis o barras de color, mantener una sola `×` por pestaña de dock y nunca borrar `%APPDATA%\ZLive\ZLive\config\studio.json` ni registrar `stream_key` en logs.
5. **Popovers y submenús:** Todo popover anclado a un botón o selector debe abrir **debajo** del control (`trigger.bottom() + 6.0`, usando `smart_popover_placement`) siempre que haya espacio en pantalla, sin tapar el botón disparador ni controles vecinos de la misma barra. Si tiene submenús o listas con scroll, calcular `est_h` según la vista activa y ajustar el `max_height` de la `ScrollArea` al espacio disponible debajo (`avail_below`) en vez de usar `Align2::*_BOTTOM` con alturas sobreestimadas (que dejan popovers cortos flotando muy abajo) o forzar el salto hacia arriba cuando el contenido cabe debajo.
6. **Verificación obligatoria:** Durante iteración usar `-p zlive-app` (`cargo check -p zlive-app` / `cargo test -p zlive-app`); al cierre final pasar `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` y verificar visualmente las capturas de `--selftest-ui` antes de entregar cambios visuales.
7. **Marca:** Usar solo los archivos del kit de marca para el logo y el icono, según la sección `6. Marca` de `DESIGN.md`; no redibujarlos ni recolorearlos. Jost y Sofia Sans no se usan en la interfaz.
