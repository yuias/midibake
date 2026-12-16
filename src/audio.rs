//! The audio stream and the state it shares with the terminal loop.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};

use anyhow::{Context, Result, bail};
use cpal::Stream;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use midibake_playback::sequencer::Playback;

/// The range the CLI accepts for `--sample-rate`; a device default outside it
/// is refused with the same limits.
const MIN_SAMPLE_RATE: u32 = 16000;
const MAX_SAMPLE_RATE: u32 = 192000;

/// State shared by the terminal loop and the audio callback. The callback
/// takes no lock, so everything here is an atomic.
pub struct Shared {
    pub paused: AtomicBool,
    /// 0-100, applied as a linear gain of `volume / 100`.
    pub volume: AtomicU8,
    /// Relative seek in seconds that the callback has not applied yet.
    pub seek_secs: AtomicI32,
    pub position_ms: AtomicU64,
    pub finished: AtomicBool,
}

impl Shared {
    pub fn new(volume: u8) -> Self {
        Shared {
            paused: AtomicBool::new(false),
            volume: AtomicU8::new(volume),
            seek_secs: AtomicI32::new(0),
            position_ms: AtomicU64::new(0),
            finished: AtomicBool::new(false),
        }
    }
}

/// The default output device's preferred sample rate.
pub fn default_sample_rate() -> Result<u32> {
    let device = cpal::default_host()
        .default_output_device()
        .context("no audio output device found")?;
    let rate = device
        .default_output_config()
        .context("failed to get the default output configuration")?
        .sample_rate();
    log::info!(
        "audio device: {}, sample rate {rate} Hz",
        device
            .description()
            .map(|description| description.name().to_owned())
            .unwrap_or_default()
    );
    if !(MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&rate) {
        bail!(
            "the audio device's default sample rate of {rate} Hz is outside \
             {MIN_SAMPLE_RATE}-{MAX_SAMPLE_RATE}; pass --sample-rate"
        );
    }
    Ok(rate)
}

/// Start playing on the default output device. The callback owns `playback`;
/// stream errors arrive on `errors`. Dropping the stream stops the sound.
pub fn start(
    mut playback: Playback,
    sample_rate: u32,
    shared: Arc<Shared>,
    errors: mpsc::Sender<cpal::Error>,
) -> Result<Stream> {
    let device = cpal::default_host()
        .default_output_device()
        .context("no audio output device found")?;
    let config = cpal::StreamConfig {
        channels: 2,
        sample_rate,
        buffer_size: cpal::BufferSize::Default,
    };

    let mut left = Vec::new();
    let mut right = Vec::new();
    let stream = device
        .build_output_stream(
            config,
            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                let frames = data.len() / 2;
                if left.len() != frames {
                    left.resize(frames, 0.0);
                    right.resize(frames, 0.0);
                }
                process(&mut playback, &mut left, &mut right, &shared);
                let (frames_out, _) = data.as_chunks_mut::<2>();
                for (frame, (l, r)) in frames_out.iter_mut().zip(left.iter().zip(&right)) {
                    *frame = [*l, *r];
                }
            },
            // The receiver may be gone while the program shuts down.
            move |err| {
                let _ = errors.send(err);
            },
            None,
        )
        .with_context(|| format!("failed to open the audio stream at {sample_rate} Hz"))?;
    stream.play().context("failed to start the audio stream")?;
    Ok(stream)
}

