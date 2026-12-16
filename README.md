# midibake

A command-line tool that plays MIDI files through SF2 SoundFonts, or renders
them to wav.

- Several SoundFonts at once, with per-channel routing
- SoundFont sets chosen by the file's MIDI mode (GM, GS, XG or GM2)
- 16-bit, 24-bit and 32-bit float wav at 16000-192000 Hz
- Release and reverb after the last event are kept

## Build

```sh
cargo build --release
```

## Usage

```sh
# Play
midibake play song.mid --sf2 font.sf2

# Render to song.wav, or to a given file
midibake render song.mid --sf2 font.sf2
midibake render song.mid --sf2 font.sf2 -o out.wav --sample-rate 48000 --bit-depth 24

# Play channel 10 through the second SoundFont
midibake play song.mid --sf2 main.sf2 --sf2 drums.sf2 --route 10=2
```

Channel numbers (1-16) and SoundFont numbers start at 1.

| Option | Meaning |
|---|---|
| `--sf2 PATH` | SoundFont file; repeatable |
| `--route CH=SF` | Send a channel to a SoundFont; repeatable. Other channels use the first one |
| `--config PATH` | Config file to use instead of the default one |
| `--mode gm\|gs\|xg\|gm2` | Choose the config bundle for this mode instead of the detected one, which is printed at the start |
| `--mute CH[,CH...]` | Mute channels |
| `--sample-rate HZ` | Default: 44100 for `render`, the audio device's rate for `play` |
| `-v`, `--verbose` | Log details such as the SoundFonts used |

`render` only:

| Option | Meaning |
|---|---|
| `-o`, `--output PATH` | Output file. Default: the MIDI file name with extension `wav` |
| `--bit-depth 16\|24\|32f` | Sample format. Default: 16 |
| `--gain DB` | Change the level |
| `--normalize` | Scale the peak to 0 dBFS |
| `--force` | Overwrite an existing file |

The level is not changed by default. If the peak exceeds 0 dBFS, `render` prints
a warning; 16-bit and 24-bit samples are clipped, 32-bit float samples are not.

`play` only: `--volume 0-100` (default 80), and these keys in a terminal:

| Key | Action |
|---|---|
| Space | Pause or resume |
| Left / Right | Seek 5 seconds back or forward |
| Up / Down | Volume |
| `q`, Esc, Ctrl+C | Quit |

## Config file

With a config file, `--sf2` can be left out. midibake reads
`midibake/config.toml` in the local config directory:

| Platform | Directory |
|---|---|
| Windows | `%LOCALAPPDATA%` |
| Linux | `~/.config` |
| macOS | `~/Library/Application Support` |

```toml
[bundles.default]
files = ["a.sf2"]

[bundles.xg]
files = ["a.sf2", "xg.sf2"]
routes = { 10 = 2 }
```

- A bundle is named `default`, `gm`, `gs`, `xg` or `gm2`. A mode without a bundle
  uses `default`.
- Relative paths are resolved against the config file's directory. On Windows,
  write paths in single quotes so that backslashes are taken literally.
- `--sf2` replaces the config entirely. `--route` without `--sf2` overrides
  single routes of the chosen bundle.

## Tests

Tests that need a SoundFont are skipped unless `MIDIBAKE_TEST_SF2` names one.
The ignored test opens the default audio device.

```sh
MIDIBAKE_TEST_SF2=font.sf2 cargo test --workspace
MIDIBAKE_TEST_SF2=font.sf2 cargo test --test play -- --ignored
```

Use an absolute path, because the test crates run in different directories.

## License

[MIT](LICENSE)
