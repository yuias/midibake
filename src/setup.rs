use std::fs;

use anyhow::{Context, Result, bail};
use midibake_playback::midi::parser::parse_midi;
use midibake_playback::sequencer::{Playback, Sequencer};
use midibake_playback::synth::bundle::SoundfontBundle;
use midibake_playback::synth::engine::{SynthEngine, SynthPool};

use crate::cli::CommonArgs;

/// Read the MIDI file and the SoundFonts and build a `Playback` at the start.
///
/// The routing table is checked before any SF2 is opened, so route errors do
/// not depend on the files being readable.
pub fn open(args: &CommonArgs, sample_rate: u32, maximum_polyphony: usize) -> Result<Playback> {
    let bytes =
        fs::read(&args.midi).with_context(|| format!("failed to read {}", args.midi.display()))?;
    let (data, tempo_map) =
        parse_midi(&bytes).with_context(|| format!("failed to parse {}", args.midi.display()))?;

    if args.sf2.is_empty() {
        bail!("no SoundFont given: pass --sf2 PATH");
    }
    let bundle = SoundfontBundle {
        files: args.sf2.clone(),
        // Later entries for a channel replace earlier ones.
        routes: args.route.iter().copied().collect(),
    };
    let routing = bundle.routing_table()?;

    let mut soundfonts = Vec::with_capacity(bundle.files.len());
    for path in &bundle.files {
        let bytes = fs::read(path).with_context(|| format!("failed to read {}", path.display()))?;
        soundfonts.push(
            SynthEngine::parse_soundfont(&bytes)
                .with_context(|| format!("failed to load {}", path.display()))?,
        );
    }

    let mut sequencer = Sequencer::new(&data, tempo_map);
    // One bit per port, so a channel's bit is repeated at 16-bit strides.
    let mute = args.mute.iter().fold(0u64, |mask, &channel| {
        mask | 0x0001_0001_0001_0001u64 << (channel - 1)
    });
    sequencer.set_muted_channels(mute);

    let synth = SynthPool::from_soundfonts(
        &soundfonts,
        routing,
        sample_rate,
        data.port_count,
        maximum_polyphony,
    )?;
    Ok(Playback::new(sequencer, synth))
}
