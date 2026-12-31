#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
#![forbid(unsafe_code)]

pub mod obs_ws;

pub use obs_ws::ObsWsServerHandle;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tracing::{debug, info, warn};

/// Read-only snapshot of ZLive Studio state exposed to local MCP clients.
/// Never includes `stream_key` or credentials.
#[derive(Debug, Clone, Default, Serialize)]
pub struct McpStateSnapshot {
    pub telemetry: McpTelemetry,
    pub active_scene_id: String,
    pub scenes: Vec<McpScene>,
    pub audio_channels: Vec<McpAudioChannel>,
    pub audio_apps: Vec<McpAudioApp>,
    #[serde(skip)]
    pub logs_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct McpTelemetry {
    pub compositor_fps: f32,
    pub gpu_frame_ms: f32,
    pub process_ram_mb: f32,
    pub active_nvenc_sessions: u32,
    pub stream_kbps: u32,
    pub record_kbps: u32,
    pub dropped_frames: u64,
    pub gpu_name: String,
    pub gpu_vram_mb: u64,
    pub recording_active: bool,
    pub replay_active: bool,
    pub stream_active: bool,
    pub game_mode: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct McpScene {
    pub id: String,
    pub name: String,
    pub layers: Vec<McpLayer>,
}

#[derive(Debug, Clone, Serialize)]
pub struct McpLayer {
    pub id: String,
    pub name: String,
    pub horizontal_visible: bool,
    pub vertical_visible: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct McpAudioChannel {
    pub id: String,
    pub name: String,
    pub gain_db: f32,
    pub muted: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct McpAudioApp {
    pub display_name: String,
    pub exe_name: String,
    pub has_audio_session: bool,
}

/// Safe control commands dispatched from MCP tools to `ZLiveApp` on the main loop.
/// Intentionally excludes starting/stopping live streams or reading stream keys.
#[derive(Debug, Clone)]
pub enum McpAction {
    SwitchScene {
        scene_id_or_name: String,
    },
    SetLayerVisibility {
        layer_id: String,
        visible: bool,
    },
    TriggerFade {
        duration_ms: Option<u32>,
    },
    SaveReplayClip,
    SetGameMode {
        enabled: bool,
    },
    SetAudioChannel {
        channel_id_or_name: String,
        muted: Option<bool>,
        gain_db: Option<f32>,
    },
    RefreshAudioApps,
    SpeakTts {
        text: String,
        voice_id: Option<String>,
        rate: Option<f32>,
    },
    SkipTts,
}

pub struct McpServerHandle {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl McpServerHandle {
    /// Starts an embedded Streamable HTTP MCP server bound strictly to `127.0.0.1:<port>`.
    pub fn start(
        port: u16,
        state: Arc<RwLock<McpStateSnapshot>>,
        action_tx: mpsc::Sender<McpAction>,
    ) -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", port))
            .with_context(|| format!("Failed to bind local MCP server on 127.0.0.1:{port}"))?;
        listener
            .set_nonblocking(true)
            .context("Failed setting MCP TcpListener non-blocking")?;
        let addr = listener.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);

        let join = thread::Builder::new()
            .name("zlive-mcp".to_string())
            .spawn(move || {
                info!("Local MCP server listening on http://{addr}/mcp");
                accept_loop(listener, state, action_tx, stop_bg);
                info!("Local MCP server stopped");
            })
            .context("Failed spawning zlive-mcp thread")?;

        Ok(Self {
            addr,
            stop,
            join: Some(join),
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }
}

impl Drop for McpServerHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn accept_loop(
    listener: TcpListener,
    state: Arc<RwLock<McpStateSnapshot>>,
    action_tx: mpsc::Sender<McpAction>,
    stop: Arc<AtomicBool>,
) {
    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _peer)) => {
                if let Err(err) = handle_connection(stream, &state, &action_tx) {
                    debug!("MCP HTTP connection error: {err:#}");
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(40));
            }
            Err(err) => {
                warn!("MCP accept error: {err}");
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

fn handle_connection(
    mut stream: TcpStream,
    state: &Arc<RwLock<McpStateSnapshot>>,
    action_tx: &mpsc::Sender<McpAction>,
) -> Result<()> {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));

    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }

    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");

    let mut content_length: usize = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, val)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
        {
            content_length = val.trim().parse().unwrap_or(0);
        }
    }

