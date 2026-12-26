use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::Result;

use crate::amf0::{Amf0Value, decode_values, encode_values};
use crate::rtmp::{
    MSG_AMF0_COMMAND, MSG_AMF0_DATA, MSG_AUDIO, MSG_SET_CHUNK_SIZE, MSG_USER_CONTROL, MSG_VIDEO,
    MSG_WINDOW_ACK_SIZE,
};

#[derive(Debug, Clone, Default)]
pub struct MockServerSnapshot {
    pub total_connections: usize,
    pub published_keys: Vec<String>,
    pub metadata_count: usize,
    pub video_packets: usize,
    pub audio_packets: usize,
    pub ping_responses: usize,
}

/// Lightweight in-process RTMP 1.0 server bound to `127.0.0.1:0` for unit tests and `--selftest-stream`.
pub struct MockRtmpServer {
    port: u16,
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<MockServerSnapshot>>,
    active_sockets: Arc<Mutex<Vec<TcpStream>>>,
    join: Option<JoinHandle<()>>,
}

impl MockRtmpServer {
    pub fn start() -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;

        let stop = Arc::new(AtomicBool::new(false));
        let state = Arc::new(Mutex::new(MockServerSnapshot::default()));
        let active_sockets = Arc::new(Mutex::new(Vec::<TcpStream>::new()));

        let stop_bg = Arc::clone(&stop);
        let state_bg = Arc::clone(&state);
        let socks_bg = Arc::clone(&active_sockets);

        let join = thread::Builder::new()
            .name("zlive-mock-rtmp".to_string())
            .spawn(move || {
                while !stop_bg.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            if let Ok(dup) = stream.try_clone()
                                && let Ok(mut list) = socks_bg.lock()
                            {
                                list.push(dup);
                            }
                            if let Ok(mut s) = state_bg.lock() {
                                s.total_connections += 1;
                            }
                            let c_stop = Arc::clone(&stop_bg);
                            let c_state = Arc::clone(&state_bg);
                            let _ = thread::spawn(move || {
                                let _ = handle_mock_client(stream, c_state, c_stop);
                            });
                        }
                        Err(e) if e.kind() == ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(10));
                        }
                        Err(_) => break,
                    }
                }
            })?;

        Ok(Self {
            port,
            stop,
            state,
            active_sockets,
            join: Some(join),
        })
    }

    pub fn rtmp_url(&self, app: &str) -> String {
        format!("rtmp://127.0.0.1:{}/{app}/", self.port)
    }

    pub fn snapshot(&self) -> MockServerSnapshot {
        self.state.lock().map(|g| g.clone()).unwrap_or_default()
    }

    /// Forcefully shuts down all currently open client sockets to verify auto-reconnection.
    pub fn drop_all_clients(&self) {
        if let Ok(mut list) = self.active_sockets.lock() {
            for s in list.drain(..) {
                let _ = s.shutdown(Shutdown::Both);
            }
        }
    }
}

impl Drop for MockRtmpServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.drop_all_clients();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

#[derive(Default)]
struct ServerChunk {
    msg_len: usize,
    msg_type_id: u8,
    has_ext_ts: bool,
    buf: Vec<u8>,
}

