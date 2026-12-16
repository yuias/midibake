mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use common::{ONE_NOTE_SECS, fresh_dir, leftover_tmp_files, one_note, sf2_path};
use hound::{SampleFormat, WavReader};

const TMP: &str = env!("CARGO_TARGET_TMPDIR");

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// A directory holding `song.mid` (one note on channel 1).
fn setup(name: &str) -> (PathBuf, PathBuf) {
    let dir = fresh_dir(TMP, name);
    let midi = dir.join("song.mid");
    fs::write(&midi, one_note()).unwrap();
    (dir, midi)
}

/// Run `render` with extra string arguments after the MIDI file and SF2.
fn render(midi: &Path, out: &Path, sf2: &Path, extra: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_midibake"))
        .arg("render")
        .arg(midi)
        .arg("-o")
        .arg(out)
        .arg("--sf2")
        .arg(sf2)
        .args(extra)
        .output()
        .unwrap()
}

fn run(midi: &Path, extra: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_midibake"))
        .arg("render")
        .arg(midi)
        .args(extra)
        .output()
        .unwrap()
}

fn read_i16(path: &Path) -> Vec<i16> {
    WavReader::open(path)
        .unwrap()
        .samples::<i16>()
        .map(Result::unwrap)
        .collect()
}

fn peak_i16(path: &Path) -> i32 {
    read_i16(path)
        .iter()
        .map(|&s| i32::from(s).abs())
        .max()
        .unwrap()
}

#[test]
fn existing_output_needs_force() {
    let (dir, midi) = setup("exists");
    let out = dir.join("out.wav");
    fs::write(&out, b"keep me").unwrap();
    let result = run(&midi, &["-o", out.to_str().unwrap(), "--sf2", "none.sf2"]);
    assert!(!result.status.success());
    assert!(stderr(&result).contains("--force"), "{}", stderr(&result));
    assert_eq!(fs::read(&out).unwrap(), b"keep me");
}

#[test]
fn output_equal_to_the_input_is_rejected() {
    let (_, midi) = setup("same_file");
    let result = run(
        &midi,
        &["-o", midi.to_str().unwrap(), "--force", "--sf2", "none.sf2"],
    );
    assert!(!result.status.success());
    assert!(
        stderr(&result).contains("input file"),
        "{}",
        stderr(&result)
    );
}

#[test]
fn output_that_is_a_directory_is_rejected() {
    let (dir, midi) = setup("output_dir");
    let result = run(
        &midi,
        &["-o", dir.to_str().unwrap(), "--force", "--sf2", "none.sf2"],
    );
    assert!(!result.status.success());
    assert!(stderr(&result).contains("directory"), "{}", stderr(&result));
}

#[test]
fn route_channel_above_16_is_rejected() {
    let (_, midi) = setup("route_channel");
    let result = run(&midi, &["--sf2", "a.sf2", "--route", "17=1"]);
    assert!(!result.status.success());
    assert!(stderr(&result).contains("17"), "{}", stderr(&result));
}

#[test]
fn route_to_a_missing_sf2_number_is_rejected_before_any_file_is_read() {
    let (_, midi) = setup("route_sf2");
    let result = run(&midi, &["--sf2", "a.sf2", "--route", "1=3"]);
    assert!(!result.status.success());
    let message = stderr(&result);
    assert!(message.contains('3'), "{message}");
    // a.sf2 does not exist; the route check must come first.
    assert!(!message.contains("a.sf2"), "{message}");
}

#[test]
fn sample_rate_below_the_range_is_rejected() {
    let (_, midi) = setup("rate");
    let result = run(&midi, &["--sf2", "a.sf2", "--sample-rate", "8000"]);
    assert!(!result.status.success());
    assert!(stderr(&result).contains("8000"), "{}", stderr(&result));
}

