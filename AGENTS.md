# ZLive Studio

## Mapa del workspace
- `crates/zlive-core`: modelo de escenas/capas, lienzos duales (`16:9` / `9:16`), undo/redo y persistencia (`studio.json`).
- `crates/zlive-gpu`: Direct3D 11, compositor HLSL, conversión BGRA→NV12, `egui_painter` y frame pacer.
- `crates/zlive-capture`: captura WGC zero-copy, enumeración de ventanas/monitores, webcam, imagen y texto.
- `crates/zlive-audio`: WASAPI 48 kHz, DSP, mezclador, bus `LIVE` y AAC-LC.
- `crates/zlive-encode`: NVENC DX11, fallback Media Foundation, muxer `fMP4` y replay.
- `crates/zlive-stream`: RTMP/RTMPS/Enhanced RTMP, multistream y `mock_server`.
- `crates/zlive-mcp`: servidor MCP local (`McpStateSnapshot`, acciones seguras de escenas/audio/replay y logs; `#![forbid(unsafe_code)]`, sin `stream_key`).
- `crates/zlive-app`: binario desktop y UI (`main.rs`, `engine.rs`, `engine_outputs.rs`, `studio_ui/`, `canvas_view.rs`, `dock.rs`, `theme.rs`).

## Comandos
- Iteración rápida (preferida): `cargo check -p <crate>` y `cargo test -p <crate> <filtro>`
- Verificación de cierre: `cargo clippy --workspace --all-targets -- -D warnings` y `cargo test --workspace`
- Selftests hardware/UI (solo si el cambio toca compositor/grabación/stream/UI): `--selftest`, `--selftest-record`, `--selftest-stream`, `--selftest-ui`
- No correr `cargo build --release`, `scripts/package-release.ps1` ni `scripts/install-local.ps1` salvo orden explícita (el perfil release usa LTO y es lento).

## Restricciones no obvias
- `zlive-app` usa `#![forbid(unsafe_code)]`: cualquier código `unsafe`, Win32 o D3D11 va en los crates inferiores, nunca en `zlive-app`.
- Pipeline Windows 11 nativo: WGC zero-copy + D3D11 + NVENC DX11. Cero CUDA y cero hooks anti-cheat/inyección DLL.
- Nunca borrar `%APPDATA%\ZLive\ZLive\config\studio.json` ni imprimir/loguear `stream_key`.
- Para cambios de UI en `zlive-app`: seguir `.agents/rules/zlive-design.md` y consultar `DESIGN.md` solo por la sección afectada (usar la skill `zlive-design` en cambios visuales grandes).
- Hot paths (audio / compositor 60 Hz): cero locks bloqueantes ni allocs en el loop (usar snapshots `Arc` inmutables o SPSC lock-free).
- FFI Win32 e hilos: todo handle/mutex en wrapper RAII con `Drop`; todo `thread::spawn` con `JoinHandle` unido en `Drop` (sin polling con `thread::sleep`).