fn handle_mock_client(
    mut stream: TcpStream,
    state: Arc<Mutex<MockServerSnapshot>>,
    stop: Arc<AtomicBool>,
) -> Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_millis(200)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;

    // Handshake: read C0+C1, send S0+S1+S2, read C2.
    let mut c0c1 = vec![0u8; 1 + 1536];
    read_exact_retry(&mut stream, &mut c0c1, &stop)?;
    let mut s_resp = vec![0u8; 1 + 1536 + 1536];
    s_resp[0] = 0x03;
    s_resp[1 + 1536..].copy_from_slice(&c0c1[1..]);
    stream.write_all(&s_resp)?;
    stream.flush()?;
    let mut c2 = vec![0u8; 1536];
    read_exact_retry(&mut stream, &mut c2, &stop)?;

    let mut in_chunk_size = 128usize;
    let mut chunks: HashMap<u32, ServerChunk> = HashMap::new();
    let mut sent_ping = false;

    while !stop.load(Ordering::Relaxed) {
        let mut b0 = [0u8; 1];
        if read_exact_retry(&mut stream, &mut b0, &stop).is_err() {
            break;
        }
        let fmt = (b0[0] >> 6) & 0x03;
        let csid = (b0[0] & 0x3F) as u32;

        let prev_ext = chunks.get(&csid).is_some_and(|c| c.has_ext_ts);
        let mut hdr = [0u8; 11];
        let mut ext = [0u8; 4];

        match fmt {
            0 => {
                read_exact_retry(&mut stream, &mut hdr, &stop)?;
                let ts = u32::from_be_bytes([0, hdr[0], hdr[1], hdr[2]]);
                let len = u32::from_be_bytes([0, hdr[3], hdr[4], hdr[5]]) as usize;
                let ty = hdr[6];
                let has_ext = ts == 0x00FF_FFFF;
                if has_ext {
                    read_exact_retry(&mut stream, &mut ext, &stop)?;
                }
                let st = chunks.entry(csid).or_default();
                st.msg_len = len;
                st.msg_type_id = ty;
                st.has_ext_ts = has_ext;
            }
            1 => {
                read_exact_retry(&mut stream, &mut hdr[..7], &stop)?;
                let ts = u32::from_be_bytes([0, hdr[0], hdr[1], hdr[2]]);
                let len = u32::from_be_bytes([0, hdr[3], hdr[4], hdr[5]]) as usize;
                let ty = hdr[6];
                let has_ext = ts == 0x00FF_FFFF;
                if has_ext {
                    read_exact_retry(&mut stream, &mut ext, &stop)?;
                }
                let st = chunks.entry(csid).or_default();
                st.msg_len = len;
                st.msg_type_id = ty;
                st.has_ext_ts = has_ext;
            }
            2 => {
                read_exact_retry(&mut stream, &mut hdr[..3], &stop)?;
                let ts = u32::from_be_bytes([0, hdr[0], hdr[1], hdr[2]]);
                let has_ext = ts == 0x00FF_FFFF;
                if has_ext {
                    read_exact_retry(&mut stream, &mut ext, &stop)?;
                }
                let st = chunks.entry(csid).or_default();
                st.has_ext_ts = has_ext;
            }
            3 => {
                if prev_ext {
                    read_exact_retry(&mut stream, &mut ext, &stop)?;
                }
            }
            _ => unreachable!(),
        }

        let (rem, ty) = {
            let st = chunks.entry(csid).or_default();
            (st.msg_len.saturating_sub(st.buf.len()), st.msg_type_id)
        };
        let to_read = rem.min(in_chunk_size);
        if to_read > 0 {
            let mut part = vec![0u8; to_read];
            read_exact_retry(&mut stream, &mut part, &stop)?;
            if let Some(st) = chunks.get_mut(&csid) {
                st.buf.extend_from_slice(&part);
            }
        }

        let completed = chunks.get_mut(&csid).and_then(|st| {
            if st.buf.len() >= st.msg_len {
                Some(std::mem::take(&mut st.buf))
            } else {
                None
            }
        });

        let Some(payload) = completed else {
            continue;
        };

        match ty {
            MSG_SET_CHUNK_SIZE if payload.len() >= 4 => {
                let sz = (u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]])
                    & 0x7FFF_FFFF) as usize;
                if sz > 0 {
                    in_chunk_size = sz;
                }
            }
            MSG_AMF0_COMMAND => {
                let Ok(vals) = decode_values(&payload) else {
                    continue;
                };
                let cmd = vals.first().and_then(Amf0Value::as_str).unwrap_or("");
                let tx = vals.get(1).and_then(Amf0Value::as_f64).unwrap_or(0.0);
                match cmd {
                    "connect" => {
                        write_server_msg(
                            &mut stream,
                            2,
                            MSG_WINDOW_ACK_SIZE,
                            0,
                            &2_500_000u32.to_be_bytes(),
                        )?;
                        let resp = encode_values(&[
                            Amf0Value::String("_result".to_string()),
                            Amf0Value::Number(tx),
                            Amf0Value::Object(vec![(
                                "fmsVer".to_string(),
                                Amf0Value::String("ZLiveMock/1.0".to_string()),
                            )]),
                            Amf0Value::Object(vec![
                                ("level".to_string(), Amf0Value::String("status".to_string())),
                                (
                                    "code".to_string(),
                                    Amf0Value::String("NetConnection.Connect.Success".to_string()),
                                ),
                            ]),
                        ]);
                        write_server_msg(&mut stream, 3, MSG_AMF0_COMMAND, 0, &resp)?;
                    }
                    "createStream" => {
                        let resp = encode_values(&[
                            Amf0Value::String("_result".to_string()),
                            Amf0Value::Number(tx),
                            Amf0Value::Null,
                            Amf0Value::Number(1.0),
                        ]);
                        write_server_msg(&mut stream, 3, MSG_AMF0_COMMAND, 0, &resp)?;
                    }
                    "publish" => {
                        let key = vals
                            .get(3)
                            .and_then(Amf0Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        if let Ok(mut s) = state.lock() {
                            s.published_keys.push(key);
                        }
                        let resp = encode_values(&[
                            Amf0Value::String("onStatus".to_string()),
                            Amf0Value::Number(0.0),
                            Amf0Value::Null,
                            Amf0Value::Object(vec![
                                ("level".to_string(), Amf0Value::String("status".to_string())),
                                (
                                    "code".to_string(),
                                    Amf0Value::String("NetStream.Publish.Start".to_string()),
                                ),
                                (
                                    "description".to_string(),
                                    Amf0Value::String("Publishing started".to_string()),
                                ),
                            ]),
                        ]);
                        write_server_msg(&mut stream, 3, MSG_AMF0_COMMAND, 1, &resp)?;
                    }
                    _ => {}
                }
            }
            MSG_AMF0_DATA => {
                if let Ok(mut s) = state.lock() {
                    s.metadata_count += 1;
                }
            }
            MSG_VIDEO => {
                if let Ok(mut s) = state.lock() {
                    s.video_packets += 1;
                }
                if !sent_ping {
                    // Exercise server PingRequest -> client PingResponse handling!
                    sent_ping = true;
                    let ping = [0x00, 0x06, 0x12, 0x34, 0x56, 0x78];
                    let _ = write_server_msg(&mut stream, 2, MSG_USER_CONTROL, 0, &ping);
                }
            }
            MSG_AUDIO => {
                if let Ok(mut s) = state.lock() {
                    s.audio_packets += 1;
                }
            }
            MSG_USER_CONTROL => {
                if payload.len() >= 6 && u16::from_be_bytes([payload[0], payload[1]]) == 7
                    && let Ok(mut s) = state.lock()
                {
                    s.ping_responses += 1;
                }
            }
            _ => {}
        }
    }

    Ok(())
}

