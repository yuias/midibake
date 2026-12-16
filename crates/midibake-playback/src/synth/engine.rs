//! Wrapper around rustysynth for MIDI synthesis.

use anyhow::{Context, Result};
use rustysynth::{SoundFont, Synthesizer, SynthesizerSettings};
use std::sync::Arc;

use crate::midi::event::MAX_PORTS;
use crate::midi::sysex::part_target;

pub struct SynthEngine {
    synth: Synthesizer,
    sample_rate: u32,
}

impl SynthEngine {
    /// Create a SynthEngine sharing an already-parsed SoundFont.
    ///
    /// `maximum_polyphony` is the voice limit of this engine alone; rustysynth
    /// accepts 8 to 256.
    pub fn new_from_soundfont(
        sound_font: Arc<SoundFont>,
        sample_rate: u32,
        maximum_polyphony: usize,
    ) -> Result<Self> {
        let mut settings = SynthesizerSettings::new(sample_rate as i32);
        settings.enable_reverb_and_chorus = true;
        settings.maximum_polyphony = maximum_polyphony;

        let synth =
            Synthesizer::new(&sound_font, &settings).context("Failed to create synthesizer")?;

        Ok(SynthEngine { synth, sample_rate })
    }

    /// Parse SF2 data and return Arc<SoundFont> for sharing across engines.
    pub fn parse_soundfont(sf2_data: &[u8]) -> Result<Arc<SoundFont>> {
        let mut cursor = std::io::Cursor::new(sf2_data);
        let sound_font =
            SoundFont::new(&mut cursor).context("Failed to load SoundFont")?;

        for warn in sound_font.get_warnings() {
            log::warn!("SF2 sanitize: {}", warn);
        }

        Ok(Arc::new(sound_font))
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn note_on(&mut self, channel: i32, key: i32, velocity: i32) {
        self.synth.note_on(channel, key, velocity);
    }

    pub fn note_off(&mut self, channel: i32, key: i32) {
        self.synth.note_off(channel, key);
    }

    pub fn program_change(&mut self, channel: i32, program: i32) {
        self.synth
            .process_midi_message(channel, 0xC0, program, 0);
    }

    pub fn control_change(&mut self, channel: i32, controller: i32, value: i32) {
        self.synth
            .process_midi_message(channel, 0xB0, controller, value);
    }

    pub fn pitch_bend(&mut self, channel: i32, value: i16) {
        // rustysynth expects pitch bend as two 7-bit values
        let raw = (value as i32 + 8192) as u16;
        let lsb = (raw & 0x7F) as i32;
        let msb = ((raw >> 7) & 0x7F) as i32;
        self.synth.process_midi_message(channel, 0xE0, lsb, msb);
    }

    /// Polyphonic aftertouch (key pressure). 0xA0.
    pub fn poly_aftertouch(&mut self, channel: i32, key: i32, pressure: i32) {
        self.synth
            .process_midi_message(channel, 0xA0, key, pressure);
    }

    /// Channel aftertouch (channel pressure). 0xD0.
    pub fn channel_aftertouch(&mut self, channel: i32, pressure: i32) {
        self.synth
            .process_midi_message(channel, 0xD0, pressure, 0);
    }

    /// Release every sounding note, including notes a pedal holds, so that the
    /// notes fade through their release phase instead of sustaining forever.
    pub fn release_all_notes(&mut self) {
        // Three separate passes: a GS part is not the channel with the same
        // number (part 0 is channel 10, parts 1-9 are channels 1-9), so the
        // receive switches cannot be set in the same loop as the controllers.
        //
        // rustysynth discards CC64 while the part's hold receive switch is off,
        // so a pedal pressed before that switch was turned off would stay down.
        // The switches for control change (06), hold (0F) and sostenuto (11)
        // are therefore turned back on first.
        for part in 0..16u8 {
            for address in [0x06, 0x0F, 0x11] {
                self.synth
                    .process_sysex(&[0x41, 0x10, 0x42, 0x12, 0x40, 0x10 | part, address, 0x01]);
            }
        }
        for channel in 0..16 {
            self.synth.process_midi_message(channel, 0xB0, 64, 0);
            self.synth.process_midi_message(channel, 0xB0, 66, 0);
        }
        // Not reset_all_controllers: that would also reset expression and pitch
        // bend, which is audible while the notes fade.
        self.synth.note_off_all(false);
    }

    /// Render `sample_count` stereo samples into interleaved output buffer.
    /// Returns the number of samples written (always == sample_count if buffer is large enough).
    pub fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        self.synth.render(left, right);
    }

