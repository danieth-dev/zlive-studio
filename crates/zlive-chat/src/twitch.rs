use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use native_tls::TlsConnector;
use tracing::{debug, warn};
use zlive_core::PlatformKind;

use crate::{ChatConnectionState, ChatEvent, ChatMessage};

const TWITCH_IRC_HOST: &str = "irc.chat.twitch.tv";
const TWITCH_IRC_PORT: u16 = 6697;

pub fn normalize_channel(raw: &str) -> String {
    let s = raw.trim().trim_start_matches('#').trim_start_matches('@');
    if let Some(rest) = s.rsplit('/').next() {
        rest.split('?').next().unwrap_or(rest).to_ascii_lowercase()
    } else {
        s.to_ascii_lowercase()
    }
}

pub fn run_twitch_worker(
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
            Ok(()) => {
                backoff_secs = 2;
            }
            Err(err) => {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                warn!("Twitch chat error for #{channel}: {err}");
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

fn connect_and_read(
    dest_id: &str,
    channel: &str,
    stop: &AtomicBool,
    tx: &mpsc::Sender<ChatEvent>,
) -> Result<(), String> {
    let addr = format!("{TWITCH_IRC_HOST}:{TWITCH_IRC_PORT}");
    let tcp = TcpStream::connect(&addr).map_err(|e| format!("TCP connect: {e}"))?;
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = tcp.set_write_timeout(Some(Duration::from_secs(5)));

    let connector = TlsConnector::new().map_err(|e| format!("TLS init: {e}"))?;
    let mut tls = connector
        .connect(TWITCH_IRC_HOST, tcp)
        .map_err(|e| format!("TLS handshake: {e}"))?;

    let anon_id = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| (d.as_millis() % 89999) + 10000)
        .unwrap_or(12345);
    let handshake = format!(
        "CAP REQ :twitch.tv/tags\r\nPASS SCHMOOPIIE\r\nNICK justinfan{anon_id}\r\nJOIN #{channel}\r\n"
    );
    tls.write_all(handshake.as_bytes())
        .map_err(|e| format!("IRC write: {e}"))?;
    tls.flush().map_err(|e| format!("IRC flush: {e}"))?;

    let _ = tx.send(ChatEvent::Status {
        dest_id: dest_id.to_string(),
        state: ChatConnectionState::Connected,
    });
    debug!("Connected to Twitch IRC #{channel}");

    let mut reader = BufReader::new(tls);
    let mut line = String::new();
    while !stop.load(Ordering::Relaxed) {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => return Err("Conexión cerrada por Twitch".to_string()),
            Ok(_) => {
                let trimmed = line.trim_end_matches(['\r', '\n']);
                if let Some(rest) = trimmed.strip_prefix("PING ") {
                    let pong = format!("PONG {rest}\r\n");
                    if let Err(e) = reader.get_mut().write_all(pong.as_bytes()) {
                        return Err(format!("PONG write: {e}"));
                    }
                    continue;
                }
                if let Some(msg) = parse_privmsg(dest_id, trimmed) {
                    let _ = tx.send(ChatEvent::Message(msg));
                }
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(e) => return Err(format!("IRC read: {e}")),
        }
    }
    Ok(())
}

pub fn parse_privmsg(dest_id: &str, line: &str) -> Option<ChatMessage> {
    let mut rest = line;
    let mut display_name: Option<String> = None;
    let mut color: Option<[u8; 3]> = None;

    if let Some(after_at) = rest.strip_prefix('@') {
        let (tags_part, remainder) = after_at.split_once(' ')?;
        rest = remainder;
        for tag in tags_part.split(';') {
            if let Some((k, v)) = tag.split_once('=') {
                match k {
                    "display-name" if !v.is_empty() => {
                        display_name = Some(unescape_irc_tag(v));
                    }
                    "color" if v.starts_with('#') && v.len() == 7 => {
                        color = parse_hex_rgb(&v[1..]);
                    }
                    _ => {}
                }
            }
        }
    }

    let after_prefix = rest.strip_prefix(':')?;
    let (prefix, cmd_and_args) = after_prefix.split_once(' ')?;
    let fallback_user = prefix.split('!').next().unwrap_or(prefix);
    let after_privmsg = cmd_and_args.strip_prefix("PRIVMSG ")?;
    let (chan_part, text_part) = after_privmsg.split_once(" :")?;
    let channel = chan_part.trim_start_matches('#').to_string();

    let author = display_name.unwrap_or_else(|| fallback_user.to_string());
    let text = text_part.trim().to_string();
    if text.is_empty() {
        return None;
    }

    Some(ChatMessage {
        destination_id: dest_id.to_string(),
        platform: PlatformKind::Twitch,
        channel,
        author,
        author_color: color.unwrap_or([169, 112, 255]),
        text,
        timestamp_ms: now_ms(),
    })
}

fn unescape_irc_tag(s: &str) -> String {
    s.replace("\\s", " ")
        .replace("\\:", ";")
        .replace("\\\\", "\\")
}

pub(crate) fn parse_hex_rgb(hex: &str) -> Option<[u8; 3]> {
    if hex.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some([r, g, b])
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_twitch_ircv3_privmsg_with_tags() {
        let raw = "@badge-info=;color=#FF5500;display-name=Danieth\\sLive;id=123 :danieth!danieth@danieth.tmi.twitch.tv PRIVMSG #zlive :Hola chat!";
        let msg = parse_privmsg("dest-1", raw).expect("valid privmsg");
        assert_eq!(msg.platform, PlatformKind::Twitch);
        assert_eq!(msg.channel, "zlive");
        assert_eq!(msg.author, "Danieth Live");
        assert_eq!(msg.author_color, [0xFF, 0x55, 0x00]);
        assert_eq!(msg.text, "Hola chat!");
    }

    #[test]
    fn normalizes_twitch_channel_inputs() {
        assert_eq!(normalize_channel("https://www.twitch.tv/Danieth"), "danieth");
        assert_eq!(normalize_channel("#Danieth"), "danieth");
        assert_eq!(normalize_channel("@Danieth"), "danieth");
    }
}
