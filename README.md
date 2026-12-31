# ZLive Studio

**ZLive Studio** es una aplicación nativa de transmisión y grabación para **Windows 11**, escrita en Rust. Nace como una alternativa ligera y directa a herramientas como OBS Studio o Meld Studio —sin buscar reemplazarlas—, enfocada en creadores y gamers que quieren transmitir y grabar en formato horizontal (`16:9`) y vertical (`9:16`) desde un solo lugar, sin plugins ni configuraciones complejas.

## ¿Qué puedes hacer con ZLive Studio?

- **Lienzo dual (`16:9` + `9:16`):** Trabaja con vistas independientes para horizontal y vertical (en modo Doble, Solo Horizontal o Solo Vertical), con herramientas rápidas de encuadre, recorte, bordes, nitidez, texto y cámara.
- **Multistream integrado:** Transmite simultáneamente a Twitch, YouTube, Kick, TikTok o servidores RTMP/RTMPS personalizados, con reconexión automática y prueba de ancho de banda sin salir en vivo (exclusiva para Twitch).
- **Grabación local y clips rápidos (Replay Buffer):** Graba en `16:9`, `9:16` o **ambos lienzos a la vez** en archivos MP4 resistentes a cortes, usa el **Modo Eco** para reutilizar el encoder del directo y guarda clips instantáneos desde RAM.
- **Mezclador de audio por aplicación:** Aísla el audio de tu micrófono, el sistema, juegos o Discord con filtros integrados (puerta de ruido, compresor, ducking, de-esser y reducción de ruido), control de qué sale al directo (`LIVE` / `NO VOD`) y hasta 4 pistas separadas en la grabación.
- **Chat integrado y TTS:** Sigue el chat de tus directos (Twitch, YouTube y Kick) dentro de la aplicación, con opción de lectura por voz (TTS).
- **Sin conflictos con anti-cheat:** Captura juegos y ventanas de forma nativa en Windows sin inyectar DLLs ni usar hooks intrusivos.

## Requisitos del sistema

ZLive Studio está diseñado y optimizado principalmente para:

- **Sistema operativo:** Windows 11 (64-bit). *(En Windows 10 actualizado puede funcionar, pero no es el entorno principal de pruebas).*
- **Tarjeta gráfica (recomendado):** GPU **NVIDIA** compatible con **NVENC** (Direct3D 11).
- **Otras GPUs (AMD / Intel):** Incluyen soporte experimental mediante el fallback nativo de Windows (**Media Foundation H.264**), con capacidades más limitadas frente a NVENC (por ejemplo, sin HEVC ni CQP). Si el proyecto crece y recibe apoyo y feedback de la comunidad, se evaluará desarrollar soporte dedicado para AMD e Intel (el desarrollador cuenta con hardware AMD y NVIDIA RTX).
- **Software requerido para compilar:** [Rust](https://www.rust-lang.org/) (toolchain MSVC estable en Windows).

## Seguridad y privacidad

- **Claves protegidas:** El campo de `Stream Key` permanece oculto por defecto en la interfaz y **nunca se escribe en los logs** (`zlive.log`).
- **Configuración local:** Tus ajustes y claves se guardan únicamente en tu equipo (`%APPDATA%\ZLive\ZLive\config\studio.json`); evita compartir ese archivo si contiene claves activas.
- **Servidor local restringido:** El servidor MCP / OBS-WS (`zlive-mcp`) solo escucha en `127.0.0.1` (localhost) y nunca expone `stream_key` ni permite iniciar directos.
- **Conexiones cifradas:** RTMPS utiliza TLS nativo de Windows (`Schannel`) y tanto `zlive-app` como `zlive-mcp` compilan con `#![forbid(unsafe_code)]`.

## Cómo compilar y ejecutar

Abre PowerShell en la carpeta del repositorio:

```powershell
# Ejecutar en modo desarrollo
cargo run --bin zlive

# Verificar código y ejecutar pruebas
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

### Empaquetar o instalar en Windows

```powershell
# Generar compilación Release + ZIP portable (sin ventana de consola)
.\scripts\package-release.ps1

# Instalar localmente en %LOCALAPPDATA%\ZLive y crear acceso directo en Menú Inicio
.\scripts\install-local.ps1

# Desinstalar
.\scripts\install-local.ps1 -Uninstall
```

### Pruebas rápidas de hardware y UI

También puedes validar el compositor, grabación, stream y UI directamente desde PowerShell:

```powershell
.\target\release\zlive.exe --selftest          # Compositor dual + captura WGC
.\target\release\zlive.exe --selftest-record   # Grabación de prueba en MP4
.\target\release\zlive.exe --selftest-stream   # Multistream 16:9 + 9:16 + grabación Eco
.\target\release\zlive.exe --selftest-ui       # Capturas de verificación visual de la interfaz
```

## Estructura del proyecto (9 crates)

| Crate | Qué hace |
| --- | --- |
| `zlive-core` | Escenas, capas, lienzos duales (`16:9` y `9:16`), historial (Undo/Redo) y guardado de configuración. |
| `zlive-gpu` | Motor Direct3D 11, compositor HLSL dual, conversión a NV12 en VRAM, render de UI y control de FPS. |
| `zlive-capture` | Captura de pantallas/ventanas (WGC), webcams, imágenes, texto y Spout2. |
| `zlive-audio` | Captura WASAPI (48 kHz), filtros DSP, mezclador por aplicación, bus `LIVE`/`NO VOD`, TTS y codificación AAC. |
| `zlive-encode` | Codificación NVENC DX11 (con fallback Media Foundation H.264), grabación `fMP4` y Replay Buffer en RAM. |
| `zlive-stream` | Envío RTMP / RTMPS / Enhanced RTMP, multistream simultáneo y reconexión automática. |
| `zlive-chat` | Clientes de chat en vivo para Twitch, YouTube y Kick. |
| `zlive-mcp` | Servidor MCP local para inspección y control seguro de escenas, audio y clips (`#![forbid(unsafe_code)]`). |
| `zlive-app` | Aplicación de escritorio e interfaz gráfica (`#![forbid(unsafe_code)]`). |

## Dónde se guardan tus archivos

- **Configuración:** `%APPDATA%\ZLive\ZLive\config\studio.json`
- **Logs:** `%APPDATA%\ZLive\ZLive\config\logs\zlive.log`
- **Grabaciones y clips:** `Videos\ZLive\` y `Videos\ZLive\Clips\` *(configurable en Ajustes)*.

## Apoyar el proyecto

Si ZLive Studio te resulta útil, puedes apoyar su desarrollo en [Ko-fi](https://ko-fi.com/danieth). Si no puedes donar, también ayudas muchísimo siguiéndome en [Instagram](https://www.instagram.com/daniethperez/).

## Licencia

Distribuido bajo la licencia **GNU General Public License v3.0 (GPL-3.0)** — consulta el archivo [LICENSE](LICENSE) para más detalles.
