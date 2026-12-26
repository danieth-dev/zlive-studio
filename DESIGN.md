# ZLive Studio — Sistema de Diseño (Obsidian Crimson)

Documento vivo que define el lenguaje visual, la arquitectura de interfaz y los estándares de experiencia de usuario (UX) de **ZLive Studio** (Rust + `egui` + `egui_dock` + Direct3D 11).

La fuente de verdad en código de los tokens y pruebas WCAG vive en [theme.rs](crates/zlive-app/src/theme.rs) y la iconografía vectorial en [icons.rs](crates/zlive-app/src/icons.rs).

---

## 1. Filosofía de Diseño

ZLive Studio es una **consola de broadcast y grabación de alto rendimiento**, inspirada en lo mejor de **Meld Studio** (calma visual, tipografía clara, paneles limpios sin ruido) y **OBS Studio 31** (paneles acoplables/desacoplables, mezclador horizontal/vertical, control preciso en vivo).

Principios rectores:
1. **Escasez del rojo (Calm Red Scarcity):** Las superficies neutras son carbono mate estrictamente acromático (`#070709` → `#18181D`). El carmesí (`#E11D38`) y el rojo de emisión (`#F53048`) se reservan exclusivamente para estados activos, selección de lienzo/capa, tally ON-AIR/REC e identidad de marca. Nunca pintar fondos grandes, múltiples botones secundarios ni **líneas/barras rojas decorativas (ni horizontales en bordes superiores/inferiores ni rieles verticales laterales)** en ventanas, modales, pestañas, botones o filas.
2. **Cero duplicación de controles:** Cada acción tiene un único hogar lógico. Si un control vive en la barra inferior del `Lienzo`, no se repite en el `Inspector`.
3. **Español natural, sin jerga técnica ni anglicismos innecesarios:** Usar términos claros para creadores (`Fuentes`, `Multistreams`, `Imagen`, `Nitidez`, `Recorte`) en lugar de tecnicismos crudos (`CAS Off`, `Reset Crop`, `Capas / Fuentes`). Explicar detalles técnicos solo en tooltips.
4. **Cero solapamientos sobre el lienzo:** Las barras de acción, tiradores de recorte/escala y controles numéricos jamás tapan el área de video ni los tiradores inferiores de las capas.
5. **Evidencia visual comprobable:** Ningún cambio de UI se considera terminado sin pasar `cargo clippy -- -D warnings`, `cargo test --workspace` y revisar visualmente las capturas generadas por `--selftest-ui`.

---

## 2. Paleta de Colores — Obsidian Crimson

Todos los contrastes están validados por tests automáticos en `crates/zlive-app/src/theme.rs` (`wcag_aaa_primary_and_secondary_contrast`, `wcag_aa_muted_accent_and_semantic_contrast`, `obsidian_carbon_neutrality_and_crimson_identity`).

### Superficies neutras (Carbono mate)
| Token | Hex | Uso |
| :--- | :--- | :--- |
| `BG_CANVAS` | `#070709` | Fondo del escenario del lienzo y contenedores profundos |
| `BG_CARD` | `#0C0C0F` | Barras de pestañas de docks, barra inferior del lienzo, pozos |
| `BG_PANEL` | `#111114` | Paneles acoplables principales y barra superior |
| `BG_MODAL` | `#141418` | Tarjetas de modales (`Ajustes`, `Configurar multistream`) |
| `BG_ELEVATED` | `#18181D` | Filas, tarjetas internas, inputs y botones en reposo |
| `BG_ROW_SELECTED` | `#1F1518` | Fila seleccionada (carbón con matiz oxblood sutil) |
| `BG_SEGMENT_ACTIVE` | `#24242C` | Segmento activo neutro (pestañas, vista) |
| `BG_HOVER` | `#222229` | Estado hover limpio |
| `BORDER_SUBTLE` | `#222228` | Divisores finos de 1 px |
| `BORDER_STRONG` | `#34343E` | Bordes de controles y tarjetas interactivas |

### Acento e identidad (Carmesí)
| Token | Hex | Uso |
| :--- | :--- | :--- |
| `ACCENT` | `#E11D38` | Acento principal de broadcast (AA con texto blanco) |
| `ACCENT_HOVER` | `#F43F5E` | Hover de CTA carmesí |
| `ACCENT_SOFT` | `#291015` | Fondo suave de selección / badge activo |
| `ACCENT_SOFT_HOVER` | `#38141B` | Hover de fondo suave |
| `ACCENT_TEXT` | `#FF8A9A` | Texto/iconos de acento sobre `ACCENT_SOFT` (AAA) |

### Estados semánticos de broadcast
| Token | Hex | Uso |
| :--- | :--- | :--- |
| `LIVE_RED` / `LIVE_BG` | `#F53048` / `#2A0B11` | Tally ON-AIR, grabación activa, errores críticos, eliminar |
| `OK_GREEN` / `OK_BG` | `#22C55E` / `#0E2B1A` | Telemetría saludable, bus `LIVE` de audio, conexión lista |
| `WARN_AMBER` / `WARN_BG` | `#F59E0B` / `#2E200A` | Picos de audio, modo recorte (`Alt`), reconexión RTMP |
| `GAME_CYAN` | `#38BDF8` | `Modo Juego`, estado `Conectando...` |