#[test]
fn gain_conflicts_with_normalize() {
    let (_, midi) = setup("conflict");
    let result = run(&midi, &["--sf2", "a.sf2", "--gain", "3", "--normalize"]);
    assert!(!result.status.success());
    assert!(
        stderr(&result).contains("--normalize"),
        "{}",
        stderr(&result)
    );
}

#[test]
fn gain_must_be_finite() {
    let (_, midi) = setup("nan");
    for value in ["nan", "inf"] {
        let result = run(&midi, &["--sf2", "a.sf2", "--gain", value]);
        assert!(!result.status.success(), "{value}");
        assert!(stderr(&result).contains("finite"), "{}", stderr(&result));
    }
    // Finite in dB, but infinite as a factor.
    let result = run(&midi, &["--sf2", "a.sf2", "--gain", "800"]);
    assert!(!result.status.success());
    assert!(stderr(&result).contains("800"), "{}", stderr(&result));
}

#[test]
fn a_soundfont_is_not_overwritten_even_with_force() {
    let (dir, midi) = setup("output_is_sf2");
    let sf2 = dir.join("font.sf2");
    fs::write(&sf2, b"keep me").unwrap();
    let result = render(&midi, &sf2, &sf2, &["--force"]);
    assert!(!result.status.success());
    assert!(
        stderr(&result).contains("input file"),
        "{}",
        stderr(&result)
    );
    assert_eq!(fs::read(&sf2).unwrap(), b"keep me");
}

/// On Windows a read-only target makes the final rename fail, which is after
/// the temporary file was written.
#[cfg(windows)]
#[test]
fn a_failed_rename_removes_the_temporary_file() {
    let Some(sf2) = sf2_path() else { return };
    let (dir, midi) = setup("rename_fails");
    let out = dir.join("out.wav");
    fs::write(&out, b"keep me").unwrap();
    let writable = fs::metadata(&out).unwrap().permissions();
    let mut read_only = writable.clone();
    read_only.set_readonly(true);
    fs::set_permissions(&out, read_only).unwrap();

    let result = render(&midi, &out, &sf2, &["--force"]);
    // Restored first, so that the next run can delete the directory.
    fs::set_permissions(&out, writable).unwrap();
    assert!(!result.status.success());
    assert!(
        stderr(&result).contains("failed to write"),
        "{}",
        stderr(&result)
    );
    assert_eq!(fs::read(&out).unwrap(), b"keep me");
    assert!(leftover_tmp_files(&dir).is_empty());
}

#[test]
fn each_bit_depth_gives_a_stereo_wav_longer_than_the_song() {
    let Some(sf2) = sf2_path() else { return };
    let (dir, midi) = setup("bit_depths");
    for (name, bits, format) in [
        ("16", 16, SampleFormat::Int),
        ("24", 24, SampleFormat::Int),
        ("32f", 32, SampleFormat::Float),
    ] {
        let out = dir.join(format!("out{name}.wav"));
        let result = render(&midi, &out, &sf2, &["--bit-depth", name]);
        assert!(result.status.success(), "{name}: {}", stderr(&result));
        let reader = WavReader::open(&out).unwrap();
        let spec = reader.spec();
        assert_eq!(spec.channels, 2, "{name}");
        assert_eq!(spec.sample_rate, 44100, "{name}");
        assert_eq!(spec.bits_per_sample, bits, "{name}");
        assert_eq!(spec.sample_format, format, "{name}");
        assert!(
            f64::from(reader.duration()) > ONE_NOTE_SECS * 44100.0,
            "{name}: {} frames",
            reader.duration()
        );
    }
    assert!(leftover_tmp_files(&dir).is_empty());
}

#[test]
fn default_output_is_next_to_the_input() {
    let Some(sf2) = sf2_path() else { return };
    let (dir, midi) = setup("default_output");
    let result = run(&midi, &["--sf2", sf2.to_str().unwrap()]);
    assert!(result.status.success(), "{}", stderr(&result));
    assert!(dir.join("song.wav").is_file());
}