    /// Reset all channels: stop every voice and restore controller, tuning and
    /// system-mode defaults. Drum channel assignments and the reverb/chorus
    /// parameters are preserved, so a caller that wants the defaults must
    /// restore them itself.
    pub fn reset(&mut self) {
        self.synth.reset();
    }

    /// Process a SysEx message (raw data without F0/F7 framing).
    ///
    /// rustysynth applies every message it recognizes itself: system resets and
    /// the system mode they select, master volume and tuning, GS and XG part
    /// parameters, and the drum map switches. Callers must not replay those on
    /// top of it, because the synthesizer interprets them per system mode.
    pub fn process_sysex(&mut self, data: &[u8]) {
        self.synth.process_sysex(data);
    }

    /// Full system reset, equivalent to a GM System On: restore the default drum
    /// map and the reverb/chorus defaults on top of [`reset`](Self::reset).
    ///
    /// Only for resets the host initiates itself. A reset arriving as SysEx is already
    /// applied by [`process_sysex`](Self::process_sysex), which also selects the
    /// system mode the message declares.
    pub fn system_reset(&mut self) {
        for ch in 0..16usize {
            self.synth.set_percussion_channel(ch, ch == 9);
        }
        self.synth.reset();
        // Otherwise a GS effect macro from the previous file stays in effect.
        self.synth.reset_effect_parameters();
    }

    /// Set whether a channel is a percussion channel.
    pub fn set_percussion_channel(&mut self, channel: usize, is_percussion: bool) {
        self.synth.set_percussion_channel(channel, is_percussion);
    }

    /// Sync channel mute mask to the synthesizer.
    /// Each bit in `mask` corresponds to a channel (bit 0 = ch0, bit 15 = ch15).
    /// Muted channels have their voice gain set to 0 for immediate silencing.
    pub fn set_channel_mute_mask(&mut self, mask: u16) {
        self.synth.set_channel_mute_mask(mask);
    }

    /// Get a reference to a channel's state.
    pub fn get_channel(&self, channel: usize) -> Option<&rustysynth::Channel> {
        self.synth.get_channel(channel)
    }
}

/// Pool of multiple SynthEngines with per-port, per-channel routing.
/// Each port maps its 16 channels to one engine via the routing table.
pub struct SynthPool {
    engines: Vec<SynthEngine>,
    /// port_routing[port][channel] = engine index in `engines`
    port_routing: Vec<[usize; 16]>,
    port_count: u8,
}

impl SynthPool {
    /// Create a multi-port bundle pool from already-parsed SoundFonts.
    ///
    /// Each port gets its own set of engines over the same `soundfonts`, so a
    /// caller that keeps a SoundFont cache pays the parse cost once per file
    /// rather than once per pool. `routing` maps channels 0-15 to an index into
    /// `soundfonts`; `port_count` is clamped to 1..=[`MAX_PORTS`].
    /// `maximum_polyphony` applies to each engine separately, and there is one
    /// engine per SoundFont per port.
    ///
    /// [`MAX_PORTS`]: crate::midi::event::MAX_PORTS
    pub fn from_soundfonts(
        soundfonts: &[Arc<SoundFont>],
        routing: [usize; 16],
        sample_rate: u32,
        port_count: u8,
        maximum_polyphony: usize,
    ) -> Result<Self> {
        if soundfonts.is_empty() {
            anyhow::bail!("SynthPool requires at least one SoundFont");
        }
        if let Some(&bad) = routing.iter().find(|&&i| i >= soundfonts.len()) {
            anyhow::bail!(
                "Routing entry {} is out of range for {} SoundFont(s)",
                bad,
                soundfonts.len()
            );
        }
        let port_count = port_count.clamp(1, MAX_PORTS);

        let engines_per_port = soundfonts.len();
        let mut engines = Vec::with_capacity(engines_per_port * port_count as usize);
        let mut port_routing = Vec::with_capacity(port_count as usize);

        for p in 0..port_count as usize {
            let base_offset = p * engines_per_port;
            for sf in soundfonts {
                engines.push(
                    SynthEngine::new_from_soundfont(sf.clone(), sample_rate, maximum_polyphony)
                        .with_context(|| format!("Failed to create engine for port {}", p))?,
                );
            }
            let mut pr = [0usize; 16];
            for ch in 0..16 {
                pr[ch] = base_offset + routing[ch];
            }
            port_routing.push(pr);
        }

        Ok(SynthPool {
            engines,
            port_routing,
            port_count,
        })
    }

