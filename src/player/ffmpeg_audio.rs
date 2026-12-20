//! Re-export shim preserving the Phase 1 module layout (`src/player/ffmpeg_audio.rs`).
//! Implementation lives in `decoder.rs`, `engine.rs`, and `null_sink.rs`.

pub use crate::player::decoder::build_ffmpeg_args;
pub use crate::player::engine::FfmpegCpalBackend;
pub use crate::player::null_sink::NullAudioSink;
