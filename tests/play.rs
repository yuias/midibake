mod common;

use std::fs;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use common::{TICKS_PER_QUARTER, fresh_dir, sf2_path, smf};

const TMP: &str = env!("CARGO_TARGET_TMPDIR");

#[test]
fn a_volume_above_100_is_rejected() {
    let output = Command::new(env!("CARGO_BIN_EXE_midibake"))
        .args(["play", "song.mid", "--volume", "101"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("101"));
}

/// Opens the default audio device, so it runs only on request: `--ignored`.
#[test]
#[ignore]
fn playing_without_a_terminal_ends_by_itself_and_prints_no_status() {
    let Some(sf2) = sf2_path() else { return };
    let dir = fresh_dir(TMP, "play_no_tty");
    let midi = dir.join("song.mid");
    // One second of a note on channel 1.
    fs::write(
        &midi,
        smf(&[
            (0, &[0x90, 60, 100]),
            (2 * TICKS_PER_QUARTER as u32, &[0x80, 60, 0]),
        ]),
    )
    .unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_midibake"))
        .arg("play")
        .arg(&midi)
        .arg("--sf2")
        .arg(&sf2)
        .args(["--volume", "0"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if start.elapsed() > Duration::from_secs(20) {
            child.kill().unwrap();
            let _ = child.wait();
            panic!("play did not finish within 20 s");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let output = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(status.success(), "{stderr}");
    assert!(output.stdout.is_empty());
    assert!(
        !stderr.contains("playing") && !stderr.contains("volume") && !stderr.contains('\r'),
        "{stderr}"
    );
}
