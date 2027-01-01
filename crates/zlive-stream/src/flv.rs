use zlive_core::VideoCodec;
use zlive_encode::nalu::{
    annex_b_to_mp4_sample, build_av1c_from_obus, build_avcc_from_annex_b, build_hvcc_from_annex_b,
};

use crate::amf0::{Amf0Value, encode_values};

const HEVC_FOURCC: [u8; 4] = *b"hvc1";
const AV1_FOURCC: [u8; 4] = *b"av01";
const AAC_FOURCC: [u8; 4] = *b"mp4a";

/// Builds the RTMP `@setDataFrame` / `onMetaData` payload sent right after `NetStream.Publish.Start`.
pub fn build_on_metadata(
    width: u32,
    height: u32,
    fps: u32,
    video_bitrate_kbps: u32,
    audio_bitrate_kbps: u32,
    codec: VideoCodec,
) -> Vec<u8> {
    let video_codec_id = match codec {
        VideoCodec::H264 => 7.0,
        // Enhanced RTMP FourCC numeric value (`b"hvc1"` / `b"av01"` big-endian u32)
        VideoCodec::Hevc => u32::from_be_bytes(HEVC_FOURCC) as f64,
        VideoCodec::Av1 => u32::from_be_bytes(AV1_FOURCC) as f64,
    };

    encode_values(&[
        Amf0Value::String("@setDataFrame".to_string()),
        Amf0Value::String("onMetaData".to_string()),
        Amf0Value::EcmaArray(vec![
            ("duration".to_string(), Amf0Value::Number(0.0)),
            ("width".to_string(), Amf0Value::Number(width as f64)),
            ("height".to_string(), Amf0Value::Number(height as f64)),
            (
                "videodatarate".to_string(),
                Amf0Value::Number(video_bitrate_kbps as f64),
            ),
            ("framerate".to_string(), Amf0Value::Number(fps as f64)),
            (
                "videocodecid".to_string(),
                Amf0Value::Number(video_codec_id),
            ),
            ("audiocodecid".to_string(), Amf0Value::Number(10.0)),
            (
                "audiodatarate".to_string(),
                Amf0Value::Number(audio_bitrate_kbps as f64),
            ),
            ("audiosamplerate".to_string(), Amf0Value::Number(48000.0)),
            ("audiosamplesize".to_string(), Amf0Value::Number(16.0)),
            ("stereo".to_string(), Amf0Value::Boolean(true)),
            (
                "encoder".to_string(),
                Amf0Value::String("ZLive 0.1 (DirectX 11 NVENC)".to_string()),
            ),
        ]),
    ])
}

/// Extracts `avcC` (H.264) or `hvcC` (HEVC) from Annex-B bytes and wraps it into an RTMP/FLV
/// Video Sequence Header tag (using Enhanced RTMP `hvc1` for HEVC).
pub fn build_video_sequence_header_from_annex_b(
    codec: VideoCodec,
    annex_b: &[u8],
) -> Option<Vec<u8>> {
    match codec {
        VideoCodec::H264 => {
            let avcc = build_avcc_from_annex_b(annex_b)?;
            let mut out = Vec::with_capacity(5 + avcc.len());
            // FrameType=1 (Keyframe), CodecID=7 (AVC), AVCPacketType=0 (SeqHeader), CTS=0
            out.extend_from_slice(&[0x17, 0x00, 0x00, 0x00, 0x00]);
            out.extend_from_slice(&avcc);
            Some(out)
        }
        VideoCodec::Hevc => {
            let hvcc = build_hvcc_from_annex_b(annex_b)?;
            let mut out = Vec::with_capacity(5 + hvcc.len());
            // Enhanced RTMP: IsExHeader(0x80) | FrameType=1 (Keyframe << 4) | PacketType=0 (SequenceStart)
            out.push(0x90);
            out.extend_from_slice(&HEVC_FOURCC);
            out.extend_from_slice(&hvcc);
            Some(out)
        }
        VideoCodec::Av1 => {
            let av1c = build_av1c_from_obus(annex_b)?;
            let mut out = Vec::with_capacity(5 + av1c.len());
            // Enhanced RTMP: IsExHeader(0x80) | FrameType=1 (Keyframe << 4) | PacketType=0 (SequenceStart)
            out.push(0x90);
            out.extend_from_slice(&AV1_FOURCC);
            out.extend_from_slice(&av1c);
            Some(out)
        }
    }
}

