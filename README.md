# ZLive Studio v0.1.0

Suite nativa de **streaming multistream (`16:9` + `9:16`) y grabación `fMP4` multipista** para Windows 11, escrita en Rust con pipeline **Direct3D 11 Zero-Copy + NVENC DX11** (sin CUDA) y **0% hooks anti-cheat** mediante Windows Graphics Capture (WGC).

## Arquitectura del workspace (7 crates)

| Crate | Rol |
| --- | --- |
| `zlive-core` | Modelo de escenas/capas, lienzos duales (`1920×1080` y `1080×1920`), Undo/Redo, persistencia atómica y rutas de logs (`%APPDATA%\ZLive\ZLive`). |
| `zlive-gpu` | Contexto Direct3D 11 compartido, compositor HLSL dual (esquinas, bordes, sombra, nitidez CAS, color grade, cross-fade), conversión BGRA→NV12 en VRAM, painter `egui`, `HighResFramePacer` y helpers Win32 (`AttachConsole`, instancia única). |
| `zlive-capture` | Enumeración de monitores/ventanas, captura zero-copy WGC y overlays de imagen PNG/JPG/WEBP. |
| `zlive-audio` | Captura WASAPI 48 kHz (micrófono, audio del sistema y loopback por aplicación), mezclador en tiempo real, bus de directo independiente (`LIVE`) y codificador AAC-LC (hasta 4 pistas MP4). |
| `zlive-encode` | Codificador hardware NVENC DX11 (H.264 CBR / HEVC CQP) con fallback Media Foundation H.264 y muxer `fMP4` resistente a cortes (`moof`/`mdat` + índice `mfra`). |
| `zlive-stream` | Cliente RTMP 1.0 / RTMPS (Schannel nativo de Windows) y Enhanced RTMP HEVC (`hvc1`), fan-out multistream zero-copy, control de congestión GOP-aware, reconexión exponencial (`1s → 30s`), prueba de conexión y servidor mock local. |
| `zlive-app` | Aplicación de escritorio (`#![forbid(unsafe_code)]`), consola Obsidian Broadcast 2.0, ícono nativo `.ico`, logs rotativos (`5 MiB`), memoria de ventana y confirmación al cerrar en vivo/grabando. |

## Compilar y ejecutar

```powershell
# Ejecutar en desarrollo
cargo run --bin zlive

# Verificar código y tests
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Empaquetar Release + Portable ZIP (sin ventana de consola)
.\scripts\package-release.ps1

# Instalar localmente en %LOCALAPPDATA%\ZLive + acceso directo en Menú Inicio
.\scripts\install-local.ps1
# (Desinstalar: .\scripts\install-local.ps1 -Uninstall)
```

## Pruebas hardware (Selftests)

Incluso en el binario Release (`windows_subsystem = "windows"`), puedes ejecutar los diagnósticos desde PowerShell:

```powershell
.\target\release\zlive.exe --selftest          # Compositor dual HLSL + WGC + RAM
.\target\release\zlive.exe --selftest-record   # Grabación real HEVC CQP fMP4 (2.6s)
.\target\release\zlive.exe --selftest-stream   # Multistream 16:9 + 9:16 + reconexión + grabación Eco
```

## Uso con Twitch, YouTube y Kick

1. Haz clic en el nombre del destino en el panel **DESTINOS**.
2. Introduce tu **Stream Key** (usa **Mostrar/Ocultar** para verificarla; ZLive nunca escribe claves en los logs).
3. En **Twitch**, puedes activar **Modo prueba de ancho de banda (`?bandwidthtest=true`)** para validar tu conexión y bitrate reales contra la ingesta de Twitch sin salir público ni notificar seguidores.
4. Pulsa **Probar conexión** para validar TCP/TLS, handshake RTMP y `publish` y ver la latencia en milisegundos.
5. En el **Mezclador de Audio**, usa el botón **LIVE** en cada canal para decidir qué audio sale al directo (puedes excluir música con copyright mientras sigue grabándose en tu pista MP4 separada).

## Ubicación de archivos

- **Configuración:** `%APPDATA%\ZLive\ZLive\config\studio.json`
- **Logs rotativos:** `%APPDATA%\ZLive\ZLive\config\logs\zlive.log` (accesible desde *Ajustes → Abrir carpeta de logs*)
- **Grabaciones:** `Videos\ZLive\` (configurable en *Ajustes*)
