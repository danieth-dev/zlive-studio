use anyhow::{Context, Result, anyhow};
use windows::Win32::Media::MediaFoundation::{
    AACMFTEncoder, IMFMediaBuffer, IMFMediaType, IMFSample, IMFTransform, MF_E_TRANSFORM_NEED_MORE_INPUT,
    MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT,
    MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION,
    MF_MT_AAC_PAYLOAD_TYPE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_MT_USER_DATA, MF_VERSION,
    MFAudioFormat_AAC, MFAudioFormat_PCM, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
    MFMediaType_Audio, MFSTARTUP_NOSOCKET, MFStartup, MFT_MESSAGE_COMMAND_DRAIN,
    MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};

pub const AUDIO_SAMPLE_RATE: u32 = 48_000;
pub const AUDIO_CHANNELS: u32 = 2;
pub const AAC_FRAME_SAMPLES: usize = 1024;

/// Standard MPEG-4 AudioSpecificConfig for 48 kHz Stereo AAC-LC (`[0x11, 0x90]`).
pub fn default_audio_specific_config() -> Vec<u8> {
    let ch = (AUDIO_CHANNELS as u8) & 0x0F;
    vec![0x11, 0x80 | (ch << 3)]
}

/// Encoded raw AAC-LC frame (no ADTS header) ready for fMP4 `mdat` or RTMP FLV audio tags.
#[derive(Debug, Clone)]
pub struct EncodedAudioPacket {
    /// Recording/stream track index (`0` = Master/Track 1, `1..=3` = isolated tracks).
    pub track_index: usize,
    /// Presentation timestamp in 100-nanosecond ticks (`48000 Hz -> 213_333` ticks per 1024 samples).
    pub pts_100ns: i64,
    /// Duration in 48 kHz sample units (always 1024 for AAC-LC).
    pub duration_samples: u32,
    pub data: Vec<u8>,
}

/// Native Windows Media Foundation AAC-LC encoder (`AACMFTEncoder`) producing raw AAC frames.
pub struct AacEncoder {
    mft: IMFTransform,
    audio_specific_config: Vec<u8>,
    output_buffer_size: u32,
    mft_provides_samples: bool,
    track_index: usize,
    total_input_samples: u64,
    total_output_frames: u64,
}

// SAFETY: Each `AacEncoder` instance is owned exclusively by the single audio mixer thread.
unsafe impl Send for AacEncoder {}