    pub fn port_count(&self) -> u8 {
        self.port_count
    }

    pub fn sample_rate(&self) -> u32 {
        self.engines[0].sample_rate()
    }

    fn engine_idx(&self, port: u8, channel: u8) -> usize {
        let p = (port as usize).min(self.port_routing.len() - 1);
        self.port_routing[p][channel as usize & 0xF]
    }

    pub fn note_on(&mut self, port: u8, channel: i32, key: i32, velocity: i32) {
        let idx = self.engine_idx(port, channel as u8);
        self.engines[idx].note_on(channel, key, velocity);
    }

    pub fn note_off(&mut self, port: u8, channel: i32, key: i32) {
        let idx = self.engine_idx(port, channel as u8);
        self.engines[idx].note_off(channel, key);
    }

    pub fn program_change(&mut self, port: u8, channel: i32, program: i32) {
        let idx = self.engine_idx(port, channel as u8);
        self.engines[idx].program_change(channel, program);
    }

    pub fn control_change(&mut self, port: u8, channel: i32, controller: i32, value: i32) {
        let idx = self.engine_idx(port, channel as u8);
        self.engines[idx].control_change(channel, controller, value);
    }

    pub fn pitch_bend(&mut self, port: u8, channel: i32, value: i16) {
        let idx = self.engine_idx(port, channel as u8);
        self.engines[idx].pitch_bend(channel, value);
    }

    pub fn poly_aftertouch(&mut self, port: u8, channel: i32, key: i32, pressure: i32) {
        let idx = self.engine_idx(port, channel as u8);
        self.engines[idx].poly_aftertouch(channel, key, pressure);
    }

    pub fn channel_aftertouch(&mut self, port: u8, channel: i32, pressure: i32) {
        let idx = self.engine_idx(port, channel as u8);
        self.engines[idx].channel_aftertouch(channel, pressure);
    }

    /// Render audio from all engines and mix into the output buffers.
    pub fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        if self.engines.len() == 1 {
            // Fast path: single engine, no mixing needed
            self.engines[0].render(left, right);
            return;
        }

        // First engine renders directly into output
        self.engines[0].render(left, right);

