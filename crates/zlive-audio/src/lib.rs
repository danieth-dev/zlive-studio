#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
pub mod aac;
pub mod capture;
pub mod devices;
pub mod dsp;
pub mod mixer;
pub mod monitor;
pub mod tts;

pub use aac::{
    AAC_FRAME_SAMPLES, AUDIO_CHANNELS, AUDIO_SAMPLE_RATE, AacEncoder, EncodedAudioPacket,
    default_audio_specific_config,
};
pub use devices::{AudioAppInfo, AudioDeviceInfo, enumerate_audio_apps, enumerate_microphones};
pub use mixer::{
    AudioEngine, AudioRecordingTap, AudioStreamTap, ChannelMeter, MAX_RECORD_TRACKS,
};
pub use tts::{TtsRequest, TtsVoiceInfo, enumerate_windows_voices};
