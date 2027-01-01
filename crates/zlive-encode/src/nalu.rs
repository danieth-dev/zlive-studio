use zlive_core::VideoCodec;

/// Splits an Annex-B byte stream (`00 00 01` or `00 00 00 01` start codes) into raw NALU slices.
pub fn split_annex_b_nalus(data: &[u8]) -> Vec<&[u8]> {
    let mut nalus = Vec::new();
    let mut i = 0usize;
    let len = data.len();

    let mut current_start: Option<usize> = None;

    while i + 2 < len {
        let sc_len = if i + 3 < len && data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 0 && data[i + 3] == 1 {
            4
        } else if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            3
        } else {
            0
        };

        if sc_len > 0 {
            if let Some(start) = current_start
                && start < i
            {
                nalus.push(&data[start..i]);
            }
            i += sc_len;
            current_start = Some(i);
        } else {
            i += 1;
        }
    }

    if let Some(start) = current_start
        && start < len
    {
        nalus.push(&data[start..len]);
    }
    nalus
}

/// Converts an Annex-B packet (H.264/HEVC) into 4-byte length-prefixed MP4 sample data
/// stripping inline parameter sets, or filters AV1 low-overhead OBUs (dropping temporal delimiters
/// and padding while preserving frame/sequence OBUs intact for `av01` / Enhanced RTMP).
pub fn annex_b_to_mp4_sample(codec: VideoCodec, annex_b: &[u8]) -> Vec<u8> {
    if codec == VideoCodec::Av1 {
        let mut out = Vec::with_capacity(annex_b.len());
        for obu in split_av1_obus(annex_b) {
            let obu_type = (obu[0] >> 3) & 0x0F;
            // Omit OBU_TEMPORAL_DELIMITER (2) and OBU_PADDING (15) in MP4/FLV samples.
            if obu_type == 2 || obu_type == 15 {
                continue;
            }
            out.extend_from_slice(obu);
        }
        return out;
    }

    let mut out = Vec::with_capacity(annex_b.len() + 16);
    for nalu in split_annex_b_nalus(annex_b) {
        if nalu.is_empty() {
            continue;
        }
        let is_param_set = match codec {
            VideoCodec::H264 => {
                let nalu_type = nalu[0] & 0x1F;
                nalu_type == 7 || nalu_type == 8 || nalu_type == 9 // SPS, PPS, AUD
            }
            VideoCodec::Hevc => {
                let nalu_type = (nalu[0] >> 1) & 0x3F;
                nalu_type == 32 || nalu_type == 33 || nalu_type == 34 || nalu_type == 35 // VPS, SPS, PPS, AUD
            }
            VideoCodec::Av1 => unreachable!(),
        };
        if is_param_set {
            continue;
        }
        let len_be = (nalu.len() as u32).to_be_bytes();
        out.extend_from_slice(&len_be);
        out.extend_from_slice(nalu);
    }
    out
}

/// Splits a low-overhead AV1 OBU stream (as produced by NVENC with `outputAnnexBFormat = 0`)
/// into individual OBU slices (header + optional extension + LEB128 size + payload).
pub fn split_av1_obus(data: &[u8]) -> Vec<&[u8]> {
    let mut obus = Vec::new();
    let mut pos = 0usize;
    while pos < data.len() {
        let start = pos;
        let header = data[pos];
        pos += 1;
        let has_extension = (header & 0x04) != 0;
        let has_size_field = (header & 0x02) != 0;
        if has_extension {
            if pos >= data.len() {
                break;
            }
            pos += 1;
        }
        if !has_size_field {
            obus.push(&data[start..]);
            break;
        }
        let mut size = 0usize;
        let mut shift = 0u32;
        let mut valid_leb = false;
        while pos < data.len() && shift < 56 {
            let b = data[pos];
            pos += 1;
            size |= ((b & 0x7F) as usize) << shift;
            if (b & 0x80) == 0 {
                valid_leb = true;
                break;
            }
            shift += 7;
        }
        if !valid_leb || pos.saturating_add(size) > data.len() {
            break;
        }
        pos += size;
        obus.push(&data[start..pos]);
    }
    obus
}

struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, bit_pos: 0 }
    }

    fn read_bits(&mut self, count: usize) -> Option<u32> {
        if self.bit_pos + count > self.data.len() * 8 || count > 32 {
            return None;
        }
        let mut val = 0u32;
        for _ in 0..count {
            let byte = self.data[self.bit_pos / 8];
            let bit = (byte >> (7 - (self.bit_pos % 8))) & 1;
            val = (val << 1) | bit as u32;
            self.bit_pos += 1;
        }
        Some(val)
    }
}

/// Extracts `OBU_SEQUENCE_HEADER` from an AV1 OBU buffer and builds an ISO BMFF
/// `AV1CodecConfigurationRecord` (`av1C`) compatible with `av01` MP4 and Enhanced RTMP.
pub fn build_av1c_from_obus(data: &[u8]) -> Option<Vec<u8>> {
    for obu in split_av1_obus(data) {
        if obu.is_empty() {
            continue;
        }
        let header = obu[0];
        let obu_type = (header >> 3) & 0x0F;
        if obu_type != 1 {
            continue; // Not OBU_SEQUENCE_HEADER
        }
        let mut off = 1usize;
        if (header & 0x04) != 0 {
            off += 1;
        }
        if (header & 0x02) != 0 {
            while off < obu.len() {
                let b = obu[off];
                off += 1;
                if (b & 0x80) == 0 {
                    break;
                }
            }
        }
        if off >= obu.len() {
            return None;
        }

        let mut br = BitReader::new(&obu[off..]);
        let seq_profile = br.read_bits(3)? as u8;
        let _still_picture = br.read_bits(1)?;
        let reduced_still_picture_header = br.read_bits(1)?;

        let (seq_level_idx_0, seq_tier_0) = if reduced_still_picture_header != 0 {
            (br.read_bits(5)? as u8, 0u8)
        } else {
            let timing_info_present = br.read_bits(1)?;
            if timing_info_present != 0 {
                // num_units_in_display_tick(32) + time_scale(32) + equal_picture_interval(1)
                br.read_bits(32)?;
                br.read_bits(32)?;
                let eq_pic = br.read_bits(1)?;
                if eq_pic != 0 {
                    // Skip uvlc num_ticks_per_picture_minus_1
                    let mut leading_zeros = 0usize;
                    while br.read_bits(1)? == 0 && leading_zeros < 32 {
                        leading_zeros += 1;
                    }
                    if leading_zeros > 0 && leading_zeros < 32 {
                        br.read_bits(leading_zeros)?;
                    }
                }
                let decoder_model_info_present = br.read_bits(1)?;
                if decoder_model_info_present != 0 {
                    br.read_bits(5)?; // buffer_delay_length_minus_1
                    br.read_bits(32)?; // num_units_in_decoding_tick
                    br.read_bits(5)?; // buffer_removal_time_length_minus_1
                    br.read_bits(5)?; // frame_presentation_time_length_minus_1
                }
            }
            let initial_display_delay_present = br.read_bits(1)?;
            let operating_points_cnt_minus_1 = br.read_bits(5)?;
            let _op_idc_0 = br.read_bits(12)?;
            let level_0 = br.read_bits(5)? as u8;
            let tier_0 = if level_0 > 7 {
                br.read_bits(1)? as u8
            } else {
                0u8
            };
            let _ = (initial_display_delay_present, operating_points_cnt_minus_1);
            (level_0, tier_0)
        };

        let mut av1c = Vec::with_capacity(4 + obu.len());
        av1c.push(0x81); // marker(1) | version(1)
        av1c.push(((seq_profile & 0x07) << 5) | (seq_level_idx_0 & 0x1F));
        // tier(1) | high_bitdepth(0) | twelve_bit(0) | monochrome(0) | subsampling_x(1) | subsampling_y(1) | chroma_pos(0)
        av1c.push(((seq_tier_0 & 0x01) << 7) | 0x0C);
        av1c.push(0x00); // initial_presentation_delay_present = 0
        av1c.extend_from_slice(obu);
        return Some(av1c);
    }
    None
}

