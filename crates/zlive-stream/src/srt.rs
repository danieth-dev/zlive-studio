use std::collections::VecDeque;
use std::net::{ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use tracing::debug;

use crate::url::ParsedSrtUrl;

const SRT_VERSION_5: u32 = 5;
const SRT_HANDSHAKE_TYPE_INDUCTION: u32 = 1;
const SRT_HANDSHAKE_TYPE_CONCLUSION: u32 = 0xFFFF_FFFF;
const SRT_CMD_HSREQ: u16 = 1;
const SRT_CMD_SID: u16 = 5;

const CTRL_HANDSHAKE: u16 = 0x0000;
const CTRL_KEEPALIVE: u16 = 0x0001;
const CTRL_ACK: u16 = 0x0002;
const CTRL_NAK: u16 = 0x0003;
const CTRL_SHUTDOWN: u16 = 0x0005;
const CTRL_ACKACK: u16 = 0x0006;

/// 7 * 188 MPEG-TS packets = 1316 bytes (standard SRT MTU-safe payload).
pub const SRT_MAX_PAYLOAD: usize = 1316;
const RETRANSMIT_HISTORY_CAP: usize = 512;

/// Clean-room SRT v5 caller client over UDP with HSv5 handshake, streamid negotiation,
/// ACK/ACKACK RTT tracking, and NAK-driven ARQ packet retransmission.
pub struct SrtClient {
    socket: UdpSocket,
    peer_socket_id: u32,
    local_socket_id: u32,
    started_at: Instant,
    next_seq: u32,
    next_msg: u32,
    rtt_ms: u32,
    last_keepalive: Instant,
    sent_history: VecDeque<(u32, Vec<u8>)>,
    recv_buf: [u8; 1500],
}

impl SrtClient {
    pub fn connect(url: &ParsedSrtUrl) -> Result<Self> {
        let addr_str = url.socket_addr_string();
        let addr = addr_str
            .to_socket_addrs()
            .with_context(|| format!("No se pudo resolver host SRT '{}'", url.host))?
            .next()
            .ok_or_else(|| anyhow!("DNS no devolvió direcciones para '{}'", url.host))?;

        let socket = UdpSocket::bind("0.0.0.0:0").context("Error al abrir socket UDP SRT")?;
        socket.connect(addr).context("Error al conectar socket UDP SRT")?;
        socket.set_read_timeout(Some(Duration::from_millis(200)))?;
        socket.set_write_timeout(Some(Duration::from_secs(2)))?;

        let local_socket_id = 0x5A4C_0001u32; // "ZL\x00\x01"
        let started_at = Instant::now();
        let init_seq = 1u32;

        // 1. SRT Induction Handshake
        let induction = build_handshake_packet(
            4,
            0,
            init_seq,
            SRT_HANDSHAKE_TYPE_INDUCTION,
            local_socket_id,
            0,
            0,
            &[],
        );
        let mut resp = [0u8; 1500];
        let mut resp_len = 0usize;
        for _ in 0..8 {
            socket.send(&induction)?;
            if let Ok(n) = socket.recv(&mut resp)
                && n >= 64
                && is_control_handshake(&resp[..n])
            {
                resp_len = n;
                break;
            }
        }
        if resp_len < 64 {
            return Err(anyhow!("Timeout en handshake SRT Induction con {addr_str}"));
        }

        let syn_cookie = u32::from_be_bytes([resp[44], resp[45], resp[46], resp[47]]);
        let peer_sock_from_ind = u32::from_be_bytes([resp[52], resp[53], resp[54], resp[55]]);

        // 2. SRT Conclusion Handshake with HSv5 HSREQ (+ optional Stream ID)
        let mut exts = Vec::with_capacity(64);
        // HSREQ extension (type=1, len=3 u32 words = 12 bytes)
        exts.extend_from_slice(&SRT_CMD_HSREQ.to_be_bytes());
        exts.extend_from_slice(&3u16.to_be_bytes());
        exts.extend_from_slice(&0x0001_0500u32.to_be_bytes()); // SRT v1.5.0
        // Flags: TLPKTDROP (0x04) | NAKREPORT (0x08) | REXMITFLG (0x40) | CRYPT (0x00)
        exts.extend_from_slice(&0x0000_004Cu32.to_be_bytes());
        let lat = url.latency_ms as u32;
        exts.extend_from_slice(&((lat << 16) | lat).to_be_bytes());

        if let Some(sid) = &url.stream_id
            && !sid.is_empty()
        {
            let sid_bytes = sid.as_bytes();
            let padded_words = sid_bytes.len().div_ceil(4);
            let mut sid_buf = vec![0u8; padded_words * 4];
            for (i, &b) in sid_bytes.iter().enumerate() {
                // SRT SID words are 32-bit little-endian packed in network order.
                let word_idx = i / 4;
                let byte_in_word = 3 - (i % 4);
                sid_buf[word_idx * 4 + byte_in_word] = b;
            }
            exts.extend_from_slice(&SRT_CMD_SID.to_be_bytes());
            exts.extend_from_slice(&(padded_words as u16).to_be_bytes());
            exts.extend_from_slice(&sid_buf);
        }

        let conclusion = build_handshake_packet(
            SRT_VERSION_5,
            0x0001, // HS_EXT_HSREQ
            init_seq,
            SRT_HANDSHAKE_TYPE_CONCLUSION,
            local_socket_id,
            syn_cookie,
            peer_sock_from_ind,
            &exts,
        );

        let mut peer_socket_id = peer_sock_from_ind;
        let mut concluded = false;
        let handshake_start = Instant::now();
        for _ in 0..8 {
            socket.send(&conclusion)?;
            if let Ok(n) = socket.recv(&mut resp)
                && n >= 64
                && is_control_handshake(&resp[..n])
            {
                let htype = u32::from_be_bytes([resp[36], resp[37], resp[38], resp[39]]);
                if htype == SRT_HANDSHAKE_TYPE_CONCLUSION {
                    peer_socket_id = u32::from_be_bytes([resp[52], resp[53], resp[54], resp[55]]);
                    concluded = true;
                    break;
                }
            }
        }
        if !concluded {
            return Err(anyhow!("El servidor SRT rechazó o agotó el handshake Conclusion"));
        }

        let rtt_ms = handshake_start.elapsed().as_millis().max(1) as u32;
        socket.set_nonblocking(true)?;
        debug!(host = %url.host, port = url.port, rtt_ms, "Connected SRT v5 caller");

        Ok(Self {
            socket,
            peer_socket_id,
            local_socket_id,
            started_at,
            next_seq: init_seq,
            next_msg: 1,
            rtt_ms,
            last_keepalive: Instant::now(),
            sent_history: VecDeque::with_capacity(RETRANSMIT_HISTORY_CAP),
            recv_buf: [0u8; 1500],
        })
    }

    pub fn rtt_ms(&self) -> u32 {
        self.rtt_ms
    }

    pub fn test_connection(url: &ParsedSrtUrl) -> Result<Duration> {
        let start = Instant::now();
        let mut client = Self::connect(url)?;
        client.shutdown();
        Ok(start.elapsed())
    }

    pub fn send_mpegts_chunk(&mut self, ts_bytes: &[u8]) -> Result<()> {
        for chunk in ts_bytes.chunks(SRT_MAX_PAYLOAD) {
            let seq = self.next_seq;
            self.next_seq = (self.next_seq + 1) & 0x7FFF_FFFF;
            let msg = self.next_msg;
            self.next_msg = (self.next_msg + 1) & 0x03FF_FFFF;
            let ts_us = self.started_at.elapsed().as_micros() as u32;

            let mut pkt = Vec::with_capacity(16 + chunk.len());
            pkt.extend_from_slice(&(seq & 0x7FFF_FFFF).to_be_bytes());
            // Boundary = 11 (solo packet in message) | msg_num
            pkt.extend_from_slice(&(0xC000_0000u32 | msg).to_be_bytes());
            pkt.extend_from_slice(&ts_us.to_be_bytes());
            pkt.extend_from_slice(&self.peer_socket_id.to_be_bytes());
            pkt.extend_from_slice(chunk);

            self.socket.send(&pkt)?;
            if self.sent_history.len() >= RETRANSMIT_HISTORY_CAP {
                self.sent_history.pop_front();
            }
            self.sent_history.push_back((seq, pkt));
            self.last_keepalive = Instant::now();
        }
        Ok(())
    }

    /// Drains inbound SRT control packets (ACK/NAK/Shutdown) and sends KeepAlive when idle.
    pub fn poll_control(&mut self) -> Result<()> {
        loop {
            match self.socket.recv(&mut self.recv_buf) {
                Ok(n) if n >= 16 && (self.recv_buf[0] & 0x80) != 0 => {
                    let ctrl_type = u16::from_be_bytes([self.recv_buf[0] & 0x7F, self.recv_buf[1]]);
                    match ctrl_type {
                        CTRL_ACK => {
                            let ack_seq = u32::from_be_bytes([
                                self.recv_buf[4],
                                self.recv_buf[5],
                                self.recv_buf[6],
                                self.recv_buf[7],
                            ]);
                            if n >= 24 {
                                let rtt_us = u32::from_be_bytes([
                                    self.recv_buf[20],
                                    self.recv_buf[21],
                                    self.recv_buf[22],
                                    self.recv_buf[23],
                                ]);
                                if rtt_us > 0 && rtt_us < 10_000_000 {
                                    self.rtt_ms = (rtt_us / 1000).max(1);
                                }
                            }
                            let ackack = build_control_packet(
                                CTRL_ACKACK,
                                ack_seq,
                                self.started_at.elapsed().as_micros() as u32,
                                self.peer_socket_id,
                                &[],
                            );
                            let _ = self.socket.send(&ackack);
                        }
                        CTRL_NAK => {
                            self.handle_nak(n);
                        }
                        CTRL_SHUTDOWN => {
                            return Err(anyhow!("El servidor SRT cerró la conexión (Shutdown)"));
                        }
                        _ => {}
                    }
                }
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(anyhow!("Error de red SRT: {e}")),
            }
        }

        if self.last_keepalive.elapsed() >= Duration::from_secs(1) {
            let ka = build_control_packet(
                CTRL_KEEPALIVE,
                0,
                self.started_at.elapsed().as_micros() as u32,
                self.peer_socket_id,
                &[],
            );
            self.socket.send(&ka)?;
            self.last_keepalive = Instant::now();
        }
        Ok(())
    }

    pub fn shutdown(&mut self) {
        let _ = self.local_socket_id;
        let sd = build_control_packet(
            CTRL_SHUTDOWN,
            0,
            self.started_at.elapsed().as_micros() as u32,
            self.peer_socket_id,
            &[],
        );
        let _ = self.socket.send(&sd);
    }

    fn handle_nak(&mut self, n: usize) {
        let cif = &self.recv_buf[16..n];
        let mut i = 0usize;
        while i + 4 <= cif.len() {
            let w0 = u32::from_be_bytes([cif[i], cif[i + 1], cif[i + 2], cif[i + 3]]);
            i += 4;
            if (w0 & 0x8000_0000) != 0 && i + 4 <= cif.len() {
                let start = w0 & 0x7FFF_FFFF;
                let end = u32::from_be_bytes([cif[i], cif[i + 1], cif[i + 2], cif[i + 3]])
                    & 0x7FFF_FFFF;
                i += 4;
                let mut seq = start;
                for _ in 0..32 {
                    self.retransmit_seq(seq);
                    if seq == end {
                        break;
                    }
                    seq = (seq + 1) & 0x7FFF_FFFF;
                }
            } else {
                self.retransmit_seq(w0 & 0x7FFF_FFFF);
            }
        }
    }

    fn retransmit_seq(&self, seq: u32) {
        if let Some((_, pkt)) = self.sent_history.iter().find(|(s, _)| *s == seq) {
            let mut rexmit = pkt.clone();
            // Set Retransmitted flag (bit 26 = 0x0400_0000 in word 1)
            rexmit[4] |= 0x04;
            let _ = self.socket.send(&rexmit);
        }
    }
}

fn is_control_handshake(pkt: &[u8]) -> bool {
    pkt.len() >= 16 && (pkt[0] & 0x80) != 0 && (u16::from_be_bytes([pkt[0] & 0x7F, pkt[1]]) == CTRL_HANDSHAKE)
}

fn build_control_packet(
    ctrl_type: u16,
    type_info: u32,
    timestamp_us: u32,
    dst_socket_id: u32,
    cif: &[u8],
) -> Vec<u8> {
    let mut pkt = Vec::with_capacity(16 + cif.len());
    let w0 = 0x8000_0000u32 | ((ctrl_type as u32) << 16);
    pkt.extend_from_slice(&w0.to_be_bytes());
    pkt.extend_from_slice(&type_info.to_be_bytes());
    pkt.extend_from_slice(&timestamp_us.to_be_bytes());
    pkt.extend_from_slice(&dst_socket_id.to_be_bytes());
    pkt.extend_from_slice(cif);
    pkt
}

#[allow(clippy::too_many_arguments)]
fn build_handshake_packet(
    version: u32,
    ext_field: u16,
    init_seq: u32,
    hs_type: u32,
    local_socket_id: u32,
    syn_cookie: u32,
    dst_socket_id: u32,
    extensions: &[u8],
) -> Vec<u8> {
    let mut cif = Vec::with_capacity(48 + extensions.len());
    cif.extend_from_slice(&version.to_be_bytes());
    let enc_and_ext = ext_field as u32;
    cif.extend_from_slice(&enc_and_ext.to_be_bytes());
    cif.extend_from_slice(&init_seq.to_be_bytes());
    cif.extend_from_slice(&1500u32.to_be_bytes()); // MTU
    cif.extend_from_slice(&8192u32.to_be_bytes()); // Flow window
    cif.extend_from_slice(&hs_type.to_be_bytes());
    cif.extend_from_slice(&local_socket_id.to_be_bytes());
    cif.extend_from_slice(&syn_cookie.to_be_bytes());
    cif.extend_from_slice(&[0u8; 16]); // Peer IP
    cif.extend_from_slice(extensions);
    build_control_packet(CTRL_HANDSHAKE, 0, 0, dst_socket_id, &cif)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srt_caller_completes_induction_and_conclusion_handshake() {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();

        let srv_join = std::thread::spawn(move || {
            let mut buf = [0u8; 1500];
            // 1. Receive Induction
            let (n, peer) = server.recv_from(&mut buf).unwrap();
            assert!(is_control_handshake(&buf[..n]));
            let ind_resp = build_handshake_packet(
                5,
                0x4A17,
                1,
                SRT_HANDSHAKE_TYPE_INDUCTION,
                0xABCD_0001,
                0x1234_5678,
                0x5A4C_0001,
                &[],
            );
            server.send_to(&ind_resp, peer).unwrap();

            // 2. Receive Conclusion
            let (n2, peer2) = server.recv_from(&mut buf).unwrap();
            assert!(is_control_handshake(&buf[..n2]));
            let conc_resp = build_handshake_packet(
                5,
                0x0002,
                1,
                SRT_HANDSHAKE_TYPE_CONCLUSION,
                0xABCD_0001,
                0x1234_5678,
                0x5A4C_0001,
                &[],
            );
            server.send_to(&conc_resp, peer2).unwrap();

            // 3. Receive 1 data packet
            let (n3, _) = server.recv_from(&mut buf).unwrap();
            assert_eq!(buf[0] & 0x80, 0); // Data packet
            assert!(n3 > 16);
        });

        let url = ParsedSrtUrl::parse(&format!("srt://127.0.0.1:{port}?streamid=live"), "").unwrap();
        let mut client = SrtClient::connect(&url).unwrap();
        client.send_mpegts_chunk(&[0x47u8; 188]).unwrap();
        client.shutdown();
        srv_join.join().unwrap();
    }
}
