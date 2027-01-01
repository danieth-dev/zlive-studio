use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow};
use native_tls::TlsConnector;
use tracing::debug;
use zlive_core::VideoCodec;

use crate::amf0::{Amf0Value, decode_values, encode_values};
use crate::flv::build_on_metadata;
use crate::url::{ParsedRtmpUrl, RtmpScheme};

const RTMP_VERSION: u8 = 0x03;
const HANDSHAKE_SIZE: usize = 1536;
const OUT_CHUNK_SIZE: usize = 4096;
const DEFAULT_IN_CHUNK_SIZE: usize = 128;
const WINDOW_ACK_SIZE: u32 = 2_500_000;

const CSID_PROTOCOL: u32 = 2;
const CSID_COMMAND: u32 = 3;
const CSID_AUDIO: u32 = 4;
const CSID_VIDEO: u32 = 6;

pub const MSG_SET_CHUNK_SIZE: u8 = 1;
pub const MSG_ABORT: u8 = 2;
pub const MSG_ACK: u8 = 3;
pub const MSG_USER_CONTROL: u8 = 4;
pub const MSG_WINDOW_ACK_SIZE: u8 = 5;
pub const MSG_SET_PEER_BANDWIDTH: u8 = 6;
pub const MSG_AUDIO: u8 = 8;
pub const MSG_VIDEO: u8 = 9;
pub const MSG_AMF3_COMMAND: u8 = 17;
pub const MSG_AMF0_DATA: u8 = 18;
pub const MSG_AMF0_COMMAND: u8 = 20;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(6);
const IO_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Debug, Clone)]
pub struct PublishMetadata {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub video_bitrate_kbps: u32,
    pub audio_bitrate_kbps: u32,
    pub codec: VideoCodec,
    pub vod_track_enabled: bool,
}

enum Transport {
    Plain(TcpStream),
    Tls(Box<native_tls::TlsStream<TcpStream>>),
}

impl Transport {
    fn tcp_ref(&self) -> &TcpStream {
        match self {
            Self::Plain(s) => s,
            Self::Tls(t) => t.get_ref(),
        }
    }

    fn set_read_timeout(&self, dur: Option<Duration>) {
        let _ = self.tcp_ref().set_read_timeout(dur);
    }

    fn set_write_timeout(&self, dur: Option<Duration>) {
        let _ = self.tcp_ref().set_write_timeout(dur);
    }

    /// Non-blocking TCP peek checking whether the peer sent control bytes or closed the socket.
    fn peek_status(&self) -> PeekStatus {
        let tcp = self.tcp_ref();
        if tcp.set_nonblocking(true).is_err() {
            return PeekStatus::Empty;
        }
        let mut byte = [0u8; 1];
        let status = match tcp.peek(&mut byte) {
            Ok(0) => PeekStatus::Closed,
            Ok(_) => PeekStatus::Readable,
            Err(e) if e.kind() == ErrorKind::WouldBlock => PeekStatus::Empty,
            Err(e) => PeekStatus::Error(e.to_string()),
        };
        let _ = tcp.set_nonblocking(false);
        status
    }
}

enum PeekStatus {
    Empty,
    Readable,
    Closed,
    Error(String),
}

impl Read for Transport {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(s) => s.read(buf),
            Self::Tls(t) => t.read(buf),
        }
    }
}

impl Write for Transport {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(s) => s.write(buf),
            Self::Tls(t) => t.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Plain(s) => s.flush(),
            Self::Tls(t) => t.flush(),
        }
    }
}

#[derive(Default)]
struct InboundChunkState {
    timestamp: u32,
    timestamp_delta: u32,
    msg_len: usize,
    msg_type_id: u8,
    msg_stream_id: u32,
    has_ext_ts: bool,
    buffer: Vec<u8>,
}

struct RtmpMessage {
    msg_type_id: u8,
    payload: Vec<u8>,
}

/// Clean-room RTMP 1.0 / RTMPS + Enhanced RTMP (HEVC `hvc1`) publisher client.
pub struct RtmpClient {
    transport: Transport,
    out_chunk_size: usize,
    in_chunk_size: usize,
    stream_id: u32,
    peer_window_ack_size: u32,
    bytes_received: u32,
    last_ack_sent: u32,
    inbound_chunks: HashMap<u32, InboundChunkState>,
    write_scratch: Vec<u8>,
    rtt_ms: u32,
    pending_ping: Option<(u32, std::time::Instant)>,
    ping_seq: u32,
}