/// Extracts H.264 SPS & PPS NALUs and builds an ISO BMFF `AVCDecoderConfigurationRecord` (`avcC`).
pub fn build_avcc_from_annex_b(annex_b: &[u8]) -> Option<Vec<u8>> {
    let mut sps_list: Vec<&[u8]> = Vec::new();
    let mut pps_list: Vec<&[u8]> = Vec::new();

    for nalu in split_annex_b_nalus(annex_b) {
        if nalu.is_empty() {
            continue;
        }
        match nalu[0] & 0x1F {
            7 => sps_list.push(nalu),
            8 => pps_list.push(nalu),
            _ => {}
        }
    }

    let first_sps = *sps_list.first()?;
    if first_sps.len() < 4 || pps_list.is_empty() {
        return None;
    }

    let mut avcc = Vec::with_capacity(64);
    avcc.push(1); // configurationVersion
    avcc.push(first_sps[1]); // AVCProfileIndication
    avcc.push(first_sps[2]); // profile_compatibility
    avcc.push(first_sps[3]); // AVCLevelIndication
    avcc.push(0xFF); // lengthSizeMinusOne = 3 (4-byte NALU length)

    let sps_count = sps_list.len().min(31);
    avcc.push(0xE0 | (sps_count as u8));
    for sps in sps_list.iter().take(sps_count) {
        avcc.extend_from_slice(&(sps.len() as u16).to_be_bytes());
        avcc.extend_from_slice(sps);
    }

    let pps_count = pps_list.len().min(255);
    avcc.push(pps_count as u8);
    for pps in pps_list.iter().take(pps_count) {
        avcc.extend_from_slice(&(pps.len() as u16).to_be_bytes());
        avcc.extend_from_slice(pps);
    }

    Some(avcc)
}

/// Extracts HEVC VPS, SPS, and PPS NALUs and builds an ISO BMFF `HEVCDecoderConfigurationRecord` (`hvcC`).
pub fn build_hvcc_from_annex_b(annex_b: &[u8]) -> Option<Vec<u8>> {
    let mut vps_list: Vec<&[u8]> = Vec::new();
    let mut sps_list: Vec<&[u8]> = Vec::new();
    let mut pps_list: Vec<&[u8]> = Vec::new();

    for nalu in split_annex_b_nalus(annex_b) {
        if nalu.len() < 2 {
            continue;
        }
        let nalu_type = (nalu[0] >> 1) & 0x3F;
        match nalu_type {
            32 => vps_list.push(nalu),
            33 => sps_list.push(nalu),
            34 => pps_list.push(nalu),
            _ => {}
        }
    }

    let sps = *sps_list.first()?;
    if vps_list.is_empty() || pps_list.is_empty() || sps.len() < 15 {
        return None;
    }

    // Parse general profile_tier_level safely from SPS RBSP bytes (after 2-byte NALU header + 1 byte).
    let rbsp = strip_emulation_prevention(&sps[2..]);
    let (profile_space, tier_flag, profile_idc, compat_flags, constraint_bytes, level_idc) =
        parse_hevc_ptl_from_sps_rbsp(&rbsp);

    let mut hvcc = Vec::with_capacity(128);
    hvcc.push(1); // configurationVersion
    hvcc.push(((profile_space & 0x03) << 6) | (u8::from(tier_flag) << 5) | (profile_idc & 0x1F));
    hvcc.extend_from_slice(&compat_flags.to_be_bytes());
    hvcc.extend_from_slice(&constraint_bytes);
    hvcc.push(level_idc);
    hvcc.extend_from_slice(&0xF000u16.to_be_bytes()); // min_spatial_segmentation_idc = 0
    hvcc.push(0xFC); // parallelismType = 0
    hvcc.push(0xFC | 1); // chromaFormat = 1 (4:2:0)
    hvcc.push(0xF8); // bitDepthLumaMinus8 = 0 (8-bit)
    hvcc.push(0xF8); // bitDepthChromaMinus8 = 0 (8-bit)
    hvcc.extend_from_slice(&0u16.to_be_bytes()); // avgFrameRate = 0 (unspecified)
    hvcc.push(0x0F); // constantFrameRate=0, numTemporalLayers=1, temporalIdNested=1, lengthSizeMinusOne=3
    hvcc.push(3); // numOfArrays: VPS, SPS, PPS

    for (nal_type, arr) in [(32u8, &vps_list), (33u8, &sps_list), (34u8, &pps_list)] {
        hvcc.push(0x80 | (nal_type & 0x3F)); // array_completeness=1
        hvcc.extend_from_slice(&(arr.len() as u16).to_be_bytes());
        for item in arr {
            hvcc.extend_from_slice(&(item.len() as u16).to_be_bytes());
            hvcc.extend_from_slice(item);
        }
    }

    Some(hvcc)
}

