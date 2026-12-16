use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};
use midibake_playback::midi::mode_detect::MidiMode;

#[derive(Debug, Parser)]
#[command(
    version,
    about = "Play MIDI files through SoundFonts, or render them to wav"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Render a MIDI file to a wav file, including the release and reverb tail
    Render(RenderArgs),

    /// Play a MIDI file through the default audio device
    Play(PlayArgs),
}

impl Command {
    pub fn common(&self) -> &CommonArgs {
        match self {
            Command::Render(args) => &args.common,
            Command::Play(args) => &args.common,
        }
    }
}

#[derive(Debug, Args)]
pub struct CommonArgs {
    /// MIDI file to read
    pub midi: PathBuf,

    /// SoundFont file; repeat the option to load several
    #[arg(long, value_name = "PATH")]
    pub sf2: Vec<PathBuf>,

    /// Send a channel (1-16) to the SoundFont with this number (1 = first
    /// --sf2); repeatable, the last entry for a channel wins
    #[arg(long, value_name = "CH=SF", value_parser = parse_route)]
    pub route: Vec<(u8, usize)>,

    /// Use the config bundle for this MIDI mode instead of the detected one. It
    /// does not change how the synthesizer reads the file, and it has no effect
    /// with --sf2
    #[arg(long, value_enum)]
    pub mode: Option<ModeArg>,

    /// Config file with SoundFont bundles [default: midibake/config.toml in the
    /// user's local config directory]
    #[arg(long, value_name = "PATH")]
    pub config: Option<PathBuf>,

    /// Mute channels (1-16), comma separated
    #[arg(
        long,
        value_name = "CH",
        value_delimiter = ',',
        value_parser = clap::value_parser!(u8).range(1..=16)
    )]
    pub mute: Vec<u8>,

    /// Sample rate in Hz [default: 44100 for render, the audio device's rate
    /// for play]
    #[arg(
        long,
        value_name = "HZ",
        value_parser = clap::value_parser!(u32).range(16000..=192000)
    )]
    pub sample_rate: Option<u32>,

    /// Log progress messages
    #[arg(short, long)]
    pub verbose: bool,
}

#[derive(Debug, Args)]
pub struct RenderArgs {
    #[command(flatten)]
    pub common: CommonArgs,

    /// Output file [default: the MIDI file with extension wav]
    #[arg(short, long, value_name = "PATH")]
    pub output: Option<PathBuf>,

    /// Sample format of the wav file
    #[arg(long, value_enum, default_value_t = BitDepth::Bits16)]
    pub bit_depth: BitDepth,

    /// Gain in dB applied to the output
    #[arg(
        long,
        value_name = "DB",
        allow_negative_numbers = true,
        value_parser = parse_gain
    )]
    pub gain: Option<f32>,

    /// Scale the output so that its peak reaches full scale
    #[arg(long, conflicts_with = "gain")]
    pub normalize: bool,

    /// Overwrite the output file if it exists
    #[arg(long)]
    pub force: bool,
}

#[derive(Debug, Args)]
pub struct PlayArgs {
    #[command(flatten)]
    pub common: CommonArgs,

    /// Output volume, 0-100
    #[arg(
        long,
        value_name = "0-100",
        default_value_t = 80,
        value_parser = clap::value_parser!(u8).range(0..=100)
    )]
    pub volume: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ModeArg {
    Gm,
    Gs,
    Xg,
    Gm2,
}

impl From<ModeArg> for MidiMode {
    fn from(mode: ModeArg) -> Self {
        match mode {
            ModeArg::Gm => MidiMode::GM,
            ModeArg::Gs => MidiMode::GS,
            ModeArg::Xg => MidiMode::XG,
            ModeArg::Gm2 => MidiMode::GM2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum BitDepth {
    #[value(name = "16")]
    Bits16,
    #[value(name = "24")]
    Bits24,
    #[value(name = "32f")]
    Bits32f,
}

fn parse_route(text: &str) -> Result<(u8, usize), String> {
    let (channel, sf2) = text
        .split_once('=')
        .ok_or_else(|| format!("expected CH=SF, got '{text}'"))?;
    let channel: u8 = channel
        .parse()
        .map_err(|_| format!("channel '{channel}' is not a number"))?;
    if !(1..=16).contains(&channel) {
        return Err(format!("channel {channel} is out of range (valid: 1-16)"));
    }
    let sf2: usize = sf2
        .parse()
        .map_err(|_| format!("SF2 number '{sf2}' is not a number"))?;
    Ok((channel, sf2))
}

pub fn db_to_linear(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

fn parse_gain(text: &str) -> Result<f32, String> {
    let gain: f32 = text
        .parse()
        .map_err(|_| format!("'{text}' is not a number"))?;
    if !gain.is_finite() {
        return Err(format!("gain must be a finite number, got '{text}'"));
    }
    if !db_to_linear(gain).is_finite() {
        return Err(format!("gain of {text} dB is too large"));
    }
    Ok(gain)
}
