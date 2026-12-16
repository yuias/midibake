//! Playback core: MIDI parsing, mode detection, sequencing, and SoundFont
//! synthesis via rustysynth.
//!
//! Audio output and UI stay in the host application. Logging goes through the
//! `log` facade; the host installs the logger.

// Re-exported so hosts can name the SoundFont type returned by
// `synth::engine::SynthEngine::parse_soundfont` without depending on
// rustysynth directly, which would risk linking two copies of it.
pub use rustysynth;

pub mod midi;
pub mod sequencer;
pub mod synth;

#[cfg(test)]
mod test_util;