#[test]
fn sample_rate_is_written_to_the_header() {
    let Some(sf2) = sf2_path() else { return };
    let (dir, midi) = setup("rate_48000");
    let out = dir.join("out.wav");
    let result = render(&midi, &out, &sf2, &["--sample-rate", "48000"]);
    assert!(result.status.success(), "{}", stderr(&result));
    assert_eq!(WavReader::open(&out).unwrap().spec().sample_rate, 48000);
}

#[test]
fn gain_minus_6_db_halves_the_peak() {
    let Some(sf2) = sf2_path() else { return };
    let (dir, midi) = setup("gain");
    let plain = dir.join("plain.wav");
    let quieter = dir.join("quieter.wav");
    assert!(render(&midi, &plain, &sf2, &[]).status.success());
    assert!(
        render(&midi, &quieter, &sf2, &["--gain", "-6"])
            .status
            .success()
    );
    let ratio = f64::from(peak_i16(&quieter)) / f64::from(peak_i16(&plain));
    let expected = 10f64.powf(-6.0 / 20.0);
    assert!((ratio / expected - 1.0).abs() < 0.01, "ratio {ratio}");
}

#[test]
fn normalize_reaches_full_scale() {
    let Some(sf2) = sf2_path() else { return };
    let (dir, midi) = setup("normalize");
    let out = dir.join("out.wav");
    let result = render(&midi, &out, &sf2, &["--normalize"]);
    assert!(result.status.success(), "{}", stderr(&result));
    assert_eq!(peak_i16(&out), 32767);
    assert!(!stderr(&result).contains("warning"), "{}", stderr(&result));
}

#[test]
fn muting_the_only_channel_gives_silence_even_when_normalized() {
    let Some(sf2) = sf2_path() else { return };
    let (dir, midi) = setup("mute");
    for (name, extra) in [
        ("plain", &["--mute", "1"][..]),
        ("normalized", &["--mute", "1", "--normalize"]),
    ] {
        let out = dir.join(format!("{name}.wav"));
        let result = render(&midi, &out, &sf2, extra);
        assert!(result.status.success(), "{name}: {}", stderr(&result));
        let samples = read_i16(&out);
        assert!(!samples.is_empty(), "{name}");
        assert!(samples.iter().all(|&s| s == 0), "{name}");
    }
}

#[test]
fn a_loud_render_warns_and_still_succeeds() {
    let Some(sf2) = sf2_path() else { return };
    let (dir, midi) = setup("loud");
    let out = dir.join("out.wav");
    let result = render(&midi, &out, &sf2, &["--gain", "40"]);
    assert!(result.status.success(), "{}", stderr(&result));
    let message = stderr(&result);
    assert!(message.contains("warning: peak level is +"), "{message}");
    assert!(message.contains("--normalize"), "{message}");
    assert!(out.is_file());
}

#[test]
fn force_replaces_an_existing_file() {
    let Some(sf2) = sf2_path() else { return };
    let (dir, midi) = setup("force");
    let out = dir.join("out.wav");
    fs::write(&out, b"old").unwrap();
    let result = render(&midi, &out, &sf2, &["--force"]);
    assert!(result.status.success(), "{}", stderr(&result));
    assert!(WavReader::open(&out).is_ok());
    assert!(leftover_tmp_files(&dir).is_empty());
}

#[test]
fn a_failed_run_leaves_no_temporary_file_and_no_output() {
    let (dir, midi) = setup("failure");
    let out = dir.join("out.wav");
    let broken = dir.join("broken.sf2");
    fs::write(&broken, b"not a soundfont").unwrap();
    let result = render(&midi, &out, &broken, &[]);
    assert!(!result.status.success());
    assert!(
        stderr(&result).contains("broken.sf2"),
        "{}",
        stderr(&result)
    );
    assert!(!out.exists());
    assert!(leftover_tmp_files(&dir).is_empty());
}