    // Cap body size at 1 MB to keep local server bounded.
    if content_length > 1024 * 1024 {
        write_http_response(&mut stream, "413 Payload Too Large", "application/json", b"{\"error\":\"body too large\"}")?;
        return Ok(());
    }

    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body)?;
    }

    match (method, path) {
        ("GET", "/health") => {
            let payload = serde_json::to_vec(&json!({
                "status": "ok",
                "server": "zlive-mcp",
            }))?;
            write_http_response(&mut stream, "200 OK", "application/json", &payload)?;
        }
        ("POST", "/mcp") => {
            let req: JsonRpcRequest = match serde_json::from_slice(&body) {
                Ok(r) => r,
                Err(err) => {
                    let resp = JsonRpcResponse::error(
                        Value::Null,
                        -32700,
                        format!("Parse error: {err}"),
                    );
                    let bytes = serde_json::to_vec(&resp)?;
                    write_http_response(&mut stream, "400 Bad Request", "application/json", &bytes)?;
                    return Ok(());
                }
            };
            if let Some(resp) = dispatch_rpc(req, state, action_tx) {
                let bytes = serde_json::to_vec(&resp)?;
                write_http_response(&mut stream, "200 OK", "application/json", &bytes)?;
            } else {
                write_http_response(&mut stream, "202 Accepted", "application/json", b"")?;
            }
        }
        (_, "/mcp") | (_, "/health") => {
            write_http_response(
                &mut stream,
                "405 Method Not Allowed",
                "application/json",
                b"{\"error\":\"method not allowed\"}",
            )?;
        }
        _ => {
            write_http_response(
                &mut stream,
                "404 Not Found",
                "application/json",
                b"{\"error\":\"not found\"}",
            )?;
        }
    }

    Ok(())
}

fn write_http_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> Result<()> {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    if !body.is_empty() {
        stream.write_all(body)?;
    }
    stream.flush()?;
    Ok(())
}

#[derive(Debug, Deserialize)]
struct JsonRpcRequest {
    #[allow(dead_code)]
    jsonrpc: Option<String>,
    #[serde(default)]
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Debug, Serialize)]
struct JsonRpcResponse {
    jsonrpc: &'static str,
    id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<JsonRpcError>,
}

#[derive(Debug, Serialize)]
struct JsonRpcError {
    code: i32,
    message: String,
}

impl JsonRpcResponse {
    fn ok(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            result: Some(result),
            error: None,
        }
    }

    fn error(id: Value, code: i32, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            result: None,
            error: Some(JsonRpcError {
                code,
                message: message.into(),
            }),
        }
    }
}

fn dispatch_rpc(
    req: JsonRpcRequest,
    state: &Arc<RwLock<McpStateSnapshot>>,
    action_tx: &mpsc::Sender<McpAction>,
) -> Option<JsonRpcResponse> {
    let Some(id) = req.id else {
        // JSON-RPC notifications (e.g. `notifications/initialized`) require no response payload.
        return None;
    };

    let resp = match req.method.as_str() {
        "initialize" => JsonRpcResponse::ok(
            id,
            json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {
                    "tools": {},
                    "resources": {}
                },
                "serverInfo": {
                    "name": "zlive-studio",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }),
        ),
        "ping" => JsonRpcResponse::ok(id, json!({})),
        "resources/list" => JsonRpcResponse::ok(
            id,
            json!({
                "resources": [
                    {
                        "uri": "zlive://telemetry",
                        "name": "Live Telemetry",
                        "description": "Real-time FPS, GPU frame time, RAM, NVENC sessions, and active pipeline flags.",
                        "mimeType": "application/json"
                    },
                    {
                        "uri": "zlive://scenes",
                        "name": "Scenes & Audio",
                        "description": "Configured scenes, layers, audio channels, and detected audio applications.",
                        "mimeType": "application/json"
                    },
                    {
                        "uri": "zlive://logs/recent",
                        "name": "Recent Logs",
                        "description": "Tail of the latest ZLive Studio log file (stream keys redacted).",
                        "mimeType": "text/plain"
                    }
                ]
            }),
        ),
        "resources/read" => handle_resource_read(id, &req.params, state),
        "tools/list" => JsonRpcResponse::ok(id, json!({ "tools": tool_definitions() })),
        "tools/call" => handle_tool_call(id, &req.params, state, action_tx),
        other => JsonRpcResponse::error(id, -32601, format!("Method not found: {other}")),
    };
    Some(resp)
}

