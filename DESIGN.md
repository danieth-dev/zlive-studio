# ZLive Studio — Sistema de Diseño (Obsidian Crimson)

Documento vivo que define el lenguaje visual, la arquitectura de interfaz y los estándares de experiencia de usuario (UX) de **ZLive Studio** (Rust + `egui` + `egui_dock` + Direct3D 11).

La fuente de verdad en código de los tokens y pruebas WCAG vive en [theme.rs](crates/zlive-app/src/theme.rs) y la iconografía vectorial en [icons.rs](crates/zlive-app/src/icons.rs).

---

## 1. Filosofía de Diseño

ZLive Studio es una **consola de broadcast y grabación de alto rendimiento**, inspirada en lo mejor de **Meld Studio** (calma visual, tipografía clara, paneles limpios sin ruido) y **OBS Studio 31** (paneles acoplables/desacoplables, mezclador horizontal/vertical, control preciso en vivo).

Principios rectores:
1. **Escasez del rojo (Calm Red Scarcity):** Las superficies neutras son carbono mate estrictamente acromático (`#070709` → `#18181D`). El carmesí (`#E11D38`) y el rojo de emisión (`#F53048`) se reservan exclusivamente para estados activos, selección de lienzo/capa, tally ON-AIR/REC e identidad de marca. La identidad de marca sigue sus propias reglas (§6). Nunca pintar fondos grandes, múltiples botones secundarios ni **líneas/barras rojas decorativas (ni horizontales en bordes superiores/inferiores ni rieles verticales laterales)** en ventanas, modales, pestañas, botones o filas.
2. **Cero duplicación de controles:** Cada acción tiene un único hogar lógico. Si un control vive en el `Lienzo`, no se repite en el `Inspector`.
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
| `BG_CARD` | `#0C0C0F` | Barras de pestañas de docks, pozos |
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
Estas familias son las de la **interfaz**. Jost y Sofia Sans Extra Condensed se usan solo en materiales de marca (ver §6).

- **Familias:** `Segoe UI` (regular), `Segoe UI Semibold` (`theme::semibold`), `Cascadia Mono` / `Consolas` (`theme::mono` para números, FPS, dB, px, bitrates y ratios `16:9` / `9:16`).
- **Jerarquía de texto:**
  - `TEXT_PRIMARY` `#F4F4F6` (AAA sobre `BG_PANEL` y `BG_ELEVATED`)
  - `TEXT_SECONDARY` `#A4A4B2` (AAA sobre `BG_PANEL`)
  - `TEXT_MUTED` `#7C7C8C` (AA ≥ 4.5:1 sobre `BG_PANEL`)

---

## 3. Arquitectura de Paneles y Ergonomía

