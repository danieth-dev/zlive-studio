use zlive_core::VideoCodec;

const TS_PACKET_SIZE: usize = 188;
const TS_SYNC_BYTE: u8 = 0x47;
const PAT_PID: u16 = 0x0000;
const PMT_PID: u16 = 0x1000;
const VIDEO_PID: u16 = 0x0100;
const AUDIO_PID: u16 = 0x0101;
const PROGRAM_NUM: u16 = 1;

/// Clean-room MPEG-TS muxer producing 188-byte Transport Stream packets for SRT delivery
/// (PAT, PMT, PCR, PES with 90 kHz PTS/DTS, H.264/HEVC/AV1 video and ADTS AAC-LC audio).
pub struct MpegTsMuxer {
    codec: VideoCodec,
    cc_pat: u8,
    cc_pmt: u8,
    cc_video: u8,
    cc_audio: u8,
    pat_pmt_counter: u32,
}

impl MpegTsMuxer {
    pub fn new(codec: VideoCodec) -> Self {
        Self {
            codec,
            cc_pat: 0,
            cc_pmt: 0,
            cc_video: 0,
            cc_audio: 0,
            pat_pmt_counter: 0,
        }
    }

    pub fn write_pat_pmt(&mut self, out: &mut Vec<u8>) {
        self.write_pat(out);
        self.write_pmt(out);
    }

    pub fn mux_video(
        &mut self,
        pts_ms: u32,
        dts_ms: u32,
        is_keyframe: bool,
        payload: &[u8],
        out: &mut Vec<u8>,
    ) {
        if payload.is_empty() {
            return;
        }
        if is_keyframe || self.pat_pmt_counter.is_multiple_of(30) {
            self.write_pat_pmt(out);
        }
        self.pat_pmt_counter = self.pat_pmt_counter.wrapping_add(1);

        let pts_90k = (pts_ms as u64) * 90;
        let dts_90k = (dts_ms as u64) * 90;
        let pes_header = build_pes_header(0xE0, pts_90k, Some(dts_90k));
        let mut cc = self.cc_video;
        write_pes_packets(
            out,
            VIDEO_PID,
            &mut cc,
            &pes_header,
            payload,
            Some(dts_90k),
            is_keyframe,
        );
        self.cc_video = cc;
    }

    pub fn mux_audio(&mut self, pts_ms: u32, raw_aac: &[u8], out: &mut Vec<u8>) {
        if raw_aac.is_empty() {
            return;
        }
        let adts = build_adts_header(raw_aac.len());
        let mut adts_frame = Vec::with_capacity(7 + raw_aac.len());
        adts_frame.extend_from_slice(&adts);
        adts_frame.extend_from_slice(raw_aac);

        let pts_90k = (pts_ms as u64) * 90;
        let pes_header = build_pes_header(0xC0, pts_90k, None);
        let mut cc = self.cc_audio;
        write_pes_packets(
            out,
            AUDIO_PID,
            &mut cc,
            &pes_header,
            &adts_frame,
            None,
            false,
        );
        self.cc_audio = cc;
    }

    fn write_pat(&mut self, out: &mut Vec<u8>) {
        let mut sec = vec![
            0x00, // pointer_field
            0x00, // table_id = PAT
            0xB0, 0x0D, // section_syntax_indicator=1, section_length=13
            0x00, 0x01, // transport_stream_id = 1
            0xC1, // version=0, current_next=1
            0x00, // section_number
            0x00, // last_section_number
            (PROGRAM_NUM >> 8) as u8,
            (PROGRAM_NUM & 0xFF) as u8,
            0xE0 | ((PMT_PID >> 8) as u8 & 0x1F),
            (PMT_PID & 0xFF) as u8,
        ];
        let crc = crc32_mpeg2(&sec[1..]);
        sec.extend_from_slice(&crc.to_be_bytes());
        write_psi_packet(out, PAT_PID, &mut self.cc_pat, &sec);
    }

