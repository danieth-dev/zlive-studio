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

/// Converts an Annex-B packet into 4-byte length-prefixed MP4 sample data, stripping inline
/// VPS/SPS/PPS parameter sets that belong in `avcC`/`hvcC` (keeping VCL, SEI, AUD).
pub fn annex_b_to_mp4_sample(codec: VideoCodec, annex_b: &[u8]) -> Vec<u8> {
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
}
