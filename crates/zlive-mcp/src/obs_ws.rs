use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::{Value, json};
use tracing::{debug, info, warn};
use tungstenite::Message;

use crate::{McpAction, McpScene, McpStateSnapshot};

const OBS_WS_VERSION: &str = "5.5.2";
const OBS_VERSION: &str = "30.2.0";
const RPC_VERSION: u64 = 1;

const STATUS_OK: u64 = 100;
const STATUS_UNKNOWN_REQUEST: u64 = 204;
const STATUS_INVALID_FIELD: u64 = 400;
const STATUS_NOT_FOUND: u64 = 600;

const AVAILABLE_REQUESTS: &[&str] = &[
    "GetVersion",
    "GetStats",
    "GetHotkeyList",
    "GetProfileList",
    "GetSceneCollectionList",
    "GetVideoSettings",
    "GetSpecialInputs",
    "GetSceneList",
    "GetCurrentProgramScene",
    "SetCurrentProgramScene",
    "GetSceneTransitionList",
    "GetCurrentSceneTransition",
    "TriggerStudioModeTransition",
    "GetSceneItemList",
    "GetSceneItemId",
    "GetSceneItemEnabled",
    "SetSceneItemEnabled",
    "GetInputList",
    "GetInputMute",
    "SetInputMute",
    "ToggleInputMute",
    "GetInputVolume",
    "SetInputVolume",
    "GetStreamStatus",
    "GetRecordStatus",
    "GetReplayBufferStatus",
    "SaveReplayBuffer",
    "CallVendorRequest",
];

/// Embedded OBS WebSocket v5 server (`127.0.0.1:<port>`) for Streamer.bot and OBS-compatible tools.
/// Intentionally restricts control to safe scene/layer/audio/replay actions (never exposes `stream_key`).
pub struct ObsWsServerHandle {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl ObsWsServerHandle {
    pub fn start(
        port: u16,
        state: Arc<RwLock<McpStateSnapshot>>,
        action_tx: mpsc::Sender<McpAction>,
    ) -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", port))
            .with_context(|| format!("Failed to bind OBS WebSocket server on 127.0.0.1:{port}"))?;
        listener
            .set_nonblocking(true)
            .context("Failed setting OBS WebSocket TcpListener non-blocking")?;
        let addr = listener.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);

        let join = thread::Builder::new()
            .name("zlive-obs-ws".to_string())
            .spawn(move || {
                info!(%addr, "Local OBS WebSocket v5 bridge listening");
                while !stop_bg.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _peer)) => {
                            let st = Arc::clone(&state);
                            let tx = action_tx.clone();
                            let client_stop = Arc::clone(&stop_bg);
                            let _ = thread::Builder::new()
                                .name("zlive-obs-ws-client".to_string())
                                .spawn(move || {
                                    if let Err(err) =
                                        handle_ws_client(stream, &st, &tx, &client_stop)
                                    {
                                        debug!("OBS WebSocket client closed: {err:#}");
                                    }
                                });
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(25));
                        }
                        Err(e) => {
                            if !stop_bg.load(Ordering::Relaxed) {
                                warn!("OBS WebSocket accept error: {e}");
                            }
                            thread::sleep(Duration::from_millis(50));
                        }
                    }
                }
            })
            .context("Failed spawning zlive-obs-ws thread")?;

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