    fn write_pmt(&mut self, out: &mut Vec<u8>) {
        let video_stream_type = match self.codec {
            VideoCodec::H264 => 0x1B,
            VideoCodec::Hevc => 0x24,
            VideoCodec::Av1 => 0x06, // Private PES + AV01 registration descriptor
        };
        let av1_desc: &[u8] = if self.codec == VideoCodec::Av1 {
            // registration_descriptor (0x05, len=4, "AV01")
            &[0x05, 0x04, b'A', b'V', b'0', b'1']
        } else {
            &[]
        };
        let es_info_len = av1_desc.len() as u16;
        let section_len = (9 + 5 + av1_desc.len() + 5 + 4) as u16;

        let mut sec = vec![
            0x00, // pointer_field
            0x02, // table_id = PMT
            0xB0 | ((section_len >> 8) as u8 & 0x0F),
            (section_len & 0xFF) as u8,
            (PROGRAM_NUM >> 8) as u8,
            (PROGRAM_NUM & 0xFF) as u8,
            0xC1, // version=0, current_next=1
            0x00, // section_number
            0x00, // last_section_number
            0xE0 | ((VIDEO_PID >> 8) as u8 & 0x1F),
            (VIDEO_PID & 0xFF) as u8,
            0xF0, 0x00, // program_info_length = 0
            // Video ES
            video_stream_type,
            0xE0 | ((VIDEO_PID >> 8) as u8 & 0x1F),
            (VIDEO_PID & 0xFF) as u8,
            0xF0 | ((es_info_len >> 8) as u8 & 0x0F),
            (es_info_len & 0xFF) as u8,
        ];
        sec.extend_from_slice(av1_desc);
        // Audio ES (AAC ADTS = 0x0F)
        sec.extend_from_slice(&[
            0x0F,
            0xE0 | ((AUDIO_PID >> 8) as u8 & 0x1F),
            (AUDIO_PID & 0xFF) as u8,
            0xF0,
            0x00,
        ]);
        let crc = crc32_mpeg2(&sec[1..]);
        sec.extend_from_slice(&crc.to_be_bytes());
        write_psi_packet(out, PMT_PID, &mut self.cc_pmt, &sec);
    }
}

fn write_psi_packet(out: &mut Vec<u8>, pid: u16, cc: &mut u8, section: &[u8]) {
    let mut pkt = [0xFFu8; TS_PACKET_SIZE];
    pkt[0] = TS_SYNC_BYTE;
    pkt[1] = 0x40 | ((pid >> 8) as u8 & 0x1F); // PUSI = 1
    pkt[2] = (pid & 0xFF) as u8;
    pkt[3] = 0x10 | (*cc & 0x0F); // payload only
    *cc = (*cc + 1) & 0x0F;
    let copy_len = section.len().min(TS_PACKET_SIZE - 4);
    pkt[4..4 + copy_len].copy_from_slice(&section[..copy_len]);
    out.extend_from_slice(&pkt);
}

fn write_pes_packets(
    out: &mut Vec<u8>,
    pid: u16,
    cc: &mut u8,
    pes_header: &[u8],
    payload: &[u8],
    pcr_90k: Option<u64>,
    random_access: bool,
) {
    let total_len = pes_header.len() + payload.len();
    let mut offset = 0usize;
    let mut first = true;

    while offset < total_len {
        let mut pkt = [0xFFu8; TS_PACKET_SIZE];
        pkt[0] = TS_SYNC_BYTE;
        pkt[1] = if first { 0x40 } else { 0x00 } | ((pid >> 8) as u8 & 0x1F);
        pkt[2] = (pid & 0xFF) as u8;

        let include_pcr = first && pcr_90k.is_some();
        let remaining = total_len - offset;
        let max_payload_no_af = TS_PACKET_SIZE - 4;

        let mut hdr_end = 4usize;
        if include_pcr {
            // 8 bytes adaptation field (1 len + 1 flags + 6 PCR)
            let avail = TS_PACKET_SIZE - 12;
            let stuff = avail.saturating_sub(remaining);
            let af_len = 7 + stuff;
            pkt[3] = 0x30 | (*cc & 0x0F); // adaptation + payload
            pkt[4] = af_len as u8;
            pkt[5] = if random_access { 0x50 } else { 0x10 }; // PCR_flag (+ random_access)
            let pcr = pcr_90k.unwrap_or(0);
            pkt[6] = ((pcr >> 25) & 0xFF) as u8;
            pkt[7] = ((pcr >> 17) & 0xFF) as u8;
            pkt[8] = ((pcr >> 9) & 0xFF) as u8;
            pkt[9] = ((pcr >> 1) & 0xFF) as u8;
            pkt[10] = (((pcr & 0x01) as u8) << 7) | 0x7E;
            pkt[11] = 0x00;
            hdr_end = 4 + 1 + af_len;
        } else if remaining < max_payload_no_af {
            let stuff = max_payload_no_af - remaining;
            pkt[3] = 0x30 | (*cc & 0x0F); // adaptation + payload
            pkt[4] = (stuff - 1) as u8;
            if stuff >= 2 {
                pkt[5] = 0x00;
            }
            hdr_end = 4 + stuff;
        } else {
            pkt[3] = 0x10 | (*cc & 0x0F); // payload only
        }
        *cc = (*cc + 1) & 0x0F;

        let chunk_len = TS_PACKET_SIZE - hdr_end;
        for b in &mut pkt[hdr_end..TS_PACKET_SIZE] {
            let src_idx = offset;
            *b = if src_idx < pes_header.len() {
                pes_header[src_idx]
            } else {
                payload[src_idx - pes_header.len()]
            };
            offset += 1;
            if offset >= total_len {
                break;
            }
        }
        let _ = chunk_len;
        out.extend_from_slice(&pkt);
        first = false;
    }
}