/// The callback body, free of cpal types so that it can be tested without a
/// device. Leaves silence in the buffers unless a song is playing.
fn process(playback: &mut Playback, left: &mut [f32], right: &mut [f32], shared: &Shared) {
    // The terminal loop adds steps and this is the only place that takes them,
    // so quick key presses add up and none is lost.
    let seek = shared.seek_secs.swap(0, Ordering::Relaxed);
    if seek != 0 {
        playback.seek_to_secs(playback.position_secs() + f64::from(seek));
    }

    left.fill(0.0);
    right.fill(0.0);
    if !shared.paused.load(Ordering::Relaxed) && !playback.is_finished() {
        playback.render(left, right);
        let gain = f32::from(shared.volume.load(Ordering::Relaxed)) / 100.0;
        for sample in left.iter_mut().chain(right.iter_mut()) {
            *sample *= gain;
        }
    }

    shared.position_ms.store(
        (playback.position_secs() * 1000.0) as u64,
        Ordering::Relaxed,
    );
    shared
        .finished
        .store(playback.is_finished(), Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use midibake_playback::midi::parser::parse_midi;
    use midibake_playback::sequencer::Sequencer;
    use midibake_playback::synth::engine::{SynthEngine, SynthPool};

    use super::*;
    use crate::common::{TICKS_PER_QUARTER, one_note, sf2_path, smf};

    const RATE: u32 = 44100;
    const FRAMES: usize = 64;

    fn playback(midi: &[u8]) -> Option<Playback> {
        let sf2 = std::fs::read(sf2_path()?).unwrap();
        let soundfont = SynthEngine::parse_soundfont(&sf2).unwrap();
        let (data, tempo_map) = parse_midi(midi).unwrap();
        let synth =
            SynthPool::from_soundfonts(&[soundfont], [0; 16], RATE, data.port_count, 64).unwrap();
        Some(Playback::new(Sequencer::new(&data, tempo_map), synth))
    }

    /// A note on channel 1 for 20 seconds, long enough to seek within.
    fn long_note() -> Vec<u8> {
        smf(&[
            (0, &[0x90, 60, 100]),
            (40 * TICKS_PER_QUARTER as u32, &[0x80, 60, 0]),
        ])
    }

    fn peak(buffers: &[&[f32]]) -> f32 {
        buffers
            .iter()
            .flat_map(|buffer| buffer.iter())
            .fold(0.0, |peak, s| s.abs().max(peak))
    }

    #[test]
    fn paused_gives_silence_and_keeps_the_position() {
        let Some(mut playback) = playback(&long_note()) else {
            return;
        };
        let shared = Shared::new(100);
        shared.paused.store(true, Ordering::Relaxed);
        // Not zero beforehand, so silence has to come from `process`.
        let mut left = [1.0; FRAMES];
        let mut right = [1.0; FRAMES];
        for _ in 0..10 {
            process(&mut playback, &mut left, &mut right, &shared);
        }
        assert_eq!(peak(&[&left, &right]), 0.0);
        assert_eq!(shared.position_ms.load(Ordering::Relaxed), 0);
        assert!(!shared.finished.load(Ordering::Relaxed));

        // The same song makes sound as soon as it is not paused.
        shared.paused.store(false, Ordering::Relaxed);
        for _ in 0..100 {
            process(&mut playback, &mut left, &mut right, &shared);
        }
        assert!(peak(&[&left, &right]) > 0.0);
        assert!(shared.position_ms.load(Ordering::Relaxed) > 0);
    }

    #[test]
    fn volume_zero_gives_silence_while_the_position_advances() {
        let (Some(mut quiet), Some(mut loud)) = (playback(&long_note()), playback(&long_note()))
        else {
            return;
        };
        let (quiet_shared, loud_shared) = (Shared::new(0), Shared::new(100));
        let mut left = [0.0; 4096];
        let mut right = [0.0; 4096];
        process(&mut loud, &mut left, &mut right, &loud_shared);
        assert!(peak(&[&left, &right]) > 0.0, "the note is not audible");

        process(&mut quiet, &mut left, &mut right, &quiet_shared);
        assert_eq!(peak(&[&left, &right]), 0.0);
        assert!(quiet_shared.position_ms.load(Ordering::Relaxed) > 0);
    }

    #[test]
    fn two_pending_seeks_add_up() {
        let Some(mut playback) = playback(&long_note()) else {
            return;
        };
        let shared = Shared::new(0);
        shared.seek_secs.fetch_add(5, Ordering::Relaxed);
        shared.seek_secs.fetch_add(5, Ordering::Relaxed);
        let mut left = [0.0; FRAMES];
        let mut right = [0.0; FRAMES];
        process(&mut playback, &mut left, &mut right, &shared);

        // The buffer rendered after the seek is 1.5 ms.
        let position = shared.position_ms.load(Ordering::Relaxed);
        assert!((10_000..10_010).contains(&position), "{position} ms");
        assert_eq!(shared.seek_secs.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_negative_seek_stops_at_the_start() {
        let Some(mut playback) = playback(&long_note()) else {
            return;
        };
        let shared = Shared::new(0);
        shared.paused.store(true, Ordering::Relaxed);
        shared.seek_secs.fetch_add(5, Ordering::Relaxed);
        let mut left = [0.0; FRAMES];
        let mut right = [0.0; FRAMES];
        process(&mut playback, &mut left, &mut right, &shared);
        assert_eq!(shared.position_ms.load(Ordering::Relaxed), 5000);

        shared.seek_secs.fetch_add(-20, Ordering::Relaxed);
        process(&mut playback, &mut left, &mut right, &shared);
        assert_eq!(shared.position_ms.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn finished_turns_true_after_the_tail() {
        let Some(mut playback) = playback(&one_note()) else {
            return;
        };
        let shared = Shared::new(100);
        let mut left = [0.0; 512];
        let mut right = [0.0; 512];
        // The song is 0.5 s and the tail is capped at 10 s.
        let limit = (11 * RATE as usize).div_ceil(512);
        for _ in 0..limit {
            process(&mut playback, &mut left, &mut right, &shared);
            if shared.finished.load(Ordering::Relaxed) {
                break;
            }
        }
        assert!(shared.finished.load(Ordering::Relaxed));
        assert_eq!(shared.position_ms.load(Ordering::Relaxed), 500);

        // Seeking back leaves the finished state.
        shared.seek_secs.fetch_add(-5, Ordering::Relaxed);
        process(&mut playback, &mut left, &mut right, &shared);
        assert!(!shared.finished.load(Ordering::Relaxed));
    }
}