impl Drop for ObsWsServerHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn handle_ws_client(
    stream: TcpStream,
    state: &Arc<RwLock<McpStateSnapshot>>,
    action_tx: &mpsc::Sender<McpAction>,
    stop: &AtomicBool,
) -> Result<()> {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let mut ws = tungstenite::accept(stream).context("WebSocket handshake failed")?;

    // Op 0: Hello
    let hello = json!({
        "op": 0,
        "d": {
            "obsWebSocketVersion": OBS_WS_VERSION,
            "rpcVersion": RPC_VERSION,
        }
    });
    ws.send(Message::Text(hello.to_string().into()))?;

    let mut identified = false;
    while !stop.load(Ordering::Relaxed) {
        let msg = match ws.read() {
            Ok(m) => m,
            Err(tungstenite::Error::Io(ref e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                continue;
            }
            Err(tungstenite::Error::ConnectionClosed) => break,
            Err(err) => return Err(err.into()),
        };

        match msg {
            Message::Text(txt) => {
                let Ok(val) = serde_json::from_str::<Value>(&txt) else {
                    continue;
                };
                let op = val.get("op").and_then(Value::as_u64).unwrap_or(u64::MAX);
                let d = val.get("d").cloned().unwrap_or_else(|| json!({}));

                match op {
                    1 => {
                        // Op 1: Identify -> Op 2: Identified
                        identified = true;
                        let reply = json!({
                            "op": 2,
                            "d": {
                                "negotiatedRpcVersion": RPC_VERSION
                            }
                        });
                        ws.send(Message::Text(reply.to_string().into()))?;
                    }
                    6 if identified => {
                        // Op 6: Request -> Op 7: RequestResponse
                        let resp = handle_single_request(&d, state, action_tx);
                        let reply = json!({ "op": 7, "d": resp });
                        ws.send(Message::Text(reply.to_string().into()))?;
                    }
                    8 if identified => {
                        // Op 8: RequestBatch -> Op 9: RequestBatchResponse
                        let batch_id = d
                            .get("requestId")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let requests = d
                            .get("requests")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        let results: Vec<Value> = requests
                            .iter()
                            .map(|req| handle_single_request(req, state, action_tx))
                            .collect();
                        let reply = json!({
                            "op": 9,
                            "d": {
                                "requestId": batch_id,
                                "results": results
                            }
                        });
                        ws.send(Message::Text(reply.to_string().into()))?;
                    }
                    _ => {}
                }
            }
            Message::Ping(payload) => {
                ws.send(Message::Pong(payload))?;
            }
            Message::Close(_) => break,
            _ => {}
        }
    }

    Ok(())
}

fn handle_single_request(
    d: &Value,
    state: &Arc<RwLock<McpStateSnapshot>>,
    action_tx: &mpsc::Sender<McpAction>,
) -> Value {
    let request_type = d.get("requestType").and_then(Value::as_str).unwrap_or("");
    let request_id = d.get("requestId").and_then(Value::as_str).unwrap_or("");
    let data = d.get("requestData").unwrap_or(&Value::Null);

    let snap = state.read().map(|g| g.clone()).unwrap_or_default();
    match dispatch_request(request_type, data, &snap, action_tx) {
        Ok(response_data) => {
            let mut out = json!({
                "requestType": request_type,
                "requestId": request_id,
                "requestStatus": { "result": true, "code": STATUS_OK },
            });
            if !response_data.is_null() {
                out["responseData"] = response_data;
            }
            out
        }
        Err((code, comment)) => json!({
            "requestType": request_type,
            "requestId": request_id,
            "requestStatus": { "result": false, "code": code, "comment": comment },
        }),
    }
}

fn dispatch_request(
    request_type: &str,
    data: &Value,
    snap: &McpStateSnapshot,
    action_tx: &mpsc::Sender<McpAction>,
) -> std::result::Result<Value, (u64, String)> {
    match request_type {
        "GetVersion" => Ok(json!({
            "obsVersion": OBS_VERSION,
            "obsWebSocketVersion": OBS_WS_VERSION,
            "rpcVersion": RPC_VERSION,
            "availableRequests": AVAILABLE_REQUESTS,
            "supportedImageFormats": ["png", "jpg"],
            "platform": "windows",
            "platformDescription": "Windows 11",
        })),
        "GetStats" => Ok(json!({
            "cpuUsage": 0.0,
            "memoryUsage": snap.telemetry.process_ram_mb,
            "availableDiskSpace": 0.0,
            "activeFps": snap.telemetry.compositor_fps,
            "averageFrameRenderTime": snap.telemetry.gpu_frame_ms,
            "renderSkippedFrames": 0,
            "renderTotalFrames": 0,
            "outputSkippedFrames": snap.telemetry.dropped_frames,
            "outputTotalFrames": 0,
            "webSocketSessionIncomingMessages": 0,
            "webSocketSessionOutgoingMessages": 0,
        })),
        "GetHotkeyList" => Ok(json!({ "hotkeys": [] })),
        "GetProfileList" => Ok(json!({
            "currentProfileName": "ZLive",
            "profiles": ["ZLive"],
        })),
        "GetSceneCollectionList" => Ok(json!({
            "currentSceneCollectionName": "ZLive Studio",
            "sceneCollections": ["ZLive Studio"],
        })),
        "GetVideoSettings" => Ok(json!({
            "fpsNumerator": 60,
            "fpsDenominator": 1,
            "baseWidth": 1920,
            "baseHeight": 1080,
            "outputWidth": 1920,
            "outputHeight": 1080,
        })),
        "GetSpecialInputs" => Ok(json!({
            "desktop1": null,
            "desktop2": null,
            "mic1": null,
            "mic2": null,
            "mic3": null,
            "mic4": null,
        })),
        "GetSceneTransitionList" => Ok(json!({
            "currentSceneTransitionName": "Fade",
            "currentSceneTransitionUuid": "zlive-fade",
            "currentSceneTransitionKind": "fade_transition",
            "transitions": [{
                "transitionName": "Fade",
                "transitionUuid": "zlive-fade",
                "transitionKind": "fade_transition",
                "transitionFixed": false,
                "transitionConfigurable": false,
            }],
        })),
        "GetCurrentSceneTransition" => Ok(json!({
            "transitionName": "Fade",
            "transitionUuid": "zlive-fade",
            "transitionKind": "fade_transition",
            "transitionFixed": false,
            "transitionDuration": 300,
            "transitionConfigurable": false,
        })),
        "TriggerStudioModeTransition" => {
            send_action(action_tx, McpAction::TriggerFade { duration_ms: None })?;
            Ok(Value::Null)
        }
        "GetSceneList" => {
            let active = active_scene(snap);
            let scenes: Vec<Value> = snap
                .scenes
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    json!({
                        "sceneName": s.name,
                        "sceneUuid": s.id,
                        "sceneIndex": i,
                    })
                })
                .collect();
            Ok(json!({
                "currentProgramSceneName": active.map(|s| s.name.as_str()).unwrap_or(""),
                "currentProgramSceneUuid": active.map(|s| s.id.as_str()).unwrap_or(""),
                "currentPreviewSceneName": null,
                "currentPreviewSceneUuid": null,
                "scenes": scenes,
            }))
        }
        "GetCurrentProgramScene" => {
            let active = active_scene(snap)
                .ok_or_else(|| (STATUS_NOT_FOUND, "No active scene".to_string()))?;
            Ok(json!({
                "currentProgramSceneName": active.name,
                "currentProgramSceneUuid": active.id,
                "sceneName": active.name,
                "sceneUuid": active.id,
            }))
        }
        "SetCurrentProgramScene" => {
            let target = str_field(data, "sceneUuid")
                .or_else(|| str_field(data, "sceneName"))
                .ok_or_else(|| {
                    (
                        STATUS_INVALID_FIELD,
                        "Missing sceneName or sceneUuid".to_string(),
                    )
                })?;
            let exists = snap
                .scenes
                .iter()
                .any(|s| s.id == target || s.name.eq_ignore_ascii_case(target));
            if !exists {
                return Err((STATUS_NOT_FOUND, format!("Scene '{target}' not found")));
            }
            send_action(
                action_tx,
                McpAction::SwitchScene {
                    scene_id_or_name: target.to_string(),
                },
            )?;
            Ok(Value::Null)
        }
        "GetSceneItemList" => {
            let scene = resolve_scene(snap, data)?;
            let items: Vec<Value> = scene
                .layers
                .iter()
                .enumerate()
                .map(|(idx, layer)| {
                    json!({
                        "sceneItemId": (idx + 1) as i64,
                        "sceneItemIndex": idx,
                        "sourceName": layer.name,
                        "sourceUuid": layer.id,
                        "sourceType": "OBS_SOURCE_TYPE_INPUT",
                        "inputKind": "zlive_layer",
                        "sceneItemEnabled": layer.horizontal_visible || layer.vertical_visible,
                    })
                })
                .collect();
            Ok(json!({ "sceneItems": items }))
        }
        "GetSceneItemId" => {
            let scene = resolve_scene(snap, data)?;
            let source = str_field(data, "sourceUuid")
                .or_else(|| str_field(data, "sourceName"))
                .ok_or_else(|| {
                    (
                        STATUS_INVALID_FIELD,
                        "Missing sourceName or sourceUuid".to_string(),
                    )
                })?;
            let idx = scene
                .layers
                .iter()
                .position(|l| l.id == source || l.name.eq_ignore_ascii_case(source))
                .ok_or_else(|| (STATUS_NOT_FOUND, format!("Source '{source}' not found")))?;
            Ok(json!({ "sceneItemId": (idx + 1) as i64 }))
        }
        "GetSceneItemEnabled" => {
            let scene = resolve_scene(snap, data)?;
            let item_id = data
                .get("sceneItemId")
                .and_then(Value::as_i64)
                .ok_or_else(|| (STATUS_INVALID_FIELD, "Missing sceneItemId".to_string()))?;
            let idx = usize::try_from(item_id - 1)
                .ok()
                .filter(|&i| i < scene.layers.len())
                .ok_or_else(|| (STATUS_NOT_FOUND, format!("sceneItemId {item_id} not found")))?;
            let layer = &scene.layers[idx];
            Ok(json!({
                "sceneItemEnabled": layer.horizontal_visible || layer.vertical_visible
            }))
        }
        "SetSceneItemEnabled" => {
            let scene = resolve_scene(snap, data)?;
            let item_id = data
                .get("sceneItemId")
                .and_then(Value::as_i64)
                .ok_or_else(|| (STATUS_INVALID_FIELD, "Missing sceneItemId".to_string()))?;
            let enabled = data
                .get("sceneItemEnabled")
                .and_then(Value::as_bool)
                .ok_or_else(|| {
                    (
                        STATUS_INVALID_FIELD,
                        "Missing sceneItemEnabled".to_string(),
                    )
                })?;
            let idx = usize::try_from(item_id - 1)
                .ok()
                .filter(|&i| i < scene.layers.len())
                .ok_or_else(|| (STATUS_NOT_FOUND, format!("sceneItemId {item_id} not found")))?;
            let layer_id = scene.layers[idx].id.clone();
            send_action(
                action_tx,
                McpAction::SetLayerVisibility {
                    layer_id,
                    visible: enabled,
                },
            )?;
            Ok(Value::Null)
        }
        "GetInputList" => {
            let inputs: Vec<Value> = snap
                .audio_channels
                .iter()
                .map(|ch| {
                    json!({
                        "inputName": ch.name,
                        "inputUuid": ch.id,
                        "inputKind": "wasapi_input_capture",
                        "unversionedInputKind": "wasapi_input_capture",
                    })
                })
                .collect();
            Ok(json!({ "inputs": inputs }))
        }
        "GetInputMute" => {
            let ch = resolve_audio_channel(snap, data)?;
            Ok(json!({ "inputMuted": ch.muted }))
        }
        "SetInputMute" => {
            let ch = resolve_audio_channel(snap, data)?;
            let muted = data
                .get("inputMuted")
                .and_then(Value::as_bool)
                .ok_or_else(|| (STATUS_INVALID_FIELD, "Missing inputMuted".to_string()))?;
            send_action(
                action_tx,
                McpAction::SetAudioChannel {
                    channel_id_or_name: ch.id.clone(),
                    muted: Some(muted),
                    gain_db: None,
                },
            )?;
            Ok(Value::Null)
        }
        "ToggleInputMute" => {
            let ch = resolve_audio_channel(snap, data)?;
            let next_muted = !ch.muted;
            send_action(
                action_tx,
                McpAction::SetAudioChannel {
                    channel_id_or_name: ch.id.clone(),
                    muted: Some(next_muted),
                    gain_db: None,
                },
            )?;
            Ok(json!({ "inputMuted": next_muted }))
        }
        "GetInputVolume" => {
            let ch = resolve_audio_channel(snap, data)?;
            let mul = if ch.gain_db <= -59.9 {
                0.0
            } else {
                10.0f32.powf(ch.gain_db / 20.0)
            };
            Ok(json!({
                "inputVolumeDb": ch.gain_db,
                "inputVolumeMul": mul,
            }))
        }
        "SetInputVolume" => {
            let ch = resolve_audio_channel(snap, data)?;
            let gain_db = if let Some(db) = data.get("inputVolumeDb").and_then(Value::as_f64) {
                db as f32
            } else if let Some(mul) = data.get("inputVolumeMul").and_then(Value::as_f64) {
                if mul <= 0.0001 {
                    -60.0
                } else {
                    (20.0 * mul.log10()) as f32
                }
            } else {
                return Err((
                    STATUS_INVALID_FIELD,
                    "Missing inputVolumeDb or inputVolumeMul".to_string(),
                ));
            };
            send_action(
                action_tx,
                McpAction::SetAudioChannel {
                    channel_id_or_name: ch.id.clone(),
                    muted: None,
                    gain_db: Some(gain_db),
                },
            )?;
            Ok(Value::Null)
        }
        "GetStreamStatus" => Ok(json!({
            "outputActive": snap.telemetry.stream_active,
            "outputReconnecting": false,
            "outputTimecode": "00:00:00.000",
            "outputDuration": 0,
            "outputCongestion": 0.0,
            "outputBytes": 0,
            "outputSkippedFrames": snap.telemetry.dropped_frames,
            "outputTotalFrames": 0,
        })),
        "GetRecordStatus" => Ok(json!({
            "outputActive": snap.telemetry.recording_active,
            "outputPaused": false,
            "outputTimecode": "00:00:00.000",
            "outputDuration": 0,
            "outputBytes": 0,
        })),
        "GetReplayBufferStatus" => Ok(json!({
            "outputActive": snap.telemetry.replay_active,
        })),
        "SaveReplayBuffer" => {
            send_action(action_tx, McpAction::SaveReplayClip)?;
            Ok(Value::Null)
        }
        "CallVendorRequest" => {
            let vendor = str_field(data, "vendorName").unwrap_or("");
            let req_type = str_field(data, "requestType").unwrap_or("");
            let req_data = data.get("requestData").unwrap_or(&Value::Null);
            if !vendor.eq_ignore_ascii_case("zlive") {
                return Err((
                    STATUS_NOT_FOUND,
                    format!("Unknown vendor '{vendor}' (expected 'zlive')"),
                ));
            }
            match req_type {
                "SpeakTts" => {
                    let text = str_field(req_data, "text").ok_or_else(|| {
                        (STATUS_INVALID_FIELD, "Missing requestData.text".to_string())
                    })?;
                    let voice_id = str_field(req_data, "voiceId").map(str::to_string);
                    let rate = req_data
                        .get("rate")
                        .and_then(Value::as_f64)
                        .map(|r| r as f32);
                    send_action(
                        action_tx,
                        McpAction::SpeakTts {
                            text: text.to_string(),
                            voice_id,
                            rate,
                        },
                    )?;
                    Ok(json!({
                        "vendorName": "zlive",
                        "requestType": "SpeakTts",
                        "responseData": { "queued": true }
                    }))
                }
                "SkipTts" => {
                    send_action(action_tx, McpAction::SkipTts)?;
                    Ok(json!({
                        "vendorName": "zlive",
                        "requestType": "SkipTts",
                        "responseData": { "skipped": true }
                    }))
                }
                other => Err((
                    STATUS_UNKNOWN_REQUEST,
                    format!("Unsupported zlive vendor requestType '{other}'"),
                )),
            }
        }
        other => Err((
            STATUS_UNKNOWN_REQUEST,
            format!("Unsupported requestType '{other}'"),
        )),
    }
}