fn strip_emulation_prevention(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    let mut zeros = 0u32;
    for &b in raw {
        if zeros == 2 && b == 0x03 {
            zeros = 0;
            continue;
        }
        out.push(b);
        if b == 0 {
            zeros += 1;
        } else {
            zeros = 0;
        }
    }
    out
}

fn parse_hevc_ptl_from_sps_rbsp(rbsp: &[u8]) -> (u8, bool, u8, u32, [u8; 6], u8) {
    // SPS starts with: vps_id(4), max_sub_layers_minus1(3), temporal_id_nesting_flag(1) = byte 0;
    // then profile_tier_level starting at byte 1!
    if rbsp.len() < 13 {
        // Safe Main Profile L5.1 fallback if SPS is unusually compact.
        return (0, false, 1, 0x6000_0000, [0x90, 0, 0, 0, 0, 0], 153);
    }
    let ptl = &rbsp[1..];
    let profile_space = (ptl[0] >> 6) & 0x03;
    let tier_flag = ((ptl[0] >> 5) & 0x01) != 0;
    let profile_idc = ptl[0] & 0x1F;
    let compat_flags = u32::from_be_bytes([ptl[1], ptl[2], ptl[3], ptl[4]]);
    let constraint_bytes = [ptl[5], ptl[6], ptl[7], ptl[8], ptl[9], ptl[10]];
    let level_idc = ptl[11];
    (
        profile_space,
        tier_flag,
        profile_idc,
        compat_flags,
        constraint_bytes,
        level_idc,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_and_repacks_annex_b_to_mp4_sample() {
        let stream = [
            0x00, 0x00, 0x00, 0x01, 0x67, 0x64, 0x00, 0x2A, // SPS (type 7)
            0x00, 0x00, 0x00, 0x01, 0x68, 0xEE, 0x3C, 0x80, // PPS (type 8)
            0x00, 0x00, 0x01, 0x65, 0x88, 0x84, 0x21, // IDR slice (type 5)
        ];
        let nalus = split_annex_b_nalus(&stream);
        assert_eq!(nalus.len(), 3);

        let avcc = build_avcc_from_annex_b(&stream).expect("build avcC");
        assert_eq!(avcc[0], 1);
        assert_eq!(avcc[1], 0x64);

        let sample = annex_b_to_mp4_sample(VideoCodec::H264, &stream);
        assert_eq!(&sample[0..4], &4u32.to_be_bytes());
        assert_eq!(sample[4], 0x65);
    }

    #[test]
    fn splits_av1_obus_and_builds_av1c() {
        // OBU_TEMPORAL_DELIMITER (type 2, size=0) -> [0x12, 0x00]
        // OBU_SEQUENCE_HEADER (type 1, has_size=1 -> 0x0A, size=4):
        //   reduced_still_picture_header=1, seq_profile=0, still_picture=0, seq_level_idx=8 (01000)
        //   bits: 000 0 1 01000 000000 -> 0x0A, 0x00, 0x00, 0x00
        // OBU_FRAME (type 6, has_size=1 -> 0x32, size=3, payload=0xAA, 0xBB, 0xCC)
        let stream = [
            0x12, 0x00, // Temporal delimiter
            0x0A, 0x04, 0x0A, 0x00, 0x00, 0x00, // Sequence header (profile 0, level 8)
            0x32, 0x03, 0xAA, 0xBB, 0xCC, // Frame OBU
        ];
        let obus = split_av1_obus(&stream);
        assert_eq!(obus.len(), 3);

        let av1c = build_av1c_from_obus(&stream).expect("build av1C");
        assert_eq!(av1c[0], 0x81);
        assert_eq!(av1c[1], 0x08); // profile 0, level 8
        assert_eq!(av1c[2], 0x0C);
        assert_eq!(&av1c[4..], &stream[2..8]);

        let sample = annex_b_to_mp4_sample(VideoCodec::Av1, &stream);
        // Temporal delimiter stripped, sequence header + frame kept
        assert_eq!(sample, &stream[2..]);
    }
}