### Tipografía (WCAG verificado)
- **Familias:** `Segoe UI` (regular), `Segoe UI Semibold` (`theme::semibold`), `Cascadia Mono` / `Consolas` (`theme::mono` para números, FPS, dB, px, bitrates y ratios `16:9` / `9:16`).
- **Jerarquía de texto:**
  - `TEXT_PRIMARY` `#F4F4F6` (AAA sobre `BG_PANEL` y `BG_ELEVATED`)
  - `TEXT_SECONDARY` `#A4A4B2` (AAA sobre `BG_PANEL`)
  - `TEXT_MUTED` `#7C7C8C` (AA ≥ 4.5:1 sobre `BG_PANEL`)

---

## 3. Arquitectura de Paneles y Ergonomía

### Reglas de `egui_dock`
- **Tilling plano sin "carpetitas":** Todos los paneles comparten el mismo plano `BG_PANEL` dividido únicamente por líneas hairline de `1 px` (`BORDER_SUBTLE`), sin contornos de pestaña ni bordes dobles, manteniendo arrastre, redimensionado y desacoplamiento completos.
- **Listas silenciosas sin "cajas dentro de cajas":** Las filas de `Escenas`, `Fuentes` y `Multistream` son transparentes y sin borde en reposo; solo muestran fondo al seleccionar o en hover.
- **Una sola `×` por pestaña:** `.show_leaf_close_all_buttons(false)` obligatorio para evitar dobles botones de cierre.
- **Sin encabezados redundantes:** Si la pestaña del dock ya dice `Escenas`, `Fuentes` o `Multistreams`, no repetir un título grande idéntico dentro del panel; usar una mini-barra contextual con contador + botón de acción (`+ Nueva`, `+ Fuente`, `+ Añadir`).
- **Bloqueo de diseño:** Botón `Libre / Bloqueado` en la barra superior y menú `Paneles` con `Restablecer diseño`.

### Responsabilidad única por panel
| Panel | Responsabilidad |
| :--- | :--- |
| **Escenas** | Lista de escenas, creación/duplicado/renombrado y selector de transición (`Fade`, duración). |
| **Fuentes** | Capas de la escena activa, orden Z, visibilidad, bloqueo y `+ Fuente`. |
| **Lienzo** | Previsualización `16:9` / `9:16` (o `Doble`), manipulación directa (mover/escalar/`Alt+tirador` recorte) y **barra inferior dedicada** con acciones rápidas (`Ajustar`, `Rellenar`, `Centrar`, `Copiar a 9:16` solo en vista Doble) + `X / Y / W / H` arrastrables con `Ctrl+Z` agrupado. Se adapta automáticamente a 2 filas si el panel es estrecho (`< 760 px` en Doble / `< 660 px` en vista simple). |
| **Inspector** | Exclusivamente 2 pestañas: **`Imagen`** (Nitidez con tooltip CAS, Esquinas, Borde, Sombra, Opacidad, Contraste, Saturación, Brillo) y **`Recorte`** (Izquierda, Derecha, Arriba, Abajo). |
| **Mezclador de Audio** | Faders de precisión con marca `0 dB`, bus `LIVE`, pistas de grabación `1–4`, captura por app WASAPI y alternancia Horizontal/Vertical estilo OBS 31. |
| **Multistream** | 3 plataformas por defecto (`Twitch 16:9`, `YouTube 16:9`, `TikTok 9:16`) con iconos vectoriales reales de cada marca, menú `+ Añadir` para cualquier plataforma (Twitch, YouTube, Kick, TikTok, Instagram, RTMP Personalizado) y eliminación libre de cualquier canal desde su modal. |
| **Controles** | CTAs principales (`Iniciar Directo` / `Grabar`), acceso rápido a carpeta de grabaciones y resumen de estado de hardware/audio/grabación. |

---

## 4. Iconografía y Sliders

- **Iconos vectoriales propios:** Usar siempre `icons::paint_icon` (`IconKind`) en lugar de emojis o caracteres Unicode inconsistentes.
- **Sliders con etiquetas en español:** Reservar al menos `126 px` para valor numérico + etiqueta (`let sw = (ui.available_width() - 126.0).max(66.0);`) para evitar recortes en palabras como `Contraste` o `Saturación` a `1600×900`.
- **Undo/Redo continuo:** Todo `DragValue` o `Slider` debe usar transacciones de `UndoStack` (`begin_transaction` / `commit_transaction`) para que un arrastre completo equivalga a un único `Ctrl+Z`.

---

## 5. Checklist de Verificación Visual

Antes de cerrar cualquier cambio en la interfaz:
1. `cargo clippy --workspace --all-targets -- -D warnings` → **0 warnings**.
2. `cargo test --workspace` → todos los tests en verde (incluidos los tests WCAG en `theme.rs` y los 9 tests de UI en `studio_ui.rs`).
3. Ejecutar `--selftest-ui --out-dir <dir>` con `Start-Process -Wait` y revisar visualmente las capturas PNG generadas (`proof_1` a `proof_5`) buscando:
   - Texto recortado o solapado.
   - Dobles bordes, dobles `×` o exceso de rojo.
   - Espaciado inconsistente o desalineación vertical en barras horizontales.
