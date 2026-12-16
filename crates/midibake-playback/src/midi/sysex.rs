//! SysEx message parsing: converts raw SysEx byte sequences to typed commands.

use std::borrow::Cow;

use super::mode_detect::MidiMode;

/// A parsed SysEx command that the sequencer can act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SysExCommand {
    /// System reset (GM/GM2/GS/XG).
    SystemReset(MidiMode),
    /// Drum map assignment: set a channel as drum or normal.
    /// Sent as GS Use for Rhythm Part or XG Part Mode.
    DrumMap { channel: u8, is_drum: bool },
    /// Universal Master Volume (0-127).
    MasterVolume(u8),
}

/// Parse a raw SysEx payload (F0 already stripped by midly) into a typed command.
/// Returns `None` if the SysEx is not recognized.
pub fn parse_sysex(data: &[u8]) -> Option<SysExCommand> {
    // Strip trailing F7 if present
    let data = data.strip_suffix(&[0xF7]).unwrap_or(data);

    if data.len() < 4 {
        return None;
    }

    // Universal Non-Real-Time: 7E xx 09 nn, any device ID
    if data[0] == 0x7E && data[1] <= 0x7F && data[2] == 0x09 {
        return match data[3] {
            0x01 => Some(SysExCommand::SystemReset(MidiMode::GM)),
            0x03 => Some(SysExCommand::SystemReset(MidiMode::GM2)),
            _ => None,
        };
    }

    // Universal Real-Time Master Volume: 7F xx 04 01 [lsb] [msb], any device ID
    if data.len() >= 6
        && data[0] == 0x7F
        && data[1] <= 0x7F
        && data[2] == 0x04
        && data[3] == 0x01
    {
        let msb = data[5];
        return Some(SysExCommand::MasterVolume(msb));
    }

    // Roland GS messages: 41 1n 42 12 ...
    if data.len() >= 5
        && data[0] == 0x41
        && (data[1] & 0xF0) == 0x10
        && data[2] == 0x42
        && data[3] == 0x12
    {
        return parse_gs_sysex(&data[4..]);
    }

    // Yamaha XG parameter change: 43 1n 4C ...
    if data.len() >= 4 && data[0] == 0x43 && (data[1] & 0xF0) == 0x10 && data[2] == 0x4C {
        return parse_xg_sysex(&data[3..]);
    }

    None
}

/// Find the part a raw SysEx payload received on `port` addresses. Returns the
/// part's port and the message rewritten to address it within that port, or
/// `None` if the message is not a GS or XG part parameter and so concerns the
/// whole module.
pub fn part_target(port: u8, data: &[u8]) -> Option<(u8, Cow<'_, [u8]>)> {
    match *data {
        // GS DT1: part parameters are 40 1x, 40 2x and 40 4x; 40 00 and 40 01
        // hold the system, reverb and chorus parameters. 50 in place of 40
        // addresses the other port of the pair (A and B, C and D). The checksum
        // is left as it was, because the synthesizer does not validate it.
        [0x41, device, 0x42, 0x12, group @ (0x40 | 0x50), block, ..]
            if device & 0xF0 == 0x10 && block & 0xF0 != 0 =>
        {
            if group == 0x40 {
                return Some((port, data.into()));
            }
            let mut data = data.to_vec();
            data[4] = 0x40;
            Some((port ^ 1, data.into()))
        }
        // XG Multi Part: 08 pp. Parts 10-3F (hex) are the 16 channels of ports
        // B, C and D, whichever port the message arrives on. A part below 10 is
        // taken to belong to the receiving port, as with one module per port.
        [0x43, device, 0x4C, 0x08, part, ..] if device & 0xF0 == 0x10 => {
            if part < 0x10 {
                return Some((port, data.into()));
            }
            let mut data = data.to_vec();
            data[4] = part & 0x0F;
            Some((part >> 4, data.into()))
        }
        _ => None,
    }
}

/// Parse the body of a Yamaha XG parameter change (after 43 1n 4C).
fn parse_xg_sysex(body: &[u8]) -> Option<SysExCommand> {
    if body.len() < 4 {
        return None;
    }

    // XG System On: 00 00 7E 00
    if body[0] == 0x00 && body[1] == 0x00 && body[2] == 0x7E && body[3] == 0x00 {
        return Some(SysExCommand::SystemReset(MidiMode::XG));
    }

    // Part Mode: 08 pp 07 vv. Unlike the GS part nibble, pp is the MIDI channel.
    if body[0] == 0x08 && body[2] == 0x07 && body[1] < 16 {
        return Some(SysExCommand::DrumMap {
            channel: body[1],
            is_drum: body[3] != 0,
        });
    }

    None
}

