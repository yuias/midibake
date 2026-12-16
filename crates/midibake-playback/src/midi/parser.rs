//! Parse a MIDI file (via midly) into internal representation.

use anyhow::{Context, Result};
use midly::{MetaMessage, MidiMessage, Smf, TrackEventKind};

use super::event::{MidiData, MidiEvent, NoteRect, TimedMidiEvent, TrackInfo};
use super::tempo_map::TempoMap;
use super::text::decode_meta_text;

/// Extract the SMF payload from an RMID container (`RIFF....RMID` with the
/// file in a `data` chunk), as produced by Windows MIDI tooling. Returns
/// `None` when `bytes` is not an RMID file, leaving a plain SMF untouched.
fn unwrap_rmid(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"RMID" {
        return None;
    }
    // The RIFF size field is unreliable in files found in the wild, so walk to
    // the end of the buffer instead of trusting it.
    let mut offset = 12;
    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().ok()?) as usize;
        let start = offset + 8;
        let end = start.checked_add(size)?.min(bytes.len());
        if id == b"data" {
            return Some(&bytes[start..end]);
        }
        // Chunks are padded to an even length.
        offset = start + size + (size & 1);
    }
    None
}

pub fn parse_midi(bytes: &[u8]) -> Result<(MidiData, TempoMap)> {
    let bytes = unwrap_rmid(bytes).unwrap_or(bytes);
    let smf = Smf::parse(bytes).context("Failed to parse MIDI file")?;

    let ticks_per_quarter = match smf.header.timing {
        midly::Timing::Metrical(tpq) => tpq.as_int(),
        midly::Timing::Timecode(_, _) => {
            anyhow::bail!("SMPTE timecode not supported");
        }
    };

    // Every tick-to-seconds conversion divides by this.
    if ticks_per_quarter == 0 {
        anyhow::bail!("Invalid MIDI file: 0 ticks per quarter note");
    }

    let format = match smf.header.format {
        midly::Format::SingleTrack => 0u8,
        midly::Format::Parallel => 1,
        midly::Format::Sequential => 2,
    };

    let mut all_events = Vec::new();
    let mut all_note_rects = Vec::new();
    let mut track_infos = Vec::new();
    let mut tempo_changes: Vec<(u64, u32)> = Vec::new();
    let mut used_channels: u64 = 0;
    let mut max_port: u8 = 0;
    let mut copyright: Option<String> = None;
    let mut text_events: Vec<String> = Vec::new();

    for (track_idx, track) in smf.tracks.iter().enumerate() {
        let mut abs_tick: u64 = 0;
        let mut track_name = String::new();
        let mut note_count: u32 = 0;
        let mut channel_counts = [0u32; 16];
        let mut program_by_channel = [None::<u8>; 16];
        let mut current_port: u8 = 0;
        let mut track_port: u8 = 0;
        let mut port_set = false;

        // Active notes: (key, channel, port) -> (start_tick, velocity)
        let mut active_notes: std::collections::HashMap<(u8, u8, u8), (u64, u8)> =
            std::collections::HashMap::new();

        for event in track {
            abs_tick += event.delta.as_int() as u64;

            match event.kind {
                TrackEventKind::Midi { channel, message } => {
                    let ch = channel.as_int();
                    let port = current_port;
                    match message {
                        MidiMessage::NoteOn { key, vel } => {
                            let k = key.as_int();
                            let v = vel.as_int();
                            if v == 0 {
                                // Note-off via velocity 0
                                if let Some((start, velocity)) =
                                    active_notes.remove(&(k, ch, port))
                                {
                                    all_note_rects.push(NoteRect {
                                        key: k,
                                        channel: ch,
                                        port,
                                        start_tick: start,
                                        end_tick: abs_tick,
                                        velocity,
                                        track: track_idx,
                                    });
                                }
                                all_events.push(TimedMidiEvent {
                                    tick: abs_tick,
                                    event: MidiEvent::NoteOff { port, channel: ch, key: k },
                                    track: track_idx,
                                });
                            } else {
                                // Close any existing note on same key/channel/port
                                if let Some((start, velocity)) =
                                    active_notes.remove(&(k, ch, port))
                                {
                                    all_note_rects.push(NoteRect {
                                        key: k,
                                        channel: ch,
                                        port,
                                        start_tick: start,
                                        end_tick: abs_tick,
                                        velocity,
                                        track: track_idx,
                                    });
                                }
                                active_notes.insert((k, ch, port), (abs_tick, v));
                                note_count += 1;
                                channel_counts[ch as usize] += 1;
                                used_channels |= 1u64 << (port as u64 * 16 + ch as u64);
                                all_events.push(TimedMidiEvent {
                                    tick: abs_tick,
                                    event: MidiEvent::NoteOn {
                                        port,
                                        channel: ch,
                                        key: k,
                                        vel: v,
                                    },
                                    track: track_idx,
                                });
                            }
                        }
                        MidiMessage::NoteOff { key, vel: _ } => {
                            let k = key.as_int();
                            if let Some((start, velocity)) = active_notes.remove(&(k, ch, port))
                            {
                                all_note_rects.push(NoteRect {
                                    key: k,
                                    channel: ch,
                                    port,
                                    start_tick: start,
                                    end_tick: abs_tick,
                                    velocity,
                                    track: track_idx,
                                });
                            }
                            all_events.push(TimedMidiEvent {
                                tick: abs_tick,
                                event: MidiEvent::NoteOff { port, channel: ch, key: k },
                                track: track_idx,
                            });
                        }
                        MidiMessage::ProgramChange { program } => {
                            let p = program.as_int();
                            program_by_channel[ch as usize] = Some(p);
                            all_events.push(TimedMidiEvent {
                                tick: abs_tick,
                                event: MidiEvent::ProgramChange {
                                    port,
                                    channel: ch,
                                    program: p,
                                },
                                track: track_idx,
                            });
                        }
                        MidiMessage::Controller { controller, value } => {
                            all_events.push(TimedMidiEvent {
                                tick: abs_tick,
                                event: MidiEvent::ControlChange {
                                    port,
                                    channel: ch,
                                    controller: controller.as_int(),
                                    value: value.as_int(),
                                },
                                track: track_idx,
                            });
                        }
                        MidiMessage::PitchBend { bend } => {
                            all_events.push(TimedMidiEvent {
                                tick: abs_tick,
                                event: MidiEvent::PitchBend {
                                    port,
                                    channel: ch,
                                    value: bend.as_int(),
                                },
                                track: track_idx,
                            });
                        }
                        MidiMessage::Aftertouch { key, vel } => {
                            all_events.push(TimedMidiEvent {
                                tick: abs_tick,
                                event: MidiEvent::PolyAftertouch {
                                    port,
                                    channel: ch,
                                    key: key.as_int(),
                                    pressure: vel.as_int(),
                                },
                                track: track_idx,
                            });
                        }
                        MidiMessage::ChannelAftertouch { vel } => {
                            all_events.push(TimedMidiEvent {
                                tick: abs_tick,
                                event: MidiEvent::ChannelAftertouch {
                                    port,
                                    channel: ch,
                                    pressure: vel.as_int(),
                                },
                                track: track_idx,
                            });
                        }
                    }
                }
                TrackEventKind::Meta(meta) => match meta {
                    MetaMessage::TrackName(name_bytes) => {
                        track_name = decode_meta_text(name_bytes);
                    }
                    MetaMessage::Copyright(bytes) => {
                        // Only the first notice: some files repeat it per track.
                        if copyright.is_none() {
                            let text = decode_meta_text(bytes);
                            if !text.is_empty() {
                                copyright = Some(text);
                            }
                        }
                    }
                    MetaMessage::Text(bytes) => {
                        let text = decode_meta_text(bytes);
                        if !text.is_empty() {
                            text_events.push(text);
                        }
                    }
                    MetaMessage::Tempo(tempo) => {
                        let us_per_q = tempo.as_int();
                        // A tempo of 0 would make every later tick take no time.
                        if us_per_q == 0 {
                            log::warn!("Ignoring tempo of 0 at tick {}", abs_tick);
                            continue;
                        }
                        tempo_changes.push((abs_tick, us_per_q));
                        all_events.push(TimedMidiEvent {
                            tick: abs_tick,
                            event: MidiEvent::TempoChange(us_per_q),
                            track: track_idx,
                        });
                    }
                    MetaMessage::TimeSignature(num, den, _, _) => {
                        all_events.push(TimedMidiEvent {
                            tick: abs_tick,
                            event: MidiEvent::TimeSignature {
                                numerator: num,
                                denominator: den,
                            },
                            track: track_idx,
                        });
                    }
                    MetaMessage::MidiPort(port_u7) => {
                        current_port = port_u7.as_int().min(3);
                        if !port_set {
                            track_port = current_port;
                            port_set = true;
                        }
                        if current_port > max_port {
                            max_port = current_port;
                        }
                    }
                    _ => {}
                },
                TrackEventKind::SysEx(data) => {
                    all_events.push(TimedMidiEvent {
                        tick: abs_tick,
                        event: MidiEvent::SysEx { port: current_port, data: data.to_vec() },
                        track: track_idx,
                    });
                }
                _ => {}
            }
        }

        // Close any remaining active notes at the track end
        for ((k, ch, port), (start, velocity)) in active_notes.drain() {
            all_note_rects.push(NoteRect {
                key: k,
                channel: ch,
                port,
                start_tick: start,
                end_tick: abs_tick,
                velocity,
                track: track_idx,
            });
        }

        // Determine primary channel
        let primary_channel = channel_counts
            .iter()
            .enumerate()
            .max_by_key(|&(_, &count)| count)
            .and_then(|(ch, &count)| if count > 0 { Some(ch as u8) } else { None });

        let program = primary_channel.and_then(|ch| program_by_channel[ch as usize]);

        track_infos.push(TrackInfo {
            index: track_idx,
            name: track_name,
            channel: primary_channel,
            port: track_port,
            program,
            note_count,
            channel_note_counts: channel_counts,
            channel_programs: program_by_channel,
        });
    }

    // Sort events by tick (stable sort preserves track order within same tick)
    all_events.sort_by_key(|e| e.tick);

    // Sort note rects by start tick
    all_note_rects.sort_by_key(|n| n.start_tick);

    let total_ticks = all_events.last().map(|e| e.tick).unwrap_or(0);

    // Build tempo map
    tempo_changes.sort_by_key(|&(tick, _)| tick);
    // Of several changes at one tick the last takes effect, as it would when the
    // events are applied in order. `dedup_by` keeps the first element, so the
    // later value is copied into it.
    tempo_changes.dedup_by(|later, kept| {
        let same_tick = later.0 == kept.0;
        if same_tick {
            kept.1 = later.1;
        }
        same_tick
    });
    let tempo_map = TempoMap::new(ticks_per_quarter, &tempo_changes);

    let port_count = (max_port + 1).max(1);

    let midi_data = MidiData {
        ticks_per_quarter,
        format,
        events: all_events,
        note_rects: all_note_rects,
        tracks: track_infos,
        total_ticks,
        copyright,
        text: text_events,
        used_channels,
        port_count,
    };

    log::info!(
        "Parse complete: format={}, tracks={}, events={}, notes={}, ticks={}, tpq={}, ports={}",
        format, midi_data.tracks.len(), midi_data.events.len(),
        midi_data.note_rects.len(), total_ticks, ticks_per_quarter, port_count
    );

    Ok((midi_data, tempo_map))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Format 0, one track, one note, 96 ticks per quarter.
    fn minimal_smf() -> Vec<u8> {
        let track: Vec<u8> = vec![
            0x00, 0x90, 0x3C, 0x40, // note on
            0x60, 0x80, 0x3C, 0x00, // note off
            0x00, 0xFF, 0x2F, 0x00, // end of track
        ];
        let mut smf = Vec::new();
        smf.extend_from_slice(b"MThd");
        smf.extend_from_slice(&6u32.to_be_bytes());
        smf.extend_from_slice(&0u16.to_be_bytes()); // format 0
        smf.extend_from_slice(&1u16.to_be_bytes()); // one track
        smf.extend_from_slice(&96u16.to_be_bytes());
        smf.extend_from_slice(b"MTrk");
        smf.extend_from_slice(&(track.len() as u32).to_be_bytes());
        smf.extend_from_slice(&track);
        smf
    }

    fn wrap_rmid(smf: &[u8], pad_to_even: bool) -> Vec<u8> {
        let mut data = smf.to_vec();
        if pad_to_even && data.len() % 2 == 1 {
            data.push(0);
        }
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&((4 + 8 + data.len()) as u32).to_le_bytes());
        out.extend_from_slice(b"RMID");
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(smf.len() as u32).to_le_bytes());
        out.extend_from_slice(&data);
        out
    }

    #[test]
    fn parses_plain_smf() {
        let (data, _) = parse_midi(&minimal_smf()).unwrap();
        assert_eq!(data.format, 0);
        assert_eq!(data.note_rects.len(), 1);
    }

    #[test]
    fn parses_rmid_container() {
        let (data, _) = parse_midi(&wrap_rmid(&minimal_smf(), true)).unwrap();
        assert_eq!(data.format, 0);
        assert_eq!(data.note_rects.len(), 1);
    }

    #[test]
    fn skips_chunks_before_data() {
        let smf = minimal_smf();
        let mut rmid = Vec::new();
        rmid.extend_from_slice(b"RIFF");
        rmid.extend_from_slice(&0u32.to_le_bytes()); // deliberately wrong
        rmid.extend_from_slice(b"RMID");
        // An odd-length INFO chunk, so the padding byte has to be skipped too.
        rmid.extend_from_slice(b"INFO");
        rmid.extend_from_slice(&3u32.to_le_bytes());
        rmid.extend_from_slice(&[1, 2, 3, 0]);
        rmid.extend_from_slice(b"data");
        rmid.extend_from_slice(&(smf.len() as u32).to_le_bytes());
        rmid.extend_from_slice(&smf);

        let (data, _) = parse_midi(&rmid).unwrap();
        assert_eq!(data.note_rects.len(), 1);
    }

    #[test]
    fn keeps_copyright_and_text() {
        let mut track: Vec<u8> = Vec::new();
        track.extend_from_slice(&[0x00, 0xFF, 0x02, 0x03]);
        track.extend_from_slice(b"(c)");
        track.extend_from_slice(&[0x00, 0xFF, 0x01, 0x04]);
        track.extend_from_slice(b"note");
        track.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);

        let mut smf = Vec::new();
        smf.extend_from_slice(b"MThd");
        smf.extend_from_slice(&6u32.to_be_bytes());
        smf.extend_from_slice(&0u16.to_be_bytes());
        smf.extend_from_slice(&1u16.to_be_bytes());
        smf.extend_from_slice(&96u16.to_be_bytes());
        smf.extend_from_slice(b"MTrk");
        smf.extend_from_slice(&(track.len() as u32).to_be_bytes());
        smf.extend_from_slice(&track);

        let (data, _) = parse_midi(&smf).unwrap();
        assert_eq!(data.copyright.as_deref(), Some("(c)"));
        assert_eq!(data.text, vec!["note".to_string()]);
    }

    #[test]
    fn rejects_smpte_timing() {
        let mut smf = minimal_smf();
        // Negative frames-per-second marks SMPTE timing in the header.
        smf[12] = 0xE8;
        smf[13] = 0x28;
        assert!(parse_midi(&smf).is_err());
    }

    #[test]
    fn rejects_zero_ticks_per_quarter() {
        let mut smf = minimal_smf();
        smf[12] = 0;
        smf[13] = 0;
        let err = parse_midi(&smf).unwrap_err();
        assert!(format!("{err:#}").contains("ticks per quarter"), "{err:#}");
    }

    /// `minimal_smf` with another track body.
    fn smf_with_track(track: &[u8]) -> Vec<u8> {
        let mut smf = minimal_smf();
        smf.truncate(14);
        smf.extend_from_slice(b"MTrk");
        smf.extend_from_slice(&(track.len() as u32).to_be_bytes());
        smf.extend_from_slice(track);
        smf
    }

    #[test]
    fn the_last_tempo_at_a_tick_wins() {
        let (data, tempo_map) = parse_midi(&smf_with_track(&[
            0x00, 0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20, // 500000 us per quarter
            0x00, 0xFF, 0x51, 0x03, 0x03, 0xD0, 0x90, // 250000
            0x00, 0xFF, 0x51, 0x03, 0x0F, 0x42, 0x40, // 1000000
            0x00, 0x90, 0x3C, 0x40, // note on
            0x60, 0x80, 0x3C, 0x00, // note off after one quarter note
            0x00, 0xFF, 0x2F, 0x00, // end of track
        ]))
        .unwrap();
        let duration = tempo_map.total_duration_secs(data.total_ticks);
        assert!((duration - 1.0).abs() < 1e-9, "{duration}");
    }

    #[test]
    fn sysex_carries_the_port_of_its_track() {
        let (data, _) = parse_midi(&smf_with_track(&[
            0x00, 0xF0, 0x05, 0x7E, 0x7F, 0x09, 0x01, 0xF7, // before the port event
            0x00, 0xFF, 0x21, 0x01, 0x01, // port 2
            0x00, 0xF0, 0x05, 0x7E, 0x7F, 0x09, 0x01, 0xF7,
            0x00, 0xFF, 0x2F, 0x00, // end of track
        ]))
        .unwrap();
        let ports: Vec<u8> = data
            .events
            .iter()
            .filter_map(|e| match e.event {
                MidiEvent::SysEx { port, .. } => Some(port),
                _ => None,
            })
            .collect();
        assert_eq!(ports, [0, 1]);
    }

    #[test]
    fn skips_tempo_of_zero() {
        let track: Vec<u8> = vec![
            0x00, 0xFF, 0x51, 0x03, 0x00, 0x00, 0x00, // tempo 0 at tick 0
            0x00, 0x90, 0x3C, 0x40, // note on
            0x60, 0x80, 0x3C, 0x00, // note off after one quarter note
            0x00, 0xFF, 0x2F, 0x00, // end of track
        ];
        let mut smf = minimal_smf();
        smf.truncate(14);
        smf.extend_from_slice(b"MTrk");
        smf.extend_from_slice(&(track.len() as u32).to_be_bytes());
        smf.extend_from_slice(&track);

        let (data, tempo_map) = parse_midi(&smf).unwrap();
        assert!(
            data.events
                .iter()
                .all(|e| !matches!(e.event, MidiEvent::TempoChange(_)))
        );
        // The default 120 BPM stays in effect: 96 ticks of 96 per quarter.
        let duration = tempo_map.total_duration_secs(data.total_ticks);
        assert!((duration - 0.5).abs() < 1e-9, "{duration}");
    }
}