        // Additional engines render into temp buffers and accumulate
        let len = left.len();
        let mut tmp_left = vec![0.0f32; len];
        let mut tmp_right = vec![0.0f32; len];
        for engine in &mut self.engines[1..] {
            tmp_left.fill(0.0);
            tmp_right.fill(0.0);
            engine.render(&mut tmp_left, &mut tmp_right);
            for i in 0..len {
                left[i] += tmp_left[i];
                right[i] += tmp_right[i];
            }
        }
    }

    pub fn reset(&mut self) {
        for engine in &mut self.engines {
            engine.reset();
        }
    }

    /// Release every sounding note on every engine, including notes a pedal holds.
    pub fn release_all_notes(&mut self) {
        for engine in &mut self.engines {
            engine.release_all_notes();
        }
    }

    /// Process a SysEx message received on `port`.
    ///
    /// Part parameters reach only the port that the part belongs to, and are
    /// dropped if the file does not use that port. Resets, master settings and
    /// effects reach every port, because files send them once for the whole
    /// module.
    pub fn process_sysex(&mut self, port: u8, data: &[u8]) {
        let Some((port, data)) = part_target(port, data) else {
            for engine in &mut self.engines {
                engine.process_sysex(data);
            }
            return;
        };
        let per_port = self.engines.len() / self.port_count as usize;
        if let Some(engines) = self.engines.chunks_mut(per_port).nth(port as usize) {
            for engine in engines {
                engine.process_sysex(&data);
            }
        }
    }

    pub fn system_reset(&mut self) {
        for engine in &mut self.engines {
            engine.system_reset();
        }
    }

    pub fn set_percussion_channel(&mut self, port: u8, channel: usize, is_percussion: bool) {
        let idx = self.engine_idx(port, channel as u8);
        self.engines[idx].set_percussion_channel(channel, is_percussion);
    }

    /// Whether a channel currently sounds the drum bank.
    ///
    /// Read from the synthesizer rather than tracked alongside it, because a
    /// channel reaches the drum bank several ways: the default map, GS Use for
    /// Rhythm Part, XG Part Mode and, in XG mode, a Bank Select MSB of 126/127.
    pub fn is_percussion_channel(&self, port: u8, channel: usize) -> bool {
        let idx = self.engine_idx(port, channel as u8);
        self.engines[idx]
            .get_channel(channel & 0xF)
            .is_some_and(|c| c.get_is_percussion_channel())
    }

    /// Set per-port channel mute mask (16-bit mask for one port's 16 channels).
    pub fn set_channel_mute_mask_for_port(&mut self, port: u8, mask: u16) {
        let p = (port as usize).min(self.port_routing.len() - 1);
        // Setting the mask twice on an engine that serves several channels is
        // harmless, and it avoids a fixed-size table of engines.
        for ch in 0..16 {
            let idx = self.port_routing[p][ch];
            self.engines[idx].set_channel_mute_mask(mask);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::test_soundfont;

    #[test]
    fn part_sysex_reaches_only_its_port_and_resets_reach_all() {
        let Some(sf) = test_soundfont() else { return };
        // Two SoundFonts per port, with channel 1 on the second one.
        let mut routing = [0; 16];
        routing[0] = 1;
        let mut pool =
            SynthPool::from_soundfonts(&[sf.clone(), sf], routing, 44100, 2, 64).unwrap();
        let drums = |pool: &SynthPool| [0, 1].map(|port| pool.is_percussion_channel(port, 0));

        let gs_drums_on_channel_1 = [0x41, 0x10, 0x42, 0x12, 0x40, 0x11, 0x15, 0x01, 0x19];
        let xg_drums_on_channel_1 = [0x43, 0x10, 0x4C, 0x08, 0x00, 0x07, 0x01];
        let gm_system_on = [0x7E, 0x7F, 0x09, 0x01];
        for message in [&gs_drums_on_channel_1[..], &xg_drums_on_channel_1] {
            pool.process_sysex(1, message);
            assert_eq!(drums(&pool), [false, true]);
            pool.process_sysex(0, message);
            assert_eq!(drums(&pool), [true, true]);
            pool.process_sysex(1, &gm_system_on);
            assert_eq!(drums(&pool), [false, false]);
        }
    }

    #[test]
    fn part_sysex_can_name_a_part_of_another_port() {
        let Some(sf) = test_soundfont() else { return };
        let gs_other_port = [0x41, 0x10, 0x42, 0x12, 0x50, 0x11, 0x15, 0x01, 0x09];
        let xg_part = |part| [0x43, 0x10, 0x4C, 0x08, part, 0x07, 0x01];
        // (port count, receiving port, message, port whose channel 1 changes)
        let cases: [(u8, u8, &[u8], Option<usize>); 7] = [
            (4, 0, &gs_other_port, Some(1)),
            (4, 1, &gs_other_port, Some(0)),
            (4, 2, &gs_other_port, Some(3)),
            (4, 0, &xg_part(0x10), Some(1)),
            (4, 1, &xg_part(0x30), Some(3)),
            // No such port in the file: nothing changes.
            (1, 0, &gs_other_port, None),
            (1, 0, &xg_part(0x10), None),
        ];
        for (port_count, port, message, expected) in cases {
            let mut pool =
                SynthPool::from_soundfonts(std::slice::from_ref(&sf), [0; 16], 44100, port_count, 64)
                    .unwrap();
            pool.process_sysex(port, message);
            let changed: Vec<usize> = (0..port_count)
                .filter(|&p| pool.is_percussion_channel(p, 0))
                .map(usize::from)
                .collect();
            assert_eq!(changed, Vec::from_iter(expected), "port {port}, {message:02X?}");
        }
    }

    #[test]
    fn polyphony_limit_is_checked_by_the_synthesizer() {
        let Some(sf) = test_soundfont() else { return };
        let sfs = [sf];
        assert!(SynthPool::from_soundfonts(&sfs, [0; 16], 44100, 1, 256).is_ok());
        assert!(SynthPool::from_soundfonts(&sfs, [0; 16], 44100, 1, 257).is_err());
    }
}
