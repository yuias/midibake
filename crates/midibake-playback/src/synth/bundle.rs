//! SoundFont bundle configuration.
//!
//! A bundle is a set of SF2 files plus a per-channel routing table. The command
//! line and the config file both produce a `SoundfontBundle`, so routes are
//! validated in one place. Channel and SF2 numbers are 1-based here; only the
//! table from [`SoundfontBundle::routing_table`] is 0-based.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use serde::Deserialize;

use crate::midi::mode_detect::MidiMode;

/// A set of SF2 files with per-channel routing.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SoundfontBundle {
    pub files: Vec<PathBuf>,
    /// 1-based channel -> 1-based position in `files`.
    /// Channels not listed use the first file.
    #[serde(default)]
    pub routes: BTreeMap<u8, usize>,
}

impl SoundfontBundle {
    /// 0-based table for [`SynthPool::from_soundfonts`]. Errors if `files` is
    /// empty, a channel is outside 1-16, or an SF2 number is outside 1-N.
    ///
    /// [`SynthPool::from_soundfonts`]: crate::synth::engine::SynthPool::from_soundfonts
    pub fn routing_table(&self) -> Result<[usize; 16]> {
        if self.files.is_empty() {
            bail!("the bundle lists no SF2 files");
        }
        let mut table = [0usize; 16];
        for (&channel, &sf2) in &self.routes {
            if !(1..=16).contains(&channel) {
                bail!("route channel {channel} is out of range (valid: 1-16)");
            }
            if !(1..=self.files.len()).contains(&sf2) {
                bail!(
                    "route for channel {channel} names SF2 number {sf2}, which is out of range (valid: 1-{})",
                    self.files.len()
                );
            }
            table[channel as usize - 1] = sf2 - 1;
        }
        Ok(table)
    }

    /// Join relative paths to `base_dir`. No canonicalization.
    pub fn resolve_files(&mut self, base_dir: &Path) {
        for file in &mut self.files {
            // `join` returns an absolute argument unchanged.
            *file = base_dir.join(&*file);
        }
    }
}

/// SoundFont bundles by MIDI mode, with `default` as the fallback.
///
/// Named fields with `deny_unknown_fields` turn a mistyped bundle name into an
/// error, which a map would accept.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bundles {
    pub default: Option<SoundfontBundle>,
    pub gm: Option<SoundfontBundle>,
    pub gs: Option<SoundfontBundle>,
    pub xg: Option<SoundfontBundle>,
    pub gm2: Option<SoundfontBundle>,
}

impl Bundles {
    /// The mode's own bundle, else `default`.
    pub fn for_mode(&self, mode: MidiMode) -> Option<&SoundfontBundle> {
        let own = match mode {
            MidiMode::GM => &self.gm,
            MidiMode::GS => &self.gs,
            MidiMode::XG => &self.xg,
            MidiMode::GM2 => &self.gm2,
        };
        own.as_ref().or(self.default.as_ref())
    }

    /// Every configured bundle with its key, for validation and path resolution.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&'static str, &mut SoundfontBundle)> {
        [
            ("default", &mut self.default),
            ("gm", &mut self.gm),
            ("gs", &mut self.gs),
            ("xg", &mut self.xg),
            ("gm2", &mut self.gm2),
        ]
        .into_iter()
        .filter_map(|(key, bundle)| bundle.as_mut().map(|bundle| (key, bundle)))
    }
}

/// The whole config file.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SoundfontConfig {
    #[serde(default)]
    pub bundles: Bundles,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundle(files: usize, routes: &[(u8, usize)]) -> SoundfontBundle {
        SoundfontBundle {
            files: (1..=files).map(|i| PathBuf::from(format!("{i}.sf2"))).collect(),
            routes: routes.iter().copied().collect(),
        }
    }

    #[test]
    fn no_routes_puts_every_channel_on_the_first_file() {
        assert_eq!(bundle(2, &[]).routing_table().unwrap(), [0; 16]);
    }

    #[test]
    fn route_numbers_are_converted_to_zero_based_indices() {
        let table = bundle(2, &[(10, 2)]).routing_table().unwrap();
        let mut expected = [0; 16];
        expected[9] = 1;
        assert_eq!(table, expected);
    }

    #[test]
    fn bad_routes_are_errors_that_name_the_value() {
        let message = |bundle: SoundfontBundle| bundle.routing_table().unwrap_err().to_string();
        assert!(message(bundle(2, &[(0, 1)])).contains("channel 0"));
        assert!(message(bundle(2, &[(17, 1)])).contains("channel 17"));
        assert!(message(bundle(2, &[(1, 0)])).contains("number 0"));
        let too_high = message(bundle(2, &[(1, 3)]));
        assert!(too_high.contains("number 3") && too_high.contains("1-2"), "{too_high}");
    }

    #[test]
    fn empty_files_is_an_error() {
        assert!(bundle(0, &[]).routing_table().is_err());
    }

    #[test]
    fn relative_files_are_joined_and_absolute_ones_are_kept() {
        let base = Path::new("config-dir");
        let absolute = std::env::current_dir().unwrap().join("abs.sf2");
        let mut bundle = SoundfontBundle {
            files: vec![PathBuf::from("rel.sf2"), absolute.clone()],
            routes: BTreeMap::new(),
        };
        bundle.resolve_files(base);
        assert_eq!(bundle.files[0], base.join("rel.sf2"));
        assert_eq!(bundle.files[1], absolute);
    }

    #[test]
    fn for_mode_prefers_the_mode_bundle_then_default() {
        let mut bundles = Bundles::default();
        assert!(bundles.for_mode(MidiMode::XG).is_none());

        bundles.default = Some(bundle(1, &[]));
        assert_eq!(bundles.for_mode(MidiMode::XG).unwrap().files.len(), 1);

        bundles.xg = Some(bundle(2, &[]));
        assert_eq!(bundles.for_mode(MidiMode::XG).unwrap().files.len(), 2);
        assert_eq!(bundles.for_mode(MidiMode::GS).unwrap().files.len(), 1);
    }

    #[test]
    fn iter_mut_lists_only_configured_bundles_with_their_keys() {
        let mut bundles = Bundles {
            gs: Some(bundle(1, &[])),
            gm2: Some(bundle(1, &[])),
            ..Default::default()
        };
        let keys: Vec<_> = bundles.iter_mut().map(|(key, _)| key).collect();
        assert_eq!(keys, ["gs", "gm2"]);
    }
}