impl AacEncoder {
    pub fn new(track_index: usize, bitrate_bps: u32) -> Result<Self> {
        let clamped_bitrate = match bitrate_bps {
            0..=112_000 => 96_000,
            112_001..=144_000 => 128_000,
            144_001..=176_000 => 160_000,
            _ => 192_000,
        };

        // SAFETY: Standard Windows Media Foundation AAC MFT instantiation and media type setup.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET).context("MFStartup(AAC) failed")?;

            let mft: IMFTransform = CoCreateInstance(&AACMFTEncoder, None, CLSCTX_INPROC_SERVER)
                .context("CoCreateInstance(AACMFTEncoder) failed")?;

            // Output type FIRST (required by Windows AAC MFT before setting input type).
            let out_type: IMFMediaType = MFCreateMediaType().context("MFCreateMediaType(out)")?;
            out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            out_type.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
            out_type.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            out_type.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AUDIO_SAMPLE_RATE)?;
            out_type.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, AUDIO_CHANNELS)?;
            out_type.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, clamped_bitrate / 8)?;
            // Payload type 0 = raw AAC frames (no ADTS framing), ready for MP4 & RTMP.
            out_type.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
            out_type.SetUINT32(&MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, 0x29)?;
            mft.SetOutputType(0, &out_type, 0)
                .context("AAC MFT SetOutputType failed")?;

            let in_type: IMFMediaType = MFCreateMediaType().context("MFCreateMediaType(in)")?;
            in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            in_type.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
            in_type.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            in_type.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AUDIO_SAMPLE_RATE)?;
            in_type.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, AUDIO_CHANNELS)?;
            let block_align = AUDIO_CHANNELS * 2;
            in_type.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block_align)?;
            in_type.SetUINT32(
                &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
                AUDIO_SAMPLE_RATE * block_align,
            )?;
            mft.SetInputType(0, &in_type, 0)
                .context("AAC MFT SetInputType failed")?;

            // Read AudioSpecificConfig (usually 2 bytes: 0x11 0x90 for AAC-LC 48kHz stereo).
            let mut asc = vec![0x11u8, 0x90u8];
            if let Ok(actual_out) = mft.GetOutputCurrentType(0)
                && let Ok(blob_len) = actual_out.GetBlobSize(&MF_MT_USER_DATA)
                && blob_len >= 14
            {
                let mut user_data = vec![0u8; blob_len as usize];
                if actual_out
                    .GetBlob(&MF_MT_USER_DATA, &mut user_data, None)
                    .is_ok()
                {
                    asc = user_data[12..].to_vec();
                }
            }

            let out_info = mft
                .GetOutputStreamInfo(0)
                .context("AAC MFT GetOutputStreamInfo failed")?;
            let mft_provides_samples =
                (out_info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;
            let output_buffer_size = out_info.cbSize.max(4096);

            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;

            Ok(Self {
                mft,
                audio_specific_config: asc,
                output_buffer_size,
                mft_provides_samples,
                track_index,
                total_input_samples: 0,
                total_output_frames: 0,
            })
        }
    }

    pub fn audio_specific_config(&self) -> &[u8] {
        &self.audio_specific_config
    }

    /// Encodes a stereo interleaved f32 buffer (typically 1024 stereo frames = 2048 f32 values)
    /// into 0 or more raw AAC-LC packets.
    pub fn encode_f32(&mut self, stereo_f32: &[f32]) -> Result<Vec<EncodedAudioPacket>> {
        let frame_count = stereo_f32.len() / 2;
        if frame_count == 0 {
            return Ok(Vec::new());
        }

        let pcm_bytes_len = (frame_count * 4) as u32;
        let pts_100ns = (self.total_input_samples as i64 * 10_000_000) / AUDIO_SAMPLE_RATE as i64;
        let dur_100ns = (frame_count as i64 * 10_000_000) / AUDIO_SAMPLE_RATE as i64;
        self.total_input_samples += frame_count as u64;

        // SAFETY: Allocates MF memory buffer, copies clipped i16 PCM samples, feeds AAC MFT, and drains outputs.
        unsafe {
            let buffer: IMFMediaBuffer =
                MFCreateMemoryBuffer(pcm_bytes_len).context("MFCreateMemoryBuffer failed")?;
            let mut ptr = std::ptr::null_mut::<u8>();
            buffer.Lock(&mut ptr, None, None)?;
            let dst = std::slice::from_raw_parts_mut(ptr.cast::<i16>(), frame_count * 2);
            for (d, &s) in dst.iter_mut().zip(stereo_f32.iter()) {
                *d = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
            }
            buffer.Unlock()?;
            buffer.SetCurrentLength(pcm_bytes_len)?;

            let sample: IMFSample = MFCreateSample().context("MFCreateSample failed")?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(pts_100ns)?;
            sample.SetSampleDuration(dur_100ns)?;

            self.mft
                .ProcessInput(0, &sample, 0)
                .context("AAC MFT ProcessInput failed")?;

            self.drain_outputs()
        }
    }

    pub fn flush(&mut self) -> Result<Vec<EncodedAudioPacket>> {
        // SAFETY: Signals end-of-stream drain to AAC MFT and collects any remaining frames.
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
            self.drain_outputs()
        }
    }

    unsafe fn drain_outputs(&mut self) -> Result<Vec<EncodedAudioPacket>> {
        let mut packets = Vec::new();
        loop {
            let sample = if self.mft_provides_samples {
                None
            } else {
                // SAFETY: Allocates an output IMFSample + buffer sized to MFT requirements.
                let s: IMFSample = unsafe { MFCreateSample()? };
                let buf: IMFMediaBuffer = unsafe { MFCreateMemoryBuffer(self.output_buffer_size)? };
                unsafe { s.AddBuffer(&buf)? };
                Some(s)
            };

            let mut out_buf = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: std::mem::ManuallyDrop::new(sample),
                dwStatus: 0,
                pEvents: std::mem::ManuallyDrop::new(None),
            }];
            let mut status = 0u32;

            // SAFETY: Calls IMFTransform::ProcessOutput and extracts encoded AAC bytes.
            let hr = unsafe { self.mft.ProcessOutput(0, &mut out_buf, &mut status) };
            let [MFT_OUTPUT_DATA_BUFFER {
                pSample: p_sample,
                pEvents: p_events,
                ..
            }] = out_buf;
            let produced = std::mem::ManuallyDrop::into_inner(p_sample);
            let _events = std::mem::ManuallyDrop::into_inner(p_events);

            match hr {
                Ok(()) => {
                    if let Some(out_sample) = produced
                        && let Ok(contiguous) = unsafe { out_sample.ConvertToContiguousBuffer() }
                    {
                        let mut ptr = std::ptr::null_mut::<u8>();
                        let mut cur_len = 0u32;
                        if unsafe { contiguous.Lock(&mut ptr, None, Some(&mut cur_len)) }.is_ok() {
                            if cur_len > 0 && !ptr.is_null() {
                                let data = unsafe {
                                    std::slice::from_raw_parts(ptr, cur_len as usize).to_vec()
                                };
                                let pts_100ns = (self.total_output_frames as i64
                                    * AAC_FRAME_SAMPLES as i64
                                    * 10_000_000)
                                    / AUDIO_SAMPLE_RATE as i64;
                                self.total_output_frames += 1;
                                packets.push(EncodedAudioPacket {
                                    track_index: self.track_index,
                                    pts_100ns,
                                    duration_samples: AAC_FRAME_SAMPLES as u32,
                                    data,
                                });
                            }
                            let _ = unsafe { contiguous.Unlock() };
                        }
                    }
                }
                Err(err) if err.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
                Err(err) => return Err(anyhow!("AAC MFT ProcessOutput failed: {err:?}")),
            }
        }
        Ok(packets)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aac_mft_encodes_48khz_stereo_frames() {
        let mut enc = AacEncoder::new(0, 192_000).expect("create AAC MFT");
        assert!(enc.audio_specific_config().len() >= 2);
        let mut total_packets = 0usize;
        let mut pcm = vec![0.0f32; AAC_FRAME_SAMPLES * 2];
        for block in 0..8 {
            for i in 0..AAC_FRAME_SAMPLES {
                let t = (block * AAC_FRAME_SAMPLES + i) as f32 / AUDIO_SAMPLE_RATE as f32;
                let s = (t * 440.0 * std::f32::consts::TAU).sin() * 0.25;
                pcm[i * 2] = s;
                pcm[i * 2 + 1] = s;
            }
            let pkts = enc.encode_f32(&pcm).expect("encode AAC block");
            total_packets += pkts.len();
        }
        total_packets += enc.flush().expect("flush AAC").len();
        assert!(total_packets >= 6, "expected >=6 AAC frames, got {total_packets}");
    }
}