### Reglas de `egui_dock`
- **Tarjetas de dock redondeadas y con aire:** Margen exterior de `12×10 px`, separación de `6 px` (`BG_CANVAS`) entre paneles (con resaltado carmesí al arrastrar) y esquinas redondeadas limpias de `8 px` en cada panel (`tab_bar` superior `nw/ne: 8`, `tab_body` inferior `sw/se: 8`), manteniendo arrastre, redimensionado y desacoplamiento completos.
- **Listas silenciosas sin "cajas dentro de cajas":** Las filas de `Escenas`, `Fuentes` y `Multistream` son transparentes y sin borde en reposo; solo muestran fondo al seleccionar o en hover.
- **Acoplamiento limpio estilo OBS (`OverlayType::HighlightedAreas`):** Al arrastrar un panel se muestra únicamente el rectángulo translúcido en la zona destino (mitad o pestaña) sin el overlay de 5 botones centrales.
- **Una sola `×` unificada:** `.show_leaf_close_all_buttons(false)` y botón `×` limpio (`TEXT_MUTED` en reposo, `LIVE_RED` sobre `LIVE_BG` en hover) tanto en pestañas del dock como en ítems de listas y canales de audio.
- **Renombrado inline por doble clic:** Sin iconos de lápiz; doble clic sobre el nombre en `Escenas`, `Fuentes` y canales de `Mezclador de Audio`, con guardado automático, check verde temporal (`1.5 s`), cancelación con `Escape` y resaltado difuminado sin bordes (`ACCENT_SOFT` + `Stroke::NONE` + `egui::Frame::NONE`).
- **Sin encabezados redundantes:** Si la pestaña del dock ya dice `Escenas`, `Fuentes` o `Multistreams`, no repetir un título grande idéntico dentro del panel; usar una mini-barra contextual compacta con botones de solo icono `+` (sin texto `+ Nueva`, `+ Fuente`, `+ Añadir`, `+ App WASAPI`) y badges vectoriales de orientación (`CanvasHorizontal` / `CanvasVertical` sin texto `16:9`/`9:16`).
- **Márgenes y centrado de estudio:** Barra superior flotante (`60 px` totales, margen exterior `10 px` izq/der, `8 px` arriba, `4 px` abajo, sin línea separadora) en rectángulo redondeado (`CornerRadius::same(12)`, `BG_PANEL`, `Stroke::NONE`, `Margin::symmetric(14, 7)`) con selector de vista centrado (`Doble | Horizontal | Vertical`); cada modo conserva su propio layout de paneles en memoria ($O(1)$ al cambiar) y en `studio.json` (`dock_layout` para `Doble` con 2 filas, `horizontal_dock_layout` para `Horizontal` con `Lienzo` superior al 59% y 5 paneles en fila inferior, y `vertical_dock_layout` para `Vertical` en 3 columnas con `Lienzo` a altura completa a la derecha); barra lateral derecha (`zlive_right_rail` de `56 px` totales y cajón desplegable `zlive_right_sidebar_drawer`) con el mismo lenguaje flotante (`CornerRadius::same(12)`, `BG_PANEL`, `Stroke::NONE`, sin línea separadora); margen exterior del área de docks de `10×8 px` (`main_surface_border_rounding = 8 px`), pestañas de `36 px` (`14×6 px`), cuerpo de paneles con `18×14 px` de aire interno, `32×24 px` alrededor del `Lienzo` y barras de scroll fijas y discretas de `3 px` (sin expansión blanca en hover; ocultas en el rack compacto de FX).
- **Bloqueo de diseño y tamaños mínimos por panel (`clamp_dock_splits`):** Botón `Libre / Bloqueado` en la barra superior y menú `Paneles` con `Restablecer diseño`. Todos los divisores horizontales y verticales se limitan recursivamente según el tamaño mínimo legible de cada panel (`Escenas` 210×196, `Fuentes` 210×200, `Lienzo` 420×260, `Inspector` 260×240, `Mezclador de Audio` 380×330, `Multistream` 250×240, `Controles` 270×240, y máximo `44%` de alto para la fila inferior), impidiendo que ningún panel se comprima o solape sus controles.
- **Presupuesto explícito de altura en tarjetas acotadas:** Todo control vertical nuevo añadido a una tarjeta de altura fija/acotada (como `Fuente ▾` en la tira de consola vertical) debe descontarse de su constante de presupuesto (`VERTICAL_STRIP_OVERHEAD_H`) y verificarse con aserción de límites (`strip_rect.bottom() <= pane_rect.bottom()`) en `ui_tests`.
- **Escalas numéricas adaptativas y bloqueo de tipo en `Fuente ▾`:** Las escalas verticales (como el VU meter) adaptan su densidad de marcas a la altura disponible (`>= 11 px` por etiqueta), y el selector `Fuente ▾` de un canal existente muestra únicamente las fuentes de su propio `AudioSourceKind` sin permitir cambiar de categoría.