fn handle_resource_read(
    id: Value,
    params: &Value,
    state: &Arc<RwLock<McpStateSnapshot>>,
) -> JsonRpcResponse {
    let Some(uri) = params.get("uri").and_then(Value::as_str) else {
        return JsonRpcResponse::error(id, -32602, "Missing resource 'uri'");
    };
    let snap = state.read().map(|g| g.clone()).unwrap_or_default();

    match uri {
        "zlive://telemetry" => {
            let text = serde_json::to_string_pretty(&snap.telemetry).unwrap_or_default();
            JsonRpcResponse::ok(
                id,
                json!({
                    "contents": [{
                        "uri": uri,
                        "mimeType": "application/json",
                        "text": text
                    }]
                }),
            )
        }
        "zlive://scenes" => {
            let text = serde_json::to_string_pretty(&json!({
                "active_scene_id": snap.active_scene_id,
                "scenes": snap.scenes,
                "audio_channels": snap.audio_channels,
                "audio_apps": snap.audio_apps,
            }))
            .unwrap_or_default();
            JsonRpcResponse::ok(
                id,
                json!({
                    "contents": [{
                        "uri": uri,
                        "mimeType": "application/json",
                        "text": text
                    }]
                }),
            )
        }
        "zlive://logs/recent" => {
            let text = read_recent_logs(snap.logs_dir.as_deref(), 80);
            JsonRpcResponse::ok(
                id,
                json!({
                    "contents": [{
                        "uri": uri,
                        "mimeType": "text/plain",
                        "text": text
                    }]
                }),
            )
        }
        _ => JsonRpcResponse::error(id, -32602, format!("Unknown resource URI: {uri}")),
    }
}

fn handle_tool_call(
    id: Value,
    params: &Value,
    state: &Arc<RwLock<McpStateSnapshot>>,
    action_tx: &mpsc::Sender<McpAction>,
) -> JsonRpcResponse {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return JsonRpcResponse::error(id, -32602, "Missing tool 'name'");
    };
    let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));

    match name {
        "get_telemetry" => {
            let snap = state.read().map(|g| g.clone()).unwrap_or_default();
            tool_text(
                id,
                serde_json::to_string_pretty(&snap.telemetry).unwrap_or_default(),
            )
        }
        "list_scenes" => {
            let snap = state.read().map(|g| g.clone()).unwrap_or_default();
            let text = serde_json::to_string_pretty(&json!({
                "active_scene_id": snap.active_scene_id,
                "scenes": snap.scenes,
                "audio_channels": snap.audio_channels,
                "audio_apps": snap.audio_apps,
            }))
            .unwrap_or_default();
            tool_text(id, text)
        }
        "switch_scene" => {
            let Some(scene_id_or_name) = args
                .get("scene_id")
                .or_else(|| args.get("scene_name"))
                .and_then(Value::as_str)
            else {
                return JsonRpcResponse::error(id, -32602, "Missing 'scene_id' or 'scene_name'");
            };
            send_action(
                id,
                action_tx,
                McpAction::SwitchScene {
                    scene_id_or_name: scene_id_or_name.to_string(),
                },
                format!("Queued scene switch to '{scene_id_or_name}'"),
            )
        }
        "set_layer_visibility" => {
            let Some(layer_id) = args.get("layer_id").and_then(Value::as_str) else {
                return JsonRpcResponse::error(id, -32602, "Missing 'layer_id'");
            };
            let Some(visible) = args.get("visible").and_then(Value::as_bool) else {
                return JsonRpcResponse::error(id, -32602, "Missing boolean 'visible'");
            };
            send_action(
                id,
                action_tx,
                McpAction::SetLayerVisibility {
                    layer_id: layer_id.to_string(),
                    visible,
                },
                format!("Queued layer '{layer_id}' visibility={visible}"),
            )
        }
        "trigger_fade" => {
            let duration_ms = args
                .get("duration_ms")
                .and_then(Value::as_u64)
                .map(|v| v as u32);
            send_action(
                id,
                action_tx,
                McpAction::TriggerFade { duration_ms },
                "Triggered fade transition".to_string(),
            )
        }
        "save_replay_clip" => {
            send_action(id, action_tx, McpAction::SaveReplayClip, "Queued replay clip save".to_string())
        }
        "set_game_mode" => {
            let Some(enabled) = args.get("enabled").and_then(Value::as_bool) else {
                return JsonRpcResponse::error(id, -32602, "Missing boolean 'enabled'");
            };
            send_action(
                id,
                action_tx,
                McpAction::SetGameMode { enabled },
                format!("Queued game_mode={enabled}"),
            )
        }
        "set_audio_channel" => {
            let Some(channel_id_or_name) = args
                .get("channel_id")
                .or_else(|| args.get("name"))
                .and_then(Value::as_str)
            else {
                return JsonRpcResponse::error(id, -32602, "Missing 'channel_id' or 'name'");
            };
            let muted = args.get("muted").and_then(Value::as_bool);
            let gain_db = args
                .get("gain_db")
                .and_then(Value::as_f64)
                .map(|v| (v as f32).clamp(-60.0, 12.0));
            send_action(
                id,
                action_tx,
                McpAction::SetAudioChannel {
                    channel_id_or_name: channel_id_or_name.to_string(),
                    muted,
                    gain_db,
                },
                format!("Queued audio update for '{channel_id_or_name}'"),
            )
        }
        "refresh_audio_apps" => send_action(
            id,
            action_tx,
            McpAction::RefreshAudioApps,
            "Queued audio app refresh".to_string(),
        ),
        _ => JsonRpcResponse::error(id, -32601, format!("Unknown tool: {name}")),
    }
}