fn send_action(
    tx: &mpsc::Sender<McpAction>,
    action: McpAction,
) -> std::result::Result<(), (u64, String)> {
    tx.send(action)
        .map_err(|_| (STATUS_NOT_FOUND, "ZLive app loop disconnected".to_string()))
}

fn str_field<'a>(data: &'a Value, key: &str) -> Option<&'a str> {
    data.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn active_scene(snap: &McpStateSnapshot) -> Option<&McpScene> {
    snap.scenes
        .iter()
        .find(|s| s.id == snap.active_scene_id)
        .or_else(|| snap.scenes.first())
}

fn resolve_scene<'a>(
    snap: &'a McpStateSnapshot,
    data: &Value,
) -> std::result::Result<&'a McpScene, (u64, String)> {
    if let Some(target) = str_field(data, "sceneUuid").or_else(|| str_field(data, "sceneName")) {
        snap.scenes
            .iter()
            .find(|s| s.id == target || s.name.eq_ignore_ascii_case(target))
            .ok_or_else(|| (STATUS_NOT_FOUND, format!("Scene '{target}' not found")))
    } else {
        active_scene(snap).ok_or_else(|| (STATUS_NOT_FOUND, "No active scene".to_string()))
    }
}

fn resolve_audio_channel<'a>(
    snap: &'a McpStateSnapshot,
    data: &Value,
) -> std::result::Result<&'a crate::McpAudioChannel, (u64, String)> {
    let target = str_field(data, "inputUuid")
        .or_else(|| str_field(data, "inputName"))
        .ok_or_else(|| {
            (
                STATUS_INVALID_FIELD,
                "Missing inputName or inputUuid".to_string(),
            )
        })?;
    snap.audio_channels
        .iter()
        .find(|c| c.id == target || c.name.eq_ignore_ascii_case(target))
        .ok_or_else(|| (STATUS_NOT_FOUND, format!("Input '{target}' not found")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{McpAudioChannel, McpLayer};

    fn test_snapshot() -> McpStateSnapshot {
        McpStateSnapshot {
            active_scene_id: "sc-1".to_string(),
            scenes: vec![
                McpScene {
                    id: "sc-1".to_string(),
                    name: "Gameplay".to_string(),
                    layers: vec![McpLayer {
                        id: "ly-1".to_string(),
                        name: "Alerta Canje".to_string(),
                        horizontal_visible: false,
                        vertical_visible: false,
                    }],
                },
                McpScene {
                    id: "sc-2".to_string(),
                    name: "Charlando".to_string(),
                    layers: vec![],
                },
            ],
            audio_channels: vec![McpAudioChannel {
                id: "ch-mic".to_string(),
                name: "Micrófono".to_string(),
                gain_db: 0.0,
                muted: false,
            }],
            ..Default::default()
        }
    }

    #[test]
    fn obs_ws_handshake_and_requests_work() {
        let state = Arc::new(RwLock::new(test_snapshot()));
        let (tx, rx) = mpsc::channel();
        let server = ObsWsServerHandle::start(0, state, tx).expect("start obs-ws");
        let url = format!("ws://{}", server.addr());

        let (mut ws, _) = tungstenite::connect(&url).expect("connect obs-ws");
        let hello: Value = serde_json::from_str(&ws.read().unwrap().into_text().unwrap()).unwrap();
        assert_eq!(hello["op"], 0);

        ws.send(Message::Text(
            json!({ "op": 1, "d": { "rpcVersion": 1 } })
                .to_string()
                .into(),
        ))
        .unwrap();
        let identified: Value =
            serde_json::from_str(&ws.read().unwrap().into_text().unwrap()).unwrap();
        assert_eq!(identified["op"], 2);

        // Switch scene + toggle layer + mute mic + save replay
        let reqs = [
            json!({ "op": 6, "d": { "requestType": "GetSceneList", "requestId": "1" } }),
            json!({ "op": 6, "d": { "requestType": "SetCurrentProgramScene", "requestId": "2", "requestData": { "sceneName": "Charlando" } } }),
            json!({ "op": 6, "d": { "requestType": "SetSceneItemEnabled", "requestId": "3", "requestData": { "sceneName": "Gameplay", "sceneItemId": 1, "sceneItemEnabled": true } } }),
            json!({ "op": 6, "d": { "requestType": "SetInputMute", "requestId": "4", "requestData": { "inputName": "Micrófono", "inputMuted": true } } }),
            json!({ "op": 6, "d": { "requestType": "SaveReplayBuffer", "requestId": "5" } }),
        ];

        for (i, req) in reqs.iter().enumerate() {
            ws.send(Message::Text(req.to_string().into())).unwrap();
            let resp: Value =
                serde_json::from_str(&ws.read().unwrap().into_text().unwrap()).unwrap();
            assert_eq!(resp["op"], 7);
            assert_eq!(resp["d"]["requestStatus"]["result"], true, "req {i}: {resp}");
            if i == 0 {
                assert_eq!(resp["d"]["responseData"]["currentProgramSceneName"], "Gameplay");
            }
        }

        assert!(matches!(
            rx.try_recv(),
            Ok(McpAction::SwitchScene { scene_id_or_name }) if scene_id_or_name == "Charlando"
        ));
        assert!(matches!(
            rx.try_recv(),
            Ok(McpAction::SetLayerVisibility { layer_id, visible: true }) if layer_id == "ly-1"
        ));
        assert!(matches!(
            rx.try_recv(),
            Ok(McpAction::SetAudioChannel { channel_id_or_name, muted: Some(true), gain_db: None }) if channel_id_or_name == "ch-mic"
        ));
        assert!(matches!(rx.try_recv(), Ok(McpAction::SaveReplayClip)));
    }
}