fn read_exact_retry(stream: &mut TcpStream, mut buf: &mut [u8], stop: &AtomicBool) -> Result<()> {
    while !buf.is_empty() {
        if stop.load(Ordering::Relaxed) {
            return Err(anyhow::anyhow!("stopped"));
        }
        match stream.read(buf) {
            Ok(0) => return Err(anyhow::anyhow!("eof")),
            Ok(n) => buf = &mut buf[n..],
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

fn write_server_msg(
    stream: &mut TcpStream,
    csid: u8,
    msg_type_id: u8,
    msg_stream_id: u32,
    payload: &[u8],
) -> Result<()> {
    let len = payload.len();
    let mut hdr = Vec::with_capacity(12 + len);
    hdr.push(csid & 0x3F);
    hdr.extend_from_slice(&[0, 0, 0]);
    hdr.push(((len >> 16) & 0xFF) as u8);
    hdr.push(((len >> 8) & 0xFF) as u8);
    hdr.push((len & 0xFF) as u8);
    hdr.push(msg_type_id);
    hdr.extend_from_slice(&msg_stream_id.to_le_bytes());

    let first = len.min(128);
    hdr.extend_from_slice(&payload[..first]);
    let mut off = first;
    while off < len {
        hdr.push(0xC0 | (csid & 0x3F));
        let next = (off + 128).min(len);
        hdr.extend_from_slice(&payload[off..next]);
        off = next;
    }
    stream.write_all(&hdr)?;
    stream.flush()?;
    Ok(())
}