fn send_action(
    id: Value,
    tx: &mpsc::Sender<McpAction>,
    action: McpAction,
    ok_msg: String,
) -> JsonRpcResponse {
    match tx.send(action) {
        Ok(()) => tool_text(id, ok_msg),
        Err(_) => JsonRpcResponse::error(id, -32000, "ZLive Studio app loop is unavailable"),
    }
}

fn tool_text(id: Value, text: String) -> JsonRpcResponse {
    JsonRpcResponse::ok(
        id,
        json!({
            "content": [{
                "type": "text",
                "text": text
            }]
        }),
    )
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "get_telemetry",
            "description": "Read live FPS, GPU frame time, RAM usage, NVENC sessions, and active pipeline status.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "list_scenes",
            "description": "List scenes, layers, audio mixer channels, and detected audio applications.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "switch_scene",
            "description": "Switch the active ZLive scene by ID or name.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scene_id": { "type": "string" },
                    "scene_name": { "type": "string" }
                }
            }
        },
        {
            "name": "set_layer_visibility",
            "description": "Show or hide a layer in the active scene.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "layer_id": { "type": "string" },
                    "visible": { "type": "boolean" }
                },
                "required": ["layer_id", "visible"]
            }
        },
        {
            "name": "trigger_fade",
            "description": "Trigger a fade transition on the compositor.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "duration_ms": { "type": "integer", "minimum": 50, "maximum": 3000 }
                }
            }
        },
        {
            "name": "save_replay_clip",
            "description": "Save a clip from the active Replay Buffer.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "set_game_mode",
            "description": "Enable or disable ZLive Game Mode (pauses canvas preview to save GPU).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "enabled": { "type": "boolean" }
                },
                "required": ["enabled"]
            }
        },
        {
            "name": "set_audio_channel",
            "description": "Mute/unmute or adjust gain_db (-60..12) of an audio mixer channel by ID or name.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "channel_id": { "type": "string" },
                    "name": { "type": "string" },
                    "muted": { "type": "boolean" },
                    "gain_db": { "type": "number", "minimum": -60.0, "maximum": 12.0 }
                }
            }
        },
        {
            "name": "refresh_audio_apps",
            "description": "Refresh the list of detected Windows audio sessions and open applications.",
            "inputSchema": { "type": "object", "properties": {} }
        }
    ])
}

fn read_recent_logs(logs_dir: Option<&Path>, max_lines: usize) -> String {
    let Some(dir) = logs_dir else {
        return "Logs directory unavailable.".to_string();
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return "No log files found.".to_string();
    };
    let latest = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_file())
        .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok());
    let Some(entry) = latest else {
        return "No log files found.".to_string();
    };
    let Ok(content) = std::fs::read_to_string(entry.path()) else {
        return "Could not read latest log file.".to_string();
    };
    let lines: Vec<&str> = content.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn post_mcp(addr: SocketAddr, body: &Value) -> (u16, String) {
        let json = serde_json::to_string(body).expect("serialize");
        let mut stream = TcpStream::connect(addr).expect("connect localhost");
        let req = format!(
            "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            json.len(),
            json
        );
        stream.write_all(req.as_bytes()).expect("write request");
        let mut raw = String::new();
        stream.read_to_string(&mut raw).expect("read response");
        let (head, resp_body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
        let code = head
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);
        (code, resp_body.to_string())
    }

    #[test]
    fn mcp_http_server_handles_initialize_resources_and_tools() {
        let state = Arc::new(RwLock::new(McpStateSnapshot {
            telemetry: McpTelemetry {
                compositor_fps: 60.0,
                gpu_frame_ms: 0.45,
                game_mode: false,
                ..Default::default()
            },
            active_scene_id: "scene-1".to_string(),
            scenes: vec![McpScene {
                id: "scene-1".to_string(),
                name: "Gameplay".to_string(),
                layers: vec![],
            }],
            ..Default::default()
        }));
        let (tx, rx) = mpsc::channel();
        let server = McpServerHandle::start(0, Arc::clone(&state), tx).expect("start MCP server");
        let addr = server.addr();

        let (code, body) = post_mcp(
            addr,
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
        );
        assert_eq!(code, 200);
        assert!(body.contains("zlive-studio"));

        let (code, body) = post_mcp(
            addr,
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "resources/read",
                "params": { "uri": "zlive://telemetry" }
            }),
        );
        assert_eq!(code, 200);
        assert!(body.contains("60.0"));

        let (code, _) = post_mcp(
            addr,
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": { "name": "set_game_mode", "arguments": { "enabled": true } }
            }),
        );
        assert_eq!(code, 200);
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(1)),
            Ok(McpAction::SetGameMode { enabled: true })
        ));
    }
}