impl RtmpClient {
    /// Connects over TCP (or TLS via native Windows Schannel for `rtmps://`), performs the RTMP
    /// handshake + publish negotiation, and transmits `@setDataFrame` / `onMetaData`.
    pub fn connect_and_publish(url: &ParsedRtmpUrl, meta: &PublishMetadata) -> Result<Self> {
        let addr_str = url.socket_addr_string();
        let addrs: Vec<_> = addr_str
            .to_socket_addrs()
            .with_context(|| format!("No se pudo resolver el host '{}'", url.host))?
            .collect();
        if addrs.is_empty() {
            return Err(anyhow!("DNS no devolvió direcciones para '{}'", url.host));
        }

        let mut last_err = None;
        let mut connected_tcp = None;
        for addr in addrs {
            match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
                Ok(tcp) => {
                    connected_tcp = Some(tcp);
                    break;
                }
                Err(e) => last_err = Some(e),
            }
        }
        let tcp = connected_tcp.ok_or_else(|| {
            anyhow!(
                "No se pudo conectar a {}: {}",
                addr_str,
                last_err
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "tiempo agotado".to_string())
            )
        })?;

        let _ = tcp.set_nodelay(true);
        // Cap kernel TCP send buffer at 256 KiB (~320 ms @ 6.4 Mbps) to prevent silent bufferbloat.
        zlive_gpu::set_tcp_send_buffer_size(&tcp, 256 * 1024);
        let _ = tcp.set_read_timeout(Some(IO_TIMEOUT));
        let _ = tcp.set_write_timeout(Some(IO_TIMEOUT));

        let transport = match url.scheme {
            RtmpScheme::Rtmp => Transport::Plain(tcp),
            RtmpScheme::Rtmps => {
                let connector = TlsConnector::new()
                    .context("Error inicializando TLS (Schannel) para RTMPS")?;
                let tls = connector
                    .connect(&url.host, tcp)
                    .map_err(|e| anyhow!("Error en handshake TLS con '{}': {e}", url.host))?;
                Transport::Tls(Box::new(tls))
            }
        };

        let mut client = Self {
            transport,
            out_chunk_size: DEFAULT_IN_CHUNK_SIZE,
            in_chunk_size: DEFAULT_IN_CHUNK_SIZE,
            stream_id: 0,
            peer_window_ack_size: 0,
            bytes_received: 0,
            last_ack_sent: 0,
            inbound_chunks: HashMap::new(),
            write_scratch: Vec::with_capacity(64 * 1024),
            rtt_ms: 0,
            pending_ping: None,
            ping_seq: 1,
        };

        client.perform_handshake()?;
        client.negotiate_publish(url, meta)?;
        Ok(client)
    }

    /// Latest measured RTMP round-trip latency in milliseconds (from handshake & PingResponse).
    pub fn rtt_ms(&self) -> u32 {
        self.rtt_ms
    }

    /// Sends an RTMP User Control `PingRequest` (event type 6) to measure live ingest RTT.
    pub fn send_ping_request(&mut self) -> Result<()> {
        let token = self.ping_seq;
        self.ping_seq = self.ping_seq.wrapping_add(1).max(1);
        let mut payload = [0u8; 6];
        payload[0..2].copy_from_slice(&6u16.to_be_bytes()); // EventType 6 = PingRequest
        payload[2..6].copy_from_slice(&token.to_be_bytes());
        self.write_message(CSID_PROTOCOL, 0, MSG_USER_CONTROL, 0, &payload)?;
        self.transport.flush()?;
        self.pending_ping = Some((token, std::time::Instant::now()));
        Ok(())
    }

    /// Performs a full TCP/TLS + RTMP handshake + `publish` negotiation against `url`,
    /// immediately unpublishes gracefully, and returns the measured round-trip setup duration.
    pub fn test_connection(url: &ParsedRtmpUrl, meta: &PublishMetadata) -> Result<Duration> {
        let start = std::time::Instant::now();
        let mut client = Self::connect_and_publish(url, meta)?;
        let elapsed = start.elapsed();
        client.shutdown_graceful(&url.stream_key);
        Ok(elapsed)
    }

    fn perform_handshake(&mut self) -> Result<()> {
        let mut c0c1 = vec![0u8; 1 + HANDSHAKE_SIZE];
        c0c1[0] = RTMP_VERSION;
        // Bytes 1..9 remain 0 (timestamp + zero), fill remaining 1528 bytes with deterministic PRNG.
        let mut state = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x5A4C_4956_455F_3031)
            | 1;
        for b in &mut c0c1[9..] {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            *b = (state & 0xFF) as u8;
        }

        let hs_start = std::time::Instant::now();
        self.transport
            .write_all(&c0c1)
            .context("Error enviando C0/C1 RTMP")?;
        self.transport.flush()?;

        let mut s0 = [0u8; 1];
        self.transport
            .read_exact(&mut s0)
            .context("Error leyendo S0 RTMP")?;
        if s0[0] != RTMP_VERSION {
            return Err(anyhow!(
                "Versión RTMP no soportada por el servidor: 0x{:02X}",
                s0[0]
            ));
        }

        let mut s1 = vec![0u8; HANDSHAKE_SIZE];
        let mut s2 = vec![0u8; HANDSHAKE_SIZE];
        self.transport
            .read_exact(&mut s1)
            .context("Error leyendo S1 RTMP")?;
        self.transport
            .read_exact(&mut s2)
            .context("Error leyendo S2 RTMP")?;
        self.rtt_ms = (hs_start.elapsed().as_millis() as u32).clamp(1, 9999);

        // Echo S1 as C2 per RTMP 1.0 specification.
        self.transport
            .write_all(&s1)
            .context("Error enviando C2 RTMP")?;
        self.transport.flush()?;
        Ok(())
    }

    fn negotiate_publish(&mut self, url: &ParsedRtmpUrl, meta: &PublishMetadata) -> Result<()> {
        // 1. Set outgoing chunk size to 4096 bytes for efficient HD video framing.
        self.send_set_chunk_size(OUT_CHUNK_SIZE as u32)?;
        self.out_chunk_size = OUT_CHUNK_SIZE;

        // 2. Send `connect` command (tx = 1)
        let mut connect_props = vec![
            ("app".to_string(), Amf0Value::String(url.app.clone())),
            ("type".to_string(), Amf0Value::String("nonprivate".to_string())),
            (
                "flashVer".to_string(),
                Amf0Value::String("FMLE/3.0 (compatible; ZLive/0.1)".to_string()),
            ),
            ("tcUrl".to_string(), Amf0Value::String(url.tc_url.clone())),
            ("fpad".to_string(), Amf0Value::Boolean(false)),
            ("capabilities".to_string(), Amf0Value::Number(15.0)),
            ("audioCodecs".to_string(), Amf0Value::Number(0x0400 as f64)),
            ("videoCodecs".to_string(), Amf0Value::Number(0x0080 as f64)),
            ("videoFunction".to_string(), Amf0Value::Number(1.0)),
        ];
        let mut fourcc_list = Vec::new();
        match meta.codec {
            VideoCodec::H264 => {}
            VideoCodec::Hevc => fourcc_list.push(Amf0Value::String("hvc1".to_string())),
            VideoCodec::Av1 => fourcc_list.push(Amf0Value::String("av01".to_string())),
        }
        if meta.vod_track_enabled {
            fourcc_list.push(Amf0Value::String("mp4a".to_string()));
            // CapsExMask::Multitrack = 0x04
            connect_props.push(("capsEx".to_string(), Amf0Value::Number(4.0)));
        }
        if !fourcc_list.is_empty() {
            connect_props.push(("fourCcList".to_string(), Amf0Value::StrictArray(fourcc_list)));
        }

        let connect_payload = encode_values(&[
            Amf0Value::String("connect".to_string()),
            Amf0Value::Number(1.0),
            Amf0Value::Object(connect_props),
        ]);
        self.write_message(CSID_COMMAND, 0, MSG_AMF0_COMMAND, 0, &connect_payload)?;
        self.transport.flush()?;

        self.wait_for_transaction_result(1, "connect")?;

        // 3. Send OBS/FMLE-compatible `releaseStream`, `FCPublish`, and `createStream` (tx = 2, 3, 4)
        let release_payload = encode_values(&[
            Amf0Value::String("releaseStream".to_string()),
            Amf0Value::Number(2.0),
            Amf0Value::Null,
            Amf0Value::String(url.stream_key.clone()),
        ]);
        self.write_message(CSID_COMMAND, 0, MSG_AMF0_COMMAND, 0, &release_payload)?;

        let fc_publish_payload = encode_values(&[
            Amf0Value::String("FCPublish".to_string()),
            Amf0Value::Number(3.0),
            Amf0Value::Null,
            Amf0Value::String(url.stream_key.clone()),
        ]);
        self.write_message(CSID_COMMAND, 0, MSG_AMF0_COMMAND, 0, &fc_publish_payload)?;

        let create_stream_payload = encode_values(&[
            Amf0Value::String("createStream".to_string()),
            Amf0Value::Number(4.0),
            Amf0Value::Null,
        ]);
        self.write_message(CSID_COMMAND, 0, MSG_AMF0_COMMAND, 0, &create_stream_payload)?;
        self.transport.flush()?;

        let create_resp = self.wait_for_transaction_result(4, "createStream")?;
        let assigned_id = create_resp
            .get(3)
            .and_then(Amf0Value::as_f64)
            .map(|n| n as u32)
            .unwrap_or(1)
            .max(1);
        self.stream_id = assigned_id;

        // 4. Send `publish(stream_key, "live")` on assigned stream_id (tx = 5)
        let publish_payload = encode_values(&[
            Amf0Value::String("publish".to_string()),
            Amf0Value::Number(5.0),
            Amf0Value::Null,
            Amf0Value::String(url.stream_key.clone()),
            Amf0Value::String("live".to_string()),
        ]);
        self.write_message(
            CSID_COMMAND,
            0,
            MSG_AMF0_COMMAND,
            self.stream_id,
            &publish_payload,
        )?;
        self.transport.flush()?;

        self.wait_for_publish_start()?;

        // 5. Send `@setDataFrame` / `onMetaData`
        let metadata = build_on_metadata(
            meta.width,
            meta.height,
            meta.fps,
            meta.video_bitrate_kbps,
            meta.audio_bitrate_kbps,
            meta.codec,
        );
        self.write_message(CSID_COMMAND, 0, MSG_AMF0_DATA, self.stream_id, &metadata)?;
        self.transport.flush()?;
        Ok(())
    }

    /// Sends a pre-packetized FLV Video tag payload (sequence header or coded frame)
    /// and returns total wire bytes written.
    pub fn send_video(&mut self, timestamp_ms: u32, flv_payload: &[u8]) -> Result<usize> {
        let written = self.write_message(
            CSID_VIDEO,
            timestamp_ms,
            MSG_VIDEO,
            self.stream_id,
            flv_payload,
        )?;
        self.transport.flush()?;
        Ok(written)
    }

    /// Sends a pre-packetized FLV Audio tag payload (AAC sequence header or raw frame)
    /// and returns total wire bytes written.
    pub fn send_audio(&mut self, timestamp_ms: u32, flv_payload: &[u8]) -> Result<usize> {
        let written = self.write_message(
            CSID_AUDIO,
            timestamp_ms,
            MSG_AUDIO,
            self.stream_id,
            flv_payload,
        )?;
        self.transport.flush()?;
        Ok(written)
    }

    /// Checks for incoming server control frames (PingRequest, WindowAckSize, onStatus errors)
    /// without blocking when the receive buffer is empty.
    pub fn poll_control_messages(&mut self) -> Result<()> {
        for iter in 0..16 {
            let need_short_timeout = match self.transport.peek_status() {
                PeekStatus::Empty => {
                    // For plain TCP, `peek` is exact: no bytes waiting means nothing to read.
                    // For TLS, a previous TLS record might still hold one piggybacked RTMP message
                    // in Schannel's decrypt buffer, so probe once briefly after reading a message.
                    if iter > 0 && matches!(self.transport, Transport::Tls(_)) {
                        true
                    } else {
                        break;
                    }
                }
                PeekStatus::Closed => {
                    return Err(anyhow!("El servidor cerró la conexión RTMP"));
                }
                PeekStatus::Error(err) => {
                    return Err(anyhow!("Error de socket RTMP: {err}"));
                }
                PeekStatus::Readable => false,
            };

            let read_res = self.read_one_raw_message(need_short_timeout);
            let msg = match read_res {
                Ok(Some(m)) => m,
                Ok(None) => break, // Clean timeout on initial byte probe -> no buffered TLS data
                Err(e) => return Err(e),
            };

            if self.handle_protocol_control(msg.msg_type_id, &msg.payload)? {
                continue;
            }

            if let Some(cmd) = self.decode_command_if_any(&msg)? {
                let name = cmd.first().and_then(Amf0Value::as_str).unwrap_or("");
                if name == "onStatus"
                    && let Some(info) = cmd.get(3)
                {
                    let level = info.get_prop("level").and_then(Amf0Value::as_str).unwrap_or("");
                    let code = info.get_prop("code").and_then(Amf0Value::as_str).unwrap_or("");
                    if level == "error"
                        || code.contains("Rejected")
                        || code.contains("Failed")
                        || code.contains("UnpublishSuccess")
                    {
                        let desc = info
                            .get_prop("description")
                            .and_then(Amf0Value::as_str)
                            .unwrap_or(code);
                        return Err(anyhow!("Servidor RTMP detuvo emisión: {code} ({desc})"));
                    }
                } else if name == "close" {
                    return Err(anyhow!("El servidor RTMP solicitó cierre de sesión"));
                }
            }
        }
        Ok(())
    }

    /// Best-effort graceful unpublish & stream deletion before dropping the socket.
    pub fn shutdown_graceful(&mut self, stream_key: &str) {
        self.transport
            .set_write_timeout(Some(Duration::from_millis(400)));
        let fc_unpub = encode_values(&[
            Amf0Value::String("FCUnpublish".to_string()),
            Amf0Value::Number(6.0),
            Amf0Value::Null,
            Amf0Value::String(stream_key.to_string()),
        ]);
        let _ = self.write_message(CSID_COMMAND, 0, MSG_AMF0_COMMAND, 0, &fc_unpub);

        let del_stream = encode_values(&[
            Amf0Value::String("deleteStream".to_string()),
            Amf0Value::Number(7.0),
            Amf0Value::Null,
            Amf0Value::Number(self.stream_id as f64),
        ]);
        let _ = self.write_message(CSID_COMMAND, 0, MSG_AMF0_COMMAND, 0, &del_stream);
        let _ = self.transport.flush();
    }

    fn wait_for_transaction_result(
        &mut self,
        expected_tx: u32,
        op_name: &str,
    ) -> Result<Vec<Amf0Value>> {
        for _ in 0..64 {
            let msg = self.read_message()?;
            let Some(values) = self.decode_command_if_any(&msg)? else {
                continue;
            };
            let cmd = values.first().and_then(Amf0Value::as_str).unwrap_or("");
            let tx = values.get(1).and_then(Amf0Value::as_f64).unwrap_or(-1.0) as i64;
            if tx != expected_tx as i64 {
                continue;
            }
            if cmd == "_result" {
                return Ok(values);
            }
            if cmd == "_error" {
                let detail = extract_status_detail(values.get(3));
                return Err(anyhow!("Servidor rechazó {op_name}: {detail}"));
            }
        }
        Err(anyhow!(
            "No se recibió respuesta del servidor RTMP para '{op_name}'"
        ))
    }

    fn wait_for_publish_start(&mut self) -> Result<()> {
        for _ in 0..64 {
            let msg = self.read_message()?;
            let Some(values) = self.decode_command_if_any(&msg)? else {
                continue;
            };
            let cmd = values.first().and_then(Amf0Value::as_str).unwrap_or("");
            if cmd == "onStatus" {
                let info = values.get(3);
                let level = info
                    .and_then(|v| v.get_prop("level"))
                    .and_then(Amf0Value::as_str)
                    .unwrap_or("");
                let code = info
                    .and_then(|v| v.get_prop("code"))
                    .and_then(Amf0Value::as_str)
                    .unwrap_or("");
                if code == "NetStream.Publish.Start" || level == "status" {
                    return Ok(());
                }
                if level == "error" || code.contains("BadName") || code.contains("Rejected") {
                    let detail = extract_status_detail(info);
                    return Err(anyhow!("Publicación RTMP rechazada: {detail}"));
                }
            } else if cmd == "_error" {
                let tx = values.get(1).and_then(Amf0Value::as_f64).unwrap_or(-1.0) as i64;
                if tx == 5 {
                    let detail = extract_status_detail(values.get(3));
                    return Err(anyhow!("Error al publicar stream: {detail}"));
                }
            }
        }
        Err(anyhow!(
            "Tiempo agotado esperando NetStream.Publish.Start"
        ))
    }

    fn decode_command_if_any(&self, msg: &RtmpMessage) -> Result<Option<Vec<Amf0Value>>> {
        match msg.msg_type_id {
            MSG_AMF0_COMMAND => Ok(Some(decode_values(&msg.payload)?)),
            MSG_AMF3_COMMAND => {
                if msg.payload.len() > 1 {
                    Ok(Some(decode_values(&msg.payload[1..])?))
                } else {
                    Ok(None)
                }
            }
            _ => Ok(None),
        }
    }

    fn send_set_chunk_size(&mut self, size: u32) -> Result<()> {
        let payload = (size & 0x7FFF_FFFF).to_be_bytes();
        self.write_message(CSID_PROTOCOL, 0, MSG_SET_CHUNK_SIZE, 0, &payload)?;
        Ok(())
    }

    fn send_window_ack_size(&mut self, size: u32) -> Result<()> {
        let payload = size.to_be_bytes();
        self.write_message(CSID_PROTOCOL, 0, MSG_WINDOW_ACK_SIZE, 0, &payload)?;
        Ok(())
    }

    fn send_ack(&mut self, sequence: u32) -> Result<()> {
        let payload = sequence.to_be_bytes();
        self.write_message(CSID_PROTOCOL, 0, MSG_ACK, 0, &payload)?;
        self.transport.flush()?;
        Ok(())
    }

    fn send_ping_response(&mut self, ping_ts_bytes: [u8; 4]) -> Result<()> {
        let mut payload = [0u8; 6];
        payload[0..2].copy_from_slice(&7u16.to_be_bytes()); // EventType 7 = PingResponse
        payload[2..6].copy_from_slice(&ping_ts_bytes);
        self.write_message(CSID_PROTOCOL, 0, MSG_USER_CONTROL, 0, &payload)?;
        self.transport.flush()?;
        Ok(())
    }

    fn write_message(
        &mut self,
        csid: u32,
        timestamp_ms: u32,
        msg_type_id: u8,
        msg_stream_id: u32,
        payload: &[u8],
    ) -> Result<usize> {
        let len = payload.len();
        if len > 0x00FF_FFFF {
            return Err(anyhow!("RTMP message exceeds 16 MiB limit"));
        }

        let ext_ts = timestamp_ms >= 0x00FF_FFFF;
        let ts_field = if ext_ts { 0x00FF_FFFF } else { timestamp_ms };

        self.write_scratch.clear();
        // FMT 0 full chunk header (12 bytes + optional 4B extended timestamp)
        self.write_scratch.push((csid as u8) & 0x3F);
        self.write_scratch.push(((ts_field >> 16) & 0xFF) as u8);
        self.write_scratch.push(((ts_field >> 8) & 0xFF) as u8);
        self.write_scratch.push((ts_field & 0xFF) as u8);
        self.write_scratch.push(((len >> 16) & 0xFF) as u8);
        self.write_scratch.push(((len >> 8) & 0xFF) as u8);
        self.write_scratch.push((len & 0xFF) as u8);
        self.write_scratch.push(msg_type_id);
        // RTMP chunk header Message Stream ID is explicitly LITTLE-ENDIAN!
        self.write_scratch
            .extend_from_slice(&msg_stream_id.to_le_bytes());
        if ext_ts {
            self.write_scratch
                .extend_from_slice(&timestamp_ms.to_be_bytes());
        }

        let first_end = len.min(self.out_chunk_size);
        self.write_scratch
            .extend_from_slice(&payload[..first_end]);
        let mut offset = first_end;

        while offset < len {
            // FMT 3 continuation chunk header
            self.write_scratch.push(0xC0 | ((csid as u8) & 0x3F));
            if ext_ts {
                self.write_scratch
                    .extend_from_slice(&timestamp_ms.to_be_bytes());
            }
            let next_end = (offset + self.out_chunk_size).min(len);
            self.write_scratch
                .extend_from_slice(&payload[offset..next_end]);
            offset = next_end;
        }

        let wire_bytes = self.write_scratch.len();
        self.transport.write_all(&self.write_scratch)?;
        Ok(wire_bytes)
    }

    fn read_exact_counted(&mut self, buf: &mut [u8]) -> Result<()> {
        self.transport.read_exact(buf)?;
        self.bytes_received = self.bytes_received.wrapping_add(buf.len() as u32);
        Ok(())
    }

    /// Reads messages until a non-protocol application message arrives (used during handshake).
    fn read_message(&mut self) -> Result<RtmpMessage> {
        loop {
            let msg = self
                .read_one_raw_message(false)?
                .ok_or_else(|| anyhow!("Tiempo agotado leyendo respuesta RTMP"))?;
            if self.handle_protocol_control(msg.msg_type_id, &msg.payload)? {
                continue;
            }
            return Ok(msg);
        }
    }

    /// Reads chunks until ONE complete RTMP message (including protocol control messages) is
    /// assembled. When `probe_first_byte` is true, returns `Ok(None)` cleanly if no byte is ready
    /// within 2 ms without disturbing any chunk state.
    fn read_one_raw_message(&mut self, probe_first_byte: bool) -> Result<Option<RtmpMessage>> {
        let mut first_chunk = true;
        loop {
            let mut b0 = [0u8; 1];
            if first_chunk && probe_first_byte {
                self.transport
                    .set_read_timeout(Some(Duration::from_millis(2)));
                let res = self.transport.read_exact(&mut b0);
                self.transport.set_read_timeout(Some(IO_TIMEOUT));
                match res {
                    Ok(()) => {
                        self.bytes_received = self.bytes_received.wrapping_add(1);
                    }
                    Err(e)
                        if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                    {
                        return Ok(None);
                    }
                    Err(e) => return Err(e.into()),
                }
            } else {
                self.read_exact_counted(&mut b0)?;
            }
            first_chunk = false;

            let fmt = (b0[0] >> 6) & 0x03;
            let raw_csid = (b0[0] & 0x3F) as u32;
            let csid = match raw_csid {
                0 => {
                    let mut b1 = [0u8; 1];
                    self.read_exact_counted(&mut b1)?;
                    64 + b1[0] as u32
                }
                1 => {
                    let mut b = [0u8; 2];
                    self.read_exact_counted(&mut b)?;
                    64 + b[0] as u32 + 256 * b[1] as u32
                }
                id => id,
            };

            let mut hdr_buf = [0u8; 11];
            let mut ext_ts_buf = [0u8; 4];

            let prev_has_ext = self
                .inbound_chunks
                .get(&csid)
                .is_some_and(|s| s.has_ext_ts);

            match fmt {
                0 => {
                    self.read_exact_counted(&mut hdr_buf)?;
                    let ts_raw = u32::from_be_bytes([0, hdr_buf[0], hdr_buf[1], hdr_buf[2]]);
                    let msg_len =
                        u32::from_be_bytes([0, hdr_buf[3], hdr_buf[4], hdr_buf[5]]) as usize;
                    let msg_type_id = hdr_buf[6];
                    let msg_stream_id =
                        u32::from_le_bytes([hdr_buf[7], hdr_buf[8], hdr_buf[9], hdr_buf[10]]);
                    let has_ext_ts = ts_raw == 0x00FF_FFFF;
                    let ts = if has_ext_ts {
                        self.read_exact_counted(&mut ext_ts_buf)?;
                        u32::from_be_bytes(ext_ts_buf)
                    } else {
                        ts_raw
                    };
                    let st = self.inbound_chunks.entry(csid).or_default();
                    st.timestamp = ts;
                    st.timestamp_delta = 0;
                    st.msg_len = msg_len;
                    st.msg_type_id = msg_type_id;
                    st.msg_stream_id = msg_stream_id;
                    st.has_ext_ts = has_ext_ts;
                }
                1 => {
                    self.read_exact_counted(&mut hdr_buf[..7])?;
                    let delta_raw = u32::from_be_bytes([0, hdr_buf[0], hdr_buf[1], hdr_buf[2]]);
                    let msg_len =
                        u32::from_be_bytes([0, hdr_buf[3], hdr_buf[4], hdr_buf[5]]) as usize;
                    let msg_type_id = hdr_buf[6];
                    let has_ext_ts = delta_raw == 0x00FF_FFFF;
                    let delta = if has_ext_ts {
                        self.read_exact_counted(&mut ext_ts_buf)?;
                        u32::from_be_bytes(ext_ts_buf)
                    } else {
                        delta_raw
                    };
                    let st = self.inbound_chunks.entry(csid).or_default();
                    if st.buffer.is_empty() {
                        st.timestamp = st.timestamp.wrapping_add(delta);
                    }
                    st.timestamp_delta = delta;
                    st.msg_len = msg_len;
                    st.msg_type_id = msg_type_id;
                    st.has_ext_ts = has_ext_ts;
                }
                2 => {
                    self.read_exact_counted(&mut hdr_buf[..3])?;
                    let delta_raw = u32::from_be_bytes([0, hdr_buf[0], hdr_buf[1], hdr_buf[2]]);
                    let has_ext_ts = delta_raw == 0x00FF_FFFF;
                    let delta = if has_ext_ts {
                        self.read_exact_counted(&mut ext_ts_buf)?;
                        u32::from_be_bytes(ext_ts_buf)
                    } else {
                        delta_raw
                    };
                    let st = self.inbound_chunks.entry(csid).or_default();
                    if st.buffer.is_empty() {
                        st.timestamp = st.timestamp.wrapping_add(delta);
                    }
                    st.timestamp_delta = delta;
                    st.has_ext_ts = has_ext_ts;
                }
                3 => {
                    if prev_has_ext {
                        self.read_exact_counted(&mut ext_ts_buf)?;
                    }
                    let st = self.inbound_chunks.entry(csid).or_default();
                    if st.buffer.is_empty() {
                        st.timestamp = st.timestamp.wrapping_add(st.timestamp_delta);
                    }
                }
                _ => unreachable!(),
            }

            let (remaining, msg_type_id) = {
                let st = self.inbound_chunks.entry(csid).or_default();
                if st.msg_len > 16 * 1024 * 1024 {
                    return Err(anyhow!("Mensaje RTMP entrante demasiado grande"));
                }
                (st.msg_len.saturating_sub(st.buffer.len()), st.msg_type_id)
            };

            let to_read = remaining.min(self.in_chunk_size);
            if to_read > 0 {
                let mut chunk = vec![0u8; to_read];
                self.read_exact_counted(&mut chunk)?;
                if let Some(st) = self.inbound_chunks.get_mut(&csid) {
                    st.buffer.extend_from_slice(&chunk);
                }
            }

            if self.peer_window_ack_size > 0
                && self.bytes_received.wrapping_sub(self.last_ack_sent) >= self.peer_window_ack_size
            {
                self.last_ack_sent = self.bytes_received;
                let _ = self.send_ack(self.bytes_received);
            }

            let completed = self.inbound_chunks.get_mut(&csid).and_then(|st| {
                if st.buffer.len() >= st.msg_len {
                    Some(std::mem::take(&mut st.buffer))
                } else {
                    None
                }
            });

            if let Some(payload) = completed {
                return Ok(Some(RtmpMessage {
                    msg_type_id,
                    payload,
                }));
            }
        }
    }

    fn handle_protocol_control(&mut self, msg_type_id: u8, payload: &[u8]) -> Result<bool> {
        match msg_type_id {
            MSG_SET_CHUNK_SIZE => {
                if payload.len() >= 4 {
                    let sz =
                        (u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]])
                            & 0x7FFF_FFFF) as usize;
                    if sz >= 1 {
                        self.in_chunk_size = sz.min(16 * 1024 * 1024);
                        debug!(in_chunk_size = self.in_chunk_size, "RTMP peer SetChunkSize");
                    }
                }
                Ok(true)
            }
            MSG_ABORT => {
                if payload.len() >= 4 {
                    let csid =
                        u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
                    if let Some(st) = self.inbound_chunks.get_mut(&csid) {
                        st.buffer.clear();
                    }
                }
                Ok(true)
            }
            MSG_ACK => Ok(true),
            MSG_WINDOW_ACK_SIZE => {
                if payload.len() >= 4 {
                    self.peer_window_ack_size =
                        u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
                    let _ = self.send_window_ack_size(WINDOW_ACK_SIZE);
                    let _ = self.transport.flush();
                }
                Ok(true)
            }
            MSG_SET_PEER_BANDWIDTH => {
                if payload.len() >= 4 {
                    let bw = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
                    if bw > 0 {
                        let _ = self.send_window_ack_size(bw.min(WINDOW_ACK_SIZE));
                        let _ = self.transport.flush();
                    }
                }
                Ok(true)
            }
            MSG_USER_CONTROL => {
                if payload.len() >= 6 {
                    let event_type = u16::from_be_bytes([payload[0], payload[1]]);
                    if event_type == 6 {
                        // PingRequest -> immediately answer PingResponse!
                        let ts = [payload[2], payload[3], payload[4], payload[5]];
                        self.send_ping_response(ts)?;
                    } else if event_type == 7
                        && let Some((expected, sent_at)) = self.pending_ping
                    {
                        let echoed = u32::from_be_bytes([
                            payload[2], payload[3], payload[4], payload[5],
                        ]);
                        if echoed == expected {
                            let sample = (sent_at.elapsed().as_millis() as u32).clamp(1, 9999);
                            self.rtt_ms = if self.rtt_ms == 0 {
                                sample
                            } else {
                                (self.rtt_ms * 3 + sample) / 4
                            };
                            self.pending_ping = None;
                        }
                    }
                }
                Ok(true)
            }
            _ => Ok(false),
        }
    }
}

fn extract_status_detail(val: Option<&Amf0Value>) -> String {
    let Some(v) = val else {
        return "respuesta desconocida".to_string();
    };
    let code = v.get_prop("code").and_then(Amf0Value::as_str).unwrap_or("");
    let desc = v
        .get_prop("description")
        .and_then(Amf0Value::as_str)
        .unwrap_or("");
    match (code.is_empty(), desc.is_empty()) {
        (false, false) => format!("{code}: {desc}"),
        (false, true) => code.to_string(),
        (true, false) => desc.to_string(),
        (true, true) => "rechazado por el servidor".to_string(),
    }
}
