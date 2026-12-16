use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use midibake_playback::synth::bundle::SoundfontConfig;

/// `midibake/config.toml` in the user's local config directory, if the
/// platform has one.
pub fn default_path() -> Option<PathBuf> {
    Some(
        dirs::config_local_dir()?
            .join("midibake")
            .join("config.toml"),
    )
}

/// Read the config file.
///
/// An explicit path must exist. Without one, the default path is read and a
/// missing file gives `None`. The caller skips this call when `--sf2` is given
/// without `--config`, so a broken default config cannot block it.
pub fn load(explicit: Option<&Path>) -> Result<Option<SoundfontConfig>> {
    let (path, required) = match explicit {
        Some(path) => (path.to_path_buf(), true),
        None => match default_path() {
            Some(path) => (path, false),
            None => return Ok(None),
        },
    };
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == ErrorKind::NotFound && !required => return Ok(None),
        Err(err) => {
            return Err(err).with_context(|| format!("failed to read {}", path.display()));
        }
    };
    parse(&text, &path).map(Some)
}

/// Parse `text`, resolve relative SF2 paths against the directory of `path`
/// and validate the routes of every bundle, not only the one that will be used.
fn parse(text: &str, path: &Path) -> Result<SoundfontConfig> {
    let mut config: SoundfontConfig =
        toml::from_str(text).with_context(|| format!("failed to parse {}", path.display()))?;
    let base_dir = path.parent().unwrap_or(Path::new(""));
    for (key, bundle) in config.bundles.iter_mut() {
        bundle.resolve_files(base_dir);
        bundle
            .routing_table()
            .with_context(|| format!("{}: invalid [bundles.{key}]", path.display()))?;
    }
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = r#"
[bundles.default]
files = ["a.sf2"]

[bundles.xg]
files = ["a.sf2", "xg.sf2"]
routes = { 10 = 2 }
"#;

    #[test]
    fn the_documented_example_parses_with_integer_route_keys() {
        let config = parse(EXAMPLE, Path::new("config.toml")).unwrap();
        let xg = config.bundles.xg.as_ref().unwrap();
        assert_eq!(xg.routes.get(&10), Some(&2));
        assert_eq!(config.bundles.default.as_ref().unwrap().files.len(), 1);
        assert!(config.bundles.gs.is_none());
    }

    #[test]
    fn relative_files_resolve_against_the_config_directory() {
        let path = Path::new("config-dir").join("config.toml");
        let config = parse(EXAMPLE, &path).unwrap();
        let xg = config.bundles.xg.as_ref().unwrap();
        assert_eq!(
            xg.files,
            [
                Path::new("config-dir").join("a.sf2"),
                Path::new("config-dir").join("xg.sf2")
            ]
        );
    }

    #[test]
    fn a_bad_route_in_any_bundle_names_the_bundle_and_the_value() {
        let text = "[bundles.default]\nfiles = ['a.sf2']\n[bundles.gs]\nfiles = ['a.sf2']\nroutes = { 3 = 2 }\n";
        let message = format!("{:#}", parse(text, Path::new("config.toml")).unwrap_err());
        assert!(message.contains("bundles.gs"), "{message}");
        assert!(message.contains("number 2"), "{message}");
    }

    #[test]
    fn an_unknown_bundle_name_is_an_error() {
        let text = "[bundles.gx]\nfiles = ['a.sf2']\n";
        let message = format!("{:#}", parse(text, Path::new("config.toml")).unwrap_err());
        assert!(message.contains("gx"), "{message}");
    }
}
