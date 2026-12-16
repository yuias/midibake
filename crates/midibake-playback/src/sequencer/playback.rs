//! A song with its release tail: the sequencer and the synths, continued past
//! the last event until the sound has died away.

use super::player::{CHUNK_SIZE, Sequencer};
use crate::synth::engine::SynthPool;

/// About -100 dBFS, below one 16-bit step.
const SILENCE_THRESHOLD: f32 = 1.0e-5;
/// Longer than the longest reverb delay line (about 61 ms), so a gap between
/// echoes does not end the tail.
const SILENCE_WINDOW_SECS: f64 = 0.25;
const MAX_TAIL_SECS: f64 = 10.0;
/// Slack in `max_frames` for the chunk that ends the song and the chunk that
/// ends the tail, each of which can run past its nominal end.
const MAX_FRAMES_MARGIN: u64 = 256;

enum State {
    Playing,
    Tail(Tail),
    Done,
}

/// Decides when the tail is over. Holds no synth, so it is testable alone.
struct Tail {
    frames: u64,
    silent_frames: u64,
    window: u64,
    limit: u64,
}

impl Tail {
    fn new(sample_rate: u32) -> Self {
        Tail {
            frames: 0,
            silent_frames: 0,
            window: (SILENCE_WINDOW_SECS * sample_rate as f64).ceil() as u64,
            limit: (MAX_TAIL_SECS * sample_rate as f64).ceil() as u64,
        }
    }

    /// Account for one rendered chunk; true when the tail is over.
    fn push(&mut self, left: &[f32], right: &[f32]) -> bool {
        let len = left.len() as u64;
        self.frames += len;
        // The reverb only reaches exactly zero after far more than the limit,
        // so the test is against a threshold. A NaN sample counts as loud.
        let silent = left
            .iter()
            .chain(right)
            .all(|s| s.abs() < SILENCE_THRESHOLD);
        if silent {
            self.silent_frames += len;
        } else {
            self.silent_frames = 0;
        }
        self.silent_frames >= self.window || self.frames >= self.limit
    }
}

/// Plays a file to its last event and then renders the release and reverb
/// that follow it. Hosts that play and hosts that write files both use this.
pub struct Playback {
    sequencer: Sequencer,
    synth: SynthPool,
    state: State,
}

impl Playback {
    pub fn new(sequencer: Sequencer, synth: SynthPool) -> Self {
        Playback {
            sequencer,
            synth,
            state: State::Playing,
        }
    }

    /// Fill the buffers and return the number of frames that belong to the
    /// song. Fewer than `left.len()` means the end was reached; the rest is
    /// zeroed. Returns 0 once finished.
    pub fn render(&mut self, left: &mut [f32], right: &mut [f32]) -> usize {
        assert_eq!(left.len(), right.len());
        let len = left.len();
        let mut done = 0;

        while done < len {
            let end = (done + CHUNK_SIZE).min(len);
            let l = &mut left[done..end];
            let r = &mut right[done..end];
            match &mut self.state {
                State::Playing => {
                    self.sequencer.fill_buffer(&mut self.synth, l, r, &mut ());
                    if self.sequencer.is_finished() {
                        // Release at once rather than at the end of the
                        // caller's buffer, which can be much longer.
                        self.synth.release_all_notes();
                        self.state = State::Tail(Tail::new(self.synth.sample_rate()));
                    }
                }
                State::Tail(tail) => {
                    self.synth.render(l, r);
                    if tail.push(l, r) {
                        self.state = State::Done;
                    }
                }
                State::Done => break,
            }
            done = end;
        }

        left[done..].fill(0.0);
        right[done..].fill(0.0);
        done
    }

    pub fn is_finished(&self) -> bool {
        matches!(self.state, State::Done)
    }

    /// Current position, clamped to [`duration_secs`](Self::duration_secs).
    pub fn position_secs(&self) -> f64 {
        self.sequencer
            .current_time_secs()
            .min(self.duration_secs())
    }

    /// Length of the file up to its last event, without the tail.
    pub fn duration_secs(&self) -> f64 {
        self.sequencer.total_duration_secs()
    }

    /// Clamps to 0..=duration, leaves the tail, resumes playing from there.
    pub fn seek_to_secs(&mut self, secs: f64) {
        // `max` and `min` return the other operand for NaN, so NaN seeks to 0.
        let secs = secs.max(0.0).min(self.duration_secs());
        let tick = self.sequencer.secs_to_tick(secs);
        self.sequencer.seek_to_tick(tick, &mut self.synth, &mut ());
        self.state = State::Playing;
    }