/// Parse the body of a Roland GS SysEx (after 41 1n 42 12).
fn parse_gs_sysex(body: &[u8]) -> Option<SysExCommand> {
    if body.len() < 4 {
        return None;
    }

    // GS Reset: 40 00 7F 00 41
    if body.len() >= 5
        && body[0] == 0x40
        && body[1] == 0x00
        && body[2] == 0x7F
        && body[3] == 0x00
        && body[4] == 0x41
    {
        return Some(SysExCommand::SystemReset(MidiMode::GS));
    }

    // GS Master Volume: 40 00 04 [val] [checksum]
    if body[0] == 0x40 && body[1] == 0x00 && body[2] == 0x04 {
        return Some(SysExCommand::MasterVolume(body[3]));
    }

    // GS Use for Rhythm Part: 40 1x 15 [val] [checksum]
    // x = part number (0-15)
    if body.len() >= 4
        && body[0] == 0x40
        && (body[1] & 0xF0) == 0x10
        && body[2] == 0x15
    {
        let part = body[1] & 0x0F;
        let channel = gs_part_to_channel(part);
        let is_drum = body[3] != 0;
        return Some(SysExCommand::DrumMap { channel, is_drum });
    }

    None
}

/// Convert GS part number to MIDI channel.
/// Part 0 → Ch 9, Part 1-9 → Ch 0-8, Part 10-15 → Ch 10-15.
fn gs_part_to_channel(part: u8) -> u8 {
    match part {
        0 => 9,
        1..=9 => part - 1,
        _ => part,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_gm_reset() {
        let data = [0x7E, 0x7F, 0x09, 0x01];
        assert_eq!(
            parse_sysex(&data),
            Some(SysExCommand::SystemReset(MidiMode::GM))
        );
    }

    #[test]
    fn test_gm2_reset() {
        let data = [0x7E, 0x7F, 0x09, 0x03];
        assert_eq!(
            parse_sysex(&data),
            Some(SysExCommand::SystemReset(MidiMode::GM2))
        );
    }

    #[test]
    fn test_gs_reset() {
        let data = [0x41, 0x10, 0x42, 0x12, 0x40, 0x00, 0x7F, 0x00, 0x41];
        assert_eq!(
            parse_sysex(&data),
            Some(SysExCommand::SystemReset(MidiMode::GS))
        );
    }

    #[test]
    fn test_xg_system_on() {
        let data = [0x43, 0x10, 0x4C, 0x00, 0x00, 0x7E, 0x00];
        assert_eq!(
            parse_sysex(&data),
            Some(SysExCommand::SystemReset(MidiMode::XG))
        );
    }

    #[test]
    fn test_gs_drum_map() {
        // Part 0 (Ch9) → drum on
        let data = [0x41, 0x10, 0x42, 0x12, 0x40, 0x10, 0x15, 0x02, 0x19];
        assert_eq!(
            parse_sysex(&data),
            Some(SysExCommand::DrumMap {
                channel: 9,
                is_drum: true,
            })
        );

        // Part 2 (Ch1) → drum on
        let data = [0x41, 0x10, 0x42, 0x12, 0x40, 0x12, 0x15, 0x01, 0x18];
        assert_eq!(
            parse_sysex(&data),
            Some(SysExCommand::DrumMap {
                channel: 1,
                is_drum: true,
            })
        );
    }

    #[test]
    fn test_xg_part_mode() {
        // Channel 2 to the drum bank
        let data = [0x43, 0x10, 0x4C, 0x08, 0x02, 0x07, 0x02];
        assert_eq!(
            parse_sysex(&data),
            Some(SysExCommand::DrumMap {
                channel: 2,
                is_drum: true,
            })
        );

        // Channel 9 back to melodic
        let data = [0x43, 0x10, 0x4C, 0x08, 0x09, 0x07, 0x00];
        assert_eq!(
            parse_sysex(&data),
            Some(SysExCommand::DrumMap {
                channel: 9,
                is_drum: false,
            })
        );
    }

    #[test]
    fn test_gs_master_volume() {
        let data = [0x41, 0x10, 0x42, 0x12, 0x40, 0x00, 0x04, 0x40, 0x7C];
        assert_eq!(parse_sysex(&data), Some(SysExCommand::MasterVolume(0x40)));
    }

    #[test]
    fn test_non_zero_device_id() {
        let data = [0x41, 0x1F, 0x42, 0x12, 0x40, 0x00, 0x7F, 0x00, 0x41];
        assert_eq!(
            parse_sysex(&data),
            Some(SysExCommand::SystemReset(MidiMode::GS))
        );

        let data = [0x43, 0x1F, 0x4C, 0x00, 0x00, 0x7E, 0x00];
        assert_eq!(
            parse_sysex(&data),
            Some(SysExCommand::SystemReset(MidiMode::XG))
        );
    }

    #[test]
    fn test_master_volume() {
        let data = [0x7F, 0x7F, 0x04, 0x01, 0x00, 0x7F];
        assert_eq!(parse_sysex(&data), Some(SysExCommand::MasterVolume(0x7F)));
    }

    #[test]
    fn test_trailing_f7_stripped() {
        let data = [0x7E, 0x7F, 0x09, 0x01, 0xF7];
        assert_eq!(
            parse_sysex(&data),
            Some(SysExCommand::SystemReset(MidiMode::GM))
        );
    }

    #[test]
    fn test_unknown_sysex() {
        let data = [0x00, 0x01, 0x02];
        assert_eq!(parse_sysex(&data), None);
    }

    #[test]
    fn test_gs_part_to_channel() {
        assert_eq!(gs_part_to_channel(0), 9);
        assert_eq!(gs_part_to_channel(1), 0);
        assert_eq!(gs_part_to_channel(9), 8);
        assert_eq!(gs_part_to_channel(10), 10);
        assert_eq!(gs_part_to_channel(15), 15);
    }
}