/// Converts an Annex-B encoded frame into an RTMP/FLV Video Tag payload with a signed 24-bit
/// `CompositionTimeOffset` (`CTS = PTS - DTS` in milliseconds) for B-frame compatibility across
/// Twitch, YouTube, Kick, TikTok, and custom RTMP/Enhanced-RTMP servers.
/// Returns `None` if the frame contains only parameter sets and no VCL slice data.
pub fn build_video_frame_from_annex_b(
    codec: VideoCodec,
    is_keyframe: bool,
    composition_time_ms: i32,
    annex_b: &[u8],
) -> Option<Vec<u8>> {
    let mp4_nalus = annex_b_to_mp4_sample(codec, annex_b);
    if mp4_nalus.is_empty() {
        return None;
    }
    let cts = composition_time_ms.clamp(-0x0080_0000, 0x007F_FFFF);
    let cts_bytes = [
        ((cts >> 16) & 0xFF) as u8,
        ((cts >> 8) & 0xFF) as u8,
        (cts & 0xFF) as u8,
    ];
    match codec {
        VideoCodec::H264 => {
            let mut out = Vec::with_capacity(5 + mp4_nalus.len());
            out.push(if is_keyframe { 0x17 } else { 0x27 });
            out.push(0x01); // AVCPacketType = NALU
            out.extend_from_slice(&cts_bytes);
            out.extend_from_slice(&mp4_nalus);
            Some(out)
        }
        VideoCodec::Hevc => {
            let mut out = Vec::with_capacity(8 + mp4_nalus.len());
            // Enhanced RTMP: IsExHeader(0x80) | FrameType(1=key, 2=inter) | PacketType=1 (CodedFrames)
            out.push(if is_keyframe { 0x91 } else { 0xA1 });
            out.extend_from_slice(&HEVC_FOURCC);
            out.extend_from_slice(&cts_bytes);
            out.extend_from_slice(&mp4_nalus);
            Some(out)
        }
        VideoCodec::Av1 => {
            let mut out = Vec::with_capacity(8 + mp4_nalus.len());
            // Enhanced RTMP: IsExHeader(0x80) | FrameType(1=key, 2=inter) | PacketType=1 (CodedFrames)
            out.push(if is_keyframe { 0x91 } else { 0xA1 });
            out.extend_from_slice(&AV1_FOURCC);
            out.extend_from_slice(&cts_bytes);
            out.extend_from_slice(&mp4_nalus);
            Some(out)
        }
    }
}

/// Builds an FLV AAC Sequence Header tag (`0xAF 0x00` + AudioSpecificConfig).
pub fn build_audio_sequence_header(audio_specific_config: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + audio_specific_config.len());
    out.push(0xAF);
    out.push(0x00);
    out.extend_from_slice(audio_specific_config);
    out
}

/// Builds an FLV Raw AAC Audio Frame tag (`0xAF 0x01` + raw AAC bytes).
pub fn build_audio_frame(raw_aac: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + raw_aac.len());
    out.push(0xAF);
    out.push(0x01);
    out.extend_from_slice(raw_aac);
    out
}

/// Builds an Enhanced RTMP v2 Multitrack AAC Sequence Start tag (`0x95 0x00 "mp4a" track_id` + AudioSpecificConfig)
/// for Twitch VOD Track (`track_id = 1`).
pub fn build_audio_multitrack_sequence_header(
    track_id: u8,
    audio_specific_config: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(7 + audio_specific_config.len());
    // ExHeader (0x90) | AudioPacketType::Multitrack (5)
    out.push(0x95);
    // AvMultitrackType::OneTrack (0 << 4) | AudioPacketType::SequenceStart (0)
    out.push(0x00);
    out.extend_from_slice(&AAC_FOURCC);
    out.push(track_id);
    out.extend_from_slice(audio_specific_config);
    out
}