    /// Upper bound on the frames `render` can return from the start:
    /// ceil(duration * rate) + limit + 256, saturating.
    pub fn max_frames(&self) -> u64 {
        let rate = self.synth.sample_rate();
        let song = (self.duration_secs() * rate as f64).ceil() as u64;
        song.saturating_add(Tail::new(rate).limit)
            .saturating_add(MAX_FRAMES_MARGIN)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi::parser::parse_midi;
    use crate::test_util::test_soundfont;

    const RATE: u32 = 44100;
    const TICKS_PER_QUARTER: u16 = 96;

    fn chunk(len: usize, value: f32) -> (Vec<f32>, Vec<f32>) {
        (vec![value; len], vec![value; len])
    }

    #[test]
    fn tail_ends_after_the_silence_window() {
        let mut tail = Tail::new(RATE);
        let (l, r) = chunk(1000, 0.0);
        let mut pushed = 0;
        while !tail.push(&l, &r) {
            pushed += 1000;
            assert!(pushed < RATE, "did not end");
        }
        pushed += 1000;
        // 0.25 s is 11025 frames, reached in the 12th chunk of 1000.
        assert_eq!(pushed, 12_000);
    }

    #[test]
    fn tail_window_restarts_on_a_loud_chunk() {
        let mut tail = Tail::new(RATE);
        let (silent_l, silent_r) = chunk(1000, 0.0);
        let (loud_l, loud_r) = chunk(1000, 0.5);
        for _ in 0..10 {
            assert!(!tail.push(&silent_l, &silent_r));
        }
        assert!(!tail.push(&loud_l, &loud_r));
        // Without the restart, the 12th chunk would have ended the tail.
        for _ in 0..11 {
            assert!(!tail.push(&silent_l, &silent_r));
        }
        assert!(tail.push(&silent_l, &silent_r));
    }

    #[test]
    fn tail_treats_a_loud_right_channel_as_loud() {
        let mut tail = Tail::new(RATE);
        let (silent_l, _) = chunk(12_000, 0.0);
        let (_, loud_r) = chunk(12_000, 0.5);
        assert!(!tail.push(&silent_l, &loud_r));
    }

    #[test]
    fn tail_that_never_gets_quiet_ends_at_the_limit() {
        let mut tail = Tail::new(RATE);
        let (l, r) = chunk(1000, 0.5);
        let mut pushed = 0u64;
        while !tail.push(&l, &r) {
            pushed += 1000;
            assert!(pushed < 20 * RATE as u64, "did not end");
        }
        pushed += 1000;
        // 10 s is 441000 frames, reached exactly by the 441st chunk.
        assert_eq!(pushed, 441_000);
    }

    fn vlq(mut value: u32) -> Vec<u8> {
        let mut bytes = vec![(value & 0x7F) as u8];
        value >>= 7;
        while value > 0 {
            bytes.push((value & 0x7F) as u8 | 0x80);
            value >>= 7;
        }
        bytes.reverse();
        bytes
    }

    /// Format 0 file from `(delta ticks, message bytes)` pairs. The last event
    /// sets the duration, because the parser ignores the end-of-track marker.
    fn smf(events: &[(u32, &[u8])]) -> Vec<u8> {
        let mut track = Vec::new();
        for (delta, message) in events {
            track.extend(vlq(*delta));
            track.extend_from_slice(message);
        }
        track.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);

        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"MThd");
        bytes.extend_from_slice(&6u32.to_be_bytes());
        bytes.extend_from_slice(&0u16.to_be_bytes());
        bytes.extend_from_slice(&1u16.to_be_bytes());
        bytes.extend_from_slice(&TICKS_PER_QUARTER.to_be_bytes());
        bytes.extend_from_slice(b"MTrk");
        bytes.extend_from_slice(&(track.len() as u32).to_be_bytes());
        bytes.extend_from_slice(&track);
        bytes
    }

    fn playback(soundfont: std::sync::Arc<rustysynth::SoundFont>, smf: &[u8]) -> Playback {
        let (data, tempo_map) = parse_midi(smf).unwrap();
        let sequencer = Sequencer::new(&data, tempo_map);
        let synth =
            SynthPool::from_soundfonts(&[soundfont], [0; 16], RATE, data.port_count, 64).unwrap();
        Playback::new(sequencer, synth)
    }

    /// Render to the end in buffers of `buffer` frames.
    fn render_all(playback: &mut Playback, buffer: usize) -> (Vec<f32>, Vec<f32>) {
        let (mut all_l, mut all_r) = (Vec::new(), Vec::new());
        let (mut l, mut r) = (vec![0.0; buffer], vec![0.0; buffer]);
        loop {
            let n = playback.render(&mut l, &mut r);
            all_l.extend_from_slice(&l[..n]);
            all_r.extend_from_slice(&r[..n]);
            if n < buffer {
                assert!(l[n..].iter().chain(&r[n..]).all(|&s| s == 0.0));
                return (all_l, all_r);
            }
            assert!(all_l.len() as u64 <= playback.max_frames(), "no end");
        }
    }

    // Program 19 is an organ, which sustains for as long as a key is held.
    const ORGAN: &[u8] = &[0xC0, 19];
    const NOTE_ON: &[u8] = &[0x90, 60, 100];
    const NOTE_OFF: &[u8] = &[0x80, 60, 0];
    const PEDAL_DOWN: &[u8] = &[0xB0, 64, 127];
    // Only there to be the last event, which sets the duration.
    const VOLUME: &[u8] = &[0xB0, 7, 100];
    // GS: turn the hold receive switch of part 1 (MIDI channel 1) off.
    const HOLD_RX_OFF: &[u8] = &[0xF0, 0x0A, 0x41, 0x10, 0x42, 0x12, 0x40, 0x11, 0x0F, 0x00, 0x00, 0xF7];

    fn assert_tail_of_a_held_note(file: &[u8]) {
        let Some(sf) = test_soundfont() else { return };
        let mut pb = playback(sf, file);
        let duration_frames = (pb.duration_secs() * RATE as f64).ceil() as u64;
        let (l, r) = render_all(&mut pb, 4096);
        let frames = l.len() as u64;

        assert!(pb.is_finished());
        assert!(frames > duration_frames, "{frames} <= {duration_frames}");
        assert!(frames <= pb.max_frames());
        assert!(
            frames < duration_frames + 10 * RATE as u64,
            "tail was cut by the limit: {frames} frames"
        );
        let last = (0.2 * RATE as f64) as usize;
        let peak = l[l.len() - last..]
            .iter()
            .chain(&r[r.len() - last..])
            .fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(peak < SILENCE_THRESHOLD, "peak at the end: {peak}");
        // The note must have sounded, or the checks above prove nothing.
        assert!(l.iter().any(|s| s.abs() > 0.01));
    }

    #[test]
    fn note_without_note_off_is_released() {
        assert_tail_of_a_held_note(&smf(&[
            (0, ORGAN),
            (0, NOTE_ON),
            (192, VOLUME),
        ]));
    }

    #[test]
    fn note_held_by_the_pedal_is_released() {
        assert_tail_of_a_held_note(&smf(&[
            (0, ORGAN),
            (0, PEDAL_DOWN),
            (0, NOTE_ON),
            (96, NOTE_OFF),
            (96, VOLUME),
        ]));
    }

    #[test]
    fn note_held_by_the_pedal_is_released_after_the_hold_switch_was_turned_off() {
        assert_tail_of_a_held_note(&smf(&[
            (0, ORGAN),
            (0, PEDAL_DOWN),
            (0, HOLD_RX_OFF),
            (0, NOTE_ON),
            (96, NOTE_OFF),
            (96, VOLUME),
        ]));
    }

    #[test]
    fn buffer_size_changes_the_length_by_less_than_two_chunks() {
        let Some(sf) = test_soundfont() else { return };
        let file = smf(&[(0, ORGAN), (0, NOTE_ON), (96, NOTE_OFF), (96, VOLUME)]);
        let small = render_all(&mut playback(sf.clone(), &file), 100).0.len();
        let large = render_all(&mut playback(sf, &file), 10_000).0.len();
        // Where the song ends and where the tail ends are both found per chunk
        // of at most 64 frames, and the chunks are cut differently.
        assert!(small.abs_diff(large) < 2 * CHUNK_SIZE, "{small} vs {large}");
    }

    #[test]
    fn seek_to_the_start_keeps_the_notes_at_tick_0() {
        let Some(sf) = test_soundfont() else { return };
        let mut pb = playback(sf, &smf(&[(0, ORGAN), (0, NOTE_ON), (96, NOTE_OFF)]));
        pb.seek_to_secs(0.0);
        let (mut l, mut r) = (vec![0.0; 4410], vec![0.0; 4410]);
        assert_eq!(pb.render(&mut l, &mut r), 4410);
        let peak = l.iter().chain(&r).fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(peak > 0.0);
    }

    #[test]
    fn seek_to_the_start_after_the_end_plays_again() {
        let Some(sf) = test_soundfont() else { return };
        let mut pb = playback(sf, &smf(&[(0, ORGAN), (0, NOTE_ON), (96, NOTE_OFF)]));
        render_all(&mut pb, 4096);
        assert!(pb.is_finished());
        let (mut l, mut r) = (vec![0.0; 64], vec![0.0; 64]);
        assert_eq!(pb.render(&mut l, &mut r), 0);

        pb.seek_to_secs(0.0);
        assert!(!pb.is_finished());
        assert!(pb.position_secs() < 0.01);
        assert!(pb.render(&mut l, &mut r) > 0);
        assert!(!render_all(&mut pb, 4096).0.is_empty());
        assert!(pb.is_finished());
    }

    #[test]
    fn seek_clamps_to_the_duration() {
        let Some(sf) = test_soundfont() else { return };
        let mut pb = playback(sf, &smf(&[(0, ORGAN), (0, NOTE_ON), (96, NOTE_OFF)]));
        let duration = pb.duration_secs();
        assert!((duration - 0.5).abs() < 1e-9);
        pb.seek_to_secs(100.0);
        assert!(pb.position_secs() <= duration);
        pb.seek_to_secs(-5.0);
        assert_eq!(pb.position_secs(), 0.0);
        pb.seek_to_secs(f64::NAN);
        assert_eq!(pb.position_secs(), 0.0);
    }

    #[test]
    fn file_without_events_ends_after_the_silence_window() {
        let Some(sf) = test_soundfont() else { return };
        let mut pb = playback(sf, &smf(&[]));
        let frames = render_all(&mut pb, 4096).0.len() as u64;
        assert!(pb.is_finished());
        assert!(frames <= pb.max_frames());
        assert!(frames < RATE as u64, "{frames}");
    }
}
