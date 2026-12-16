use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};
use midibake_playback::midi::mode_detect::{MidiMode, detect_mode};
use midibake_playback::midi::parser::parse_midi;
use midibake_playback::sequencer::{Playback, Sequencer};
use midibake_playback::synth::bundle::{SoundfontBundle, SoundfontConfig};
use midibake_playback::synth::engine::{SynthEngine, SynthPool};

use crate::cli::CommonArgs;
use crate::config;

/// Read the MIDI file and the SoundFonts and build a `Playback` at the start.
///
/// The routing table is checked before any SF2 is opened, so route errors do
/// not depend on the files being readable.
///
/// `output` is the file the caller is going to replace. It is refused if it is
/// one of the files read here, because `--force` would destroy that file.
pub fn open(
    args: &CommonArgs,
    sample_rate: u32,
    maximum_polyphony: usize,
    output: Option<&Path>,
) -> Result<Playback> {
    let bytes =
        fs::read(&args.midi).with_context(|| format!("failed to read {}", args.midi.display()))?;
    let (data, tempo_map) =
        parse_midi(&bytes).with_context(|| format!("failed to parse {}", args.midi.display()))?;

    // A config file is read when asked for, or when there is no --sf2 to use
    // instead; the default file must not be able to block an explicit --sf2.
    let config = if args.config.is_some() || args.sf2.is_empty() {
        config::load(args.config.as_deref())?
    } else {
        None
    };
    let detected = detect_mode(&data.events);
    if args.mode.is_none() {
        eprintln!("mode: {detected} (detected)");
    }
    let bundle = select_bundle(args, config.as_ref(), detected)?;
    log::info!(
        "mode {}, SoundFonts: {}",
        args.mode.map_or(detected, MidiMode::from),
        bundle
            .files
            .iter()
            .map(|file| file.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    );
    let routing = bundle.routing_table()?;

    // Canonical paths also catch a different spelling of the same file, such as
    // another letter case on Windows. A path that does not exist has none, and
    // cannot be an input either.
    if let Some(output) = output
        && let Ok(existing) = fs::canonicalize(output)
        && [&args.midi]
            .into_iter()
            .chain(&args.config)
            .chain(&bundle.files)
            .any(|input| fs::canonicalize(input).is_ok_and(|input| input == existing))
    {
        bail!("the output file {} is an input file", output.display());
    }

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

/// Choose the SoundFont files and routes: `--sf2` if given, otherwise the
/// config bundle for the mode (`--mode`, else the detected one) with the
/// `--route` entries added.
fn select_bundle(
    args: &CommonArgs,
    config: Option<&SoundfontConfig>,
    detected: MidiMode,
) -> Result<SoundfontBundle> {
    let mut bundle = if !args.sf2.is_empty() {
        SoundfontBundle {
            files: args.sf2.clone(),
            routes: Default::default(),
        }
    } else {
        let mode = args.mode.map_or(detected, MidiMode::from);
        match config.and_then(|config| config.bundles.for_mode(mode)) {
            Some(bundle) => bundle.clone(),
            None => {
                let location = config::default_path()
                    .map_or("the config file".to_string(), |path| {
                        path.display().to_string()
                    });
                bail!(
                    "no SoundFont for mode {mode}: pass --sf2 PATH, or add a [bundles.default] section to {location}"
                );
            }
        }
    };
    // Later entries for a channel replace earlier ones.
    bundle.routes.extend(args.route.iter().copied());
    Ok(bundle)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::cli::ModeArg;

    fn args(sf2: &[&str], route: &[(u8, usize)], mode: Option<ModeArg>) -> CommonArgs {
        CommonArgs {
            midi: PathBuf::from("song.mid"),
            sf2: sf2.iter().map(PathBuf::from).collect(),
            route: route.to_vec(),
            mode,
            config: None,
            mute: Vec::new(),
            sample_rate: None,
            verbose: false,
        }
    }

    fn bundle(files: &[&str], routes: &[(u8, usize)]) -> SoundfontBundle {
        SoundfontBundle {
            files: files.iter().map(PathBuf::from).collect(),
            routes: routes.iter().copied().collect(),
        }
    }

    fn config() -> SoundfontConfig {
        let mut config = SoundfontConfig::default();
        config.bundles.default = Some(bundle(&["default.sf2"], &[]));
        config.bundles.xg = Some(bundle(&["xg1.sf2", "xg2.sf2"], &[(10, 2), (3, 2)]));
        config.bundles.gs = Some(bundle(&["gs.sf2"], &[]));
        config
    }

    #[test]
    fn sf2_option_ignores_the_config() {
        let chosen = select_bundle(
            &args(&["cli.sf2"], &[], Some(ModeArg::Xg)),
            Some(&config()),
            MidiMode::GS,
        )
        .unwrap();
        assert_eq!(chosen.files, [PathBuf::from("cli.sf2")]);
        assert!(chosen.routes.is_empty());
    }

    #[test]
    fn sf2_option_takes_its_routes_from_route() {
        let chosen = select_bundle(
            &args(&["a.sf2", "b.sf2"], &[(1, 1), (1, 2)], None),
            None,
            MidiMode::GM,
        )
        .unwrap();
        assert_eq!(chosen.routes.get(&1), Some(&2));
    }

    #[test]
    fn the_detected_mode_chooses_its_bundle() {
        let chosen = select_bundle(&args(&[], &[], None), Some(&config()), MidiMode::GS).unwrap();
        assert_eq!(chosen.files, [PathBuf::from("gs.sf2")]);
    }

    #[test]
    fn mode_option_overrides_detection() {
        let chosen = select_bundle(
            &args(&[], &[], Some(ModeArg::Xg)),
            Some(&config()),
            MidiMode::GS,
        )
        .unwrap();
        assert_eq!(chosen.files.len(), 2);
    }

    #[test]
    fn a_mode_without_a_bundle_falls_back_to_default() {
        let chosen = select_bundle(&args(&[], &[], None), Some(&config()), MidiMode::GM2).unwrap();
        assert_eq!(chosen.files, [PathBuf::from("default.sf2")]);
    }

    #[test]
    fn route_replaces_one_route_and_keeps_the_others() {
        let chosen = select_bundle(
            &args(&[], &[(10, 1)], Some(ModeArg::Xg)),
            Some(&config()),
            MidiMode::GM,
        )
        .unwrap();
        assert_eq!(chosen.routes.get(&10), Some(&1));
        assert_eq!(chosen.routes.get(&3), Some(&2));
    }

    #[test]
    fn route_beyond_the_bundle_leads_to_a_routing_error() {
        let chosen =
            select_bundle(&args(&[], &[(10, 2)], None), Some(&config()), MidiMode::GM).unwrap();
        let message = chosen.routing_table().unwrap_err().to_string();
        assert!(message.contains("number 2"), "{message}");
    }

    #[test]
    fn no_bundle_at_all_mentions_both_ways_to_fix_it() {
        let message = select_bundle(&args(&[], &[], None), None, MidiMode::GM)
            .unwrap_err()
            .to_string();
        assert!(
            message.contains("--sf2") && message.contains("[bundles.default]"),
            "{message}"
        );
    }
}