/// Builds an Enhanced RTMP v2 Multitrack AAC Coded Frame tag (`0x95 0x01 "mp4a" track_id` + raw AAC bytes)
/// for Twitch VOD Track (`track_id = 1`).
pub fn build_audio_multitrack_frame(track_id: u8, raw_aac: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(7 + raw_aac.len());
    // ExHeader (0x90) | AudioPacketType::Multitrack (5)
    out.push(0x95);
    // AvMultitrackType::OneTrack (0 << 4) | AudioPacketType::CodedFrames (1)
    out.push(0x01);
    out.extend_from_slice(&AAC_FOURCC);
    out.push(track_id);
    out.extend_from_slice(raw_aac);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_h264_seq_header_and_video_tag() {
        let annex_b = [
            0x00, 0x00, 0x00, 0x01, 0x67, 0x64, 0x00, 0x2A, // SPS
            0x00, 0x00, 0x00, 0x01, 0x68, 0xEE, 0x3C, 0x80, // PPS
            0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84, 0x21, // IDR
        ];
        let seq = build_video_sequence_header_from_annex_b(VideoCodec::H264, &annex_b)
            .expect("H264 seq header");
        assert_eq!(&seq[..5], &[0x17, 0x00, 0x00, 0x00, 0x00]);
        assert_eq!(seq[5], 1); // avcC version

        let frame = build_video_frame_from_annex_b(VideoCodec::H264, true, 33, &annex_b)
            .expect("H264 frame");
        assert_eq!(&frame[..5], &[0x17, 0x01, 0x00, 0x00, 0x21]);
        assert_eq!(&frame[5..9], &4u32.to_be_bytes());
        assert_eq!(frame[9], 0x65);
    }

    #[test]
    fn builds_hevc_enhanced_rtmp_tags() {
        let mut annex_b = Vec::new();
        // VPS (NAL type 32 -> 0x40 0x01)
        annex_b.extend_from_slice(&[0, 0, 0, 1, 0x40, 0x01, 0x0C, 0x01, 0xFF, 0xFF]);
        // SPS (NAL type 33 -> 0x42 0x01, >= 15 bytes)
        annex_b.extend_from_slice(&[
            0, 0, 0, 1, 0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00,
            0x03, 0x00, 0x00, 0x99,
        ]);
        // PPS (NAL type 34 -> 0x44 0x01)
        annex_b.extend_from_slice(&[0, 0, 0, 1, 0x44, 0x01, 0xC1, 0x73]);
        // IDR_W_RADL (NAL type 19 -> 0x26 0x01)
        annex_b.extend_from_slice(&[0, 0, 0, 1, 0x26, 0x01, 0xAF, 0x08]);

        let seq = build_video_sequence_header_from_annex_b(VideoCodec::Hevc, &annex_b)
            .expect("HEVC seq header");
        assert_eq!(&seq[..5], &[0x90, b'h', b'v', b'c', b'1']);
        assert_eq!(seq[5], 1); // hvcC configurationVersion

        let frame = build_video_frame_from_annex_b(VideoCodec::Hevc, true, 66, &annex_b)
            .expect("HEVC frame");
        assert_eq!(&frame[..8], &[0x91, b'h', b'v', b'c', b'1', 0x00, 0x00, 0x42]);
        assert_eq!(&frame[8..12], &4u32.to_be_bytes());
        assert_eq!(frame[12], 0x26);
    }

    #[test]
    fn builds_aac_tags() {
        let seq = build_audio_sequence_header(&[0x11, 0x90]);
        assert_eq!(seq, vec![0xAF, 0x00, 0x11, 0x90]);
        let frm = build_audio_frame(&[0x21, 0x10, 0x04]);
        assert_eq!(frm, vec![0xAF, 0x01, 0x21, 0x10, 0x04]);

        let vod_seq = build_audio_multitrack_sequence_header(1, &[0x11, 0x90]);
        assert_eq!(
            vod_seq,
            vec![0x95, 0x00, b'm', b'p', b'4', b'a', 0x01, 0x11, 0x90]
        );
        let vod_frm = build_audio_multitrack_frame(1, &[0x21, 0x10, 0x04]);
        assert_eq!(
            vod_frm,
            vec![0x95, 0x01, b'm', b'p', b'4', b'a', 0x01, 0x21, 0x10, 0x04]
        );
    }

    #[test]
    fn builds_av1_enhanced_rtmp_tags() {
        let obu_stream = [
            0x12, 0x00, // Temporal delimiter
            0x0A, 0x04, 0x0A, 0x00, 0x00, 0x00, // Sequence header (profile 0, level 8)
            0x32, 0x03, 0xAA, 0xBB, 0xCC, // Frame OBU
        ];
        let seq = build_video_sequence_header_from_annex_b(VideoCodec::Av1, &obu_stream)
            .expect("AV1 seq header");
        assert_eq!(&seq[..5], &[0x90, b'a', b'v', b'0', b'1']);
        assert_eq!(seq[5], 0x81); // av1C marker + version

        let frame = build_video_frame_from_annex_b(VideoCodec::Av1, true, 0, &obu_stream)
            .expect("AV1 frame");
        assert_eq!(&frame[..8], &[0x91, b'a', b'v', b'0', b'1', 0x00, 0x00, 0x00]);
        assert_eq!(&frame[8..], &obu_stream[2..]);
    }
}
