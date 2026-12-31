use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::Value;
use tracing::{debug, warn};
use tungstenite::{Message, connect};
use zlive_core::PlatformKind;

use crate::twitch::{normalize_channel, now_ms, parse_hex_rgb};
use crate::{ChatConnectionState, ChatEvent, ChatMessage};

const KICK_PUSHER_WS: &str =
    "wss://ws-us2.pusher.com/app/32cbd69e4b950bf97679?protocol=7&client=js&version=8.4.0-rc2&flash=false";

pub fn run_kick_worker(
    dest_id: String,
    raw_channel: String,
    stop: Arc<AtomicBool>,
    tx: mpsc::Sender<ChatEvent>,
) {
    let channel = normalize_channel(&raw_channel);
    if channel.is_empty() {
        let _ = tx.send(ChatEvent::Status {
            dest_id,
            state: ChatConnectionState::Error("Canal vacío".to_string()),
        });
        return;
    }

    let mut backoff_secs = 2u64;
    while !stop.load(Ordering::Relaxed) {
        let _ = tx.send(ChatEvent::Status {
            dest_id: dest_id.clone(),
            state: ChatConnectionState::Connecting,
        });

        match connect_and_read(&dest_id, &channel, &stop, &tx) {
            Ok(()) => backoff_secs = 2,
            Err(err) => {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                warn!("Kick chat error for {channel}: {err}");
                let _ = tx.send(ChatEvent::Status {
                    dest_id: dest_id.clone(),
                    state: ChatConnectionState::Error(err),
                });
            }
        }

        for _ in 0..(backoff_secs * 5) {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        backoff_secs = (backoff_secs * 2).min(20);
    }

    let _ = tx.send(ChatEvent::Status {
        dest_id,
        state: ChatConnectionState::Disconnected,
    });
}

fn fetch_chatroom_id(channel: &str) -> Result<u64, String> {
    let url = format!("https://kick.com/api/v2/channels/{channel}");
    let resp = ureq::get(&url)
        .set("Accept", "application/json")
        .set(
            "User-Agent",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) ZLiveStudio/0.1",
        )
        .timeout(Duration::from_secs(8))
        .call()
        .map_err(|e| format!("Kick API: {e}"))?;

    let json: Value = resp
        .into_json()
        .map_err(|e| format!("Kick JSON parse: {e}"))?;
    json.get("chatroom")
        .and_then(|c| c.get("id"))
        .and_then(|id| id.as_u64())
        .ok_or_else(|| format!("No se encontró chatroom.id para '{channel}'"))
}

fn connect_and_read(
    dest_id: &str,
    channel: &str,
    stop: &AtomicBool,
    tx: &mpsc::Sender<ChatEvent>,
) -> Result<(), String> {
    let chatroom_id = fetch_chatroom_id(channel)?;
    let (mut ws, _) = connect(KICK_PUSHER_WS).map_err(|e| format!("Kick WS: {e}"))?;
    match ws.get_mut() {
        tungstenite::stream::MaybeTlsStream::Plain(s) => {
            let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
        }
        tungstenite::stream::MaybeTlsStream::NativeTls(s) => {
            let _ = s.get_ref().set_read_timeout(Some(Duration::from_secs(2)));
        }
        _ => {}
    }

    let sub = serde_json::json!({
        "event": "pusher:subscribe",
        "data": {
            "auth": "",
            "channel": format!("chatrooms.{chatroom_id}.v2")
        }
    });
    ws.send(Message::Text(sub.to_string().into()))
        .map_err(|e| format!("Kick subscribe: {e}"))?;

    let _ = tx.send(ChatEvent::Status {
        dest_id: dest_id.to_string(),
        state: ChatConnectionState::Connected,
    });
    debug!("Connected to Kick chatrooms.{chatroom_id}.v2 ({channel})");

    while !stop.load(Ordering::Relaxed) {
        match ws.read() {
            Ok(Message::Text(txt)) => {
                if let Some(msg) = parse_pusher_event(dest_id, channel, txt.as_str()) {
                    let _ = tx.send(ChatEvent::Message(msg));
                }
            }
            Ok(Message::Ping(payload)) => {
                let _ = ws.send(Message::Pong(payload));
            }
            Ok(Message::Close(_)) => return Err("Conexión cerrada por Kick".to_string()),
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(e) => return Err(format!("Kick WS read: {e}")),
        }
    }
    Ok(())
}

pub fn parse_pusher_event(dest_id: &str, channel: &str, raw: &str) -> Option<ChatMessage> {
    let envelope: Value = serde_json::from_str(raw).ok()?;
    let event = envelope.get("event")?.as_str()?;
    if event != "App\\Events\\ChatMessageEvent" {
        return None;
    }

    let data_val = envelope.get("data")?;
    let payload: Value = if let Some(s) = data_val.as_str() {
        serde_json::from_str(s).ok()?
    } else {
        data_val.clone()
    };

    let content = payload.get("content")?.as_str()?.trim().to_string();
    if content.is_empty() {
        return None;
    }

    let sender = payload.get("sender")?;
    let author = sender
        .get("username")
        .and_then(|u| u.as_str())
        .unwrap_or("KickUser")
        .to_string();
    let color = sender
        .get("identity")
        .and_then(|id| id.get("color"))
        .and_then(|c| c.as_str())
        .and_then(|hex| parse_hex_rgb(hex.trim_start_matches('#')))
        .unwrap_or([83, 252, 24]);

    Some(ChatMessage {
        destination_id: dest_id.to_string(),
        platform: PlatformKind::Kick,
        channel: channel.to_string(),
        author,
        author_color: color,
        text: content,
        timestamp_ms: now_ms(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_kick_pusher_chat_message_event() {
        let inner = serde_json::json!({
            "content": "Buenas Kick!",
            "sender": {
                "username": "VTuberFan",
                "identity": { "color": "#53FC18" }
            }
        })
        .to_string();
        let envelope = serde_json::json!({
            "event": "App\\Events\\ChatMessageEvent",
            "data": inner
        })
        .to_string();

        let msg = parse_pusher_event("d-kick", "danieth", &envelope).expect("valid kick msg");
        assert_eq!(msg.platform, PlatformKind::Kick);
        assert_eq!(msg.author, "VTuberFan");
        assert_eq!(msg.author_color, [83, 252, 24]);
        assert_eq!(msg.text, "Buenas Kick!");
    }
}