fn build_pes_header(stream_id: u8, pts_90k: u64, dts_90k: Option<u64>) -> Vec<u8> {
    let mut hdr = Vec::with_capacity(19);
    hdr.extend_from_slice(&[0x00, 0x00, 0x01, stream_id]);
    hdr.extend_from_slice(&[0x00, 0x00]); // PES_packet_length = 0 (unbounded video / stream)
    hdr.push(0x80); // marker=10, no scrambling
    if let Some(dts) = dts_90k {
        hdr.push(0xC0); // PTS + DTS
        hdr.push(10);
        write_ts_5bytes(&mut hdr, 0x30, pts_90k);
        write_ts_5bytes(&mut hdr, 0x10, dts);
    } else {
        hdr.push(0x80); // PTS only
        hdr.push(5);
        write_ts_5bytes(&mut hdr, 0x20, pts_90k);
    }
    hdr
}

fn write_ts_5bytes(out: &mut Vec<u8>, prefix_bits: u8, ts: u64) {
    out.push(prefix_bits | (((ts >> 29) & 0x0E) as u8) | 0x01);
    out.push(((ts >> 22) & 0xFF) as u8);
    out.push((((ts >> 14) & 0xFE) as u8) | 0x01);
    out.push(((ts >> 7) & 0xFF) as u8);
    out.push((((ts << 1) & 0xFE) as u8) | 0x01);
}

/// 7-byte ADTS header for 48 kHz Stereo AAC-LC (`profile = 1 (AAC-LC)`, `freq_idx = 3 (48kHz)`, `ch = 2`).
fn build_adts_header(raw_aac_len: usize) -> [u8; 7] {
    let frame_len = (raw_aac_len + 7) & 0x1FFF;
    let profile_minus1 = 1u8; // AAC-LC
    let freq_idx = 3u8; // 48000 Hz
    let ch_cfg = 2u8; // Stereo
    [
        0xFF,
        0xF1,
        (profile_minus1 << 6) | (freq_idx << 2) | (ch_cfg >> 2),
        ((ch_cfg & 0x03) << 6) | ((frame_len >> 11) as u8 & 0x03),
        ((frame_len >> 3) & 0xFF) as u8,
        (((frame_len & 0x07) as u8) << 5) | 0x1F,
        0xFC,
    ]
}

fn crc32_mpeg2(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= (b as u32) << 24;
        for _ in 0..8 {
            if (crc & 0x8000_0000) != 0 {
                crc = (crc << 1) ^ 0x04C1_1DB7;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn muxes_video_and_audio_into_aligned_188_byte_ts_packets() {
        let mut muxer = MpegTsMuxer::new(VideoCodec::H264);
        let mut out = Vec::new();
        let fake_idr = [0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84, 0x21];
        muxer.mux_video(33, 0, true, &fake_idr, &mut out);
        muxer.mux_audio(33, &[0x21, 0x10, 0x04, 0x60], &mut out);

        assert!(!out.is_empty());
        assert_eq!(out.len() % TS_PACKET_SIZE, 0);
        for chunk in out.as_chunks::<TS_PACKET_SIZE>().0 {
            assert_eq!(chunk[0], TS_SYNC_BYTE);
        }
        // First two packets must be PAT (PID 0x0000) and PMT (PID 0x1000)
        let pid0 = (((out[1] & 0x1F) as u16) << 8) | out[2] as u16;
        let pid1 = (((out[189] & 0x1F) as u16) << 8) | out[190] as u16;
        assert_eq!(pid0, PAT_PID);
        assert_eq!(pid1, PMT_PID);
    }
}
