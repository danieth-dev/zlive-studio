use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::Value;
use tracing::{debug, warn};
use zlive_core::PlatformKind;

use crate::twitch::now_ms;
use crate::{ChatConnectionState, ChatEvent, ChatMessage};

pub fn build_youtube_watch_url(raw: &str) -> String {
    let s = raw.trim();
    if s.starts_with("http://") || s.starts_with("https://") {
        s.to_string()
    } else if s.starts_with('@') {
        format!("https://www.youtube.com/{s}/live")
    } else if s.len() == 11 && !s.contains('/') {
        format!("https://www.youtube.com/watch?v={s}")
    } else {
        format!("https://www.youtube.com/@{s}/live")
    }
}

pub fn run_youtube_worker(
    dest_id: String,
    raw_channel: String,
    stop: Arc<AtomicBool>,
    tx: mpsc::Sender<ChatEvent>,
) {
    let trimmed = raw_channel.trim().to_string();
    if trimmed.is_empty() {
        let _ = tx.send(ChatEvent::Status {
            dest_id,
            state: ChatConnectionState::Error("Canal o URL vacío".to_string()),
        });
        return;
    }

    let watch_url = build_youtube_watch_url(&trimmed);
    let mut backoff_secs = 3u64;
    while !stop.load(Ordering::Relaxed) {
        let _ = tx.send(ChatEvent::Status {
            dest_id: dest_id.clone(),
            state: ChatConnectionState::Connecting,
        });

        match poll_youtube_loop(&dest_id, &trimmed, &watch_url, &stop, &tx) {
            Ok(()) => backoff_secs = 3,
            Err(err) => {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                warn!("YouTube chat error for {trimmed}: {err}");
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
        backoff_secs = (backoff_secs * 2).min(30);
    }

    let _ = tx.send(ChatEvent::Status {
        dest_id,
        state: ChatConnectionState::Disconnected,
    });
}

fn extract_quoted_value(haystack: &str, key_prefix: &str) -> Option<String> {
    let idx = haystack.find(key_prefix)?;
    let after = &haystack[idx + key_prefix.len()..];
    let end = after.find('"')?;
    let val = &after[..end];
    if val.is_empty() {
        None
    } else {
        Some(val.to_string())
    }
}

fn resolve_initial_chat_session(watch_url: &str) -> Result<(String, String), String> {
    let html = ureq::get(watch_url)
        .set(
            "User-Agent",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36",
        )
        .set("Accept-Language", "es-419,es;q=0.9,en;q=0.8")
        .timeout(Duration::from_secs(10))
        .call()
        .map_err(|e| format!("YouTube HTTP: {e}"))?
        .into_string()
        .map_err(|e| format!("YouTube HTML: {e}"))?;

    let api_key = extract_quoted_value(&html, "\"INNERTUBE_API_KEY\":\"")
        .ok_or_else(|| "No se encontró INNERTUBE_API_KEY".to_string())?;
    let continuation = extract_quoted_value(&html, "\"continuation\":\"")
        .ok_or_else(|| "El canal no tiene un chat en vivo activo".to_string())?;
    Ok((api_key, continuation))
}

fn poll_youtube_loop(
    dest_id: &str,
    channel_label: &str,
    watch_url: &str,
    stop: &AtomicBool,
    tx: &mpsc::Sender<ChatEvent>,
) -> Result<(), String> {
    let (api_key, mut continuation) = resolve_initial_chat_session(watch_url)?;
    let endpoint = format!("https://www.youtube.com/youtubei/v1/live_chat/get_live_chat?key={api_key}");

    let _ = tx.send(ChatEvent::Status {
        dest_id: dest_id.to_string(),
        state: ChatConnectionState::Connected,
    });
    debug!("Connected to YouTube live chat ({channel_label})");

    let mut first_poll = true;
    while !stop.load(Ordering::Relaxed) {
        let body = serde_json::json!({
            "context": {
                "client": {
                    "clientName": "WEB",
                    "clientVersion": "2.20240101.00.00"
                }
            },
            "continuation": continuation
        });

        let json: Value = ureq::post(&endpoint)
            .set("Content-Type", "application/json")
            .timeout(Duration::from_secs(8))
            .send_json(body)
            .map_err(|e| format!("YouTube chat poll: {e}"))?
            .into_json()
            .map_err(|e| format!("YouTube chat JSON: {e}"))?;

        let (messages, next_cont, wait_ms) = parse_live_chat_response(dest_id, channel_label, &json);
        if !first_poll {
            for msg in messages {
                let _ = tx.send(ChatEvent::Message(msg));
            }
        }
        first_poll = false;

        let Some(next) = next_cont else {
            return Err("Chat en vivo finalizado".to_string());
        };
        continuation = next;

        let sleep_steps = (wait_ms.clamp(1500, 6000) / 200).max(1);
        for _ in 0..sleep_steps {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    Ok(())
}

pub fn parse_live_chat_response(
    dest_id: &str,
    channel_label: &str,
    json: &Value,
) -> (Vec<ChatMessage>, Option<String>, u64) {
    let mut out = Vec::new();
    let live_chat = json
        .get("continuationContents")
        .and_then(|c| c.get("liveChatContinuation"));

    let Some(lc) = live_chat else {
        return (out, None, 2500);
    };

    if let Some(actions) = lc.get("actions").and_then(|a| a.as_array()) {
        for action in actions {
            let Some(renderer) = action
                .get("addChatItemAction")
                .and_then(|a| a.get("item"))
                .and_then(|i| i.get("liveChatTextMessageRenderer"))
            else {
                continue;
            };
            let author = renderer
                .get("authorName")
                .and_then(|n| n.get("simpleText"))
                .and_then(|s| s.as_str())
                .unwrap_or("YouTube")
                .to_string();
            let mut text = String::new();
            if let Some(runs) = renderer
                .get("message")
                .and_then(|m| m.get("runs"))
                .and_then(|r| r.as_array())
            {
                for run in runs {
                    if let Some(t) = run.get("text").and_then(|s| s.as_str()) {
                        text.push_str(t);
                    } else if let Some(alt) = run
                        .get("emoji")
                        .and_then(|e| e.get("shortcuts"))
                        .and_then(|s| s.as_array())
                        .and_then(|a| a.first())
                        .and_then(|v| v.as_str())
                    {
                        text.push_str(alt);
                    }
                }
            }
            let text = text.trim().to_string();
            if text.is_empty() {
                continue;
            }
            out.push(ChatMessage {
                destination_id: dest_id.to_string(),
                platform: PlatformKind::YouTube,
                channel: channel_label.to_string(),
                author,
                author_color: [255, 92, 92],
                text,
                timestamp_ms: now_ms(),
            });
        }
    }

    let mut next_cont = None;
    let mut wait_ms = 2500u64;
    if let Some(conts) = lc.get("continuations").and_then(|c| c.as_array()) {
        for c in conts {
            if let Some(data) = c
                .get("invalidationContinuationData")
                .or_else(|| c.get("timedContinuationData"))
            {
                if let Some(tok) = data.get("continuation").and_then(|s| s.as_str()) {
                    next_cont = Some(tok.to_string());
                }
                if let Some(ms) = data.get("timeoutMs").and_then(|t| t.as_u64()) {
                    wait_ms = ms;
                }
                break;
            }
        }
    }

    (out, next_cont, wait_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_youtube_watch_urls_from_variants() {
        assert_eq!(
            build_youtube_watch_url("@Danieth"),
            "https://www.youtube.com/@Danieth/live"
        );
        assert_eq!(
            build_youtube_watch_url("dQw4w9WgXcQ"),
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ"
        );
    }

    #[test]
    fn parses_youtube_live_chat_actions() {
        let json = serde_json::json!({
            "continuationContents": {
                "liveChatContinuation": {
                    "actions": [{
                        "addChatItemAction": {
                            "item": {
                                "liveChatTextMessageRenderer": {
                                    "authorName": { "simpleText": "ViewerYT" },
                                    "message": { "runs": [{ "text": "Hola YouTube!" }] }
                                }
                            }
                        }
                    }],
                    "continuations": [{
                        "timedContinuationData": {
                            "continuation": "NEXT_TOKEN",
                            "timeoutMs": 3000
                        }
                    }]
                }
            }
        });
        let (msgs, next, wait) = parse_live_chat_response("d-yt", "@Danieth", &json);
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].author, "ViewerYT");
        assert_eq!(msgs[0].text, "Hola YouTube!");
        assert_eq!(next.as_deref(), Some("NEXT_TOKEN"));
        assert_eq!(wait, 3000);
    }
}
