use std::fs;
use std::io::{IsTerminal, Seek, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use hound::{SampleFormat, WavSpec, WavWriter};
use midibake_playback::sequencer::Playback;

use crate::cli::{BitDepth, RenderArgs};
use crate::setup;

const DEFAULT_SAMPLE_RATE: u32 = 44100;
const BUFFER_FRAMES: usize = 4096;
/// Voices per engine; offline rendering has no real-time budget.
const MAXIMUM_POLYPHONY: usize = 256;
/// The wav header fields are 32 bits wide; this covers the header and chunk
/// framing that surround the sample data.
const WAV_OVERHEAD_BYTES: u64 = 1024;

impl BitDepth {
    fn bits(self) -> u16 {
        match self {
            BitDepth::Bits16 => 16,
            BitDepth::Bits24 => 24,
            BitDepth::Bits32f => 32,
        }
    }

    fn bytes_per_frame(self) -> u64 {
        2 * u64::from(self.bits() / 8)
    }
}

pub fn run(args: &RenderArgs) -> Result<()> {
    let output = output_path(args)?;

    let sample_rate = args.common.sample_rate.unwrap_or(DEFAULT_SAMPLE_RATE);
    let mut playback = setup::open(&args.common, sample_rate, MAXIMUM_POLYPHONY)?;
    check_wav_size(playback.max_frames(), args.bit_depth.bytes_per_frame())?;

    let spec = WavSpec {
        channels: 2,
        sample_rate,
        bits_per_sample: args.bit_depth.bits(),
        sample_format: match args.bit_depth {
            BitDepth::Bits32f => SampleFormat::Float,
            _ => SampleFormat::Int,
        },
    };
    let file_name = output
        .file_name()
        .with_context(|| format!("{} has no file name", output.display()))?;
    let mut tmp_name = file_name.to_owned();
    tmp_name.push(".midibake-tmp");
    let tmp = output.with_file_name(tmp_name);
    // Created before rendering so that an unwritable directory fails early.
    let writer = WavWriter::create(&tmp, spec)
        .with_context(|| format!("failed to create {}", tmp.display()))?;

    let result = render_to(&mut playback, writer, args).and_then(|()| {
        fs::rename(&tmp, &output).with_context(|| format!("failed to write {}", output.display()))
    });
    if result.is_err() {
        // The writer was consumed by `render_to`, so the file is closed.
        let _ = fs::remove_file(&tmp);
    } else {
        log::info!("wrote {}", output.display());
    }
    result
}

fn output_path(args: &RenderArgs) -> Result<PathBuf> {
    let output = args
        .output
        .clone()
        .unwrap_or_else(|| default_output(&args.common.midi));
    // Canonical paths also catch a different spelling of the same file, such as
    // another letter case on Windows. A path that does not exist has none, and
    // cannot be the input either.
    if let (Ok(input), Ok(existing)) = (
        fs::canonicalize(&args.common.midi),
        fs::canonicalize(&output),
    ) && input == existing
    {
        bail!("the output file {} is the input file", output.display());
    }
    if output.is_dir() {
        bail!("the output path {} is a directory", output.display());
    }
    if output.exists() && !args.force {
        bail!(
            "{} already exists; use --force to overwrite it",
            output.display()
        );
    }
    Ok(output)
}

fn default_output(input: &Path) -> PathBuf {
    input.with_extension("wav")
}

fn check_wav_size(frames: u64, bytes_per_frame: u64) -> Result<()> {
    let bytes = frames
        .saturating_mul(bytes_per_frame)
        .saturating_add(WAV_OVERHEAD_BYTES);
    if bytes > u64::from(u32::MAX) {
        bail!(
            "the wav file could reach {:.1} GiB, more than the 4 GiB a wav file can hold; \
             use a lower --sample-rate or --bit-depth",
            bytes as f64 / (1u64 << 30) as f64
        );
    }
    Ok(())
}

/// `max` is 32767 for 16-bit and 8388607 for 24-bit.
fn to_pcm(sample: f32, max: f32) -> i32 {
    (sample.clamp(-1.0, 1.0) * max).round() as i32
}

fn write_sample<W: Write + Seek>(
    writer: &mut WavWriter<W>,
    depth: BitDepth,
    sample: f32,
) -> hound::Result<()> {
    match depth {
        BitDepth::Bits16 => writer.write_sample(to_pcm(sample, 32767.0) as i16),
        BitDepth::Bits24 => writer.write_sample(to_pcm(sample, 8_388_607.0)),
        BitDepth::Bits32f => writer.write_sample(sample),
    }
}

/// Render the whole song and tail, then finalize the writer.
fn render_to<W: Write + Seek>(
    playback: &mut Playback,
    mut writer: WavWriter<W>,
    args: &RenderArgs,
) -> Result<()> {
    let depth = args.bit_depth;
    let gain = 10f32.powf(args.gain.unwrap_or(0.0) / 20.0);
    let show_progress = std::io::stderr().is_terminal();
    let duration = playback.duration_secs();

    let mut left = vec![0.0f32; BUFFER_FRAMES];
    let mut right = vec![0.0f32; BUFFER_FRAMES];
    // Interleaved samples, kept only when the scale depends on the peak.
    let mut kept: Vec<f32> = Vec::new();
    let mut peak = 0.0f32;
    let mut last_percent = None;

    loop {
        let frames = playback.render(&mut left, &mut right);
        for i in 0..frames {
            let (l, r) = (left[i] * gain, right[i] * gain);
            peak = peak.max(l.abs()).max(r.abs());
            if args.normalize {
                kept.extend([l, r]);
            } else {
                write_sample(&mut writer, depth, l)?;
                write_sample(&mut writer, depth, r)?;
            }
        }

        if show_progress {
            let percent = if duration > 0.0 {
                (playback.position_secs() / duration * 100.0) as u32
            } else {
                100
            };
            if last_percent != Some(percent) {
                last_percent = Some(percent);
                eprint!("\r{percent}%");
            }
        }
        if frames < BUFFER_FRAMES {
            break;
        }
    }
    if show_progress {
        eprint!("\r    \r");
    }

    if args.normalize {
        // Silent or fully muted output has no peak to scale by.
        let scale = if peak > 0.0 { 1.0 / peak } else { 1.0 };
        for &sample in &kept {
            write_sample(&mut writer, depth, sample * scale)?;
        }
    } else if peak > 1.0 {
        let consequence = match depth {
            BitDepth::Bits32f => "samples above full scale are stored as they are",
            _ => "samples above full scale were clipped",
        };
        eprintln!(
            "warning: peak level is {:+.1} dBFS\n{consequence}; \
             use --normalize or lower --gain to avoid it",
            20.0 * peak.log10()
        );
    }

    writer.finalize()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_pcm_clamps_and_scales() {
        let pcm16: Vec<i32> = [0.0, 1.0, -1.0, 2.0, -2.0]
            .iter()
            .map(|&s| to_pcm(s, 32767.0))
            .collect();
        assert_eq!(pcm16, [0, 32767, -32767, 32767, -32767]);
        assert_eq!(to_pcm(1.0, 8_388_607.0), 8_388_607);
    }

    #[test]
    fn wav_size_limit_is_checked_against_the_32_bit_header() {
        let bytes_per_frame = BitDepth::Bits32f.bytes_per_frame();
        assert_eq!(bytes_per_frame, 8);
        assert!(check_wav_size(60 * 192_000, bytes_per_frame).is_ok());
        let limit = (u64::from(u32::MAX) - WAV_OVERHEAD_BYTES) / bytes_per_frame;
        assert!(check_wav_size(limit, bytes_per_frame).is_ok());
        let message = check_wav_size(limit + 1, bytes_per_frame)
            .unwrap_err()
            .to_string();
        assert!(message.contains("--sample-rate") && message.contains("--bit-depth"));
    }

    #[test]
    fn default_output_replaces_the_extension() {
        assert_eq!(
            default_output(Path::new("dir/song.mid")),
            Path::new("dir/song.wav")
        );
        assert_eq!(default_output(Path::new("song")), Path::new("song.wav"));
    }
}