### Responsabilidad única por panel
| Panel | Responsabilidad |
| :--- | :--- |
| **Escenas** | Lista de escenas con reordenamiento drag & drop (`Grip`), creación con botón compacto `+`, duplicado/renombrado, eliminación con toast «Deshacer» y selector de transición (`Fade`/`Corte`, duración). |
| **Fuentes** | Capas de la escena activa con reordenamiento drag & drop (`Grip`), visibilidad, bloqueo, indicador ámbar de «Sin señal» cuando una fuente visible pierde textura, badge vectorial del lienzo activo (`CanvasHorizontal` / `CanvasVertical`) y botón compacto `+` con popover flotante estilo Meld (incluyendo **Grupo de apps** con submenú nativo `>` de selección múltiple). |
| **Lienzo** | Previsualización `16:9` / `9:16` (o `Doble`) a altura completa con manipulación directa (mover/escalar/`Alt+tirador` recorte), zoom (`Ctrl+rueda`), pan (`Espacio` o botón central) con píldora discreta de restablecimiento (`Ctrl+0`), `Escape` para deseleccionar y menú contextual completo en español. |
| **Inspector** | Cajón lateral contextual a la derecha del `Lienzo` (cerrado en reposo para maximizar la vista `16:9 + 9:16`). Se abre con **doble clic en una capa del lienzo**, el botón de ajustes en `Fuentes`, clic derecho → `Propiedades`, `Ctrl+I` o desde `Paneles`. Sin fijar flota sobre el borde derecho (se cierra con `×`, `Esc` o al deseleccionar); con **Fijar** (`Pin`) reserva su ancho a la derecha del `Lienzo` y persiste entre sesiones. Vista única vertical sin pestañas: **Transformación**, **Marco y opacidad**, **Color y nitidez** (plegado por defecto), **Recorte por borde** y propiedades contextuales (Texto/Cámara/Ventana/Spout2/Grupo de apps). |
| **Notificaciones (Toasts)** | Píldoras flotantes Obsidian Crimson en esquina superior derecha con auto-expiración (`3.5–4.5 s`), botón `×` y botón directo «Deshacer» tras borrar escenas/fuentes; visibles siempre incluso en directo o grabación. |
| **Mezclador de Audio** | Faders de precisión con marca `0 dB` y perilla con ranura central, bus `LIVE`, pistas de grabación `1–4`, exclusión de pista VOD de Twitch (`NO VOD` en el canal y toggle en `Editar` con envío Enhanced RTMP multitrack `mp4a` track 1), botón `×` para quitar cualquier canal (incluidos Micrófono y Audio del sistema), reordenamiento drag & drop desde el agarre `Grip` en vista horizontal y vertical, botón compacto `+` con popover flotante estilo Meld (`App WASAPI`, `Micrófono`, `Audio del sistema`), y **tira de consola vertical estilo Meld** (rack superior de FX con altura fija `38 px` + scroll interno y `+` centrado con popover *Añadir efecto*, cuerpo de 3 columnas `[VU con escala dB | dB + Fader | Editar / NO VOD / CUE / ON/MUTE]`, y fila inferior `LIVE 1 2 3 4`). |
| **Multistream** | 3 plataformas por defecto (`Twitch`, `YouTube`, `TikTok`) con iconos vectoriales reales de cada marca, badge vectorial de orientación (`CanvasHorizontal` / `CanvasVertical`), botón compacto `+` con popover flotante estilo Meld para añadir cualquier plataforma (Twitch, YouTube, Kick, TikTok, Instagram, RTMP Personalizado), **Hot-Swap en vivo** (añadir, activar/desactivar, editar URL/clave/lienzo con `Aplicar en vivo`, eliminar y botón `↻` de reconexión inmediata por destino sin cortar las demás plataformas activas, inicializando el encoder NVENC `16:9`/`9:16` bajo demanda) y eliminación libre de cualquier canal desde su popover. |
| **Controles** | CTAs principales (`Iniciar Directo` / `Grabar`), acceso rápido a carpeta de grabaciones y resumen de estado de hardware/audio/grabación. |

---

## 4. Iconografía y Sliders

