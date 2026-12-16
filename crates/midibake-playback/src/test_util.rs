//! Helpers for tests that need a real SoundFont.

use std::sync::Arc;

use rustysynth::SoundFont;

/// Load the SoundFont named by `MIDIBAKE_TEST_SF2`. Returns `None` after
/// printing a notice when the variable is unset, so the caller can skip.
pub fn test_soundfont() -> Option<Arc<SoundFont>> {
    let Some(path) = std::env::var_os("MIDIBAKE_TEST_SF2") else {
        println!("skipped: MIDIBAKE_TEST_SF2 is not set");
        return None;
    };
    let mut file = std::fs::File::open(&path).expect("open MIDIBAKE_TEST_SF2");
    Some(Arc::new(SoundFont::new(&mut file).expect("parse MIDIBAKE_TEST_SF2")))
}
