//! Helpers shared by the integration tests. Each test file uses only part of
//! them.
#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};

pub const TICKS_PER_QUARTER: u16 = 96;

fn vlq(mut value: u32) -> Vec<u8> {
    let mut bytes = vec![(value & 0x7F) as u8];
    value >>= 7;
    while value > 0 {
        bytes.push((value & 0x7F) as u8 | 0x80);
        value >>= 7;
    }
    bytes.reverse();
    bytes
}

/// Format 0 file from `(delta ticks, message bytes)` pairs. The last event
/// sets the duration, because the parser ignores the end-of-track marker.
pub fn smf(events: &[(u32, &[u8])]) -> Vec<u8> {
    let mut track = Vec::new();
    for (delta, message) in events {
        track.extend(vlq(*delta));
        track.extend_from_slice(message);
    }
    track.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);

    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"MThd");
    bytes.extend_from_slice(&6u32.to_be_bytes());
    bytes.extend_from_slice(&0u16.to_be_bytes());
    bytes.extend_from_slice(&1u16.to_be_bytes());
    bytes.extend_from_slice(&TICKS_PER_QUARTER.to_be_bytes());
    bytes.extend_from_slice(b"MTrk");
    bytes.extend_from_slice(&(track.len() as u32).to_be_bytes());
    bytes.extend_from_slice(&track);
    bytes
}

/// One note on channel 1, held for one quarter note: half a second at the
/// default tempo.
pub fn one_note() -> Vec<u8> {
    smf(&[
        (0, &[0x90, 60, 100]),
        (TICKS_PER_QUARTER as u32, &[0x80, 60, 0]),
    ])
}

/// Duration of [`one_note`] in seconds.
pub const ONE_NOTE_SECS: f64 = 0.5;

/// The SoundFont named by `MIDIBAKE_TEST_SF2`, or `None` after printing a
/// notice so the caller can skip.
pub fn sf2_path() -> Option<PathBuf> {
    match std::env::var_os("MIDIBAKE_TEST_SF2") {
        Some(path) => Some(PathBuf::from(path)),
        None => {
            println!("skipped: MIDIBAKE_TEST_SF2 is not set");
            None
        }
    }
}

/// An empty directory named `name` under `base`, recreated on every call.
pub fn fresh_dir(base: &str, name: &str) -> PathBuf {
    let dir = Path::new(base).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Names of the files in `dir` that end in `.midibake-tmp`.
pub fn leftover_tmp_files(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".midibake-tmp"))
        .collect()
}