- **Iconos vectoriales propios:** Usar siempre `icons::paint_icon` (`IconKind`) en lugar de emojis o caracteres Unicode inconsistentes.
- **Sliders con etiquetas en español:** Reservar al menos `126 px` para valor numérico + etiqueta (`let sw = (ui.available_width() - 126.0).max(66.0);`) para evitar recortes en palabras como `Contraste` o `Saturación` a `1600×900`.
- **Undo/Redo continuo:** Todo `DragValue` o `Slider` debe usar transacciones de `UndoStack` (`begin_transaction` / `commit_transaction`) para que un arrastre completo equivalga a un único `Ctrl+Z`.
- **Popover flotante estilo Meld (*Floating Drill-down Popover*):** Superficie `BG_MODAL` con borde `BORDER_STRONG`, radio `10 px`, sombra suave, filas descriptivas (`icono + título semibold + descripción breve`), subvistas en línea con `←`, cierre con `Esc` o clic fuera (preservando `ComboBox` abiertos) y **orientación intuitiva mediante `smart_popover_placement`** desde el `Rect` exacto de cada botón disparador: abre **debajo** del control (`trigger.bottom() + 6.0`) siempre que haya espacio, limitando el `max_height` de la `ScrollArea` a `avail_below`, y solo salta hacia arriba si el contenido no cabe, y alinea su borde al lado del disparador (`prefer_right = true` para botones en la esquina derecha del panel, `prefer_right = false` para controles a la izquierda) sin invadir paneles vecinos ni salirse de pantalla. En subvistas de selección múltiple (como **Grupo de apps**), usar filas de altura cómoda (`≥ 32 px`) con *checkbox* visible, título legible primero (saneando selectores de variación Unicode) y `.exe` como texto secundario atenuado, microetiqueta clara para entrada manual de apps cerradas, y CTA centrado neutro en estado vacío reservando el relleno `ACCENT` solo cuando exista al menos un elemento seleccionado.
- **Tarjetas de ancho completo en modales:** Toda tarjeta interna (`egui::Frame`) dentro de un modal debe fijar `ui.set_min_width(card_inner_w)` para alinearse de extremo a extremo con el resto de controles del modal.

---

## 5. Checklist de Verificación Visual

Antes de cerrar cualquier cambio en la interfaz:
1. `cargo clippy --workspace --all-targets -- -D warnings` → **0 warnings**.
2. `cargo test --workspace` → todos los tests en verde (incluidos los tests WCAG en `theme.rs`, migración de layouts en `dock.rs` y los tests de UI en `studio_ui`).
3. Ejecutar `--selftest-ui --out-dir <dir>` con `Start-Process -Wait` y revisar visualmente las capturas PNG generadas (`proof_1` a `proof_6`) buscando:
   - Texto recortado o solapado.
   - Dobles bordes, dobles `×` o exceso de rojo.
   - Espaciado inconsistente o desalineación vertical en barras horizontales.

---

## 6. Marca

Los archivos del kit de marca son la fuente de verdad: no redibujar, recolorear ni recomponer el logo o el icono a mano.

### Logotipo
- **ZLive** es un dibujo a medida (no es una fuente): trazo redondeado, `L` con inclinación suave que sigue a la `Z` y punto de grabación sobre la `i`.
- **STUDIO** usa Sofia Sans Extra Condensed. Los títulos de materiales de marca usan Jost.

### Composiciones
| Composición | Uso |
| :--- | :--- |
| Horizontal (icono + logotipo) | Principal: web, README, `Acerca de` |
| Apilada | Portadas y espacios cuadrados |
| Solo letras | Donde el icono ya está presente o no cabe |
| Compacta (sin `STUDIO`) | Por debajo de `48 px` de alto |
| Icono solo | Ejecutable, barra de tareas, avatar |

### Icono
- **16 a 32 px:** dibujo de trazo grueso con borde carmesí (`zlive-icono-16-32px`).
- **48 px o más:** dibujo ajustado, plano y sin borde carmesí (`zlive-icono`).
- `zlive-app-icon.ico` ya combina ambos.
- El borde carmesí del icono pequeño es identidad de marca, no una línea decorativa de interfaz.

### Color
| Elemento | Fondo oscuro | Fondo claro |
| :--- | :--- | :--- |
| `ZLive` | `#F4F4F6` | `#111114` |
| `STUDIO` | `#A4A4B2` (`TEXT_SECONDARY`) | `#45454F` |
| Punto de grabación | `#F53048` | `#E11D38` |

Los colores de fondo claro son solo de marca; no se añaden a `theme.rs`. También hay versiones en un solo color (blanco y negro).

### Reglas de uso
- Un solo punto rojo por composición: con el icono, el punto de la `i` va en el color de las letras.
- Dejar libre alrededor, como mínimo, el ancho de un trazo y medio.
- No estirar, girar ni cambiar la inclinación de la `L`.
- No añadir sombras, contornos ni degradados a las letras.
