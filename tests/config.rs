mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use common::{fresh_dir, one_note, sf2_path, smf};
use hound::WavReader;

const TMP: &str = env!("CARGO_TARGET_TMPDIR");

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// A directory holding `song.mid` and, when `config` is given, `config.toml`.
fn setup(name: &str, config: Option<&str>) -> (PathBuf, PathBuf, PathBuf) {
    let dir = fresh_dir(TMP, name);
    let midi = dir.join("song.mid");
    fs::write(&midi, one_note()).unwrap();
    let config_path = dir.join("config.toml");
    if let Some(text) = config {
        fs::write(&config_path, text).unwrap();
    }
    (dir, midi, config_path)
}

/// Run `render` with `--config` always given, so the developer's own config is
/// never read.
fn render(midi: &Path, config: &Path, extra: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_midibake"))
        .arg("render")
        .arg(midi)
        .arg("--config")
        .arg(config)
        .args(extra)
        .output()
        .unwrap()
}

/// Assert a failed run whose stderr contains every text in `expected`.
fn assert_fails_with(result: &Output, expected: &[&str]) {
    let message = stderr(result);
    assert!(!result.status.success(), "{message}");
    for text in expected {
        assert!(message.contains(text), "missing '{text}' in: {message}");
    }
}

#[test]
fn a_missing_config_file_is_an_error_that_names_it() {
    let (_, midi, config) = setup("missing", None);
    let result = render(&midi, &config, &["--sf2", "a.sf2"]);
    assert_fails_with(&result, &["config.toml"]);
}

#[test]
fn an_unknown_bundle_name_is_rejected() {
    let (_, midi, config) = setup("unknown_bundle", Some("[bundles.gx]\nfiles = ['a.sf2']\n"));
    let result = render(&midi, &config, &[]);
    assert_fails_with(&result, &["gx"]);
}

#[test]
fn an_unknown_key_inside_a_bundle_is_rejected() {
    let (_, midi, config) = setup(
        "unknown_key",
        Some("[bundles.default]\nfiles = ['a.sf2']\nfilez = 1\n"),
    );
    let result = render(&midi, &config, &[]);
    assert_fails_with(&result, &["filez"]);
}

#[test]
fn a_bad_route_in_an_unselected_bundle_is_rejected() {
    let (_, midi, config) = setup(
        "bad_route",
        Some(
            "[bundles.default]\nfiles = ['a.sf2']\n\n[bundles.xg]\nfiles = ['a.sf2']\nroutes = { 1 = 7 }\n",
        ),
    );
    // The song is GM, so the xg bundle is not the selected one.
    let result = render(&midi, &config, &[]);
    assert_fails_with(&result, &["bundles.xg", "7"]);
}

#[test]
fn an_empty_config_without_sf2_says_how_to_fix_it() {
    let (_, midi, config) = setup("empty", Some(""));
    let result = render(&midi, &config, &[]);
    assert_fails_with(&result, &["--sf2", "bundles.default"]);
}

#[test]
fn a_broken_config_is_reported_even_with_sf2() {
    let (_, midi, config) = setup("broken_with_sf2", Some("[bundles.gx]\n"));
    let result = render(&midi, &config, &["--sf2", "a.sf2"]);
    assert_fails_with(&result, &["gx"]);
}

#[test]
fn the_detected_mode_is_shown_unless_mode_is_given() {
    let (_, midi, config) = setup("shown_mode", Some("[bundles.default]\nfiles = ['a.sf2']\n"));
    // XG System On.
    let xg_on = [0xF0, 8, 0x43, 0x10, 0x4C, 0x00, 0x00, 0x7E, 0x00, 0xF7];
    fs::write(&midi, smf(&[(0, &xg_on), (0, &[0x90, 60, 100])])).unwrap();
    // a.sf2 does not exist; the mode is printed before it is opened.
    let message = stderr(&render(&midi, &config, &[]));
    assert!(message.contains("mode: XG (detected)"), "{message}");
    let message = stderr(&render(&midi, &config, &["--mode", "gs"]));
    assert!(!message.contains("(detected)"), "{message}");
}

#[test]
fn rendering_through_the_config_writes_a_wav() {
    let Some(sf2) = sf2_path() else { return };
    let sf2 = std::path::absolute(sf2).unwrap();
    // Single quotes keep Windows backslashes literal.
    let text = format!("[bundles.default]\nfiles = ['{}']\n", sf2.display());
    let (dir, midi, config) = setup("render_with_config", Some(&text));
    let out = dir.join("out.wav");
    let result = render(&midi, &config, &["-o", out.to_str().unwrap()]);
    assert!(result.status.success(), "{}", stderr(&result));
    assert!(WavReader::open(&out).unwrap().duration() > 0);
}
